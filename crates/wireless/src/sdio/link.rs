//! Negotiate a 3.3 V SDIO link, checking the actual data lines at every step.

use super::{CISTPL_FUNCE, CisError, CommandError, f0, read_tuple};

const REVISION: u32 = 0x00;
const BUS_INTERFACE: u32 = 0x07;
const CAPABILITIES: u32 = 0x08;
const SPEED: u32 = 0x13;
const SMB: u8 = 1 << 1;
const LSC: u8 = 1 << 6;
const FOUR_BIT_LOW_SPEED: u8 = 1 << 7;
const SHS: u8 = 1;
const EHS: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub four_bit: bool,
    pub hz: u32,
}

pub const INITIAL: Config = Config {
    four_bit: false,
    hz: 400_000,
};

/// Negotiation ceiling, not a guarantee that the card supports the rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// Keep one data line at 400 kHz for recovery diagnostics.
    Initial,
    /// Stay in default-speed mode (up to 20 MHz on the P4).
    Standard,
    /// Also test 40 MHz when the card advertises high-speed support.
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub config: Config,
    pub multi_block: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Capabilities {
        revision: u8,
        caps: u8,
        speed: u8,
        max_block: u16,
        max_hz: u32,
    },
    Verified(Config),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Command(CommandError<E>),
    Cis(CisError<CommandError<E>>),
    MissingFunce,
    InvalidFunce([u8; 4]),
    Readback {
        addr: u32,
        expected: u8,
        actual: u8,
    },
    SetBus(Config, E),
    Cmd53(Config, E),
    Mismatch {
        config: Config,
        expected: [u8; 4],
        actual: [u8; 4],
    },
}

/// Each command must have a deadline. CMD52 returns raw R5; `read_cis`
/// performs an incrementing F0 CMD53 byte read and checks R5 itself.
pub trait Bus {
    type Error;
    fn cmd52(&mut self, arg: u32) -> impl Future<Output = Result<u32, Self::Error>>;
    fn set_bus(&mut self, config: Config) -> Result<(), Self::Error>;
    /// Fill one contiguous chunk of the common FUNCE prefix (1..=4 bytes).
    fn read_cis(
        &mut self,
        addr: u32,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<(), Self::Error>>;
}

fn transfer_hz(encoded: u8) -> u32 {
    // TPLFE_MAX_TRAN_SPEED: mantissa in tenths, three-bit unit, bit 7 reserved.
    const TENTHS: [u32; 16] = [
        0, 10, 12, 13, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 70, 80,
    ];
    let unit = match encoded & 0x87 {
        0 => 10_000,
        1 => 100_000,
        2 => 1_000_000,
        3 => 10_000_000,
        _ => return 0,
    };
    TENTHS[usize::from(encoded >> 3)] * unit
}

async fn reg<B: Bus>(
    bus: &mut B,
    addr: u32,
    write: Option<u8>,
) -> Result<u8, CommandError<B::Error>> {
    f0(&mut async |_, arg| bus.cmd52(arg).await, addr, write).await
}

async fn select_mode<B: Bus>(
    bus: &mut B,
    addr: u32,
    old: u8,
    mask: u8,
    mode: u8,
) -> Result<(), Error<B::Error>> {
    if old & mask == mode {
        return Ok(());
    }
    let expected = (old & !mask) | mode;
    reg(bus, addr, Some(expected))
        .await
        .map_err(Error::Command)?;
    let actual = reg(bus, addr, None).await.map_err(Error::Command)?;
    if actual & mask != mode {
        return Err(Error::Readback {
            addr,
            expected,
            actual,
        });
    }
    Ok(())
}

async fn verify<B: Bus>(
    bus: &mut B,
    config: Config,
    (addr, expected): (u32, [u8; 4]),
    max_block: u16,
    report: &mut impl FnMut(Event),
) -> Result<(), Error<B::Error>> {
    bus.set_bus(config).map_err(|e| Error::SetBus(config, e))?;
    for _ in 0..3 {
        // D40LN advertises just one byte for F0, independently of F1's 512.
        let mut actual = [0; 4];
        let mut next = addr;
        for chunk in actual.chunks_mut(usize::from(max_block)) {
            bus.read_cis(next, chunk)
                .await
                .map_err(|e| Error::Cmd53(config, e))?;
            next += chunk.len() as u32;
        }
        if actual != expected {
            return Err(Error::Mismatch {
                config,
                expected,
                actual,
            });
        }
    }
    report(Event::Verified(config));
    Ok(())
}

/// Start with a selected card and the host at `INITIAL`. A failed or cancelled
/// change may leave card and host out of sync; do not reuse the link on error.
pub async fn negotiate<B: Bus>(
    bus: &mut B,
    ceiling: Speed,
    mut report: impl FnMut(Event),
) -> Result<Link, Error<B::Error>> {
    let revision = reg(bus, REVISION, None).await.map_err(Error::Command)? & 0x0f;
    let caps = reg(bus, CAPABILITIES, None).await.map_err(Error::Command)?;
    let low_speed = caps & LSC != 0;
    let speed = if !low_speed && revision >= 2 {
        reg(bus, SPEED, None).await.map_err(Error::Command)?
    } else {
        0
    };
    let sample = read_tuple(CISTPL_FUNCE, async |addr| reg(bus, addr, None).await)
        .await
        .map_err(Error::Cis)?
        .ok_or(Error::MissingFunce)?;
    let [kind, lo, hi, rate] = sample.1;
    let max_block = u16::from_le_bytes([lo, hi]);
    if kind != 0 || max_block == 0 {
        return Err(Error::InvalidFunce(sample.1));
    }
    let max_hz = transfer_hz(rate);
    report(Event::Capabilities {
        revision,
        caps,
        speed,
        max_block,
        max_hz,
    });

    // A host-only reset may have left the card in four-bit mode. CMD52
    // still works on the command line, so restore the baseline before CMD53.
    let width = reg(bus, BUS_INTERFACE, None)
        .await
        .map_err(Error::Command)?;
    select_mode(bus, BUS_INTERFACE, width, 3, 0).await?;
    // A card can also retain EHS after a host reset. A slower host clock
    // alone does not restore the card's default-speed timing.
    let speed_mask = if revision >= 3 { 0x0e } else { EHS };
    if ceiling != Speed::High && speed & SHS != 0 {
        select_mode(bus, SPEED, speed, speed_mask, 0).await?;
    }
    let mut config = INITIAL;
    verify(bus, config, sample, max_block, &mut report).await?;
    if ceiling != Speed::Initial && (!low_speed || caps & FOUR_BIT_LOW_SPEED != 0) {
        select_mode(bus, BUS_INTERFACE, width & !3, 3, 2).await?;
        config.four_bit = true;
        verify(bus, config, sample, max_block, &mut report).await?;
    }
    if ceiling != Speed::Initial && !low_speed {
        for hz in [10_000_000, 20_000_000] {
            if hz > max_hz {
                break;
            }
            config.hz = hz;
            verify(bus, config, sample, max_block, &mut report).await?;
        }
        // SHS authorizes high speed beyond the default-mode CIS limit.
        // On CCCR 3.0 select BSS=001, never a UHS/1.8 V mode.
        if ceiling == Speed::High && config.hz == 20_000_000 && speed & SHS != 0 {
            select_mode(bus, SPEED, speed, speed_mask, EHS).await?;
            config.hz = 40_000_000;
            verify(bus, config, sample, max_block, &mut report).await?;
        }
    }
    Ok(Link {
        config,
        multi_block: caps & SMB != 0,
    })
}
