//! One outbound check on a dedicated stack, using the same APIs as applications.
use crate::{Config, IoError, Network, icmp};
use core::{net::Ipv4Addr, task::Poll};
use smoltcp::{
    iface::SocketHandle,
    phy::ChecksumCapabilities,
    wire::{Icmpv4Packet, Icmpv4Repr},
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Http,
    Ntp,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Lease {
        gateway: Ipv4Addr,
        dns: Ipv4Addr,
    },
    InvalidLease,
    EchoUnavailable,
    LeaseChanged,
    GatewayArp(bool),
    Ping(bool),
    Dns(Service, Option<Ipv4Addr>),
    Http(Option<u16>),
    /// One event per request, including a failed first attempt before a retry.
    Ntp {
        ip: Ipv4Addr,
        result: Result<(), NtpError>,
    },
    Finished(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtpError {
    Bind(IoError),
    Send(IoError),
    Receive(IoError),
    NoReply,
    UnexpectedSource,
    InvalidHeader,
    OriginMismatch,
    KissOfDeath([u8; 4]),
    Unsynchronized,
    InvalidStratum(u8),
    ZeroTransmit,
}

pub struct SelfCheck<'a> {
    http: &'a str,
    ntp: &'a str,
    nonce: u64,
}

impl<'a> SelfCheck<'a> {
    /// Use a fresh, non-secret random nonce, independent of the stack seed.
    pub fn new(http: &'a str, ntp: &'a str, nonce: u64) -> Self {
        Self { http, ntp, nonce }
    }

    /// Failed stages do not skip independent checks. A changed lease ends the
    /// check immediately, even if the new lease has the same address.
    pub async fn run(self, net: &Network<'_>, mut report: impl FnMut(Event)) {
        net.wait_online().await;
        let result = self.check(net, &mut report).await;
        report(match result {
            Ok(passed) => Event::Finished(passed),
            Err(event) => event,
        });
    }

    async fn check(
        &self,
        net: &Network<'_>,
        report: &mut impl FnMut(Event),
    ) -> Result<bool, Event> {
        let Some(Config::Static {
            address,
            gateway: Some(gateway),
            dns: Some(dns),
        }) = net.config()
        else {
            return Err(Event::InvalidLease);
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
            return Err(Event::InvalidLease);
        }
        report(Event::Lease { gateway, dns });
        let mut passed = self.gateway(net, gateway, report).await?;
        for (service, name) in [(Service::Http, self.http), (Service::Ntp, self.ntp)] {
            let addresses = stage(net.timeout(5000, net.resolve_pair(name)).await)?;
            report(Event::Dns(service, addresses.map(|(ip, _)| ip)));
            let Some((ip, alternate)) = addresses else {
                passed = false;
                continue;
            };
            match service {
                Service::Http => {
                    let status = stage(net.timeout(7000, self.head(net, ip)).await)?.flatten();
                    report(Event::Http(status));
                    passed &= matches!(status, Some(200..=399));
                }
                Service::Ntp => {
                    passed &= self.ntp(net, ip, alternate, report).await?;
                }
            }
        }
        Ok(passed)
    }

    async fn gateway(
        &self,
        net: &Network<'_>,
        gateway: Ipv4Addr,
        report: &mut impl FnMut(Event),
    ) -> Result<bool, Event> {
        let generation = net.generation();
        let handle = net
            .stack
            .borrow_mut()
            .echo
            .take()
            .ok_or(Event::EchoUnavailable)?;
        let _echo = Echo { net, handle };
        if !send_echo(
            net.stack.borrow_mut().sockets.get_mut(handle),
            gateway,
            self.nonce,
        ) {
            return Err(Event::EchoUnavailable);
        }
        // smoltcp retains an on-link echo until it has resolved the next hop.
        let arp = net.until(generation, |stack| {
            if stack.sockets.get::<icmp::Socket>(handle).send_queue() == 0 {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        });
        let sent = stage(net.timeout(4000, arp).await)?.is_some();
        report(Event::GatewayArp(sent));
        if !sent {
            return Ok(false);
        }
        let reply = net.until(generation, |stack| {
            let socket = stack.sockets.get_mut::<icmp::Socket>(handle);
            if socket.recv().is_ok_and(|(bytes, source)| {
                source == gateway.into() && echo_reply(bytes, self.nonce)
            }) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        });
        let received = stage(net.timeout(3000, reply).await)?.is_some();
        report(Event::Ping(received));
        Ok(received)
    }

    async fn head(&self, net: &Network<'_>, ip: Ipv4Addr) -> Result<Option<u16>, IoError> {
        if self.http.is_empty()
            || !self
                .http
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err(IoError::InvalidName);
        }
        let mut stream = net.tcp_connect(ip, 80).await?;
        for part in [
            "HEAD / HTTP/1.1\r\nHost: ",
            self.http,
            "\r\nConnection: close\r\n\r\n",
        ] {
            stream.write_all(part.as_bytes()).await?;
        }
        let mut line = [0; 128];
        let mut used = 0;
        while used < line.len() {
            let n = stream.read(&mut line[used..]).await?;
            if n == 0 {
                break;
            }
            used += n;
            if let Some(end) = line[..used].windows(2).position(|s| s == b"\r\n") {
                return Ok(http_status(&line[..end]));
            }
        }
        Ok(None)
    }

    async fn ntp(
        &self,
        net: &Network<'_>,
        first: Ipv4Addr,
        alternate: Option<Ipv4Addr>,
        report: &mut impl FnMut(Event),
    ) -> Result<bool, Event> {
        let generation = net.generation();
        let mut nonce = self.nonce.max(1);
        for ip in [first, alternate.unwrap_or(first)] {
            let result = ntp_attempt(net, ip, nonce).await;
            if net.generation() != generation {
                return Err(Event::LeaseChanged);
            }
            report(Event::Ntp { ip, result });
            match result {
                Ok(()) => return Ok(true),
                Err(NtpError::NoReply | NtpError::UnexpectedSource | NtpError::OriginMismatch) => {
                    nonce = nonce.wrapping_add(1).max(1);
                }
                Err(_) => return Ok(false),
            }
        }
        Ok(false)
    }
}

async fn ntp_attempt(net: &Network<'_>, ip: Ipv4Addr, nonce: u64) -> Result<(), NtpError> {
    let mut socket = net.udp_bind(0).map_err(NtpError::Bind)?;
    let mut packet = [0; 48];
    packet[0] = 0x23;
    packet[40..].copy_from_slice(&nonce.to_be_bytes());
    net.timeout(2000, socket.send_to(&packet, (ip, 123)))
        .await
        .map_err(NtpError::Send)?;

    // Start the reply deadline only after driver acceptance. A stray or stale
    // datagram must not consume the opportunity to receive the real answer.
    let mut last = NtpError::NoReply;
    let reply = socket.receive(|bytes, from| {
        if from != (ip, 123) {
            if last == NtpError::NoReply {
                last = NtpError::UnexpectedSource;
            }
            return Poll::Pending;
        }
        match ntp_reply(bytes, nonce) {
            Err(error @ (NtpError::InvalidHeader | NtpError::OriginMismatch)) => {
                last = error;
                Poll::Pending
            }
            result => Poll::Ready(Ok(result)),
        }
    });
    match net.timeout(5000, reply).await {
        Ok(result) => result,
        Err(IoError::Timeout) => Err(last),
        Err(error) => Err(NtpError::Receive(error)),
    }
}

fn stage<T>(result: Result<T, IoError>) -> Result<Option<T>, Event> {
    match result {
        Err(IoError::LeaseChanged) => Err(Event::LeaseChanged),
        other => Ok(other.ok()),
    }
}

struct Echo<'n, 'a> {
    net: &'n Network<'a>,
    handle: SocketHandle,
}
impl Drop for Echo<'_, '_> {
    fn drop(&mut self) {
        // Also cancel queued requests if ARP failed or the check was cancelled.
        self.net.stack.borrow_mut().sockets.remove(self.handle);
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

fn ntp_reply(bytes: &[u8], nonce: u64) -> Result<(), NtpError> {
    if bytes.len() < 48 || !matches!(bytes[0] & 0x3f, 0x1c | 0x24) {
        return Err(NtpError::InvalidHeader);
    }
    if bytes[24..32] != nonce.to_be_bytes() {
        return Err(NtpError::OriginMismatch);
    }
    // Only honor a server refusal after matching this request's origin.
    if bytes[1] == 0 {
        return Err(NtpError::KissOfDeath([
            bytes[12], bytes[13], bytes[14], bytes[15],
        ]));
    }
    if bytes[0] >> 6 == 3 {
        return Err(NtpError::Unsynchronized);
    }
    if bytes[1] > 15 {
        return Err(NtpError::InvalidStratum(bytes[1]));
    }
    if bytes[40..48] == [0; 8] {
        return Err(NtpError::ZeroTransmit);
    }
    Ok(())
}
