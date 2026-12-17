//! Slot 1: read-only identification and asynchronous AIC8800 transport.

use aligned::{A4, Aligned};
use core::mem::DropGuard;
use embassy_futures::select::{Either, select};
use esp_hal::{
    Async, Blocking,
    delay::Delay,
    peripherals::SDHOST,
    sdmmc::{self, BlockingError, BusWidth, CommandFlags, ResponseLen, SdHostController, Slot},
    timer::OneShotTimer,
};
use sdio::{
    MmcBus, MmcError,
    sdio::{Cmd53BlockRead, Cmd53BlockWrite, Cmd53ByteRead},
};
pub use wireless::sdio::link;
use wireless::{
    aic8800,
    sdio::{self as protocol, Card, Command, ProbeError},
};

use crate::WirelessPins;

#[derive(Debug)]
pub enum Error {
    Configure(sdmmc::ConfigError),
    Clock(sdmmc::Error),
    InitialClocks(BlockingError),
    Probe(ProbeError<BlockingError>),
    SlotTaken,
    InitBus(MmcError),
    Aic8800(aic8800::Error<MmcError>),
    Cmd5TimeoutRecovery(aic8800::Error<MmcError>),
    Link(link::Error<MmcError>),
}

const INIT_HZ: u32 = link::INITIAL.hz;
const TIMEOUT_MS: u32 = 250;

fn wireless_slot<'a>(
    controller: &'a SdHostController<'static>,
    pins: WirelessPins,
) -> Result<Slot<'a, 1, Blocking>, Error> {
    Ok(controller
        .slot::<1>(Default::default())
        .map_err(Error::Configure)?
        .with_clk(pins.clk)
        .with_cmd(pins.cmd)
        .with_data0(pins.d0)
        .with_data1(pins.d1)
        .with_data2(pins.d2)
        .with_data3(pins.d3))
}

/// Use the shared SDHOST exclusively for this diagnostic. GPIO54's reset
/// polarity is undocumented; leave it at its board-defined power-on level.
pub fn probe(host: SDHOST<'static>, pins: WirelessPins) -> Result<Card, Error> {
    let controller = SdHostController::new(host, Default::default()).map_err(Error::Configure)?;
    let mut slot = wireless_slot(&controller, pins)?;
    slot.set_bus_low_level(BusWidth::Bit1, INIT_HZ)
        .map_err(Error::Clock)?;
    let delay = Delay::new();
    delay.delay_millis(10);
    slot.send_init_sequence().map_err(Error::InitialClocks)?;

    protocol::probe(
        |cmd, arg| {
            let (response, check_crc) = match cmd {
                Command::Cmd0 => (ResponseLen::None, false),
                Command::Cmd5 => (ResponseLen::Short, false), // R4 has no CRC7.
                _ => (ResponseLen::Short, true),
            };
            let flags = CommandFlags {
                busy: cmd == Command::Cmd7,
                ..Default::default()
            };
            slot.command_blocking(cmd as u8, arg, response, check_crc, flags)
                .map(|words| words[0])
        },
        |ms| delay.delay_millis(ms),
    )
    .map_err(Error::Probe)
}

/// Owns the shared SDHOST. The HAL allows Slot 1 to be taken only once.
pub struct WirelessHost {
    controller: SdHostController<'static>,
    pins: Option<WirelessPins>,
}

pub enum Progress<'a> {
    FunctionReady(&'a aic8800::Info),
    Link(link::Event),
}

impl WirelessHost {
    /// Reset the host controller before entering the cooperative executor.
    pub fn new(host: SDHOST<'static>, pins: WirelessPins) -> Result<Self, Error> {
        let controller =
            SdHostController::new(host, Default::default()).map_err(Error::Configure)?;
        Ok(Self {
            controller,
            pins: Some(pins),
        })
    }

