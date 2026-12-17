//! AIC8800D40LN SDIO Function 1 setup and V3 FIFO addresses.
//! Public reference: SiFli-SDK `aic8800d40-n` (`aicwf_sdiov3_func_init`,
//! `sdio_def.h`). D40LN follows the D80N path, not the older D80 path.

use crate::sdio::{self, Card, CardId, Command, CommandError, ProbeError};

pub const D40LN: CardId = CardId {
    manufacturer: 0xc8a1,
    product: 0x9085,
};
const IO_ENABLE: u32 = 0x02;
const IO_READY: u32 = 0x03;
const F1: u8 = 1 << 1;
const F1_BLOCK_SIZE: u32 = 0x110;
pub const BLOCK_SIZE: u16 = 512;
pub const RX_FIFO: u32 = 0x0f;
pub const TX_FIFO: u32 = 0x10;

#[derive(Debug, PartialEq, Eq)]
pub struct Info {
    /// Only a fresh CMD5/CMD3 exchange provides OCR and RCA.
    pub enumeration: Option<Card>,
    pub block_size: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Probe(ProbeError<E>),
    UnsupportedCard(Card),
    ResumeIdentity(Option<CardId>),
    InactiveFunction { enabled: u8, ready: u8 },
    Command(CommandError<E>),
    FunctionNotReady,
    BlockSizeMismatch(u16),
}

/// Read-only recovery for a D40LN still selected after a host-only reset.
/// Only use after the initial CMD5(0) timed out on the dedicated wireless slot.
pub async fn resume_selected<E>(
    mut command: impl AsyncFnMut(Command, u32) -> Result<u32, E>,
) -> Result<Info, Error<E>> {
    let mut read_id = async || {
        sdio::read_card_id_async(async |addr| sdio::f0(&mut command, addr, None).await).await
    };
    // R5 may report an illegal command from the preceding CMD5. Retry
    // this read once before concluding that the CIS is inaccessible.
    let id = match read_id().await {
        Err(sdio::CisError::Bus(CommandError::Status {
            cmd: Command::Cmd52,
            arg,
            response,
        })) if arg == sdio::CCCR_CIS_PTR << 9 && response & 0xcb00 == 0x4000 => read_id().await,
        result => result,
    }
    .map_err(|err| Error::Probe(ProbeError::Cis(err)))?;
    if id != Some(D40LN) {
        return Err(Error::ResumeIdentity(id));
    }
    let enabled = sdio::f0(&mut command, IO_ENABLE, None)
        .await
        .map_err(Error::Command)?;
    let ready = sdio::f0(&mut command, IO_READY, None)
        .await
        .map_err(Error::Command)?;
    if enabled & ready & F1 == 0 {
        return Err(Error::InactiveFunction { enabled, ready });
    }
    verify_block_size(&mut command, None).await
}

/// Enumerate the card before making any writes. Only standard Function 0
/// registers are changed; this does not start Wi-Fi or load radio firmware.
/// Supply initial clocks first and a bounded transport for every command.
/// Cancellation after enabling F1 may leave the card partially configured.
pub async fn init<E>(
    mut command: impl AsyncFnMut(Command, u32) -> Result<u32, E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<Info, Error<E>> {
    let card = sdio::probe_async(&mut command, &mut delay_ms)
        .await
        .map_err(Error::Probe)?;
    if card.id != Some(D40LN) || card.functions != 1 {
        return Err(Error::UnsupportedCard(card));
    }

    let mut f0 = async |addr, write| {
        sdio::f0(&mut command, addr, write)
            .await
            .map_err(Error::Command)
    };
    let enabled = f0(IO_ENABLE, None).await?;
    if enabled & F1 == 0 {
        f0(IO_ENABLE, Some(enabled | F1)).await?;
    }
    for attempt in 1..=100 {
        if f0(IO_READY, None).await? & F1 != 0 {
            break;
        }
        if attempt == 100 {
            return Err(Error::FunctionNotReady);
        }
        delay_ms(2).await;
    }

    let [lo, hi] = BLOCK_SIZE.to_le_bytes();
    f0(F1_BLOCK_SIZE, Some(lo)).await?;
    f0(F1_BLOCK_SIZE + 1, Some(hi)).await?;
    verify_block_size(&mut command, Some(card)).await
}

async fn verify_block_size<E>(
    command: &mut impl AsyncFnMut(Command, u32) -> Result<u32, E>,
    enumeration: Option<Card>,
) -> Result<Info, Error<E>> {
    let block_size = u16::from_le_bytes([
        sdio::f0(command, F1_BLOCK_SIZE, None)
            .await
            .map_err(Error::Command)?,
        sdio::f0(command, F1_BLOCK_SIZE + 1, None)
            .await
            .map_err(Error::Command)?,
    ]);
    if block_size != BLOCK_SIZE {
        return Err(Error::BlockSizeMismatch(block_size));
    }
    Ok(Info {
        enumeration,
        block_size,
    })
}
