//! One outbound check on a dedicated stack. The caller opts in, selects both
//! DNS names and drives the same stack for the lifetime of the check.
use core::net::Ipv4Addr;
use smoltcp::{
    phy::ChecksumCapabilities,
    wire::{Icmpv4Packet, Icmpv4Repr, IpAddress},
};

use crate::{Config, DnsQueryType, Instant, Stack, dns, icmp, tcp};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Http,
    Ntp,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Lease { gateway: Ipv4Addr, dns: Ipv4Addr },
    InvalidLease,
    EchoUnavailable,
    LeaseChanged,
    GatewayArp(bool),
    Ping(bool),
    Dns(Service, Option<Ipv4Addr>),
    Http(Option<u16>),
    Ntp(bool),
    Finished(bool),
}

#[derive(Clone, Copy)]
enum Phase {
    Start,
    Arp(Ipv4Addr),
    Ping(Ipv4Addr),
    Resolve(Service),
    Lookup(Service, dns::QueryHandle),
    Http { sent: bool },
    Ntp(Ipv4Addr),
    Finish,
    Done,
}

pub struct SelfCheck<'a> {
    http: &'a str,
    ntp: &'a str,
    nonce: u64,
    phase: Phase,
    since: Instant,
    lease: Option<Config>,
    passed: bool,
}

impl<'a> SelfCheck<'a> {
    /// Use a fresh, non-secret random nonce, independent of the stack seed.
    pub fn new(http: &'a str, ntp: &'a str, nonce: u64) -> Self {
        Self {
            http,
            ntp,
            nonce,
            phase: Phase::Start,
            since: Instant::from_millis(0),
            lease: None,
            passed: true,
        }
    }

    fn stop_echo(stack: &mut Stack<'_>) {
        // Also cancel a queued request if ARP never completed.
        if let Some(handle) = stack.echo.take() {
            stack.sockets.remove(handle);
        }
    }

    /// Call once after each stack poll. Failed stages do not skip independent
    /// checks, but only a complete run on the same lease can report success.
    pub fn poll(&mut self, stack: &mut Stack<'_>, now: Instant) -> Option<Event> {
        use Phase::*;
        if matches!(self.phase, Done) {
            return None;
        }
        if self.lease.is_some() && self.lease != stack.config() {
            if let Lookup(_, handle) = self.phase {
                stack.dns().0.cancel_query(handle);
            }
            Self::stop_echo(stack);
            self.phase = Done;
            return Some(Event::LeaseChanged);
        }
        let elapsed = (now - self.since).total_millis();
        let port = 49152 | (self.nonce as u16 & 0x3fff);
        let (next, event, ok) = match self.phase {
            Start => {
                let lease = stack.config()?;
                let Config::Static {
                    address,
                    gateway: Some(gateway),
                    dns: Some(dns),
                } = lease
                else {
                    self.phase = Done;
                    return Some(Event::InvalidLease);
                };
                if !address.contains_addr(&gateway)
                    || gateway == address.address()
                    || address.broadcast() == Some(gateway)
                    || (address.prefix_len() < 31 && address.network().address() == gateway)
                    || gateway.is_loopback()
                    || dns.is_loopback()
                    || dns == address.address()
                    || address.broadcast() == Some(dns)
                {
                    self.phase = Done;
                    return Some(Event::InvalidLease);
                }
                if !stack.echo.is_some_and(|handle| {
                    send_echo(stack.sockets.get_mut(handle), gateway, self.nonce)
                }) {
                    self.phase = Done;
                    return Some(Event::EchoUnavailable);
                }
                self.lease = Some(lease);
                (Arp(gateway), Event::Lease { gateway, dns }, true)
            }
            Arp(gateway) => {
                // smoltcp retains an on-link echo until it resolves the next
                // hop. A cached neighbor also counts; unrelated ARP does not.
                let sent = stack.sockets.get::<icmp::Socket>(stack.echo?).send_queue() == 0;
                if !sent && elapsed < 4000 {
                    return None;
                }
                if sent {
                    (Ping(gateway), Event::GatewayArp(true), true)
                } else {
                    Self::stop_echo(stack);
                    (Resolve(Service::Http), Event::GatewayArp(false), false)
                }
            }
            Ping(gateway) => {
                let socket = stack.sockets.get_mut::<icmp::Socket>(stack.echo?);
                let received = socket.recv().is_ok_and(|(bytes, source)| {
                    source == gateway.into() && echo_reply(bytes, self.nonce)
                });
                if !received && elapsed < 3000 {
                    return None;
                }
                Self::stop_echo(stack);
                (Resolve(Service::Http), Event::Ping(received), received)
            }
            Resolve(service) => {
                let name = match service {
                    Service::Http => self.http,
                    Service::Ntp => self.ntp,
                };
                let (socket, cx) = stack.dns();
                if let Ok(query) = socket.start_query(cx, name, DnsQueryType::A) {
                    self.phase = Lookup(service, query);
                    self.since = now;
                    return None;
                }
                (after(service), Event::Dns(service, None), false)
            }
            Lookup(service, handle) => {
                let socket = stack.dns().0;
                let address = match socket.get_query_result(handle) {
                    Ok(answers) => answers.iter().find_map(|&ip| {
                        let IpAddress::Ipv4(addr) = ip;
                        (ip.is_unicast() && !addr.is_loopback()).then_some(addr)
                    }),
                    Err(dns::GetQueryResultError::Pending) if elapsed < 5000 => return None,
                    Err(dns::GetQueryResultError::Pending) => {
                        socket.cancel_query(handle);
                        None
                    }
                    Err(dns::GetQueryResultError::Failed) => None,
                };
                let next = match (service, address) {
                    (Service::Http, Some(ip)) => {
                        let (tcp, cx) = stack.tcp();
                        // A failed connect leaves the socket closed, handled by Http.
                        let _ = tcp.connect(cx, (ip, 80), port);
                        Http { sent: false }
                    }
                    (Service::Ntp, Some(ip)) => {
                        let udp = stack.udp();
                        let mut request = [0; 48];
                        request[0] = 0x23; // NTPv4 client; not setting the local clock.
                        request[40..].copy_from_slice(&self.nonce.to_be_bytes());
                        if udp.bind(port).is_err() || udp.send_slice(&request, (ip, 123)).is_err() {
                            udp.close();
                        }
                        Ntp(ip)
                    }
                    (_, None) => after(service),
                };
                (next, Event::Dns(service, address), address.is_some())
            }
            Http { sent } => {
                let tcp = stack.tcp().0;
                let status = if elapsed >= 7000 || !tcp.is_open() {
                    None
                } else if !sent && tcp.state() == tcp::State::SynSent {
                    return None;
                } else if !sent {
                    if send_head(tcp, self.http) {
                        self.phase = Http { sent: true };
                        return None;
                    }
                    None
                } else {
                    let mut line = [0; 128];
                    let n = tcp.peek_slice(&mut line).unwrap_or(0);
                    let end = line[..n].windows(2).position(|s| s == b"\r\n");
                    if end.is_none() && n < line.len() && tcp.state() == tcp::State::Established {
                        return None;
                    }
                    end.and_then(|i| http_status(&line[..i]))
                };
                tcp.abort();
                (
                    Resolve(Service::Ntp),
                    Event::Http(status),
                    matches!(status, Some(200..=399)),
                )
            }
            Ntp(ip) => {
                let udp = stack.udp();
                let valid = udp.recv().is_ok_and(|(packet, meta)| {
                    meta.endpoint == (ip, 123).into() && ntp_reply(packet, self.nonce)
                });
                if !valid && udp.is_open() && elapsed < 5000 {
                    return None;
                }
                udp.close();
                (Finish, Event::Ntp(valid), valid)
            }
            Finish => (Done, Event::Finished(self.passed), true),
            Done => return None,
        };
        self.phase = next;
        self.passed &= ok;
        self.since = now;
        Some(event)
    }
}