    /// Take Slot 1 and verify F1 and the data link. An error or cancellation
    /// consumes this slot too: the card may be only partially configured.
    pub async fn init_aic8800(
        &mut self,
        delay: &mut OneShotTimer<'_, Async>,
        timeout: OneShotTimer<'static, Async>,
        mut report: impl FnMut(Progress<'_>),
    ) -> Result<Aic8800<'_>, Error> {
        let slot = wireless_slot(&self.controller, self.pins.take().ok_or(Error::SlotTaken)?)?;
        delay.delay_millis_async(10).await;
        // Turn off the controller-wide interrupt on every exit, including cancellation.
        let mut bus = Bus {
            slot: DropGuard::new(slot.into_async(), |slot| {
                slot.into_blocking();
            }),
            timeout,
        };
        timed(&mut bus.timeout, TIMEOUT_MS, bus.slot.init_idle(INIT_HZ))
            .await
            .map_err(Error::InitBus)?;
        let mut issue = async |cmd, arg| bus.command(cmd, arg).await;
        let info =
            match aic8800::init(&mut issue, async |ms| delay.delay_millis_async(ms).await).await {
                Err(aic8800::Error::Probe(ProbeError::Command(protocol::CommandError::Host {
                    cmd: Command::Cmd5,
                    arg: 0,
                    source: MmcError::Timeout,
                }))) => aic8800::resume_selected(&mut issue)
                    .await
                    .map_err(Error::Cmd5TimeoutRecovery)?,
                result => result.map_err(Error::Aic8800)?,
            };
        report(Progress::FunctionReady(&info));
        let link = link::negotiate(&mut bus, |event| report(Progress::Link(event)))
            .await
            .map_err(Error::Link)?;
        Ok(Aic8800 {
            bus,
            info,
            link,
            usable: true,
        })
    }
}

type AsyncSlot<'a> = Slot<'a, 1, Async>;

struct Bus<'a> {
    slot: DropGuard<AsyncSlot<'a>, fn(AsyncSlot<'a>)>,
    timeout: OneShotTimer<'static, Async>,
}

async fn timed<T>(
    timer: &mut OneShotTimer<'_, Async>,
    ms: u32,
    operation: impl Future<Output = Result<T, MmcError>>,
) -> Result<T, MmcError> {
    match select(operation, timer.delay_millis_async(ms)).await {
        Either::First(result) => result,
        Either::Second(()) => Err(MmcError::Timeout),
    }
}

impl Bus<'_> {
    async fn command(&mut self, cmd: Command, arg: u32) -> Result<u32, MmcError> {
        timed(
            &mut self.timeout,
            TIMEOUT_MS,
            command(&mut self.slot, cmd, arg),
        )
        .await
    }
}

impl link::Bus for Bus<'_> {
    type Error = MmcError;

    async fn cmd52(&mut self, arg: u32) -> Result<u32, MmcError> {
        self.command(Command::Cmd52, arg).await
    }

    fn set_bus(&mut self, config: link::Config) -> Result<(), MmcError> {
        let width = if config.four_bit {
            sdio::BusWidth::W4
        } else {
            sdio::BusWidth::W1
        };
        self.slot.set_bus(width, config.hz)
    }

    async fn read_cis(&mut self, addr: u32, out: &mut [u8]) -> Result<(), MmcError> {
        // The protocol's bounded tuple scanner checked the full address range.
        let mut storage: Aligned<A4, [u8; 4]> = Aligned([0; 4]);
        let buf: &mut Aligned<A4, [u8]> = &mut storage;
        let buf = &mut buf[..out.len()];
        let cmd = Cmd53ByteRead {
            function: 0,
            increment: true,
            addr,
            buf: &mut *buf,
        };
        timed(&mut self.timeout, TIMEOUT_MS, self.slot.read_bytes(cmd))
            .await?
            .to_result()?;
        out.copy_from_slice(buf);
        Ok(())
    }
}

pub type Block = Aligned<A4, [u8; aic8800::BLOCK_SIZE as usize]>;
pub const EMPTY_BLOCK: Block = Aligned([0; aic8800::BLOCK_SIZE as usize]);

#[derive(Debug)]
pub enum TransferError {
    LinkLost,
    BlockModeUnsupported,
    InvalidCount(usize),
    Cmd53(MmcError),
}

