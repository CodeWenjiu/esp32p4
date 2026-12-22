#![forbid(unsafe_code)]

use coprocessor::{
    CAP_PACKETS, Client, Error, Frame, Link, REVISION, Reply, Request, SessionError,
    packet::{BulkLink, MTU, Response, SURVEY_PORT, SURVEY_REQUEST, Window},
};
use firmware_coprocessor::{Buffers, Echo, Processor, serve_packets};
use std::{
    cell::RefCell,
    collections::VecDeque,
    future::{Future, poll_fn},
    pin::{Pin, pin},
    task::{Context, Poll, Waker},
};

#[derive(Default)]
struct Direction {
    frames: RefCell<VecDeque<Frame>>,
    data: RefCell<VecDeque<Vec<u8>>>,
}

struct Pipe<'a> {
    rx: &'a Direction,
    tx: &'a Direction,
}

impl Link for Pipe<'_> {
    type Error = &'static str;
    async fn send(&mut self, frame: &Frame) -> Result<(), Self::Error> {
        self.tx.frames.borrow_mut().push_back(*frame);
        Ok(())
    }
    async fn receive(&mut self) -> Result<Frame, Self::Error> {
        let rx = self.rx;
        poll_fn(|_| match rx.frames.borrow_mut().pop_front() {
            Some(frame) => Poll::Ready(Ok(frame)),
            None => Poll::Pending,
        })
        .await
    }
}
impl BulkLink for Pipe<'_> {
    async fn send_data(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.tx.data.borrow_mut().push_back(bytes.to_vec());
        Ok(())
    }

    async fn receive_data(&mut self, out: &mut [u8]) -> Result<(), Self::Error> {
        let rx = self.rx;
        poll_fn(|_| match rx.data.borrow_mut().pop_front() {
            Some(bytes) if bytes.len() == out.len() => {
                out.copy_from_slice(&bytes);
                Poll::Ready(Ok(()))
            }
            Some(_) => Poll::Ready(Err("data length")),
            None => Poll::Pending,
        })
        .await
    }
}

