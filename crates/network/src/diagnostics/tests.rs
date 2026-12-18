use super::*;
use crate::{Buffers, Ipv4Cidr, Slots};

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
        let mut check = SelfCheck::new("a.test", "b.test", NONCE);
        let mut slots = Slots::new();
        let mut buffers = Buffers::new();
        let mut stack = Stack::new([2; 6], 1, now, config, &mut slots, &mut buffers).unwrap();
        assert_eq!(check.poll(&mut stack, now), Some(Event::InvalidLease));
        stack.poll(now, None).unwrap();
        assert!(stack.tx().is_none());
        assert_eq!(check.poll(&mut stack, now), None);
    }
}

#[test]
fn lease_loss_cancels_pending_gateway_probe() {
    let now = Instant::from_millis(0);
    let mut slots = Slots::new();
    let mut buffers = Buffers::new();
    let mut stack = Stack::new([2; 6], 1, now, Config::Dhcp, &mut slots, &mut buffers).unwrap();
    let mut check = SelfCheck::new("a.test", "b.test", NONCE);
    assert_eq!(check.poll(&mut stack, now), None);
    stack
        .apply(Some(lease(Some(ROUTER), Some(ROUTER))))
        .unwrap();
    assert!(matches!(
        check.poll(&mut stack, now),
        Some(Event::Lease { .. })
    ));
    stack.apply(None).unwrap();
    assert_eq!(check.poll(&mut stack, now), Some(Event::LeaseChanged));
    assert!(stack.echo.is_none());
    assert_eq!(check.poll(&mut stack, now), None);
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
        ident: NONCE as u16,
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
            ident: NONCE as u16 ^ 1,
            seq_no: 1,
            data: &data,
        },
        Icmpv4Repr::EchoReply {
            ident: NONCE as u16,
            seq_no: 2,
            data: &data,
        },
        Icmpv4Repr::EchoReply {
            ident: NONCE as u16,
            seq_no: 1,
            data: &data[..7],
        },
        Icmpv4Repr::EchoRequest {
            ident: NONCE as u16,
            seq_no: 1,
            data: &data,
        },
    ];
    for repr in mismatches {
        let (bytes, len) = encode_echo(repr);
        assert!(!echo_reply(&bytes[..len], NONCE));
    }

    let (mut bytes, len) = encode_echo(Icmpv4Repr::EchoReply {
        ident: NONCE as u16,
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
    assert!(ntp_reply(&bytes, NONCE));
    let mut extended = [0; 68];
    extended[..48].copy_from_slice(&bytes);
    assert!(ntp_reply(&extended, NONCE));
}

#[test]
fn ntp_reply_rejects_bad_packets() {
    let bytes = ntp_packet();
    assert!(!ntp_reply(&bytes, NONCE.wrapping_add(1)));
    assert!(!ntp_reply(&bytes[..47], NONCE));
    assert!(!ntp_reply(&[], NONCE));

    let reject = |mutate: fn(&mut [u8; 48])| {
        let mut bytes = ntp_packet();
        mutate(&mut bytes);
        assert!(!ntp_reply(&bytes, NONCE));
    };
    reject(|b| b[0] = 0xe4); // Leap indicator 3.
    reject(|b| b[0] = 0x23); // Client request, not a server reply.
    reject(|b| b[1] = 0);
    reject(|b| b[1] = 16);
    reject(|b| b[24] ^= 1); // Nonce mismatch.
    reject(|b| b[40..48].fill(0)); // Zero transmit timestamp.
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
