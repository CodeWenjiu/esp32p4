use super::*;
use crate::{Buffers, Instant, Ipv4Cidr, Slots, Stack};
use core::{
    pin::pin,
    task::{Context, Waker},
};

const NONCE: u64 = 0x0123_4567_89ab_cdef;
const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

fn lease(gateway: Option<Ipv4Addr>, dns: Option<Ipv4Addr>) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(Ipv4Addr::new(192, 0, 2, 2), 24),
        gateway,
        dns,
    }
}

#[test]
fn incomplete_or_off_link_lease_never_starts_a_probe() {
    for config in [
        lease(None, Some(ROUTER)),
        lease(Some(ROUTER), None),
        lease(Some(Ipv4Addr::new(192, 0, 3, 1)), Some(ROUTER)),
        lease(Some(Ipv4Addr::new(192, 0, 2, 255)), Some(ROUTER)),
    ] {
        let now = Instant::from_millis(0);
        let check = SelfCheck::new("a.test", "b.test", NONCE);
        let mut slots = Slots::new();
        let mut buffers = Buffers::new();
        let stack = Stack::new([2; 6], 1, now, config, &mut slots, &mut buffers).unwrap();
        let net = Network::new(stack, now);
        let mut last = None;
        assert!(
            pin!(check.run(&net, |event| last = Some(event)))
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_ready()
        );
        assert_eq!(last, Some(Event::InvalidLease));
        net.stack.borrow_mut().poll(now, None).unwrap();
        assert!(net.stack.borrow().tx().is_none());
    }
}

#[test]
fn lease_loss_cancels_pending_gateway_probe() {
    let now = Instant::from_millis(0);
    let mut slots = Slots::new();
    let mut buffers = Buffers::new();
    let stack = Stack::new([2; 6], 1, now, Config::Dhcp, &mut slots, &mut buffers).unwrap();
    let net = Network::new(stack, now);

    let mut expected = [
        Event::Lease {
            gateway: ROUTER,
            dns: ROUTER,
        },
        Event::LeaseChanged,
    ]
    .into_iter();
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut check = pin!(
            SelfCheck::new("a.test", "b.test", NONCE)
                .run(&net, |event| assert_eq!(Some(event), expected.next()))
        );
        assert!(check.as_mut().poll(&mut cx).is_pending());
        let config = lease(Some(ROUTER), Some(ROUTER));
        net.stack.borrow_mut().apply(Some(config)).unwrap();
        assert!(check.as_mut().poll(&mut cx).is_pending());
        net.stack.borrow_mut().apply(None).unwrap();
        net.stack.borrow_mut().apply(Some(config)).unwrap();
        assert!(check.poll(&mut cx).is_ready());
    }
    assert!(expected.next().is_none());
    assert!(net.stack.borrow().echo.is_none());
}

#[test]
fn between_rounds_same_address_reacquired_wakes_wait_and_invalidates_sockets() {
    let now = Instant::from_millis(0);
    let mut slots = Slots::new();
    let mut buffers = crate::Resources::<2, 2>::new();
    let config = lease(Some(ROUTER), Some(ROUTER));
    let stack = Stack::new([2; 6], 1, now, config, &mut slots, &mut buffers).unwrap();
    let net = Network::new(stack, now);
    let generation = net.generation();
    let mut cx = Context::from_waker(Waker::noop());
    let first = net.tcp_listen(80).unwrap();
    let second = net.tcp_listen(81).unwrap();
    let udp = net.udp_bind(123).unwrap();
    let mut wait = pin!(net.wait_for_update(16_000));
    assert!(wait.as_mut().poll(&mut cx).is_pending());
    net.stack.borrow_mut().apply(None).unwrap();
    net.stack.borrow_mut().apply(Some(config)).unwrap();
    assert!(wait.poll(&mut cx).is_ready());
    assert_ne!(generation, net.generation());
    assert!(matches!(net.udp_bind(123), Err(IoError::Busy)));
    assert!(matches!(net.tcp_listen(80), Err(IoError::Busy)));
    for listener in [first, second] {
        assert!(matches!(
            pin!(listener.accept()).poll(&mut cx),
            Poll::Ready(Err(IoError::LeaseChanged))
        ));
    }
    drop(udp);
    assert!(net.udp_bind(123).is_ok());
    assert!(net.tcp_listen(80).is_ok());
}

fn encode_echo(repr: Icmpv4Repr<'_>) -> ([u8; 16], usize) {
    let len = repr.buffer_len();
    assert!(len <= 16);
    let mut bytes = [0; 16];
    repr.emit(
        &mut Icmpv4Packet::new_unchecked(&mut bytes[..len]),
        &ChecksumCapabilities::default(),
    );
    (bytes, len)
}

#[test]
fn echo_reply_accepts_matching_reply() {
    let data = NONCE.to_be_bytes();
    let repr = Icmpv4Repr::EchoReply {
        ident: ECHO_ID,
        seq_no: 1,
        data: &data,
    };
    let (bytes, len) = encode_echo(repr);
    assert!(echo_reply(&bytes[..len], NONCE));
}

