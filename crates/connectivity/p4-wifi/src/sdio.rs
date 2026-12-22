//! Slot 1: read-only identification and asynchronous AIC8800 transport.

mod radio;
pub use radio::{Channel, IoTiming, RadioError, RxBuffer, RxMeter, RxStats};

use aligned::{A4, Aligned};
use core::{
    mem::DropGuard,
    sync::atomic::{AtomicBool, Ordering},
};
use embassy_futures::select::{Either, select};
use embedded_hal_async::delay::DelayNs;
use esp_hal::{
    Async, Blocking,
    delay::Delay,
    sdmmc::{self, BlockingError, BusWidth, CommandFlags, ResponseLen, SdHostController, Slot},
    timer::OneShotTimer,
};
use sdio::{
    MmcBus, MmcError,
    sdio::{Cmd53BlockRead, Cmd53BlockWrite, Cmd53ByteRead},
};
pub use wireless::sdio::link;
use wireless::{
    aic8800::{
        self,
        control::{self, Identity, IdentityWord},
        fifo::{self, Fifo},
    },
    sdio::{self as protocol, Card, Command, ProbeError},
};

use board_core::p4::{SdioPins, SdioSlot1};

#[derive(Debug)]
pub enum Error {
    Configure(sdmmc::ConfigError),
    Clock(sdmmc::Error),
    InitialClocks(BlockingError),
    Probe(ProbeError<BlockingError>),
    SlotTaken,
    InitBus(MmcError),
    Recovery(aic8800::Error<MmcError>),
    ResetSdio(aic8800::Error<MmcError>),
    Aic8800(aic8800::Error<MmcError>),
    Cmd5TimeoutRecovery(aic8800::Error<MmcError>),
    Link(link::Error<MmcError>),
}

const INIT_HZ: u32 = link::INITIAL.hz;
const TIMEOUT_MS: u32 = 250;
// Two 4096-byte payload descriptors per CMD53, leaving room for bounce segments.
const RX_CHUNK_BLOCKS: usize = 16;

fn wireless_slot<'a>(
    controller: &'a SdHostController<'static>,
    pins: SdioPins,
    config: sdmmc::SlotConfig,
) -> Result<Slot<'a, 1, Blocking>, Error> {
    Ok(controller
        .slot::<1>(config)
        .map_err(Error::Configure)?
        .with_clk(pins.clk)
        .with_cmd(pins.cmd)
        .with_data0(pins.d0)
        .with_data1(pins.d1)
        .with_data2(pins.d2)
        .with_data3(pins.d3))
}

