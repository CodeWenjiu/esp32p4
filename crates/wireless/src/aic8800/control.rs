//! D80N SDIO V3 control messages. TX has a dummy word before the LMAC
//! header; RX has an IPC pattern word after it. Neither is part of params.
//! See radxa-pkg/aic8800, SDIO aic8800_bsp/{aic_bsp_driver,aicsdio_txrxif}.

use super::BLOCK_SIZE;
use crate::sdio::{self, Command, CommandBus, CommandError};

const COMMAND: u8 = 0x11;
const DRIVER_TASK: u16 = 100;
const DBG_READ_REQ: u16 = 0x0400;
pub(super) const DBG_READ_CFM: u16 = 0x0401;
const BLOCK: usize = BLOCK_SIZE as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooLong,
    Truncated,
    UnexpectedHeader([u8; 4]),
    UnexpectedId(u16),
    InvalidLength(usize),
    WrongAddress(u32),
}

pub(super) fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 != 0 { 7 } else { 0 };
        }
    }
    crc
}

/// Encode one control request and zero the entire transferred region, including
/// block padding. The V3 length excludes the four-byte SDIO header.
pub fn encode(out: &mut [u8], id: u16, dest: u16, params: &[u8]) -> Result<usize, Error> {
    if params.len() > 1536 - 16 {
        return Err(Error::TooLong);
    }
    let end = 16 + params.len();
    // The BSP adds a zero tail to partial blocks and rounds strictly up,
    // even when the tail itself ends on a block boundary.
    let aligned = end.next_multiple_of(4);
    let wire_len = if aligned.is_multiple_of(BLOCK) {
        aligned
    } else {
        ((aligned + 4) / BLOCK + 1) * BLOCK
    };
    if wire_len > 1536 {
        return Err(Error::TooLong);
    }
    let dst = out.get_mut(..wire_len).ok_or(Error::Truncated)?;
    dst.fill(0);
    dst[..2].copy_from_slice(&((end - 4) as u16).to_le_bytes());
    dst[2] = COMMAND;
    dst[3] = crc8(&dst[..3]);
    dst[8..10].copy_from_slice(&id.to_le_bytes());
    dst[10..12].copy_from_slice(&dest.to_le_bytes());
    dst[12..14].copy_from_slice(&DRIVER_TASK.to_le_bytes());
    dst[14..16].copy_from_slice(&(params.len() as u16).to_le_bytes());
    dst[16..end].copy_from_slice(params);
    Ok(wire_len)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response<'a> {
    pub id: u16,
    pub params: &'a [u8],
}

/// Decode one response, returning remaining aligned frames or block padding.
/// The RX header's fourth byte is not a documented TX-style CRC.
pub fn decode(frame: &[u8]) -> Result<(Response<'_>, &[u8]), Error> {
    let &[lo, hi, kind, tag] = frame.first_chunk::<4>().ok_or(Error::Truncated)?;
    if kind & 0x7f != COMMAND {
        return Err(Error::UnexpectedHeader([lo, hi, kind, tag]));
    }
    let len = usize::from(u16::from_le_bytes([lo, hi]));
    if !(12..=0xfff).contains(&len) {
        return Err(Error::InvalidLength(len));
    }
    let msg = frame.get(4..4 + len).ok_or(Error::Truncated)?;
    let rest = frame
        .get(4 + len.next_multiple_of(4)..)
        .ok_or(Error::Truncated)?;
    let id = u16::from_le_bytes([msg[0], msg[1]]);
    let size = usize::from(u16::from_le_bytes([msg[6], msg[7]]));
    // The BT mailbox carries a u32 length *in addition* to its 1024-byte slot.
    let limit = match id {
        super::hci::RECV_IND => super::hci::PARAM_BYTES,
        _ => 1024,
    };
    if size > limit || size > msg.len() - 12 {
        return Err(Error::InvalidLength(size));
    }
    Ok((
        Response {
            id,
            params: &msg[12..12 + size],
        },
        rest,
    ))
}

/// Set the volatile SDIO V3 transport mode, only on an identified D40LN.
/// This matches aicwf_sdiov3_func_init; the host polls rather than enabling
/// the SDHOST interrupt for card events.
pub async fn prepare<E>(bus: &mut impl CommandBus<Error = E>) -> Result<(), CommandError<E>> {
    sdio::f0(bus, 0xf2, Some(0x7f)).await?;
    for (addr, value) in [(0x07, 1), (0x00, 7)] {
        let arg = (1 << 31) | (1 << 28) | (addr << 9) | value;
        sdio::send(bus, Command::Cmd52, arg).await?;
    }
    Ok(())
}

/// V3 INTR_TO_DEVICE, as in aicwf_sdio_wakeup. The caller must still wait
/// for the awake bit in INTR_PENDING before sending control traffic.
pub async fn wake<E>(bus: &mut impl CommandBus<Error = E>) -> Result<(), CommandError<E>> {
    let arg = (1 << 31) | (1 << 28) | (0x02 << 9) | 0x11;
    sdio::send(bus, Command::Cmd52, arg).await?;
    Ok(())
}

/// Acknowledge the device-to-host software interrupt, preserving other bits.
pub async fn acknowledge<E>(bus: &mut impl CommandBus<Error = E>) -> Result<(), CommandError<E>> {
    let arg = (1 << 28) | (super::INTR_PENDING << 9);
    let pending = sdio::send(bus, Command::Cmd52, arg).await? & 0xff;
    if pending & 1 != 0 {
        sdio::send(bus, Command::Cmd52, (1 << 31) | arg | (pending & !1)).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub chip_word: u32,
    pub sub_word: u32,
}

/// The two identity words read by system_config_8800d80n. No arbitrary
/// memory operations are needed to identify the firmware variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum IdentityWord {
    Chip = 0x4050_0000,
    Sub = 0x0000_0020,
}

impl IdentityWord {
    pub fn request(self, block: &mut [u8; BLOCK]) -> Result<(), Error> {
        encode(block, DBG_READ_REQ, 1, &(self as u32).to_le_bytes())?;
        Ok(())
    }

    pub fn confirm(self, block: &[u8; BLOCK]) -> Result<u32, Error> {
        let (response, _) = decode(block)?;
        if response.id != DBG_READ_CFM {
            return Err(Error::UnexpectedId(response.id));
        }
        let &[a, b, c, d, e, f, g, h] = response.params else {
            return Err(Error::InvalidLength(response.params.len()));
        };
        let addr = u32::from_le_bytes([a, b, c, d]);
        if addr != self as u32 {
            return Err(Error::WrongAddress(addr));
        }
        Ok(u32::from_le_bytes([e, f, g, h]))
    }
}
