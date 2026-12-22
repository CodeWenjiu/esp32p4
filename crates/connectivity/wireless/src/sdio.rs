//! Native SDIO enumeration, common CIS access and bus negotiation.

mod enumeration;
pub mod link;
pub use enumeration::{Card, Command, CommandBus, CommandError, ProbeError, blocking_probe, probe};
pub(crate) use enumeration::{f0, send};

// The blocking adapters only supply synchronous callbacks. Run the same protocol
// once; never spin on a pending hardware future or require an executor.
fn immediate<T>(operation: impl Future<Output = T>) -> T {
    use core::{
        pin::pin,
        task::{Context, Poll, Waker},
    };
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => unreachable!("synchronous SDIO callbacks cannot suspend"),
    }
}

pub(crate) const CCCR_CIS_PTR: u32 = 0x09;
const CIS_START: u32 = 0x1000;
const CIS_END: u32 = 0x18000; // Exclusive end of the Function 0 CIS region.
const CISTPL_NULL: u8 = 0x00;
const CISTPL_MANFID: u8 = 0x20;
const CISTPL_FUNCE: u8 = 0x22;
const CISTPL_END: u8 = 0xff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardId {
    pub manufacturer: u16,
    pub product: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CisError<E> {
    Bus(E),
    InvalidPointer(u32),
    Truncated,
    InvalidIdLength(u8),
    InvalidFunceLength(u8),
    ScanLimit,
}

/// Blocking diagnostic adapter for [`read_card_id`].
pub fn blocking_read_card_id<E>(
    mut read_f0: impl FnMut(u32) -> Result<u8, E>,
) -> Result<Option<CardId>, CisError<E>> {
    immediate(read_card_id(async |addr| read_f0(addr)))
}

/// Read the first MANFID tuple after the host has enumerated and selected the card.
/// `read_f0` performs one Function 0 byte read (CMD52), including R5 checks
/// and a bus timeout. A terminated chain without MANFID returns `Ok(None)`.
pub async fn read_card_id<E>(
    read_f0: impl AsyncFnMut(u32) -> Result<u8, E>,
) -> Result<Option<CardId>, CisError<E>> {
    Ok(read_tuple(CISTPL_MANFID, read_f0)
        .await?
        .map(|(_, data)| CardId {
            manufacturer: u16::from_le_bytes([data[0], data[1]]),
            product: u16::from_le_bytes([data[2], data[3]]),
        }))
}

// MANFID and common FUNCE both have a four-byte prefix. Keep its address
// so a data-line read can be compared with these CMD52 bytes.
async fn read_tuple<E>(
    wanted: u8,
    mut read_f0: impl AsyncFnMut(u32) -> Result<u8, E>,
) -> Result<Option<(u32, [u8; 4])>, CisError<E>> {
    let mut read = async |addr| read_f0(addr).await.map_err(CisError::Bus);
    let mut pos = u32::from_le_bytes([
        read(CCCR_CIS_PTR).await?,
        read(CCCR_CIS_PTR + 1).await?,
        read(CCCR_CIS_PTR + 2).await?,
        0,
    ]);
    if !(CIS_START..CIS_END).contains(&pos) {
        return Err(CisError::InvalidPointer(pos));
    }

    // A non-responding device may return a stream of NULL tuples.
    for _ in 0..256 {
        if pos >= CIS_END {
            return Err(CisError::Truncated);
        }
        let code = read(pos).await?;
        pos += 1;
        match code {
            CISTPL_NULL => continue,
            CISTPL_END => return Ok(None),
            _ => {}
        }
        if pos >= CIS_END {
            return Err(CisError::Truncated);
        }
        let len = read(pos).await?;
        pos += 1;
        if len == 0xff {
            return Ok(None);
        }
        let next = pos + u32::from(len);
        if next > CIS_END {
            return Err(CisError::Truncated);
        }
        if code == wanted {
            if len < 4 {
                return Err(match code {
                    CISTPL_MANFID => CisError::InvalidIdLength(len),
                    _ => CisError::InvalidFunceLength(len),
                });
            }
            let mut data = [0; 4];
            for (offset, byte) in data.iter_mut().enumerate() {
                *byte = read(pos + offset as u32).await?;
            }
            return Ok(Some((pos, data)));
        }
        pos = next;
    }
    Err(CisError::ScanLimit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(ptr: u32, cis: &[u8]) -> Result<Option<CardId>, CisError<u32>> {
        blocking_read_card_id(|addr| match addr {
            9..=11 => Ok(ptr.to_le_bytes()[(addr - 9) as usize]),
            _ => cis.get((addr - ptr) as usize).copied().ok_or(addr),
        })
    }

    #[test]
    fn skips_null_and_unknown_tuples_and_reads_little_endian_ids() {
        let cis = [0, 0x80, 2, 0xff, 0xff, 0x20, 4, 0x34, 0x12, 0xcd, 0xab];
        assert_eq!(
            scan(0x12345, &cis),
            Ok(Some(CardId {
                manufacturer: 0x1234,
                product: 0xabcd,
            }))
        );
    }

    #[test]
    fn distinguishes_missing_id_from_failed_reads() {
        assert_eq!(scan(0x1000, &[0xff]), Ok(None));
        assert_eq!(scan(0x1000, &[0x80, 0xff]), Ok(None));
        assert_eq!(scan(0x1000, &[0x20, 4]), Err(CisError::Bus(0x1002)));
    }

    #[test]
    fn rejects_invalid_addresses_and_lengths_before_reading_data() {
        for ptr in [0, 0xfff, 0x18000, 0xffffff] {
            assert_eq!(scan(ptr, &[]), Err(CisError::InvalidPointer(ptr)));
        }
        assert_eq!(scan(0x17fff, &[0x20]), Err(CisError::Truncated));
        assert_eq!(scan(0x17ffb, &[0x20, 4]), Err(CisError::Truncated));
        assert_eq!(scan(0x1000, &[0x20, 3]), Err(CisError::InvalidIdLength(3)));
    }

    #[test]
    fn bounds_reads_on_a_zero_filled_bus() {
        assert_eq!(scan(0x1000, &[0; 256]), Err(CisError::ScanLimit));
    }
}