fn drive<F, S>(future: F, mut server: Pin<&mut S>, cx: &mut Context<'_>) -> F::Output
where
    F: Future,
    S: Future<Output = Result<(), SessionError<&'static str>>>,
{
    let mut future = pin!(future);
    for _ in 0..64 {
        if let Poll::Ready(output) = future.as_mut().poll(cx) {
            return output;
        }
        assert!(server.as_mut().poll(cx).is_pending(), "device stopped");
    }
    panic!("exchange stalled");
}

fn failed<T>(result: Poll<Result<T, SessionError<&'static str>>>, error: Error) -> bool {
    matches!(result, Poll::Ready(Err(SessionError::Protocol(got))) if got == error)
}

macro_rules! step {
    ($client:ident, $server:ident, $cx:ident, $op:expr) => {
        drive($op, $server.as_mut(), &mut $cx)
    };
}

macro_rules! session {
    ($host:ident, $device:ident, $cx:ident, $buffers:ident, $server:ident, $client:ident) => {
        let $host = Direction::default();
        let $device = Direction::default();
        let mut $cx = Context::from_waker(Waker::noop());
        let mut $buffers = Buffers::new();
        let mut connecting = pin!(Client::connect(Pipe { rx: &$device, tx: &$host }));
        let mut $server = pin!(serve_packets(Pipe { rx: &$host, tx: &$device }, || 123u64, &mut $buffers, Echo));
        assert!(connecting.as_mut().poll(&mut $cx).is_pending());
        assert!($server.as_mut().poll(&mut $cx).is_pending());
        let (mut $client, ready) = match connecting.as_mut().poll(&mut $cx) {
            Poll::Ready(Ok(pair)) => pair,
            Poll::Ready(Err(error)) => panic!("connect failed: {error:?}"),
            Poll::Pending => panic!("connect still pending after READY"),
        };
        assert_eq!(ready, firmware_coprocessor::READY);
        let open = Request::Open { min: REVISION, max: REVISION, required: CAP_PACKETS };
        let opened = step!($client, $server, $cx, $client.call(open));
        assert!(matches!(opened, Ok(Reply::Opened { revision, capabilities })
            if revision == REVISION && capabilities & CAP_PACKETS != 0));
    };
}

fn bytes(s: u8, n: usize) -> Vec<u8> {
    (0..n).map(|i| s.wrapping_add(i as u8)).collect()
}

fn corrupt(dir: &Direction) {
    let mut data = dir.data.borrow_mut();
    let bytes = data.back_mut().expect("queued data");
    *bytes.last_mut().unwrap() ^= 1;
}

#[test]
fn empty_local_lengths_window_and_cancellation() {
    session!(host, device, cx, bufs, srv, cli);
    let window = step!(cli, srv, cx, cli.window()).expect("window");
    assert_eq!((window.credits, window.queued), (2, 0));
    let mut out = [0; MTU];
    let empty = step!(cli, srv, cx, cli.receive_packet(&mut out));
    assert_eq!(empty, Ok(None));
    for len in [0, MTU + 1] {
        let payload = vec![0x5a; len];
        let mut tx = pin!(cli.transmit(5, &payload));
        assert!(failed(tx.as_mut().poll(&mut cx), Error::Length));
    }
    assert!(host.frames.borrow().is_empty() && host.data.borrow().is_empty());
    assert!(device.frames.borrow().is_empty() && device.data.borrow().is_empty());
    let forbidden = step!(
        cli,
        srv,
        cx,
        cli.transmit(coprocessor::packet::SURVEY_PORT, b"scan-v1")
    );
    assert_eq!(forbidden, Err(SessionError::Protocol(Error::NotOpen)));
    let info = step!(cli, srv, cx, cli.call(Request::Info));
    assert!(matches!(info, Ok(Reply::Info { .. })));
    assert!(pin!(cli.window()).poll(&mut cx).is_pending());
    let next = step!(cli, srv, cx, cli.window());
    assert_eq!(next, Err(SessionError::Closed));
}

#[test]
fn echo_sizes_fifo_control_and_window_recovery() {
    session!(host, device, cx, bufs, srv, cli);
    let sizes = [1, MTU / 2 + 1, MTU, MTU - 1];
    let mut out = [0; MTU];
    for cycle in 0..2u8 {
        for (index, size) in sizes.into_iter().enumerate() {
            let port = 7 + index as u8 + cycle * 16;
            let payload = bytes(port, size);
            let accepted = step!(cli, srv, cx, cli.transmit(port, &payload));
            assert_eq!(accepted, Ok(true));
        }
        let full = step!(cli, srv, cx, cli.transmit(0, b"fifth"));
        assert_eq!(full, Ok(false));
        let window = step!(cli, srv, cx, cli.window()).expect("window");
        assert_eq!((window.credits, window.queued), (0, 2));
        let sum = step!(cli, srv, cx, cli.call(Request::Checksum(b"123456789")));
        assert_eq!(sum, Ok(Reply::Checksum(0xcbf4_3926)));
        for (index, size) in sizes.into_iter().enumerate() {
            let port = 7 + index as u8 + cycle * 16;
            let got = step!(cli, srv, cx, cli.receive_packet(&mut out));
            assert_eq!(got, Ok(Some((port, size))));
            assert_eq!(&out[..size], bytes(port, size).as_slice());
        }
        let empty = step!(cli, srv, cx, cli.receive_packet(&mut out));
        assert_eq!(empty, Ok(None));
        let window = step!(cli, srv, cx, cli.window()).expect("window");
        assert_eq!((window.credits, window.queued), (2, 0));
    }
}

#[test]
fn invalid_grant_never_releases_data() {
    for grant in [
        Response::Grant(Window {
            credits: 3,
            queued: 0,
        })
        .encode(1),
        Response::Grant(Window {
            credits: 1,
            queued: 0,
        })
        .encode(2),
        Response::Published(Window {
            credits: 1,
            queued: 0,
        })
        .encode(1),
    ] {
        session!(host, device, cx, bufs, srv, cli);
        device.frames.borrow_mut().push_back(grant);
        assert!(matches!(
            pin!(cli.transmit(0, b"body")).poll(&mut cx),
            Poll::Ready(Err(SessionError::Protocol(_)))
        ));
        assert!(host.data.borrow().is_empty());
        assert_eq!(
            pin!(cli.window()).poll(&mut cx),
            Poll::Ready(Err(SessionError::Closed))
        );
    }
}

#[test]
fn cancellation_after_body_does_not_reuse_late_publication() {
    session!(host, device, cx, bufs, srv, cli);
    {
        let mut tx = pin!(cli.transmit(0, b"once"));
        assert!(tx.as_mut().poll(&mut cx).is_pending());
        assert!(srv.as_mut().poll(&mut cx).is_pending());
        assert!(tx.as_mut().poll(&mut cx).is_pending());
        assert_eq!(host.data.borrow().len(), 1);
    }
    assert!(srv.as_mut().poll(&mut cx).is_pending());
    assert_eq!(
        pin!(cli.window()).poll(&mut cx),
        Poll::Ready(Err(SessionError::Closed))
    );
    assert_eq!(device.frames.borrow().len(), 1);
    assert!(host.frames.borrow().is_empty());
}

#[test]
fn advertised_survey_is_not_permission_to_scan() {
    struct NoScan;
    impl Processor for NoScan {
        const SURVEY: bool = true;
        async fn process(&mut self, _: u8, _: &[u8], _: &mut [u8; MTU]) -> usize {
            panic!("unrequested survey")
        }
    }
    let (tx, rx) = (Direction::default(), Direction::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut buffers = Buffers::new();
    let mut server = pin!(serve_packets(
        Pipe { rx: &tx, tx: &rx },
        || 0,
        &mut buffers,
        NoScan
    ));
    let (mut cli, _) = drive(
        Client::connect(Pipe { rx: &rx, tx: &tx }),
        server.as_mut(),
        &mut cx,
    )
    .unwrap();
    let open = Request::Open {
        min: REVISION,
        max: REVISION,
        required: CAP_PACKETS,
    };
    let reply = drive(cli.call(open), server.as_mut(), &mut cx).unwrap();
    assert!(
        matches!(reply, Reply::Opened { capabilities, .. } if capabilities & coprocessor::CAP_SURVEY != 0)
    );
    assert!(failed(
        pin!(cli.transmit(SURVEY_PORT, SURVEY_REQUEST)).poll(&mut cx),
        Error::NotOpen
    ));
    assert!(tx.frames.borrow().is_empty());
    // Bypass the client's local check to exercise the device gate independently.
    let mut offer = [0; 64];
    offer[..11].copy_from_slice(&[b'C', b'P', 1, 5, 1, 0, 7, 0, SURVEY_PORT, 7, 0]);
    let mut crc = crc32fast::Hasher::new();
    crc.update(&offer[..60]);
    offer[60..].copy_from_slice(&crc.finalize().to_le_bytes());
    tx.frames.borrow_mut().push_back(offer);
    assert!(failed(server.poll(&mut cx), Error::NotOpen));
    assert!(rx.frames.borrow().is_empty());
}

#[test]
fn corrupt_data_channels_stop_device_and_close_client() {
    session!(host, device, cx, bufs, srv, cli);
    let payload = bytes(0x55, 8);
    let mut sending = pin!(cli.transmit(4, &payload));
    assert!(sending.as_mut().poll(&mut cx).is_pending());
    assert!(srv.as_mut().poll(&mut cx).is_pending());
    assert!(sending.as_mut().poll(&mut cx).is_pending());
    corrupt(&host);
    assert!(failed(srv.as_mut().poll(&mut cx), Error::Integrity));
    assert!(sending.as_mut().poll(&mut cx).is_pending());
    assert!(device.frames.borrow().is_empty() && device.data.borrow().is_empty());
    session!(host, device, cx, bufs, srv, cli);
    let payload = bytes(0x66, 8);
    let sent = step!(cli, srv, cx, cli.transmit(6, &payload));
    assert_eq!(sent, Ok(true));
    let mut out = [0; MTU];
    {
        let mut receiving = pin!(cli.receive_packet(&mut out));
        assert!(receiving.as_mut().poll(&mut cx).is_pending());
        assert!(srv.as_mut().poll(&mut cx).is_pending());
        corrupt(&device);
        assert!(failed(receiving.poll(&mut cx), Error::Integrity));
    }
    let next = step!(cli, srv, cx, cli.window());
    assert_eq!(next, Err(SessionError::Closed));
}
