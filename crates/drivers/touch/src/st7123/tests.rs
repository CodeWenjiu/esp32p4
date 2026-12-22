use super::*;
use crate::{Contacts, MAX_CONTACTS};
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
        if bytes.is_empty() || bytes.len() != out.len() {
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

fn set_contact(records: &mut [u8], slot: usize, x: u16, y: u16) {
    let [xh, xl] = x.to_be_bytes();
    let [yh, yl] = y.to_be_bytes();
    records[slot * RECORD_SIZE..slot * RECORD_SIZE + 4].copy_from_slice(&[0x80 | xh, xl, yh, yl]);
}

fn contacts(points: &[Point]) -> Contacts {
    Contacts::new(points).expect("valid test contacts")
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
fn reports_multiple_active_slots_as_contacts() {
    let mut coordinates = [0; 14];
    set_contact(&mut coordinates, 0, 12, 34);
    set_contact(&mut coordinates, 1, 479, 853);
    check(
        &[(0x10, &[8]), (0x09, &[2]), (0x14, &coordinates)],
        Ok(Report::Contacts(contacts(&[
            Point::new(0, 12, 34),
            Point::new(1, 479, 853),
        ]))),
    );
}

#[test]
fn reports_sparse_contacts_in_slot_order() {
    let mut coordinates = [0; 70];
    set_contact(&mut coordinates, 9, 0x3fff, 1);
    set_contact(&mut coordinates, 2, 40, 60);
    set_contact(&mut coordinates, 0, 7, 8);
    check(
        &[(0x10, &[8]), (0x09, &[10]), (0x14, &coordinates)],
        Ok(Report::Contacts(contacts(&[
            Point::new(0, 7, 8),
            Point::new(2, 40, 60),
            Point::new(9, 0x3fff, 1),
        ]))),
    );
}

#[test]
fn reports_all_supported_slots_as_contacts() {
    let mut coordinates = [0; MAX_SLOTS * RECORD_SIZE];
    let mut points = [Point::new(0, 0, 0); MAX_CONTACTS];
    for (slot, point) in points.iter_mut().enumerate() {
        *point = Point::new(slot as u8, slot as u16 * 2, slot as u16 * 3);
        set_contact(&mut coordinates, slot, point.x, point.y);
    }
    check(
        &[
            (0x10, &[8]),
            (0x09, &[MAX_SLOTS as u8]),
            (0x14, &coordinates),
        ],
        Ok(Report::Contacts(contacts(&points))),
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
fn rejects_truncated_replies_conservatively() {
    let bus_error = || Err(Error::Bus(ErrorKind::Other));
    check(&[(0x10, &[8]), (0x09, &[1]), (0x14, &[0; 6])], bus_error());
    let coordinates = [0x80; 13];
    check(
        &[(0x10, &[8]), (0x09, &[2]), (0x14, &coordinates)],
        bus_error(),
    );
}

#[test]
fn contacts_reject_duplicate_ids_and_excess_length_without_truncating() {
    let duplicate = [Point::new(1, 2, 3), Point::new(1, 4, 5)];
    assert_eq!(Contacts::new(&duplicate), None);

    let mut points = [Point::new(0, 0, 0); MAX_CONTACTS + 1];
    for (slot, point) in points.iter_mut().enumerate() {
        *point = Point::new(slot as u8, slot as u16, slot as u16);
    }
    assert_eq!(Contacts::new(&points), None);
    let accepted = Contacts::new(&points[..MAX_CONTACTS]).expect("capacity contacts");
    assert_eq!(accepted.as_slice(), &points[..MAX_CONTACTS]);
    assert_eq!(Contacts::new(&[]), None);
    assert_eq!(Contacts::new(&points[..1]), None);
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

#[test]
fn cancelled_multi_contact_read_relearns_slot_count() {
    let empty = [0; 14];
    let mut coordinates = [0; 14];
    set_contact(&mut coordinates, 0, 10, 20);
    set_contact(&mut coordinates, 1, 30, 40);
    let cached: Script = &[(0x10, &[8]), (0x09, &[2]), (0x14, &empty)];
    let cancelled: Script = &[(0x10, &[8]), (0x14, &[])];
    let retry: Script = &[(0x10, &[8]), (0x09, &[2]), (0x14, &coordinates)];
    let expected = Ok(Report::Contacts(contacts(&[
        Point::new(0, 10, 20),
        Point::new(1, 30, 40),
    ])));
    let mut touch = St7123::new(Bus(cached));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(
        poll_read(&mut touch, &mut cx, cached.len()),
        Ok(Report::Released)
    );

    touch.bus.0 = cancelled;
    {
        let mut read = pin!(Controller::read(&mut touch));
        for _ in 0..cancelled.len() {
            assert_eq!(read.as_mut().poll(&mut cx), Poll::Pending);
        }
    }

    touch.bus.0 = retry;
    assert_eq!(poll_read(&mut touch, &mut cx, retry.len()), expected);
}

#[test]
fn pending_multi_contact_read_completes_after_all_transactions() {
    let mut coordinates = [0; 21];
    set_contact(&mut coordinates, 0, 1, 2);
    set_contact(&mut coordinates, 1, 3, 4);
    set_contact(&mut coordinates, 2, 5, 6);
    let steps: Script = &[(0x10, &[8]), (0x09, &[3]), (0x14, &coordinates)];
    let mut touch = St7123::new(Bus(steps));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(
        poll_read(&mut touch, &mut cx, steps.len()),
        Ok(Report::Contacts(contacts(&[
            Point::new(0, 1, 2),
            Point::new(1, 3, 4),
            Point::new(2, 5, 6),
        ])))
    );
}
