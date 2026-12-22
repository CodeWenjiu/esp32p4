//! espflash 4.7 caps the default factory partition at 0xfa0000 bytes on
//! both 16 and 32 MiB flash. Never extend it based on physical capacity.
//! Only ESPP4-A currently writes settings in the first 64 KiB after factory.
pub const MIN_CAPACITY: usize = 16 * 1024 * 1024;
pub const TABLE: u32 = 0x8000;
pub const FACTORY: u32 = 0x10000;
pub const FACTORY_SIZE: usize = 0xfa0000;
pub const SETTINGS: u32 = 0xfb0000;
pub const SETTINGS_SIZE: usize = 0x10000;

const _: () = assert!(FACTORY as usize + FACTORY_SIZE == SETTINGS as usize);
const _: () = assert!(SETTINGS as usize + SETTINGS_SIZE <= MIN_CAPACITY);

/// Translate a nonempty region-relative access without allowing wraparound.
pub fn settings_address(offset: usize, len: usize) -> Option<u32> {
    if len == 0 || offset.checked_add(len)? > SETTINGS_SIZE {
        return None;
    }
    Some(SETTINGS + offset as u32)
}

/// Require the three expected entries and the end-of-table checksum marker.
/// The bootloader checks the checksum; p4 also compares the full table image.
pub fn matches_table(data: &[u8]) -> bool {
    let entries: [(u16, u32, u32); 3] = [
        (0x0201, 0x9000, 0x6000), // data/nvs
        (0x0101, 0xf000, 0x1000), // data/phy
        (0x0000, FACTORY, FACTORY_SIZE as u32),
    ];
    (128..=4096).contains(&data.len())
        && data[96..98] == [0xeb, 0xeb]
        && data[98..112] == [0xff; 14]
        && data[128..].iter().all(|&b| b == 0xff)
        && entries
            .iter()
            .zip(data.as_chunks::<32>().0)
            .all(|(&(kind, start, len), e)| {
                e[..2] == [0xaa, 0x50]
                    && e[2..4] == kind.to_le_bytes()
                    && e[4..8] == start.to_le_bytes()
                    && e[8..12] == len.to_le_bytes()
                    && e[28..32] == [0; 4]
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_exclude_application_and_unused_tail() {
        assert_eq!(settings_address(0, SETTINGS_SIZE), Some(0xfb0000));
        assert_eq!(settings_address(SETTINGS_SIZE - 4096, 4096), Some(0xfbf000));
        assert_eq!(settings_address(SETTINGS_SIZE - 4, 8), None);
        assert_eq!(settings_address(usize::MAX, 1), None);
        assert_eq!(settings_address(0, 0), None);
    }

    #[test]
    fn rejects_changed_factory_or_additional_partitions() {
        let mut table = [0xff; 4096];
        for (entry, header) in table.as_chunks_mut::<32>().0.iter_mut().zip([
            [0xaa, 0x50, 1, 2, 0, 0x90, 0, 0, 0, 0x60, 0, 0],
            [0xaa, 0x50, 1, 1, 0, 0xf0, 0, 0, 0, 0x10, 0, 0],
            [0xaa, 0x50, 0, 0, 0, 0, 1, 0, 0, 0, 0xfa, 0],
        ]) {
            entry[..12].copy_from_slice(&header);
            entry[28..].fill(0);
        }
        table[96..98].fill(0xeb);
        assert!(matches_table(&table));
        assert!(matches_table(&table[..3072]));
        assert!(!matches_table(&table[..96]));
        for index in [0, 34, 68, 74, 92, 96, 128, 3072] {
            table[index] ^= 1;
            assert!(!matches_table(&table));
            table[index] ^= 1;
        }
    }
}
