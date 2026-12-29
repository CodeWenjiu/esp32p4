extern crate std;

use super::*;
use core::{
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::vec::Vec;

const A: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const B: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const C: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 3);
const TIME: u64 = 1_774_405_500_000;

// All scripted DNS and NTP operations complete in the same poll.
fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(result) = pin!(future).poll(&mut cx) else {
        panic!("unexpected wait in the scripted time sources")
    };
    result
}

#[test]
fn no_reply_tries_the_second_address_before_changing_hosts() {
    let mut nonce = u64::MAX;
    let mut sent = Vec::new();
    let mut errors = Vec::new();
    let clock = ready(try_sources(
        &mut nonce,
        async |host| {
            assert_eq!(host, SERVERS[0]);
            Ok((A, Some(B)))
        },
        async |ip, token| {
            sent.push((ip, token));
            if ip == A {
                Err(NtpError::NoReply)
            } else {
                Ok(TIME)
            }
        },
        || 300,
        |host, ip, error| errors.push((host, ip, error)),
    ))
    .unwrap();
    assert_eq!(clock.unix_ms(301), Some(TIME + 1));
    assert_eq!(sent, [(A, 1), (B, 2)]);
    assert_eq!(nonce, 2);
    assert_eq!(
        errors,
        [(SERVERS[0], Some(A), SyncError::Ntp(NtpError::NoReply))]
    );
}

#[test]
fn dns_failure_switches_hosts_and_invalid_time_is_never_installed() {
    let mut nonce = 10;
    let mut errors = Vec::new();
    let clock = ready(try_sources(
        &mut nonce,
        async |host| {
            if host == SERVERS[0] {
                Err(IoError::Timeout)
            } else {
                Ok((A, Some(B)))
            }
        },
        async |ip, _| Ok(if ip == A { 0 } else { TIME }),
        || 100,
        |host, ip, error| errors.push((host, ip, error)),
    ))
    .unwrap();
    assert_eq!(clock.unix_ms(100), Some(TIME));
    assert_eq!(
        errors,
        [
            (SERVERS[0], None, SyncError::Dns(IoError::Timeout)),
            (SERVERS[1], Some(A), SyncError::Date),
        ]
    );
}

#[test]
fn refusal_skips_that_host_and_shared_address_is_not_retried() {
    let mut nonce = 17;
    let mut sent = Vec::new();
    let refusal = NtpError::KissOfDeath(*b"RATE");
    let clock = ready(try_sources(
        &mut nonce,
        async |host| Ok((A, Some(if host == SERVERS[0] { B } else { C }))),
        async |ip, token| {
            sent.push((ip, token));
            if ip == A { Err(refusal) } else { Ok(TIME) }
        },
        || 0,
        |host, ip, error| {
            assert_eq!(
                (host, ip, error),
                (SERVERS[0], Some(A), SyncError::Ntp(refusal))
            )
        },
    ))
    .unwrap();
    assert_eq!(clock.unix_ms(0), Some(TIME));
    assert_eq!(sent, [(A, 18), (C, 19)]);
}

#[test]
fn exhausting_both_hosts_returns_the_failure() {
    let mut nonce = 3;
    let mut hosts = Vec::new();
    let result = ready(try_sources(
        &mut nonce,
        async |host| {
            hosts.push(host);
            Ok((if host == SERVERS[0] { A } else { B }, None))
        },
        async |_, _| Err(NtpError::NoReply),
        || 0,
        |_, _, _| {},
    ));
    assert_eq!(hosts, SERVERS);
    assert_eq!(nonce, 5);
    assert_eq!(result.err(), Some(SyncError::Ntp(NtpError::NoReply)));
}

#[test]
fn a_lease_change_cancels_the_round_before_any_fallback() {
    let mut nonce = 7;
    let failure = NtpError::Receive(IoError::LeaseChanged);
    let result = ready(try_sources(
        &mut nonce,
        async |_| Ok((A, Some(B))),
        async |_, _| Err(failure),
        || 0,
        |_, _, _| {},
    ));
    assert_eq!(nonce, 8);
    assert_eq!(result.err(), Some(SyncError::Ntp(failure)));
}