/// Consume the shared SDHOST exclusively for this diagnostic.
pub fn blocking_probe(parts: impl Into<SdioSlot1>) -> Result<Card, Error> {
    let SdioSlot1 { host, pins } = parts.into();
    let controller = SdHostController::new(host, Default::default()).map_err(Error::Configure)?;
    let mut slot = wireless_slot(&controller, pins, Default::default())?;
    slot.set_bus_low_level(BusWidth::Bit1, INIT_HZ)
        .map_err(Error::Clock)?;
    let delay = Delay::new();
    delay.delay_millis(10);
    slot.send_init_sequence().map_err(Error::InitialClocks)?;

    protocol::blocking_probe(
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
    pins: Option<SdioPins>,
    slot_config: sdmmc::SlotConfig,
}

pub enum Progress<'a> {
    FunctionReady(&'a aic8800::Info),
    Link(link::Event),
}

impl WirelessHost {
    pub fn new(parts: impl Into<SdioSlot1>) -> Result<Self, Error> {
        Self::with_config(parts, Default::default(), Default::default())
    }

    /// Select controller-wide clocking and Slot 1 sampling once at startup.
    /// The HAL resets SDHOST synchronously; do this before other tasks need service.
    pub fn with_config(
        parts: impl Into<SdioSlot1>,
        config: sdmmc::Config,
        slot_config: sdmmc::SlotConfig,
    ) -> Result<Self, Error> {
        let SdioSlot1 { host, pins } = parts.into();
        let controller = SdHostController::new(host, config).map_err(Error::Configure)?;
        Ok(Self {
            controller,
            pins: Some(pins),
            slot_config,
        })
    }

    async fn take_bus<D: DelayNs>(
        &mut self,
        delay: &mut impl DelayNs,
        timeout: D,
    ) -> Result<Bus<'_, D>, Error> {
        let slot = wireless_slot(
            &self.controller,
            self.pins.take().ok_or(Error::SlotTaken)?,
            self.slot_config,
        )?;
        delay.delay_ms(10).await;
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
        Ok(bus)
    }

    /// Explicit recovery for a selected D40LN, before any F0 CMD53 checks.
    /// Never used as an automatic fallback for an ambiguous boot failure.
    pub async fn reset_aic8800_sdio<D: DelayNs>(
        &mut self,
        delay: &mut impl DelayNs,
        timeout: D,
    ) -> Result<Aic8800<'_, D>, Error> {
        let mut bus = self.take_bus(delay, timeout).await?;
        let info = aic8800::reset_function(&mut bus, async |ms| delay.delay_ms(ms).await)
            .await
            .map_err(Error::ResetSdio)?;
        bus.verify(info, link::Speed::Initial, |_| {}).await
    }

    /// Require a fresh enumeration for ROM diagnostics. Never resume a selected
    /// card, abort a transfer, or reset F1 after a host-only restart.
    async fn init_aic8800_cold<D: DelayNs>(
        &mut self,
        delay: &mut impl DelayNs,
        timeout: D,
    ) -> Result<Aic8800<'_, D>, Error> {
        let mut bus = self.take_bus(delay, timeout).await?;
        let info = aic8800::init(&mut bus, async |ms| delay.delay_ms(ms).await)
            .await
            .map_err(Error::Aic8800)?;
        bus.verify(info, link::Speed::Initial, |_| {}).await
    }

    /// Take Slot 1 and verify F1 and the data link. An error or cancellation
    /// consumes this slot too: the card may be only partially configured.
    pub async fn init_aic8800<D: DelayNs>(
        &mut self,
        delay: &mut impl DelayNs,
        timeout: D,
        speed: link::Speed,
        mut report: impl FnMut(Progress<'_>),
    ) -> Result<Aic8800<'_, D>, Error> {
        let mut bus = self.take_bus(delay, timeout).await?;
        let mut wait = async |ms| delay.delay_ms(ms).await;
        let info = match aic8800::init(&mut bus, &mut wait).await {
            Err(aic8800::Error::Probe(ProbeError::Command(protocol::CommandError::Host {
                cmd: Command::Cmd5,
                arg: 0,
                source: MmcError::Timeout,
            }))) => aic8800::resume_selected(&mut bus)
                .await
                .map_err(Error::Cmd5TimeoutRecovery)?,
            result => result.map_err(Error::Aic8800)?,
        };
        report(Progress::FunctionReady(&info));
        if info.enumeration.is_none() {
            aic8800::finish_interrupted_transfer(&mut bus, wait)
                .await
                .map_err(Error::Recovery)?;
        }
        bus.verify(info, speed, |event| report(Progress::Link(event)))
            .await
    }
}

type AsyncSlot<'a> = Slot<'a, 1, Async>;

struct Bus<'a, D> {
    slot: DropGuard<AsyncSlot<'a>, fn(AsyncSlot<'a>)>,
    timeout: D,
}

// Slot 1 has one owner and serializes commands. This is only an observation
// for the foreground executor, not a lock between CPUs.
static TRANSFERRING: AtomicBool = AtomicBool::new(false);

pub fn is_transfer_active() -> bool {
    TRANSFERRING.load(Ordering::Relaxed)
}

async fn timed<D: DelayNs, T>(
    timer: &mut D,
    ms: u32,
    operation: impl Future<Output = Result<T, MmcError>>,
) -> Result<T, MmcError> {
    TRANSFERRING.store(true, Ordering::Relaxed);
    let _active = DropGuard::new((), |()| TRANSFERRING.store(false, Ordering::Relaxed));
    match select(operation, timer.delay_ms(ms)).await {
        Either::First(result) => result,
        Either::Second(()) => Err(MmcError::Timeout),
    }
}

