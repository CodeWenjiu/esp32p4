#![forbid(unsafe_code)]

use coprocessor::{
    CAP_CHECKSUM, CAP_STATUS, Client, Denial, Error, Frame, Link, MAX_PAYLOAD, REVISION, Reply,
    Request, SessionError, Status,
};
use firmware_coprocessor::{READY, Service, serve};
use std::{
    cell::Cell,
    future::poll_fn,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Slot {
    frame: Cell<Option<Frame>>,
    reader: Cell<Option<Waker>>,
}

struct Pipe<'a> {
    rx: &'a Slot,
    tx: &'a Slot,
}

impl Link for Pipe<'_> {
    type Error = &'static str;

    async fn send(&mut self, frame: &Frame) -> Result<(), Self::Error> {
        if self.tx.frame.get().is_some() {
            return Err("busy");
        }
        self.tx.frame.set(Some(*frame));
        if let Some(waker) = self.tx.reader.take() {
            waker.wake();
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<Frame, Self::Error> {
        poll_fn(|cx| match self.rx.frame.take() {
            Some(frame) => Poll::Ready(Ok(frame)),
            None => {
                self.rx.reader.set(Some(cx.waker().clone()));
                Poll::Pending
            }
        })
        .await
    }
}

#[test]
fn firmware_and_client_exchange_one_frame_at_a_time() {
    let (tx, rx) = (Slot::default(), Slot::default());
    let mut connecting = pin!(Client::connect(Pipe { rx: &rx, tx: &tx }));
    let mut device = pin!(serve(Pipe { rx: &tx, tx: &rx }, || 1234));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(connecting.as_mut().poll(&mut cx).is_pending());
    assert!(device.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(Ok((mut client, ready))) = connecting.poll(&mut cx) else {
        panic!("missing boot event")
    };
    assert_eq!(ready, READY);
    assert_eq!(
        pin!(client.call(Request::Status)).poll(&mut cx),
        Poll::Ready(Err(SessionError::Protocol(Error::NotOpen)))
    );
    assert!(tx.frame.get().is_none());
    let open = Request::Open {
        min: 1,
        max: 2,
        required: CAP_STATUS,
    };
    let data: [u8; MAX_PAYLOAD] = std::array::from_fn(|i| i as u8);
    let oversized = client.call(Request::Checksum(&[0; MAX_PAYLOAD + 1]));
    assert_eq!(
        pin!(oversized).poll(&mut cx),
        Poll::Ready(Err(SessionError::Protocol(Error::Length)))
    );
    for (sequence, (request, expected)) in [
        (Request::Info, Reply::Info { max_payload: 52 }),
        (Request::Checksum(&[]), Reply::Checksum(0)),
        (
            Request::Checksum(b"123456789"),
            Reply::Checksum(0xcbf4_3926),
        ),
        (Request::Checksum(&data), Reply::Checksum(0xa984_a67e)),
        (
            Request::Open {
                min: 2,
                max: 2,
                required: 0,
            },
            Reply::Denied(Denial::Revision),
        ),
        (
            Request::Open {
                min: 1,
                max: 1,
                required: 1 << 31,
            },
            Reply::Denied(Denial::Capabilities),
        ),
        (
            open,
            Reply::Opened {
                revision: REVISION,
                capabilities: CAP_STATUS | CAP_CHECKSUM,
            },
        ),
        (open, Reply::Denied(Denial::AlreadyOpen)),
        (
            Request::Status,
            Reply::Status(Status {
                uptime_ms: 1234,
                requests: 8,
                checksum_bytes: 61,
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut call = pin!(client.call(request));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        let frame = tx.frame.get().unwrap();
        assert_eq!(frame, request.encode(sequence as u16).unwrap());
        assert!(device.as_mut().poll(&mut cx).is_pending());
        assert_eq!(rx.frame.get(), Some(expected.encode(sequence as u16)));
        assert_eq!(call.poll(&mut cx), Poll::Ready(Ok(expected)));
    }
}

#[test]
fn device_stops_without_replying_to_a_corrupt_request() {
    let (tx, rx) = (Slot::default(), Slot::default());
    let mut frame = Request::Info.encode(0).unwrap();
    frame[60] ^= 1;
    let mut cx = Context::from_waker(Waker::noop());
    let mut device = pin!(serve(Pipe { rx: &rx, tx: &tx }, || 0));
    assert!(device.as_mut().poll(&mut cx).is_pending());
    assert_eq!(tx.frame.take(), Some(READY.encode()));
    rx.frame.set(Some(frame));
    assert_eq!(
        device.poll(&mut cx),
        Poll::Ready(Err(SessionError::Protocol(Error::Integrity)))
    );
    assert!(tx.frame.get().is_none());
}

#[test]
fn device_rejects_unnegotiated_status_replays_gaps_and_wraparound() {
    let mut service = Service::default();
    assert_eq!(
        service.handle(&Request::Status.encode(0).unwrap(), 0),
        Err(Error::NotOpen)
    );
    for next in [0, 2] {
        let mut service = Service::default();
        service
            .handle(&Request::Info.encode(0).unwrap(), 0)
            .unwrap();
        assert_eq!(
            service.handle(&Request::Info.encode(next).unwrap(), 0),
            Err(Error::Sequence)
        );
    }
    let mut service = Service::default();
    for seq in 0..=u16::MAX {
        service
            .handle(&Request::Info.encode(seq).unwrap(), 0)
            .unwrap();
    }
    assert_eq!(
        service.handle(&Request::Info.encode(0).unwrap(), 0),
        Err(Error::Sequence)
    );
}

#[test]
fn boot_event_cannot_complete_an_in_flight_request() {
    let (tx, rx) = (Slot::default(), Slot::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut client = Client::new(Pipe { rx: &rx, tx: &tx });
    rx.frame.set(Some(READY.encode()));
    assert_eq!(
        pin!(client.call(Request::Info)).poll(&mut cx),
        Poll::Ready(Err(SessionError::Protocol(Error::Opcode(0x40))))
    );
    assert_eq!(
        pin!(client.call(Request::Info)).poll(&mut cx),
        Poll::Ready(Err(SessionError::Closed))
    );
}

#[test]
fn failed_send_closes_client_even_when_no_reply_was_read() {
    let (tx, rx) = (Slot::default(), Slot::default());
    let mut client = Client::new(Pipe { rx: &rx, tx: &tx });
    let mut cx = Context::from_waker(Waker::noop());
    tx.frame.set(Some([0; 64]));
    assert_eq!(
        pin!(client.call(Request::Info)).poll(&mut cx),
        Poll::Ready(Err(SessionError::Link("busy")))
    );
    assert_eq!(tx.frame.take(), Some([0; 64]));
    assert_eq!(
        pin!(client.call(Request::Info)).poll(&mut cx),
        Poll::Ready(Err(SessionError::Closed))
    );
    assert!(tx.frame.get().is_none());
}

#[test]
fn failed_or_cancelled_transaction_cannot_consume_a_late_reply() {
    let mut cx = Context::from_waker(Waker::noop());
    for fault in [None, Some(Error::Integrity), Some(Error::Sequence)] {
        let (tx, rx) = (Slot::default(), Slot::default());
        let mut client = Client::new(Pipe { rx: &rx, tx: &tx });
        let reply = Reply::Info { max_payload: 52 };
        {
            let mut call = pin!(client.call(Request::Info));
            assert!(call.as_mut().poll(&mut cx).is_pending());
            tx.frame.take().unwrap();
            if let Some(error) = fault {
                let mut bad = reply.encode(u16::from(error == Error::Sequence));
                if error == Error::Integrity {
                    bad[60] ^= 1;
                }
                rx.frame.set(Some(bad));
                assert_eq!(
                    call.poll(&mut cx),
                    Poll::Ready(Err(SessionError::Protocol(error)))
                );
            }
        }
        rx.frame.set(Some(reply.encode(0)));
        assert_eq!(
            pin!(client.call(Request::Info)).poll(&mut cx),
            Poll::Ready(Err(SessionError::Closed))
        );
        assert!(rx.frame.get().is_some() && tx.frame.get().is_none());
    }
}