#[test]
fn echo_reply_rejects_mismatches_and_bad_packets() {
    let data = NONCE.to_be_bytes();
    let mismatches: [Icmpv4Repr<'_>; 4] = [
        Icmpv4Repr::EchoReply {
            ident: ECHO_ID ^ 1,
            seq_no: 1,
            data: &data,
        },
        Icmpv4Repr::EchoReply {
            ident: ECHO_ID,
            seq_no: 2,
            data: &data,
        },
        Icmpv4Repr::EchoReply {
            ident: ECHO_ID,
            seq_no: 1,
            data: &data[..7],
        },
        Icmpv4Repr::EchoRequest {
            ident: ECHO_ID,
            seq_no: 1,
            data: &data,
        },
    ];
    for repr in mismatches {
        let (bytes, len) = encode_echo(repr);
        assert!(!echo_reply(&bytes[..len], NONCE));
    }

    let (mut bytes, len) = encode_echo(Icmpv4Repr::EchoReply {
        ident: ECHO_ID,
        seq_no: 1,
        data: &data,
    });
    assert!(!echo_reply(&bytes[..len], NONCE.wrapping_add(1)));
    assert!(!echo_reply(&bytes[..len - 1], NONCE));
    assert!(!echo_reply(&bytes[..7], NONCE));
    assert!(!echo_reply(&[], NONCE));
    bytes[2] ^= 1;
    assert!(!echo_reply(&bytes[..len], NONCE));
}

#[test]
fn ntp_without_driver_acceptance_reports_send_timeout_and_releases_socket() {
    let now = Instant::from_millis(0);
    let mut slots = Slots::new();
    let mut buffers = Buffers::new();
    let config = lease(Some(ROUTER), Some(ROUTER));
    let stack = Stack::new([2; 6], 1, now, config, &mut slots, &mut buffers).unwrap();
    let net = Network::new(stack, now);
    let mut cx = Context::from_waker(Waker::noop());
    let check = SelfCheck::new("a.test", "b.test", NONCE);
    let mut events = [Event::Ntp {
        ip: ROUTER,
        result: Err(NtpError::Send(IoError::Timeout)),
    }]
    .into_iter();
    {
        let mut report = |event| assert_eq!(Some(event), events.next());
        let mut task = pin!(check.ntp(&net, ROUTER, None, &mut report));
        assert!(task.as_mut().poll(&mut cx).is_pending());
        net.progress.set(crate::Progress {
            now: Instant::from_millis(2000),
            ..net.progress()
        });
        assert_eq!(task.poll(&mut cx), Poll::Ready(Ok(false)));
    }
    assert!(events.next().is_none());
    assert!(net.udp_bind(0).is_ok());
}

fn ntp_packet() -> [u8; 48] {
    let mut bytes = [0; 48];
    bytes[0] = 0x24; // Version 4, mode 4 (server).
    bytes[1] = 1; // Stratum 1.
    bytes[24..32].copy_from_slice(&NONCE.to_be_bytes());
    bytes[40..48].fill(0x5a); // Nonzero transmit timestamp.
    bytes
}

#[test]
fn ntp_reply_accepts_valid_reply() {
    let bytes = ntp_packet();
    assert_eq!(ntp_reply(&bytes, NONCE), Ok(()));
    let mut extended = [0; 68];
    extended[..48].copy_from_slice(&bytes);
    assert_eq!(ntp_reply(&extended, NONCE), Ok(()));
}

#[test]
fn ntp_reply_rejects_bad_packets() {
    let bytes = ntp_packet();
    use NtpError::*;
    assert_eq!(ntp_reply(&bytes[..47], NONCE), Err(InvalidHeader));
    assert_eq!(ntp_reply(&[], NONCE), Err(InvalidHeader));

    let reject = |mutate: fn(&mut [u8; 48]), reason| {
        let mut bytes = ntp_packet();
        mutate(&mut bytes);
        assert_eq!(ntp_reply(&bytes, NONCE), Err(reason));
    };
    reject(|b| b[0] = 0xe4, Unsynchronized);
    reject(|b| b[0] = 0x23, InvalidHeader);
    reject(|b| b[1] = 16, InvalidStratum(16));
    reject(|b| b[24] ^= 1, OriginMismatch);
    reject(|b| b[40..48].fill(0), ZeroTransmit);

    let mut refusal = bytes;
    refusal[0] = 0xe4;
    refusal[1] = 0;
    refusal[12..16].copy_from_slice(b"RATE");
    assert_eq!(ntp_reply(&refusal, NONCE), Err(KissOfDeath(*b"RATE")));
    assert_eq!(ntp_reply(&refusal, NONCE ^ 1), Err(OriginMismatch));
}

#[test]
fn http_status_parses_status_codes() {
    assert_eq!(http_status(b"HTTP/1.1 200 OK"), Some(200));
    assert_eq!(http_status(b"HTTP/1.0 404 Not Found"), Some(404));
    assert_eq!(http_status(b"HTTP/1.1 418 "), Some(418));
    assert_eq!(http_status(b"HTTP/1.1 503 "), Some(503));
}

#[test]
fn http_status_rejects_invalid_lines() {
    let cases: &[&[u8]] = &[
        b"",
        b"HTTP/1.1 ",
        b"HTTP/1.1 20",
        b"HTTP/1.1 200",
        b"HTTP/1.1 200OK",
        b"HTTP/1.1 2a0 OK",
        b"HTTP/1.1 -20 OK",
        b"HTTP/2.0 200 OK",
        b"http/1.1 200 OK",
        b"HTTP/1.1  200",
    ];
    for &line in cases {
        assert_eq!(http_status(line), None, "{line:?}");
    }
}
