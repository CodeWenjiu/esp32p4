#![forbid(unsafe_code)]

use core::{
    future::poll_fn,
    ops::Range,
    pin::pin,
    task::{Context, Poll, Waker},
};
use wireless::aic8800::fifo::{Error, Fifo};

mod common;
use common::ready;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Crc,
    Timeout,
    Io,
}

fn transfers_ok(count: usize, limit: usize, expected: &[Range<usize>]) {
    let mut fifo = Fifo::new();
    let mut issued = Vec::new();
    let result = ready(fifo.transfer(count, limit, async |range| {
        issued.push(range);
        Ok::<(), Fault>(())
    }));
    assert_eq!(result, Ok(()));
    assert_eq!(issued, expected);
    assert!(fifo.is_usable());
}

#[test]
fn splits_blocks_by_16_with_partial_tail() {
    transfers_ok(42, 16, &[0..16, 16..32, 32..42]);
    transfers_ok(52, 16, &[0..16, 16..32, 32..48, 48..52]);
}

#[test]
fn splits_112_blocks_and_accepts_boundaries() {
    transfers_ok(
        112,
        16,
        &[0..16, 16..32, 32..48, 48..64, 64..80, 80..96, 96..112],
    );
    for count in [1, 112, 511] {
        transfers_ok(count, count, core::slice::from_ref(&(0..count)));
    }
    transfers_ok(511, 500, &[0..500, 500..511]);
}

#[test]
fn reports_first_fault_and_poisons_link() {
    for fault in [Fault::Crc, Fault::Timeout, Fault::Io] {
        for position in 0..4 {
            let mut fifo = Fifo::new();
            let mut issued = Vec::new();
            let result = ready(fifo.transfer(52, 16, async |range| {
                issued.push(range);
                if issued.len() - 1 == position {
                    Err(fault)
                } else {
                    Ok(())
                }
            }));
            assert_eq!(result, Err(Error::Command(fault)));
            assert_eq!(issued.len(), position + 1);
            assert!(!fifo.is_usable());

            let mut retried = false;
            let result = ready(fifo.transfer(1, 1, async |_| {
                retried = true;
                Ok::<(), Fault>(())
            }));
            assert_eq!(result, Err(Error::LinkLost));
            assert!(!retried);
            assert!(!fifo.is_usable());
        }
    }
}

#[test]
fn cancelling_any_segment_poisons_link_permanently() {
    let expected = [0..16, 16..32, 32..42];
    for segment in 1..=expected.len() {
        let mut fifo = Fifo::new();
        let mut issued = Vec::new();
        {
            let mut future = pin!(fifo.transfer(42, 16, async |range| {
                issued.push(range);
                if issued.len() == segment {
                    poll_fn(|_| Poll::<()>::Pending).await;
                }
                Ok::<(), Fault>(())
            }));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(issued, expected[..segment]);
        assert!(!fifo.is_usable());

        let mut retried = false;
        let result = ready(fifo.transfer(1, 1, async |_| {
            retried = true;
            Ok::<(), Fault>(())
        }));
        assert_eq!(result, Err(Error::LinkLost));
        assert!(!retried);
        assert!(!fifo.is_usable());
    }
}

#[test]
fn rejects_invalid_counts_without_issuing() {
    for (count, limit, bad) in [
        (0, 1, 0),
        (512, 1, 512),
        (1, 0, 0),
        (1, 512, 512),
        (42, 512, 512),
    ] {
        let mut fifo = Fifo::new();
        let mut called = false;
        let result = ready(fifo.transfer(count, limit, async |_| {
            called = true;
            Ok::<(), Fault>(())
        }));
        assert_eq!(result, Err(Error::InvalidCount(bad)));
        assert!(!called);
        assert!(fifo.is_usable());
    }
}
