//! AIC8800D40LN SDIO Function 1 setup, V3 status and FIFO addresses.
//! Public reference: SiFli-SDK `aic8800d40-n` (`aicwf_sdiov3_func_init`,
//! `sdio_def.h`). D40LN follows the D80N path, not the older D80 path.

pub mod boot;
pub mod control;
mod data;
pub mod fifo;
pub mod fullmac;
pub mod hci;
pub mod mux;
pub mod sta;
mod wpa2;
pub use wpa2::Failure as AuthenticationError;

use crate::sdio::{self, Card, CardId, Command, CommandBus, CommandError, ProbeError};

pub const D40LN: CardId = CardId {
    manufacturer: 0xc8a1,
    product: 0x9085,
};
const IO_ENABLE: u32 = 0x02;
const IO_READY: u32 = 0x03;
const IO_ABORT: u32 = 0x06;
const F1: u8 = 1 << 1;
const F1_BLOCK_SIZE: u32 = 0x110;
pub const BLOCK_SIZE: u16 = 512;
/// Last direct block count before V3 switches to secondary queue encodings.
pub const MAX_RX_BLOCKS: u8 = 0x70;
// V3 Function 1, not the standard CCCR at the same Function 0 offsets.
const INTR_PENDING: u32 = 0x01;
const FLOW_CTRL_Q1: u32 = 0x03;
const MISC_INT_STATUS: u32 = 0x04;
pub const RX_FIFO: u32 = 0x0f;
pub const TX_FIFO: u32 = 0x10;

/// Three separate CMD52 reads, not an atomic snapshot or a firmware-ready signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub pending: u8,
    pub q1: u8,
    pub misc: u8,
}

impl Status {
    /// Data path only. D80N uses all eight Q1 bits and reserves two buffers;
    /// control messages do not use this credit check. This is not a block count.
    pub fn data_credits(self) -> u8 {
        data_credits(self.q1)
    }

    /// D80N aicwf_sdio_hal_irqhandler tests the full status byte before
    /// selecting the secondary queue. Byte-mode lengths need a separate read.
    pub fn rx_blocks(self) -> Option<usize> {
        match self.misc {
            count @ 0..=MAX_RX_BLOCKS => Some(usize::from(count)),
            0x77 | 0x78 | 0x7f => None,
            other => Some(usize::from(other & 7)),
        }
    }

    // Nonzero Q1 may belong to a running FullMAC, even with an empty RX queue.
    fn is_rom_awake(self) -> bool {
        self.q1 == 0 && self.pending & 0x10 != 0
    }

    pub fn is_idle_for_identity(self) -> bool {
        self.is_rom_awake() && !self.is_soft_irq_pending() && self.misc == 0
    }

    /// A single ROM reply can assert pending bit 0 (observed 0x11 with MISC=1).
    /// Only MISC's other-interrupt flag would call for a separate acknowledgement;
    /// reject such a transfer rather than acknowledging it during preflight.
    pub fn is_identity_reply(self) -> bool {
        self.is_rom_awake() && matches!(self.misc, 1 | 0x71 | 0x79)
    }

    pub fn is_soft_irq_pending(self) -> bool {
        self.pending & 1 != 0
    }

    pub fn has_other_irq(self) -> bool {
        self.misc & 0x80 != 0
    }
}

async fn read_f1<E>(
    bus: &mut impl CommandBus<Error = E>,
    addr: u32,
) -> Result<u8, CommandError<E>> {
    let arg = (1 << 28) | (addr << 9); // CMD52, read, function 1, RAW clear
    sdio::send(bus, Command::Cmd52, arg)
        .await
        .map(|r5| r5 as u8)
}

fn data_credits(q1: u8) -> u8 {
    q1.saturating_sub(2)
}

/// TX needs a fresh Q1 sample, not a snapshot of the receive queue.
pub async fn read_data_credits<E>(
    bus: &mut impl CommandBus<Error = E>,
) -> Result<u8, CommandError<E>> {
    read_f1(bus, FLOW_CTRL_Q1).await.map(data_credits)
}

/// Poll MISC once. Preserve the original count and collect diagnostic context
/// only for nonempty queues or interrupts, including IRQs with zero RX blocks.
pub async fn poll_rx_status<E>(
    bus: &mut impl CommandBus<Error = E>,
) -> Result<Option<Status>, CommandError<E>> {
    let misc = read_f1(bus, MISC_INT_STATUS).await?;
    if misc == 0 {
        return Ok(None);
    }
    Ok(Some(Status {
        pending: read_f1(bus, INTR_PENDING).await?,
        q1: read_f1(bus, FLOW_CTRL_Q1).await?,
        misc,
    }))
}

/// Sample F1 without acknowledging interrupts or consuming FIFO data.
pub async fn read_status<E>(
    bus: &mut impl CommandBus<Error = E>,
) -> Result<Status, CommandError<E>> {
    Ok(Status {
        pending: read_f1(bus, INTR_PENDING).await?,
        q1: read_f1(bus, FLOW_CTRL_Q1).await?,
        misc: read_f1(bus, MISC_INT_STATUS).await?,
    })
}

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
    FunctionStillEnabled(u8),
    TransferStillActive(u32),
    RomNotIdle(Status),
    BlockSizeMismatch(u16),
}

/// Read-only recovery for a D40LN still selected after a host-only reset.
/// Used after an initial CMD5(0) timeout or as the preflight for an explicit
/// reset of the dedicated wireless slot. Never assume the device is selected.
pub async fn resume_selected<E>(bus: &mut impl CommandBus<Error = E>) -> Result<Info, Error<E>> {
    let mut read_id =
        async || sdio::read_card_id(async |addr| sdio::f0(bus, addr, None).await).await;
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
    let enabled = sdio::f0(bus, IO_ENABLE, None)
        .await
        .map_err(Error::Command)?;
    let ready = sdio::f0(bus, IO_READY, None)
        .await
        .map_err(Error::Command)?;
    if enabled & ready & F1 == 0 {
        return Err(Error::InactiveFunction { enabled, ready });
    }
    verify_block_size(bus, None).await
}

