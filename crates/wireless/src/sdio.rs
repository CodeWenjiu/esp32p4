//! Native SDIO enumeration and read-only common Card Information Structure (CIS) access.

mod enumeration;
pub use enumeration::{Card, Command, CommandError, ProbeError, probe};

const CCCR_CIS_PTR: u32 = 0x09;
const CIS_START: u32 = 0x1000;
const CIS_END: u32 = 0x18000; // Exclusive end of the Function 0 CIS region.
const CISTPL_NULL: u8 = 0x00;
const CISTPL_MANFID: u8 = 0x20;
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
    ScanLimit,
}

/// Read the first MANFID tuple after the host has enumerated and selected the card.
/// `read_f0` performs one Function 0 byte read (CMD52), including R5 checks
/// and a bus timeout. A terminated chain without MANFID returns `Ok(None)`.
pub fn read_card_id<E>(
    mut read_f0: impl FnMut(u32) -> Result<u8, E>,
) -> Result<Option<CardId>, CisError<E>> {
    let mut read = |addr| read_f0(addr).map_err(CisError::Bus);
    let mut pos = u32::from_le_bytes([
        read(CCCR_CIS_PTR)?,
        read(CCCR_CIS_PTR + 1)?,
        read(CCCR_CIS_PTR + 2)?,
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
        let code = read(pos)?;
        pos += 1;
        match code {
            CISTPL_NULL => continue,
            CISTPL_END => return Ok(None),
            _ => {}
        }
        if pos >= CIS_END {
            return Err(CisError::Truncated);
        }
        let len = read(pos)?;
        pos += 1;
        if len == 0xff {
            return Ok(None);
        }
        let next = pos + u32::from(len);
        if next > CIS_END {
            return Err(CisError::Truncated);
        }
        if code == CISTPL_MANFID {
            if len < 4 {
                return Err(CisError::InvalidIdLength(len));
            }
            return Ok(Some(CardId {
                manufacturer: u16::from_le_bytes([read(pos)?, read(pos + 1)?]),
                product: u16::from_le_bytes([read(pos + 2)?, read(pos + 3)?]),
            }));
        }
        pos = next;
    }
    Err(CisError::ScanLimit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(ptr: u32, cis: &[u8]) -> Result<Option<CardId>, CisError<u32>> {
        read_card_id(|addr| match addr {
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
