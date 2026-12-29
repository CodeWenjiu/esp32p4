//! Shared ESP-Hosted link for the Mini EXT. Only one task owns the SDHOST.
use embassy_time::{Duration, Instant, Timer};
use p4_runtime::psram::{FutureSlot, Psram};
use p4_v1::sdhost::{Error as BusError, Host};
use wireless::hosted::rpc::{self, Fields, Message};
use wireless::{
    hosted::{self, Frame, Init, MAX},
    sdio,
};
use zeroize::Zeroize;

pub struct Ext {
    pub host: Host,
    pub seeds: Option<[u64; 2]>,
    pub task: FutureSlot<32768>,
    pub buffers: &'static mut core::mem::MaybeUninit<network::Buffers>,
}
impl Ext {
    pub fn new(host: Host, pool: &mut Psram, samples: Option<[u32; 8]>) -> Option<Self> {
        // Use disjoint boot samples for the stack and the public NTP nonce.
        // Neither is used as key material.
        let seeds = samples.map(|[a, b, c, d, e, f, g, h]| {
            [
                (u64::from(a ^ c) << 32) | u64::from(b ^ d),
                (u64::from(e ^ g) << 32) | u64::from(f ^ h),
            ]
        });
        Some(Self {
            host,
            seeds,
            task: pool.reserve_future()?,
            buffers: pool.reserve_slot()?,
        })
    }
}

#[derive(Debug)]
pub enum Error {
    Bus(u8, u32),
    Card,
    R5(u32),
    Timeout,
    Rpc(u32, u32),
    Ble(hosted::coexist::Failure),
    Protocol(hosted::Error),
    Profile,
    Disconnected,
    NoSeed,
    DhcpTimeout,
    Network,
}
impl From<BusError> for Error {
    fn from(e: BusError) -> Self {
        Self::Bus(e.cmd, e.status)
    }
}
impl From<hosted::Error> for Error {
    fn from(e: hosted::Error) -> Self {
        Self::Protocol(e)
    }
}

impl Error {
    pub fn report(self, report: impl Fn(core::fmt::Arguments<'_>)) {
        match self {
            Error::Bus(cmd, status) => report(format_args!("ext error=cmd{cmd}:{status:x}")),
            Error::Protocol(e) => report(format_args!("ext error={e:?}")),
            Error::Ble(e) => report(format_args!("ext BLE error={e:?}")),
            Error::Rpc(id, status) => report(format_args!("ext error=rpc:{id:x}:{status:x}")),
            Error::R5(r) => report(format_args!("ext error=R5:{r:x}")),
            other => report(format_args!("ext error={other:?}")),
        }
    }
}

pub struct Link {
    host: Host,
    pub receiver: hosted::rx::Receiver,
    rx: [u8; MAX],
    tx: [u8; MAX],
    uid: u32,
    mac: [u8; 6],
    pub connected: bool,
    pub scanner: hosted::coexist::Scanner,
    pub sent: u32,
    checked: bool,
}

fn r5(response: u32) -> Result<u8, Error> {
    if response & 0xcb00 != 0 {
        Err(Error::R5(response))
    } else {
        Ok(response as u8)
    }
}

async fn transfer(host: &mut Host, addr: u32, write: bool, data: &mut [u8]) -> Result<(), Error> {
    let len = data.len() as u32;
    let count = if len >= 512 {
        (1 << 27) | (len / 512)
    } else {
        len
    };
    let arg = (u32::from(write) << 31) | (1 << 28) | (1 << 26) | (addr << 9) | count;
    r5(host.transfer(53, arg, data).await?)?;
    Ok(())
}

impl Link {
    pub fn new(host: Host) -> Self {
        Self {
            host,
            receiver: Default::default(),
            rx: [0; MAX],
            tx: [0; MAX],
            sent: 0,
            checked: false,
            uid: 0,
            mac: [0; 6],
            connected: false,
            scanner: Default::default(),
        }
    }

    async fn byte(&mut self, addr: u32, value: Option<u8>) -> Result<u8, Error> {
        let arg = addr << 9 | value.map_or(0, |v| 1 << 31 | u32::from(v));
        r5(self.host.command(52, arg).await?)
    }
    async fn reg(&mut self, addr: u32) -> Result<u32, Error> {
        let mut buf = [0; 4];
        transfer(&mut self.host, addr, false, &mut buf).await?;
        let value = u32::from_le_bytes(buf);
        if value == u32::MAX {
            return Err(Error::Card);
        }
        Ok(value)
    }
    async fn receive(&mut self) -> Result<Option<Frame<'_>>, Error> {
        if self.read_packet().await? {
            Ok(Some(Frame::parse(&self.rx, self.checked)?))
        } else {
            Ok(None)
        }
    }

    // ESP-Hosted-MCU sdio_reg.h and esp_hosted_transport_init.h:
    // Function 1 scratch register 7 raises OPEN (bit 0) or CLOSE (bit 1).
    async fn data_path(&mut self, open: bool) -> Result<(), Error> {
        let event = if open { 1 } else { 2 };
        r5(self
            .host
            .command(52, 0x9000_0000 | (0x8c << 9) | event)
            .await?)?;
        Ok(())
    }