impl<'a, D: DelayNs> Bus<'a, D> {
    async fn verify(
        mut self,
        info: aic8800::Info,
        speed: link::Speed,
        report: impl FnMut(link::Event),
    ) -> Result<Aic8800<'a, D>, Error> {
        let link = link::negotiate(&mut self, speed, report)
            .await
            .map_err(Error::Link)?;
        Ok(Aic8800 {
            bus: self,
            info,
            link,
            fifo: Fifo::new(),
        })
    }
}

impl<D: DelayNs> protocol::CommandBus for Bus<'_, D> {
    type Error = MmcError;

    async fn command(&mut self, cmd: Command, arg: u32) -> Result<u32, MmcError> {
        timed(
            &mut self.timeout,
            TIMEOUT_MS,
            command(&mut self.slot, cmd, arg),
        )
        .await
    }
}

impl<D: DelayNs> link::Bus for Bus<'_, D> {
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
    UnexpectedStatus(aic8800::Status),
    Status(protocol::CommandError<MmcError>),
    Read {
        status: Option<aic8800::Status>,
        total_blocks: usize,
        offset_blocks: usize,
        blocks: usize,
        hz: u32,
        source: MmcError,
    },
    Write {
        blocks: usize,
        hz: u32,
        source: MmcError,
    },
}

#[derive(Debug)]
pub enum IdentityError {
    NotIdle(aic8800::Status),
    Configure(protocol::CommandError<MmcError>),
    Transfer(TransferError),
    Frame(IdentityWord, control::Error),
    UnexpectedRx(IdentityWord, u8),
    Timeout(IdentityWord),
}

/// Verified SDIO transport, not a running radio. The caller must establish
/// firmware readiness and FIFO flow control before using either data port.
pub struct Aic8800<'a, D = OneShotTimer<'static, Async>> {
    bus: Bus<'a, D>,
    info: aic8800::Info,
    link: link::Link,
    fifo: Fifo,
}

impl<'a, D: DelayNs> Aic8800<'a, D> {
    pub fn info(&self) -> &aic8800::Info {
        &self.info
    }

    pub fn link(&self) -> link::Link {
        self.link
    }

