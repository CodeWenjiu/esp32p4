extern crate std;

use super::Psram;
use core::mem::MaybeUninit;
use std::boxed::Box;

#[repr(align(128))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

struct Sample {
    id: u32,
    values: [u16; 6],
}

#[repr(align(128))]
struct AlignedSample {
    id: u32,
    payload: [u8; 60],
}

#[repr(align(256))]
struct OverAligned {
    _byte: u8,
}

/// Simulates HAL-owned memory withheld above the usable region starting at `offset`.
fn make_psram<const N: usize>(offset: usize, withheld: usize) -> Psram {
    let region = Box::leak(Box::new(Region([MaybeUninit::new(0xa5); N])));
    let free: &'static mut [MaybeUninit<u8>] = &mut region.0[offset..];
    Psram {
        capacity: free.len() + withheld,
        free,
    }
}

fn padding(free: &[MaybeUninit<u8>]) -> usize {
    free.as_ptr().align_offset(128)
}

fn assert_zeroed(block: &[u8], requested: usize) {
    assert_eq!(block.as_ptr() as usize % 128, 0);
    assert_eq!(block.len(), requested);
    assert!(block.iter().all(|&byte| byte == 0));
}

#[test]
fn clients_get_disjoint_zeroed_aligned_buffers() {
    let withheld = 256;
    let mut psram = make_psram::<1024>(0, withheld);
    assert_eq!(psram.capacity_bytes(), 1024 + withheld);
    assert_eq!(psram.reserved_bytes(), withheld);

    let mut expected_reserved = withheld;
    let mut blocks = [(&[][..], 0); 3];
    for (i, (requested, rounded)) in [(1, 128), (128, 128), (129, 256)].into_iter().enumerate() {
        let pad = padding(psram.free);
        let block = psram.reserve(requested).unwrap();
        expected_reserved += pad + rounded;
        assert_eq!(psram.reserved_bytes(), expected_reserved);
        assert_zeroed(block, requested);
        blocks[i] = (block, requested);
    }

    for i in 0..blocks.len() {
        for j in (i + 1)..blocks.len() {
            let (a, b) = (blocks[i].0, blocks[j].0);
            assert!(
                a.as_ptr() as usize + a.len() <= b.as_ptr() as usize
                    || b.as_ptr() as usize + b.len() <= a.as_ptr() as usize
            );
        }
    }
    assert_eq!(psram.capacity_bytes() - psram.free.len(), expected_reserved);
}

#[test]
fn counts_withheld_unaligned_start_and_padding() {
    let withheld = 300;
    // One byte into a 128-byte aligned region forces 127 bytes of leading padding.
    let mut psram = make_psram::<512>(1, withheld);
    assert_eq!(psram.free.as_ptr() as usize % 128, 1);
    assert_eq!(psram.reserved_bytes(), withheld);
    assert_eq!(padding(psram.free), 127);

    let first = psram.reserve(10).unwrap();
    assert_zeroed(first, 10);
    // 127 padding + 128 (10 zeroed bytes rounded up to a cache line).
    assert_eq!(psram.reserved_bytes(), withheld + 127 + 128);
    assert_eq!(
        psram.capacity_bytes() - psram.free.len(),
        withheld + 127 + 128
    );

    let second = psram.reserve(128).unwrap();
    assert_zeroed(second, 128);
    assert_eq!(padding(psram.free), 0);
    assert_eq!(psram.reserved_bytes(), withheld + 127 + 128 + 128);
}

#[test]
fn failures_leave_suffix_for_smaller_retry() {
    let withheld = 128;
    let mut psram = make_psram::<512>(0, withheld);
    let capacity = psram.capacity_bytes();
    let initial_free = psram.free.len();
    assert_eq!(psram.reserved_bytes(), withheld);

    for bytes in [0, usize::MAX, initial_free + 1] {
        assert!(psram.reserve(bytes).is_none());
        assert_eq!(psram.free.len(), initial_free);
        assert_eq!(psram.reserved_bytes(), withheld);
    }

    let first = psram.reserve(100).unwrap();
    assert_zeroed(first, 100);
    assert_eq!(psram.reserved_bytes(), withheld + 128);

    // Too large now, but a smaller request still succeeds and counts correctly.
    assert!(psram.reserve(400).is_none());
    assert_eq!(psram.reserved_bytes(), withheld + 128);
    let retry = psram.reserve(200).unwrap();
    assert_zeroed(retry, 200);
    assert_eq!(psram.reserved_bytes(), withheld + 128 + 256);

    // A request using the remaining suffix exactly succeeds, then nothing is left.
    let remaining = psram.free.len();
    assert_eq!(remaining, 128);
    let exact = psram.reserve(remaining).unwrap();
    assert_zeroed(exact, 128);
    assert_eq!(psram.free.len(), 0);
    assert_eq!(psram.reserved_bytes(), capacity);
    assert!(psram.reserve(1).is_none());
    assert_eq!(psram.free.len(), 0);
    assert_eq!(psram.reserved_bytes(), capacity);
}