fn after(service: Service) -> Phase {
    match service {
        Service::Http => Phase::Resolve(Service::Ntp),
        Service::Ntp => Phase::Finish,
    }
}

fn send_echo(socket: &mut icmp::Socket<'_>, gateway: Ipv4Addr, nonce: u64) -> bool {
    let ident = nonce as u16;
    let echo = Icmpv4Repr::EchoRequest {
        ident,
        seq_no: 1,
        data: &nonce.to_be_bytes(),
    };
    if socket.bind(icmp::Endpoint::Ident(ident)).is_err() {
        return false;
    }
    let Ok(bytes) = socket.send(echo.buffer_len(), gateway.into()) else {
        return false;
    };
    echo.emit(
        &mut Icmpv4Packet::new_unchecked(bytes),
        &ChecksumCapabilities::default(),
    );
    true
}

fn echo_reply(bytes: &[u8], nonce: u64) -> bool {
    let Ok(packet) = Icmpv4Packet::new_checked(bytes) else {
        return false;
    };
    matches!(Icmpv4Repr::parse(&packet, &ChecksumCapabilities::default()),
        Ok(Icmpv4Repr::EchoReply { ident, seq_no: 1, data })
        if ident == nonce as u16 && data == nonce.to_be_bytes())
}

fn send_head(tcp: &mut tcp::Socket<'_>, host: &str) -> bool {
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return false;
    }
    [
        "HEAD / HTTP/1.1\r\nHost: ",
        host,
        "\r\nConnection: close\r\n\r\n",
    ]
    .into_iter()
    .all(|s| tcp.send_slice(s.as_bytes()) == Ok(s.len()))
}

fn http_status(line: &[u8]) -> Option<u16> {
    let code = line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| line.strip_prefix(b"HTTP/1.0 "))?;
    let digits = code.get(..3)?;
    if code.get(3) != Some(&b' ') || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    core::str::from_utf8(digits).ok()?.parse().ok()
}

fn ntp_reply(bytes: &[u8], nonce: u64) -> bool {
    bytes.len() >= 48
        && bytes[0] >> 6 != 3
        && matches!(bytes[0] & 0x3f, 0x1c | 0x24)
        && (1..=15).contains(&bytes[1])
        && bytes[24..32] == nonce.to_be_bytes()
        && bytes[40..48] != [0; 8]
}
