use super::*;
use core::{
    future::poll_fn,
    pin::pin,
    task::{Context, Poll, Waker},
};
use embedded_hal_async::i2c::{ErrorKind, ErrorType, Operation};

// An empty reply injects a bus error. Every transaction suspends once.
struct Bus<'a>(&'a [(u16, &'a [u8])]);

impl ErrorType for Bus<'_> {
    type Error = ErrorKind;
}

impl I2c for Bus<'_> {
    async fn transaction(
        &mut self,
        address: u8,
        ops: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        assert_eq!(address, 0x55);
        let [Operation::Write(reg), Operation::Read(out)] = ops else {
            panic!("expected a combined write/read")
        };
        let &(expected, bytes) = self.0.split_off_first().expect("unexpected transaction");
        assert_eq!(*reg, expected.to_be_bytes());
        let mut pending = true;
        poll_fn(|cx| {
            if core::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if bytes.is_empty() {
            return Err(ErrorKind::Other);
        }
        out.copy_from_slice(bytes);
        Ok(())
    }
}

type Script<'a> = &'a [(u16, &'a [u8])];
type Outcome = Result<Report, Error<ErrorKind>>;

fn poll_read(touch: &mut St7123<Bus<'_>>, cx: &mut Context<'_>, transactions: usize) -> Outcome {
    let mut read = pin!(Controller::read(touch));
    for _ in 0..transactions {
        assert_eq!(read.as_mut().poll(cx), Poll::Pending);
    }
    match read.as_mut().poll(cx) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("read did not finish"),
    }
}

fn check(steps: Script, expected: Outcome) {
    let mut touch = St7123::new(Bus(steps));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(poll_read(&mut touch, &mut cx, steps.len()), expected);
}

#[test]
fn reports_sparse_single_finger_in_last_slot() {
    let mut coordinates = [0; 70];
    coordinates[63..67].copy_from_slice(&[0xc1, 0xdf, 0x03, 0x55]);
    check(
        &[(0x10, &[8]), (0x09, &[10]), (0x14, &coordinates)],
        Ok(Report::Single {
            id: 9,
            x: 479,
            y: 853,
        }),
    );
}

#[test]
fn distinguishes_unchanged_from_released() {
    check(&[(0x10, &[0])], Ok(Report::Unchanged));
    check(
        &[(0x10, &[8]), (0x09, &[1]), (0x14, &[0; 7])],
        Ok(Report::Released),
    );
}

#[test]
fn reports_multiple_active_slots() {
    let mut coordinates = [0; 14];
    coordinates[0] = 0x80;
    coordinates[7] = 0x80;
    check(
        &[(0x10, &[8]), (0x09, &[2]), (0x14, &coordinates)],
        Ok(Report::Multiple),
    );
}

#[test]
fn rejects_invalid_slot_counts() {
    for slots in [0, 11, 255] {
        check(
            &[(0x10, &[8]), (0x09, &[slots])],
            Err(Error::InvalidSlotCount(slots)),
        );
    }
}

#[test]
fn propagates_bus_errors() {
    let failure = || Err(Error::Bus(ErrorKind::Other));
    check(&[(0x10, &[])], failure());
    check(&[(0x10, &[8]), (0x09, &[])], failure());
    check(&[(0x10, &[8]), (0x09, &[1]), (0x14, &[])], failure());
}

#[test]
fn reports_reset_request_without_reading_coordinates() {
    check(&[(0x10, &[0x88])], Err(Error::ResetRequested));
}

#[test]
fn caches_slot_count_and_keeps_it_when_unchanged() {
    let mut coordinates = [0; 14];
    coordinates[7] = 0x80;
    let steps: Script = &[
        (0x10, &[0]),
        (0x10, &[8]),
        (0x09, &[2]),
        (0x14, &coordinates),
        (0x10, &[0]),
        (0x10, &[8]),
        (0x14, &coordinates),
    ];
    let mut touch = St7123::new(Bus(steps));
    let mut cx = Context::from_waker(Waker::noop());
    let single = Ok(Report::Single { id: 1, x: 0, y: 0 });
    assert_eq!(poll_read(&mut touch, &mut cx, 1), Ok(Report::Unchanged));
    assert_eq!(poll_read(&mut touch, &mut cx, 3), single);
    assert_eq!(poll_read(&mut touch, &mut cx, 1), Ok(Report::Unchanged));
    assert_eq!(poll_read(&mut touch, &mut cx, 2), single);
}

#[test]
fn failed_or_cancelled_reports_relearn_slot_count() {
    let first = [0; 7];
    let mut next = [0; 14];
    next[7] = 0x80;
    let cached: Script = &[(0x10, &[8]), (0x09, &[1]), (0x14, &first)];
    let retry: Script = &[(0x10, &[8]), (0x09, &[2]), (0x14, &next)];
    let single = Ok(Report::Single { id: 1, x: 0, y: 0 });
    let released = Ok(Report::Released);
    let bus = || Err(Error::Bus(ErrorKind::Other));
    let cases: &[(bool, Script, Option<Outcome>)] = &[
        // Cold start failures never cache MAX_TOUCHES.
        (
            false,
            &[(0x10, &[8]), (0x09, &[11])],
            Some(Err(Error::InvalidSlotCount(11))),
        ),
        (
            false,
            &[(0x10, &[8]), (0x09, &[1]), (0x14, &[])],
            Some(bus()),
        ),
        // Bus errors, reset requests, and cancellation invalidate a cached value.
        (true, &[(0x10, &[])], Some(bus())),
        (true, &[(0x10, &[8]), (0x14, &[])], Some(bus())),
        (true, &[(0x10, &[0x88])], Some(Err(Error::ResetRequested))),
        (true, &[(0x10, &[8]), (0x14, &first)], None),
    ];
    for &(warm, failure, ref expected) in cases {
        let mut touch = St7123::new(Bus(cached));
        let mut cx = Context::from_waker(Waker::noop());
        if warm {
            assert_eq!(poll_read(&mut touch, &mut cx, cached.len()), released);
        }
        touch.bus.0 = failure;
        if let Some(expected) = expected {
            assert_eq!(poll_read(&mut touch, &mut cx, failure.len()), *expected);
        } else {
            let mut read = pin!(Controller::read(&mut touch));
            for _ in 0..failure.len() {
                assert_eq!(read.as_mut().poll(&mut cx), Poll::Pending);
            }
        }
        touch.bus.0 = retry;
        assert_eq!(poll_read(&mut touch, &mut cx, retry.len()), single);
    }
}