#[test]
fn slots_are_aligned_and_round_trip_written_values() {
    let withheld = 256;
    // One byte into a 128-byte aligned region forces 127 bytes of leading padding.
    let mut psram = make_psram::<1024>(1, withheld);
    assert_eq!(psram.free.as_ptr() as usize % 128, 1);
    assert_eq!(psram.reserved_bytes(), withheld);

    let slot = psram.reserve_slot::<AlignedSample>().unwrap();
    assert_eq!(slot.as_ptr() as usize % 128, 0);
    assert_eq!(psram.reserved_bytes(), withheld + 127 + 128);

    let read = slot.write(AlignedSample {
        id: 0xdead_beef,
        payload: [0x5a; 60],
    });
    assert_eq!(read.id, 0xdead_beef);
    assert_eq!(read.payload, [0x5a; 60]);

    let next = psram.reserve_slot::<Sample>().unwrap();
    assert_eq!(next.as_ptr() as usize % 128, 0);
    assert_eq!(psram.reserved_bytes(), withheld + 127 + 128 + 128);
    let read_next = next.write(Sample {
        id: 0x1234_5678,
        values: [1, 2, 3, 4, 5, 6],
    });
    assert_eq!(read_next.id, 0x1234_5678);
    assert_eq!(read_next.values, [1, 2, 3, 4, 5, 6]);
}

#[test]
fn slots_and_slices_are_disjoint() {
    let withheld = 128;
    let mut psram = make_psram::<1024>(0, withheld);
    assert_eq!(psram.reserved_bytes(), withheld);

    let first = psram.reserve_slot::<AlignedSample>().unwrap();
    first.write(AlignedSample {
        id: 1,
        payload: [0xa5; 60],
    });
    let slice = psram.reserve(10).unwrap();
    let second = psram.reserve_slot::<Sample>().unwrap();
    second.write(Sample {
        id: 2,
        values: [7; 6],
    });

    let ranges = [
        (
            first.as_ptr() as usize,
            core::mem::size_of::<AlignedSample>(),
        ),
        (slice.as_ptr() as usize, slice.len()),
        (second.as_ptr() as usize, core::mem::size_of::<Sample>()),
    ];
    for &(addr, _) in &ranges {
        assert_eq!(addr % 128, 0);
    }
    for i in 0..ranges.len() {
        for j in (i + 1)..ranges.len() {
            let (a_addr, a_len) = ranges[i];
            let (b_addr, b_len) = ranges[j];
            assert!(
                a_addr + a_len <= b_addr || b_addr + b_len <= a_addr,
                "ranges {a_addr:#x}+{a_len} and {b_addr:#x}+{b_len} overlap"
            );
        }
    }
    assert_zeroed(slice, 10);
    assert_eq!(psram.reserved_bytes(), withheld + 3 * 128);
}

#[test]
fn invalid_slots_are_rejected_without_consuming_space() {
    let withheld = 128;
    let mut psram = make_psram::<512>(1, withheld);
    let initial_free = psram.free.len();
    let initial_reserved = psram.reserved_bytes();

    // Over-aligned, zero-sized and oversized requests must all fail untouched.
    assert!(psram.reserve_slot::<OverAligned>().is_none());
    assert!(psram.reserve_slot::<()>().is_none());
    assert!(psram.reserve_slot::<[u8; 1024]>().is_none());
    assert_eq!(psram.free.len(), initial_free);
    assert_eq!(psram.reserved_bytes(), initial_reserved);

    // The leading padding and the suffix remain usable for a valid request.
    assert_eq!(padding(psram.free), 127);
    let slot = psram.reserve_slot::<Sample>().unwrap();
    assert_eq!(slot.as_ptr() as usize % 128, 0);
    assert_eq!(psram.reserved_bytes(), withheld + 127 + 128);
}
