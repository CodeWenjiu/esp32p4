//! Session-scoped, allocation-free clients. Only the runner drives the device.
use crate::{Config, DnsQueryType, Instant, Progress, Stack, State, dns, tcp, udp};
use core::{
    cell::{Cell, RefCell},
    future::poll_fn,
    net::Ipv4Addr,
    pin::pin,
    task::Poll,
};
use smoltcp::wire::IpAddress;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoError {
    Offline,
    LeaseChanged,
    Busy,
    NoDns,
    InvalidName,
    NoAnswer,
    InvalidEndpoint,
    Closed,
    Truncated,
    Timeout,
}

/// Borrowed by the application passed to [`crate::run_with`]. No handle can
/// outlive the runner, and no client borrows a socket across a suspension.
pub struct Network<'a> {
    pub(crate) stack: RefCell<Stack<'a>>,
    pub(crate) progress: Cell<Progress>,
    next_port: Cell<u16>,
    next_id: Cell<u32>,
    pub(crate) sent_id: Cell<u32>,
    tcp_taken: Cell<bool>,
    udp_taken: Cell<bool>,
}

impl<'a> Network<'a> {
    pub(crate) fn new(stack: Stack<'a>, now: Instant) -> Self {
        Self {
            stack: RefCell::new(stack),
            progress: Cell::new(Progress {
                now,
                state_for_ms: 0,
                rx: Default::default(),
                tx: Default::default(),
            }),
            next_port: Cell::new(now.total_millis() as u16),
            next_id: Cell::new(1),
            sent_id: Cell::new(0),
            tcp_taken: Cell::new(false),
            udp_taken: Cell::new(false),
        }
    }

    fn port(&self) -> u16 {
        let next = self.next_port.get();
        self.next_port.set(next.wrapping_add(1));
        49152 | next
    }

    pub fn progress(&self) -> Progress {
        self.progress.get()
    }
    pub fn config(&self) -> Option<Config> {
        self.stack.borrow().config()
    }

    pub async fn wait_online(&self) -> Ipv4Addr {
        poll_fn(|_| match self.stack.borrow().state() {
            State::Configuring => Poll::Pending,
            State::Online(ip) => Poll::Ready(ip),
        })
        .await
    }

    pub fn state(&self) -> State {
        self.stack.borrow().state()
    }

