use super::*;
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::task::Wake;
use touch::Report;

const SIZE: (usize, usize) = (10, 10);

fn single(id: u8, x: u16, y: u16) -> Report {
    Report::Single { id, x, y }
}

fn drained(events: &[Event]) -> Vec<Event> {
    let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();
    for &event in events {
        mailbox.try_send(event).expect("test sequence fits");
    }
    let mut out = Vec::new();
    drain(&mailbox, |event| out.push(event));
    assert!(mailbox.is_empty());
    out
}

#[test]
fn poll_metrics_handle_wrapping_counters_and_invalid_intervals() {
    assert_eq!(TaskLoad::between([0; 6], [0; 6], 0), None);
    assert_eq!(TaskLoad::between([0; 6], [0; 6], 1 << 32), None);
    assert_eq!(
        TaskLoad::between([u32::MAX - 19; 6], [80, 0, 1, 980, 2000, 357], 1000),
        Some(TaskLoad([100, 20, 21, 1000, 1000, 377]))
    );
}

#[test]
fn contact_filters_unchanged_and_duplicate_reports() {
    let mut contact = Contact::new(SIZE);
    assert!(!contact.active());
    assert_eq!(contact.update(Report::Unchanged), None);
    assert_eq!(contact.update(Report::Released), None);
    assert_eq!(
        contact.update(Report::Multiple),
        Some(Event::Touch(Report::Multiple))
    );
    assert_eq!(contact.update(Report::Multiple), None);

    let press = single(1, 2, 3);
    assert_eq!(contact.update(press), Some(Event::Touch(press)));
    assert!(contact.active());
    assert_eq!(contact.update(Report::Unchanged), None);
    assert_eq!(contact.update(press), None);
    assert!(contact.active());

    assert_eq!(
        contact.update(Report::Released),
        Some(Event::Touch(Report::Released))
    );
    assert!(!contact.active());
    assert_eq!(contact.update(Report::Released), None);
    assert_eq!(contact.update(Report::Unchanged), None);
}

#[test]
fn contact_reports_motion_only_for_same_finger_inside_panel() {
    let mut contact = Contact::new(SIZE);
    let press = single(1, 1, 1);
    assert_eq!(contact.update(press), Some(Event::Touch(press)));
    let inside = single(1, 9, 9);
    assert_eq!(contact.update(inside), Some(Event::Motion(inside)));

    let out_x = single(1, 10, 5);
    assert_eq!(contact.update(out_x), Some(Event::Touch(out_x)));
    let back = single(1, 5, 5);
    assert_eq!(contact.update(back), Some(Event::Motion(back)));
    let out_y = single(1, 5, 10);
    assert_eq!(contact.update(out_y), Some(Event::Touch(out_y)));
    let returned = single(1, 5, 5);
    assert_eq!(contact.update(returned), Some(Event::Motion(returned)));

    let changed = single(2, 5, 5);
    assert_eq!(contact.update(changed), Some(Event::Touch(changed)));
    let moved = single(2, 5, 6);
    assert_eq!(contact.update(moved), Some(Event::Motion(moved)));

    assert_eq!(
        contact.update(Report::Multiple),
        Some(Event::Touch(Report::Multiple))
    );
    let after_multi = single(2, 5, 6);
    assert_eq!(contact.update(after_multi), Some(Event::Touch(after_multi)));

    assert_eq!(
        contact.update(Report::Released),
        Some(Event::Touch(Report::Released))
    );
    let fresh = single(2, 5, 6);
    assert_eq!(contact.update(fresh), Some(Event::Touch(fresh)));

    let mut fresh_oob = Contact::new(SIZE);
    let oob = single(3, 0, 10);
    assert_eq!(fresh_oob.update(oob), Some(Event::Touch(oob)));
}

#[test]
fn cancel_breaks_contact_without_faking_release() {
    let mut contact = Contact::new(SIZE);
    let press = single(1, 2, 2);
    assert_eq!(contact.update(press), Some(Event::Touch(press)));
    assert!(contact.active());
    assert_eq!(contact.cancel(), Event::Cancel);
    assert!(!contact.active());
    assert_eq!(contact.update(Report::Unchanged), None);
    assert_eq!(
        contact.update(Report::Released),
        Some(Event::Touch(Report::Released))
    );
    assert_eq!(contact.update(Report::Released), None);
    let next = single(1, 2, 2);
    assert_eq!(contact.update(next), Some(Event::Touch(next)));
}

#[test]
fn drain_merges_adjacent_motion_to_latest() {
    let press = Event::Touch(single(1, 0, 0));
    let first = Event::Motion(single(1, 1, 0));
    let latest = Event::Motion(single(1, 2, 0));
    let release = Event::Touch(Report::Released);
    let next = Event::Touch(single(2, 0, 0));
    let tail = Event::Motion(single(2, 1, 0));
    assert_eq!(
        drained(&[press, first, latest, release, next, tail]),
        [press, latest, release, next, tail]
    );
}

#[test]
fn drain_keeps_motion_apart_across_barriers() {
    let barriers = [
        Event::Touch(single(0, 0, 0)),
        Event::Touch(Report::Multiple),
        Event::Touch(single(1, 10, 0)),
        Event::Touch(single(2, 0, 0)),
        Event::Touch(Report::Released),
        Event::Button,
        Event::Cancel,
    ];
    let sample = Event::Sample(Sample {
        at_ms: 1000,
        mhz: 200,
        cpu_percent: Some(50),
        tasks: None,
        celsius: None,
    });
    for barrier in barriers.into_iter().chain([sample]) {
        let events = [
            Event::Motion(single(1, 1, 0)),
            barrier,
            Event::Motion(single(1, 2, 0)),
        ];
        assert_eq!(drained(&events), events);
    }
}

#[test]
fn full_mailbox_send_pends_until_drain_wakes_it() {
    struct WakeFlag(AtomicBool);
    impl Wake for WakeFlag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();
    for _ in 0..mailbox.capacity() {
        mailbox.try_send(Event::Button).expect("fits");
    }
    assert!(mailbox.is_full());

    let flag = Arc::new(WakeFlag(AtomicBool::new(false)));
    let waker = Waker::from(flag.clone());
    let mut cx = Context::from_waker(&waker);
    let mut send = pin!(mailbox.send(Event::Cancel));
    assert_eq!(send.as_mut().poll(&mut cx), Poll::Pending);
    assert!(!flag.0.load(Ordering::Relaxed));
    assert!(mailbox.is_full());

    let mut freed = Vec::new();
    drain(&mailbox, |event| freed.push(event));
    assert_eq!(freed, vec![Event::Button; mailbox.capacity()]);
    assert!(flag.0.load(Ordering::Relaxed));
    assert!(mailbox.is_empty());

    assert_eq!(send.as_mut().poll(&mut cx), Poll::Ready(()));
    let mut sent = Vec::new();
    drain(&mailbox, |event| sent.push(event));
    assert_eq!(sent, [Event::Cancel]);
}