/// Read-only admission for a ROM recheck after a host reset. Unlike normal
/// recovery, do not abort an interrupted CMD53 or consume a queued response.
pub async fn inspect_selected_rom<E>(
    bus: &mut impl CommandBus<Error = E>,
) -> Result<Info, Error<E>> {
    let info = resume_selected(bus).await?;
    let r5 = sdio::send(bus, Command::Cmd52, IO_READY << 9)
        .await
        .map_err(Error::Command)?;
    if r5 & (3 << 12) != 1 << 12 {
        return Err(Error::TransferStillActive(r5));
    }
    if r5 & u32::from(F1) == 0 {
        return Err(Error::FunctionNotReady);
    }
    let status = read_status(bus).await.map_err(Error::Command)?;
    if !status.is_idle_for_identity() {
        return Err(Error::RomNotIdle(status));
    }
    Ok(info)
}

/// Only after `resume_selected` has verified the D40LN on the dedicated slot.
/// An interrupted F1 CMD53 can leave DAT active even after a host reset.
/// Never continue a partial FIFO read or set the CCCR card-reset bit.
pub async fn finish_interrupted_transfer<E>(
    bus: &mut impl CommandBus<Error = E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<(), Error<E>> {
    const STATE: u32 = 3 << 12;
    const TRN: u32 = 2 << 12;
    let r5 = sdio::send(bus, Command::Cmd52, IO_READY << 9)
        .await
        .map_err(Error::Command)?;
    if r5 & STATE != TRN {
        return Ok(());
    }
    sdio::f0(bus, IO_ABORT, Some(1))
        .await
        .map_err(Error::Command)?;
    delay_ms(1).await;
    let after = sdio::send(bus, Command::Cmd52, IO_READY << 9)
        .await
        .map_err(Error::Command)?;
    if after & STATE == TRN {
        return Err(Error::TransferStillActive(after));
    }
    if after & u32::from(F1) == 0 {
        return Err(Error::FunctionNotReady);
    }
    Ok(())
}

/// Explicitly reset the SDIO I/O portion of a previously selected D40LN.
/// This is not a power cycle or a guarantee that the radio CPU restarted.
/// The host must already be at the initial one-bit clock. Do not fall back to
/// `resume_selected` after RES: only a fresh RCA and CIS can authorize F1.
pub async fn reset_sdio<E>(
    bus: &mut impl CommandBus<Error = E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<Info, Error<E>> {
    resume_selected(bus).await?;
    finish_interrupted_transfer(bus, &mut delay_ms).await?;
    // SDIO Simplified Specification 2.0 §4.4: set RES, leave ASx clear.
    sdio::f0(bus, IO_ABORT, Some(1 << 3))
        .await
        .map_err(Error::Command)?;
    // Host settling interval, not a vendor-specific power-on timing.
    delay_ms(10).await;
    init(bus, delay_ms).await
}

/// Restart just F1 on an identified, selected D40LN. Unlike whole-card RES,
/// this keeps the selection valid and never relies on an old RCA after RES.
pub async fn reset_function<E>(
    bus: &mut impl CommandBus<Error = E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<Info, Error<E>> {
    resume_selected(bus).await?;
    finish_interrupted_transfer(bus, &mut delay_ms).await?;
    let enabled = sdio::f0(bus, IO_ENABLE, None)
        .await
        .map_err(Error::Command)?;
    sdio::f0(bus, IO_ENABLE, Some(enabled & !F1))
        .await
        .map_err(Error::Command)?;
    delay_ms(2).await;
    let disabled = sdio::f0(bus, IO_ENABLE, None)
        .await
        .map_err(Error::Command)?;
    if disabled & F1 != 0 {
        return Err(Error::FunctionStillEnabled(disabled));
    }
    enable_function(bus, delay_ms, None).await
}

/// Enumerate the card before making any writes. Only standard Function 0
/// registers are changed; this does not start Wi-Fi or load radio firmware.
/// Supply initial clocks first and a bounded transport for every command.
/// Cancellation after enabling F1 may leave the card partially configured.
pub async fn init<E>(
    bus: &mut impl CommandBus<Error = E>,
    mut delay_ms: impl AsyncFnMut(u32),
) -> Result<Info, Error<E>> {
    let card = sdio::probe(bus, &mut delay_ms)
        .await
        .map_err(Error::Probe)?;
    if card.id != Some(D40LN) || card.functions != 1 {
        return Err(Error::UnsupportedCard(card));
    }

    enable_function(bus, delay_ms, Some(card)).await
}

async fn enable_function<E>(
    bus: &mut impl CommandBus<Error = E>,
    mut delay_ms: impl AsyncFnMut(u32),
    enumeration: Option<Card>,
) -> Result<Info, Error<E>> {
    let mut f0 = async |addr, write| sdio::f0(bus, addr, write).await.map_err(Error::Command);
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
    verify_block_size(bus, enumeration).await
}

async fn verify_block_size<E>(
    bus: &mut impl CommandBus<Error = E>,
    enumeration: Option<Card>,
) -> Result<Info, Error<E>> {
    let block_size = u16::from_le_bytes([
        sdio::f0(bus, F1_BLOCK_SIZE, None)
            .await
            .map_err(Error::Command)?,
        sdio::f0(bus, F1_BLOCK_SIZE + 1, None)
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