/// Verified SDIO transport, not a running radio. The caller must establish
/// firmware readiness and FIFO flow control before using either data port.
pub struct Aic8800<'a> {
    bus: Bus<'a>,
    info: aic8800::Info,
    link: link::Link,
    usable: bool,
}

impl Aic8800<'_> {
    pub fn info(&self) -> &aic8800::Info {
        &self.info
    }

    pub fn link(&self) -> link::Link {
        self.link
    }

    fn begin_transfer(&mut self, count: usize) -> Result<u32, TransferError> {
        if !self.usable {
            return Err(TransferError::LinkLost);
        }
        if !self.link.multi_block {
            return Err(TransferError::BlockModeUnsupported);
        }
        // A zero nine-bit count means an open-ended block transfer.
        if !(1..=511).contains(&count) {
            return Err(TransferError::InvalidCount(count));
        }
        let lanes = if self.link.config.four_bit { 4 } else { 1 };
        let bits = count as u32 * u32::from(aic8800::BLOCK_SIZE) * 8;
        let wire_ms = bits.div_ceil(self.link.config.hz / 1000 * lanes);
        // HAL aborts DMA on cancellation, but cannot restore the FIFO cursor.
        self.usable = false;
        Ok(TIMEOUT_MS + wire_ms * 2)
    }

    /// Read complete blocks from the fixed V3 RX port. CMD53 must not issue CMD12.
    pub async fn read_blocks(&mut self, buf: &mut [Block]) -> Result<(), TransferError> {
        let ms = self.begin_transfer(buf.len())?;
        let cmd = Cmd53BlockRead {
            function: 1,
            increment: false,
            addr: aic8800::RX_FIFO,
            buf,
        };
        timed(
            &mut self.bus.timeout,
            ms,
            self.bus.slot.read_blocks(cmd, false),
        )
        .await
        .and_then(|r5| r5.to_result())
        .map_err(TransferError::Cmd53)?;
        self.usable = true;
        Ok(())
    }

    /// Write complete blocks from DMA-accessible RAM to the fixed V3 TX port.
    pub async fn write_blocks(&mut self, buf: &[Block]) -> Result<(), TransferError> {
        let ms = self.begin_transfer(buf.len())?;
        let cmd = Cmd53BlockWrite {
            function: 1,
            increment: false,
            addr: aic8800::TX_FIFO,
            buf,
        };
        timed(
            &mut self.bus.timeout,
            ms,
            self.bus.slot.write_blocks(cmd, false),
        )
        .await
        .and_then(|r5| r5.to_result())
        .map_err(TransferError::Cmd53)?;
        self.usable = true;
        Ok(())
    }
}

// Keep the raw short response for the shared protocol status checks. In
// particular CMD7 needs R1b (DAT0 busy), not the sdio crate's default R1.
struct Control<const INDEX: u8>(u32);
struct Reply<const INDEX: u8>(u32);

impl<const I: u8> sdio::Command for Control<I> {
    const INDEX: u8 = I;
    type Resp<'a> = Reply<I>;
    fn arg(&self) -> u32 {
        self.0
    }
}

impl<const I: u8> sdio::ControlCommand for Control<I> {}

impl<const I: u8> sdio::Response for Reply<I> {
    const CRC: bool = I != 0 && I != 5;
    const BUSY: bool = I == 7;
    const LEN: sdio::ResponseLen = if I == 0 {
        sdio::ResponseLen::Zero
    } else {
        sdio::ResponseLen::R48
    };
    fn from_words(words: &[u32; 4]) -> Self {
        Self(words[0])
    }
}

async fn command(slot: &mut Slot<'_, 1, Async>, cmd: Command, arg: u32) -> Result<u32, MmcError> {
    use Command::*;
    Ok(match cmd {
        Cmd0 => slot.send_command(Control::<0>(arg)).await?.0,
        Cmd3 => slot.send_command(Control::<3>(arg)).await?.0,
        Cmd5 => slot.send_command(Control::<5>(arg)).await?.0,
        Cmd7 => slot.send_command(Control::<7>(arg)).await?.0,
        Cmd52 => slot.send_command(Control::<52>(arg)).await?.0,
    })
}