    /// Wait for a lease change or the next periodic status check, whichever comes first.
    pub async fn wait_for_update(&self, max_ms: u64) {
        let generation = self.generation();
        let start = self.progress().now;
        poll_fn(|_| {
            if self.generation() != generation
                || (self.progress().now - start).total_millis() >= max_ms
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    /// Bound an entire operation, including any partial reads/writes. Expiry
    /// drops the future, not the device. A lease change also cancels the operation.
    /// Data already accepted is not rolled back.
    pub async fn timeout<T>(
        &self,
        ms: u64,
        operation: impl Future<Output = Result<T, IoError>>,
    ) -> Result<T, IoError> {
        let start = self.progress().now;
        let generation = self.generation();
        let mut operation = pin!(operation);
        poll_fn(|cx| {
            if self.generation() != generation {
                Poll::Ready(Err(IoError::LeaseChanged))
            } else if (self.progress().now - start).total_millis() >= ms {
                Poll::Ready(Err(IoError::Timeout))
            } else {
                operation.as_mut().poll(cx)
            }
        })
        .await
    }

    pub(crate) fn generation(&self) -> u64 {
        self.stack.borrow().generation
    }

    // run_with polls the application after every bounded device poll, including
    // idle rounds. Socket futures do not need their own wakers or timer tasks.
    pub(crate) async fn until<T>(
        &self,
        generation: u64,
        mut f: impl FnMut(&mut Stack<'_>) -> Poll<Result<T, IoError>>,
    ) -> Result<T, IoError> {
        poll_fn(|_| {
            let mut stack = self.stack.borrow_mut();
            if stack.generation != generation {
                return Poll::Ready(Err(IoError::LeaseChanged));
            }
            f(&mut stack)
        })
        .await
    }

    /// Resolve one IPv4 address using this lease's DNS server.
    pub async fn resolve(&self, name: &str) -> Result<Ipv4Addr, IoError> {
        self.resolve_pair(name).await.map(|(first, _)| first)
    }

    pub(crate) async fn resolve_pair(
        &self,
        name: &str,
    ) -> Result<(Ipv4Addr, Option<Ipv4Addr>), IoError> {
        if !matches!(
            self.config().ok_or(IoError::Offline)?,
            Config::Static { dns: Some(_), .. }
        ) {
            return Err(IoError::NoDns);
        }
        let handle = {
            let mut stack = self.stack.borrow_mut();
            let (socket, cx) = stack.dns();
            socket
                .start_query(cx, name, DnsQueryType::A)
                .map_err(|err| match err {
                    dns::StartQueryError::NoFreeSlot => IoError::Busy,
                    _ => IoError::InvalidName,
                })?
        };
        let mut query = Query {
            net: self,
            pending: Some(handle),
        };
        self.until(self.generation(), |stack| {
            let result = stack.dns().0.get_query_result(handle);
            if matches!(result, Err(dns::GetQueryResultError::Pending)) {
                return Poll::Pending;
            }
            // smoltcp already releases both successful and failed queries.
            query.pending = None;
            Poll::Ready(
                result
                    .ok()
                    .and_then(|answers| {
                        let mut ips = answers.iter().filter_map(|&ip| {
                            let IpAddress::Ipv4(addr) = ip;
                            (ip.is_unicast() && !addr.is_loopback()).then_some(addr)
                        });
                        let first = ips.next()?;
                        Some((first, ips.find(|&ip| ip != first)))
                    })
                    .ok_or(IoError::NoAnswer),
            )
        })
        .await
    }

    pub async fn tcp_connect(&self, ip: Ipv4Addr, port: u16) -> Result<TcpStream<'_, 'a>, IoError> {
        if self.tcp_taken.get() {
            return Err(IoError::Busy);
        }
        self.config().ok_or(IoError::Offline)?;
        {
            let mut stack = self.stack.borrow_mut();
            let (socket, cx) = stack.tcp();
            socket
                .connect(cx, (ip, port), self.port())
                .map_err(|_| IoError::InvalidEndpoint)?;
        }
        self.tcp_taken.set(true);
        let stream = TcpStream {
            net: self,
            generation: self.generation(),
        };
        self.until(stream.generation, |stack| {
            let socket = stack.tcp().0;
            if socket.may_send() {
                Poll::Ready(Ok(()))
            } else if socket.is_open() {
                Poll::Pending
            } else {
                Poll::Ready(Err(IoError::Closed))
            }
        })
        .await?;
        Ok(stream)
    }

    /// Bind the single UDP socket. Port zero selects an ephemeral port.
    pub fn udp_bind(&self, port: u16) -> Result<UdpSocket<'_, 'a>, IoError> {
        if self.udp_taken.get() {
            return Err(IoError::Busy);
        }
        self.config().ok_or(IoError::Offline)?;
        let port = if port == 0 { self.port() } else { port };
        self.stack
            .borrow_mut()
            .udp()
            .bind(port)
            .map_err(|_| IoError::InvalidEndpoint)?;
        self.udp_taken.set(true);
        Ok(UdpSocket {
            net: self,
            generation: self.generation(),
        })
    }
}

struct Query<'n, 'a> {
    net: &'n Network<'a>,
    pending: Option<dns::QueryHandle>,
}
impl Drop for Query<'_, '_> {
    fn drop(&mut self) {
        if let Some(handle) = self.pending.take() {
            self.net.stack.borrow_mut().dns().0.cancel_query(handle);
        }
    }
}

/// Exclusive TCP socket. Dropping aborts the stream; flush before dropping
/// when the peer must acknowledge all bytes.
pub struct TcpStream<'n, 'a> {
    net: &'n Network<'a>,
    generation: u64,
}
impl TcpStream<'_, '_> {
    /// Queue all bytes, waiting for space as necessary. A cancelled write may
    /// have queued a prefix; do not retry the whole request on the same stream.
    pub async fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), IoError> {
        self.net
            .until(self.generation, |stack| {
                let sent = stack
                    .tcp()
                    .0
                    .send_slice(bytes)
                    .map_err(|_| IoError::Closed)?;
                bytes = &bytes[sent..];
                if bytes.is_empty() {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })
            .await
    }

    pub async fn flush(&mut self) -> Result<(), IoError> {
        self.net
            .until(self.generation, |stack| {
                let socket = stack.tcp().0;
                if !socket.may_send() {
                    Poll::Ready(Err(IoError::Closed))
                } else if socket.send_queue() == 0 {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })
            .await
    }

    /// For a nonempty buffer, zero means orderly end of stream, not idle.
    pub async fn read(&mut self, out: &mut [u8]) -> Result<usize, IoError> {
        self.net
            .until(self.generation, |stack| {
                if out.is_empty() {
                    return Poll::Ready(Ok(0));
                }
                match stack.tcp().0.recv_slice(out) {
                    Ok(0) => Poll::Pending,
                    Ok(n) => Poll::Ready(Ok(n)),
                    Err(tcp::RecvError::Finished) => Poll::Ready(Ok(0)),
                    Err(tcp::RecvError::InvalidState) => Poll::Ready(Err(IoError::Closed)),
                }
            })
            .await
    }
}
impl Drop for TcpStream<'_, '_> {
    fn drop(&mut self) {
        self.net.stack.borrow_mut().tcp().0.abort();
        self.net.tcp_taken.set(false);
    }
}

pub struct UdpSocket<'n, 'a> {
    net: &'n Network<'a>,
    generation: u64,
}
impl UdpSocket<'_, '_> {
    /// Wait for device acceptance, not remote delivery. Cancelling after enqueue
    /// cannot recall a datagram that the stack has already handed to the driver.
    pub async fn send_to(&mut self, bytes: &[u8], remote: (Ipv4Addr, u16)) -> Result<(), IoError> {
        // The payload queue cannot distinguish a zero-byte datagram from an empty
        // queue. Carry a local-only token through ARP and TX backpressure instead.
        let mut meta = udp::UdpMetadata::from(remote);
        let id = self.net.next_id.get();
        meta.meta.id = id;
        self.net
            .until(self.generation, |stack| {
                let socket = stack.udp();
                if bytes.len() > socket.payload_send_capacity() {
                    return Poll::Ready(Err(IoError::Truncated));
                }
                match socket.send_slice(bytes, meta) {
                    Ok(()) => Poll::Ready(Ok(())),
                    Err(udp::SendError::BufferFull) => Poll::Pending,
                    Err(udp::SendError::Unaddressable) => {
                        Poll::Ready(Err(IoError::InvalidEndpoint))
                    }
                }
            })
            .await?;
        self.net.next_id.set(id.wrapping_add(1).max(1));
        self.net
            .until(self.generation, |_| {
                if self.net.sent_id.get() == id {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })
            .await
    }

    pub async fn recv_from(&mut self, out: &mut [u8]) -> Result<(usize, (Ipv4Addr, u16)), IoError> {
        self.receive(|bytes, from| {
            let Some(dst) = out.get_mut(..bytes.len()) else {
                return Poll::Ready(Err(IoError::Truncated));
            };
            dst.copy_from_slice(bytes);
            Poll::Ready(Ok((bytes.len(), from)))
        })
        .await
    }

    pub(crate) async fn receive<T>(
        &mut self,
        mut consume: impl FnMut(&[u8], (Ipv4Addr, u16)) -> Poll<Result<T, IoError>>,
    ) -> Result<T, IoError> {
        self.net
            .until(self.generation, |stack| {
                let Ok((bytes, meta)) = stack.udp().recv() else {
                    return Poll::Pending;
                };
                let IpAddress::Ipv4(ip) = meta.endpoint.addr;
                consume(bytes, (ip, meta.endpoint.port))
            })
            .await
    }
}
impl Drop for UdpSocket<'_, '_> {
    fn drop(&mut self) {
        self.net.stack.borrow_mut().udp().close();
        self.net.udp_taken.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Buffers, Ipv4Cidr, Slots};
    use core::task::{Context, Waker};

    #[test]
    fn renewal_preserves_clients_but_reacquiring_the_same_lease_invalidates_them() {
        let now = Instant::from_millis(0);
        let config = Config::Static {
            address: Ipv4Cidr::new(Ipv4Addr::new(192, 0, 2, 1), 24),
            gateway: None,
            dns: Some(Ipv4Addr::new(192, 0, 2, 2)),
        };
        let mut slots = Slots::new();
        let mut buffers = Buffers::new();
        let stack = Stack::new([2; 6], 1, now, config, &mut slots, &mut buffers).unwrap();
        let net = Network::new(stack, now);
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut socket = net.udp_bind(9000).unwrap();
            let mut data = [0; 32];
            let mut recv = pin!(socket.recv_from(&mut data));
            let mut lookup = pin!(net.resolve("example.test"));
            assert!(lookup.as_mut().poll(&mut cx).is_pending());
            assert!(recv.as_mut().poll(&mut cx).is_pending());
            net.stack.borrow_mut().apply(Some(config)).unwrap();
            assert!(lookup.as_mut().poll(&mut cx).is_pending());
            assert!(recv.as_mut().poll(&mut cx).is_pending());
            net.stack.borrow_mut().apply(None).unwrap();
            net.stack.borrow_mut().apply(Some(config)).unwrap();
            assert_eq!(
                lookup.poll(&mut cx),
                Poll::Ready(Err(IoError::LeaseChanged))
            );
            assert_eq!(recv.poll(&mut cx), Poll::Ready(Err(IoError::LeaseChanged)));
        }
        let _socket = net.udp_bind(9000).unwrap();
        let first = pin!(net.resolve("one.test"));
        let second = pin!(net.resolve("two.test"));
        assert!(first.poll(&mut cx).is_pending());
        assert!(second.poll(&mut cx).is_pending());
    }
}
