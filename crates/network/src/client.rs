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
    pending: [Cell<u32>; crate::MAX_UDP],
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
            pending: [const { Cell::new(0) }; crate::MAX_UDP],
        }
    }

    pub(crate) fn confirm_send(&self, id: u32) {
        for pending in &self.pending {
            if pending.get() == id {
                pending.set(0);
                break;
            }
        }
    }

    fn reserve<const N: usize>(
        &self,
        pool: &mut crate::Pool<N>,
        mut port: u16,
    ) -> Result<(usize, u16), IoError> {
        let index = pool
            .ports
            .iter()
            .position(|&p| p == 0)
            .ok_or(IoError::Busy)?;
        if pool.handles[index].is_none() || (port != 0 && pool.ports.contains(&port)) {
            return Err(IoError::Busy);
        }
        if port == 0 {
            loop {
                let next = self.next_port.get();
                self.next_port.set(next.wrapping_add(1));
                port = 49152 | next;
                if !pool.ports.contains(&port) {
                    break;
                }
            }
        }
        pool.ports[index] = port;
        Ok((index, port))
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

    /// First usable A record and an optional distinct fallback from this reply.
    pub async fn resolve_pair(&self, name: &str) -> Result<(Ipv4Addr, Option<Ipv4Addr>), IoError> {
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

    fn tcp_slot(&self, port: u16) -> Result<(TcpStream<'_, 'a>, u16), IoError> {
        self.config().ok_or(IoError::Offline)?;
        let (index, local) = self.reserve(&mut self.stack.borrow_mut().tcp, port)?;
        Ok((
            TcpStream {
                net: self,
                generation: self.generation(),
                index,
            },
            local,
        ))
    }

    pub async fn tcp_connect(&self, ip: Ipv4Addr, port: u16) -> Result<TcpStream<'_, 'a>, IoError> {
        let (stream, local) = self.tcp_slot(0)?;
        {
            let mut stack = self.stack.borrow_mut();
            let (socket, cx) = stack.tcp_at(stream.index);
            socket
                .connect(cx, (ip, port), local)
                .map_err(|_| IoError::InvalidEndpoint)?;
        }
        stream.established().await
    }

    /// One connection per listener. The accepted stream keeps the slot and port.
    pub fn tcp_listen(&self, port: u16) -> Result<TcpListener<'_, 'a>, IoError> {
        if port == 0 {
            return Err(IoError::InvalidEndpoint);
        }
        let (stream, _) = self.tcp_slot(port)?;
        self.stack
            .borrow_mut()
            .tcp_at(stream.index)
            .0
            .listen(port)
            .map_err(|_| IoError::InvalidEndpoint)?;
        Ok(TcpListener(stream))
    }

    /// Port zero selects an unused ephemeral port.
    pub fn udp_bind(&self, port: u16) -> Result<UdpSocket<'_, 'a>, IoError> {
        self.config().ok_or(IoError::Offline)?;
        let (index, port) = self.reserve(&mut self.stack.borrow_mut().udp, port)?;
        let socket = UdpSocket {
            net: self,
            generation: self.generation(),
            index,
        };
        self.stack
            .borrow_mut()
            .udp_at(index)
            .bind(port)
            .map_err(|_| IoError::InvalidEndpoint)?;
        Ok(socket)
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

pub struct TcpListener<'n, 'a>(TcpStream<'n, 'a>);

impl<'n, 'a> TcpListener<'n, 'a> {
    pub async fn accept(self) -> Result<TcpStream<'n, 'a>, IoError> {
        self.0.established().await
    }
}

/// Exclusive TCP socket. Dropping aborts the stream; flush before dropping
/// when the peer must acknowledge all bytes.
pub struct TcpStream<'n, 'a> {
    net: &'n Network<'a>,
    generation: u64,
    index: usize,
}
impl TcpStream<'_, '_> {
    async fn established(self) -> Result<Self, IoError> {
        self.net
            .until(self.generation, |stack| {
                let socket = stack.tcp_at(self.index).0;
                if socket.may_send() {
                    Poll::Ready(Ok(()))
                } else if socket.is_open() {
                    Poll::Pending
                } else {
                    Poll::Ready(Err(IoError::Closed))
                }
            })
            .await?;
        Ok(self)
    }

    /// Flush queued bytes and complete a FIN exchange. Bound this with timeout
    /// when the peer might keep its half open indefinitely.
    pub async fn close(mut self) -> Result<(), IoError> {
        self.flush().await?;
        self.net.stack.borrow_mut().tcp_at(self.index).0.close();
        self.net
            .until(self.generation, |stack| {
                if stack.tcp_at(self.index).0.is_open() {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(()))
                }
            })
            .await
    }
    /// Queue all bytes, waiting for space as necessary. A cancelled write may
    /// have queued a prefix; do not retry the whole request on the same stream.
    pub async fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), IoError> {
        self.net
            .until(self.generation, |stack| {
                let sent = stack
                    .tcp_at(self.index)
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
                let socket = stack.tcp_at(self.index).0;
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
                match stack.tcp_at(self.index).0.recv_slice(out) {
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
        let mut stack = self.net.stack.borrow_mut();
        stack.tcp_at(self.index).0.abort();
        stack.tcp.ports[self.index] = 0;
    }
}

pub struct UdpSocket<'n, 'a> {
    net: &'n Network<'a>,
    generation: u64,
    index: usize,
}
impl UdpSocket<'_, '_> {
    /// Wait for device acceptance, not remote delivery. Cancelling after enqueue
    /// cannot recall a datagram that the stack has already handed to the driver.
    pub async fn send_to(&mut self, bytes: &[u8], remote: (Ipv4Addr, u16)) -> Result<(), IoError> {
        // The payload queue cannot distinguish a zero-byte datagram from an empty
        // queue. Carry a local-only token through ARP and TX backpressure instead.
        let mut meta = udp::UdpMetadata::from(remote);
        let id = self.net.next_id.get();
        self.net.next_id.set(id.wrapping_add(1).max(1));
        meta.meta.id = id;
        let pending = &self.net.pending[self.index];
        self.net
            .until(self.generation, |stack| {
                let socket = stack.udp_at(self.index);
                if bytes.len() > socket.payload_send_capacity() {
                    return Poll::Ready(Err(IoError::Truncated));
                }
                match socket.send_slice(bytes, meta) {
                    Ok(()) => {
                        pending.set(id);
                        Poll::Ready(Ok(()))
                    }
                    Err(udp::SendError::BufferFull) => Poll::Pending,
                    Err(udp::SendError::Unaddressable) => {
                        Poll::Ready(Err(IoError::InvalidEndpoint))
                    }
                }
            })
            .await?;
        self.net
            .until(self.generation, |_| {
                if pending.get() == 0 {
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
                let Ok((bytes, meta)) = stack.udp_at(self.index).recv() else {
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
        let mut stack = self.net.stack.borrow_mut();
        stack.udp_at(self.index).close();
        stack.udp.ports[self.index] = 0;
        self.net.pending[self.index].set(0);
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