    async fn open_and_wait_init(&mut self) -> Result<Option<Init>, Error> {
        self.data_path(true).await?;
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            Timer::after_millis(5).await;
            if let Some(frame) = self.receive().await?
                && frame.interface == hosted::PRIVATE
            {
                let init = Init::parse(frame)?;
                if init.checked() {
                    Frame::parse(&self.rx, true)?;
                }
                return Ok(Some(init));
            }
        }
        Ok(None)
    }

    async fn read_packet(&mut self) -> Result<bool, Error> {
        let host = &mut self.host;
        self.receiver
            .read(&mut self.rx, async |addr, write, data| {
                transfer(host, addr, write, data).await
            })
            .await
    }
    async fn send(&mut self, interface: u8, kind: u8, payload: &[u8]) -> Result<(), Error> {
        let until = Instant::now() + Duration::from_millis(250);
        while (self.reg(0x44).await? >> 16).wrapping_sub(self.sent) & 0xfff == 0 {
            if Instant::now() >= until {
                return Err(Error::Timeout);
            }
            Timer::after_millis(1).await;
        }
        let n = hosted::encode(
            &mut self.tx,
            interface,
            kind,
            self.sent as u16,
            payload,
            self.checked,
        )?;
        let result = transfer(
            &mut self.host,
            hosted::END - n as u32,
            true,
            &mut self.tx[..n.next_multiple_of(512)],
        )
        .await;
        self.tx.zeroize();
        result?;
        self.sent = self.sent.wrapping_add(1);
        Ok(())
    }
}

pub async fn probe(
    link: &mut Link,
    report: impl Fn(core::fmt::Arguments<'_>),
) -> Result<Init, Error> {
    report(format_args!("ext slot=1"));
    link.receiver = Default::default();
    let host = &mut link.host;
    host.init().await?;
    // Like sdmmc_io_reset: a separately powered slave may still be selected.
    // CMD0 alone does not reset SDIO. A cold card can ignore this CMD52.
    match host.command(52, (1 << 31) | (6 << 9) | 8).await {
        Err(e) if e.status & 0x140 == 0 => return Err(e.into()),
        _ => (),
    }
    Timer::after_millis(10).await;
    let card = sdio::probe(
        &mut async |cmd: sdio::Command, arg| host.command(cmd as u8, arg).await,
        async |ms| Timer::after_millis(u64::from(ms)).await,
    )
    .await
    .map_err(|e| match e {
        sdio::ProbeError::Command(sdio::CommandError::Host { source, .. }) => Error::from(source),
        sdio::ProbeError::PowerUpTimeout(_) => Error::Timeout,
        _ => Error::Card,
    })?;
    let id = card.id.ok_or(Error::Card)?;
    report(format_args!(
        "ext id={:04x}:{:04x} fn={}",
        id.manufacturer, id.product, card.functions
    ));
    if (id.manufacturer, id.product, card.functions) != (0x92, 0x6666, 2) {
        return Err(Error::Card);
    }
    let rev = link.byte(0, None).await?;
    let fbr = link.byte(0x100, None).await?;
    let enable = link.byte(2, None).await? | 2;
    link.byte(2, Some(enable)).await?;
    let until = Instant::now() + Duration::from_millis(500);
    while link.byte(3, None).await? & 2 == 0 {
        if Instant::now() >= until {
            return Err(Error::Timeout);
        }
        Timer::after_millis(5).await;
    }
    for (addr, value) in [(4, 3), (0x10, 0), (0x11, 2), (0x110, 0), (0x111, 2)] {
        link.byte(addr, Some(value)).await?;
        if link.byte(addr, None).await? != value {
            return Err(Error::Card);
        }
    }
    let bus = link.byte(7, None).await?;
    link.byte(7, Some((bus & !3) | 2)).await?;
    link.host.data_clock(true).await?;
    Timer::after_millis(5).await;
    report(format_args!("ext cccr={rev:x} fbr={fbr:x} width=4"));
    let init = if let Some(init) = link.open_and_wait_init().await? {
        init
    } else {
        // After a P4-only reset the C6 may still be forwarding STA traffic.
        // Pause it, drain only signalled packets, then request a fresh INIT
        // without another bus reset. Never infer capabilities from old data.
        report(format_args!("ext INIT timeout; reopening data path"));
        link.data_path(false).await?;
        Timer::after_millis(10).await;
        for _ in 0..32 {
            if !link.read_packet().await? {
                break;
            }
            Timer::after_millis(1).await;
        }
        link.open_and_wait_init().await?.ok_or(Error::Timeout)?
    };
    link.checked = init.checked();
    Timer::after_millis(5).await;
    report(format_args!(
        "ext C6 caps={:02x}/{:x} fw={:x} stream={}",
        init.caps,
        init.extended,
        init.version,
        u8::from(init.streaming)
    ));
    link.send(
        hosted::PRIVATE,
        0,
        &[
            0x22, 15, 0x44, 1, 0, 0x45, 1, 13, 0x46, 1, 0, 0x47, 1, 0, 0x48, 1, 0,
        ],
    )
    .await?;
    Ok(init)
}

mod session;
pub use session::init_buffers;