    fn status_bus(&mut self) -> Result<&mut Bus<'a, D>, TransferError> {
        if !self.fifo.is_usable() {
            return Err(TransferError::LinkLost);
        }
        Ok(&mut self.bus)
    }

    /// Read the V3 interrupt and data flow-control registers without touching the FIFOs.
    pub async fn read_status(&mut self) -> Result<aic8800::Status, TransferError> {
        aic8800::read_status(self.status_bus()?)
            .await
            .map_err(TransferError::Status)
    }

    /// Query the ROM before loading firmware. Consume the session so a failed
    /// or cancelled transaction cannot leave a stale confirmation for reuse.
    pub async fn identify(mut self, delay: &mut impl DelayNs) -> Result<Identity, IdentityError> {
        self.query_identity(delay).await
    }

    async fn prepare_identity(&mut self) -> Result<(), IdentityError> {
        if !self.link.multi_block {
            return Err(IdentityError::Transfer(TransferError::BlockModeUnsupported));
        }
        let status = self.read_status().await.map_err(IdentityError::Transfer)?;
        if !status.is_idle_for_identity() {
            return Err(IdentityError::NotIdle(status));
        }
        control::prepare(&mut self.bus)
            .await
            .map_err(IdentityError::Configure)
    }

    async fn query_identity(
        &mut self,
        delay: &mut impl DelayNs,
    ) -> Result<Identity, IdentityError> {
        self.prepare_identity().await?;
        let chip = self.identity_word(IdentityWord::Chip, delay).await?;
        let sub = self.identity_word(IdentityWord::Sub, delay).await?;
        Ok(Identity {
            chip_word: chip,
            sub_word: sub,
        })
    }

    async fn identity_word(
        &mut self,
        word: IdentityWord,
        delay: &mut impl DelayNs,
    ) -> Result<u32, IdentityError> {
        let mut block = [EMPTY_BLOCK];
        word.request(&mut block[0])
            .map_err(|e| IdentityError::Frame(word, e))?;
        self.write_blocks(&block)
            .await
            .map_err(IdentityError::Transfer)?;
        for _ in 0..100 {
            delay.delay_ms(1).await;
            let status = self.read_status().await.map_err(IdentityError::Transfer)?;
            match status.misc {
                0 => continue,
                // One block, either ordinary or V3's secondary queue encoding.
                1 | 0x71 | 0x79 => (),
                other => return Err(IdentityError::UnexpectedRx(word, other)),
            }
            self.read_fifo(&mut block, Some(status))
                .await
                .map_err(IdentityError::Transfer)?;
            return word
                .confirm(&block[0])
                .map_err(|e| IdentityError::Frame(word, e));
        }
        Err(IdentityError::Timeout(word))
    }

    fn deadline_ms(config: link::Config, count: usize) -> u32 {
        let lanes = if config.four_bit { 4 } else { 1 };
        let bits = count as u32 * u32::from(aic8800::BLOCK_SIZE) * 8;
        TIMEOUT_MS + bits.div_ceil(config.hz / 1000 * lanes) * 2
    }

    fn rx_command(buf: &mut [Block]) -> Cmd53BlockRead<'_, 512> {
        Cmd53BlockRead {
            function: 1,
            increment: false,
            addr: aic8800::RX_FIFO,
            buf,
        }
    }

    /// Read complete blocks from the fixed V3 RX port. CMD53 must not issue CMD12.
    pub async fn read_blocks(&mut self, buf: &mut [Block]) -> Result<(), TransferError> {
        self.read_fifo(buf, None).await
    }

    async fn read_fifo(
        &mut self,
        buf: &mut [Block],
        status: Option<aic8800::Status>,
    ) -> Result<(), TransferError> {
        if !self.link.multi_block {
            return Err(TransferError::BlockModeUnsupported);
        }

        let total_blocks = buf.len();
        let config = self.link.config;
        let bus = &mut self.bus;
        self.fifo
            .transfer(total_blocks, RX_CHUNK_BLOCKS, async |range| {
                let blocks = range.len();
                let offset_blocks = range.start;
                let cmd = Self::rx_command(&mut buf[range]);
                timed(
                    &mut bus.timeout,
                    Self::deadline_ms(config, blocks),
                    bus.slot.read_blocks(cmd, false),
                )
                .await
                .and_then(|r5| r5.to_result())
                .map_err(|source| TransferError::Read {
                    status,
                    total_blocks,
                    offset_blocks,
                    blocks,
                    hz: config.hz,
                    source,
                })
            })
            .await
            .map_err(TransferError::from)
    }

    /// Write complete blocks from DMA-accessible RAM to the fixed V3 TX port.
    pub async fn write_blocks(&mut self, buf: &[Block]) -> Result<(), TransferError> {
        if !self.link.multi_block {
            return Err(TransferError::BlockModeUnsupported);
        }
        let blocks = buf.len();
        let config = self.link.config;
        let bus = &mut self.bus;
        self.fifo
            .transfer(blocks, blocks, async |range| {
                let cmd = Cmd53BlockWrite {
                    function: 1,
                    increment: false,
                    addr: aic8800::TX_FIFO,
                    buf: &buf[range],
                };
                timed(
                    &mut bus.timeout,
                    Self::deadline_ms(config, blocks),
                    bus.slot.write_blocks(cmd, false),
                )
                .await
                .and_then(|r5| r5.to_result())
                .map_err(|source| TransferError::Write {
                    blocks,
                    hz: config.hz,
                    source,
                })
            })
            .await
            .map_err(TransferError::from)
    }
}

impl From<fifo::Error<TransferError>> for TransferError {
    fn from(error: fifo::Error<TransferError>) -> Self {
        match error {
            fifo::Error::LinkLost => Self::LinkLost,
            fifo::Error::InvalidCount(n) => Self::InvalidCount(n),
            fifo::Error::Command(e) => e,
        }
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
