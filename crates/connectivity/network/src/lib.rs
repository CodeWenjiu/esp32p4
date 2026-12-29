//! Heapless IPv4 over one Ethernet interface. Use [`run_with`] for an async
//! application, [`run`] for raw sockets, or drive [`Stack`] directly.
#![no_std]
#![forbid(unsafe_code)]

mod client;
pub mod diagnostics;
pub mod http;
pub mod ntp;
mod port;
mod runner;

pub use client::{IoError, Network, TcpListener, TcpStream, UdpSocket};
pub use runner::{Counters, Device, Exit, Progress, Session, run, run_with};

use core::net::Ipv4Addr;
use port::{Output, Port};
use smoltcp::{
    iface::{self, Context, Interface, SocketHandle, SocketSet, SocketStorage},
    socket::{dhcpv4, icmp},
    wire::{EthernetAddress, IpAddress, IpCidr},
};
pub use smoltcp::{
    socket::{dns, tcp, udp},
    time::Instant,
    wire::{DnsQueryType, Ipv4Cidr},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Config {
    Dhcp,
    Static {
        address: Ipv4Cidr,
        gateway: Option<Ipv4Addr>,
        dns: Option<Ipv4Addr>,
    },
}

/// Address assignment, not a guarantee of reachability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Configuring,
    Online(Ipv4Addr),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidMac,
    InvalidAddress,
    InvalidFrame,
    TxPending,
    RouteFull,
}

const MAX_TCP: usize = 4;
const MAX_UDP: usize = 2;
const SLOT_COUNT: usize = 3 + MAX_TCP + MAX_UDP;

pub struct Slots<'a>([SocketStorage<'a>; SLOT_COUNT]);

impl Slots<'_> {
    pub const fn new() -> Self {
        Self([const { SocketStorage::EMPTY }; SLOT_COUNT])
    }
}

impl Default for Slots<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Smallest pool for a single TCP stream and a single UDP endpoint.
pub type Buffers = Resources<1, 1>;

/// Caller-owned packet storage. TCP and UDP capacities are independent;
/// only the selected socket buffers are allocated, without a heap.
/// `TCP_RX` is the receive window in bytes per TCP socket (default: two MSS).
pub struct Resources<const TCP: usize, const UDP: usize, const TCP_RX: usize = 2920> {
    output: Output,
    queries: [Option<dns::DnsQuery>; 2],
    echo_rx: [u8; 16],
    echo_tx: [u8; 16],
    echo_rx_meta: [icmp::PacketMetadata; 1],
    echo_tx_meta: [icmp::PacketMetadata; 1],
    tcp: [TcpBuffers<TCP_RX>; TCP],
    udp: [UdpBuffers; UDP],
}

struct TcpBuffers<const TCP_RX: usize> {
    rx: [u8; TCP_RX],
    tx: [u8; 2920],
}

struct UdpBuffers {
    rx: [u8; 1472],
    tx: [u8; 1472],
    rx_meta: [udp::PacketMetadata; 2],
    tx_meta: [udp::PacketMetadata; 2],
}

impl<const TCP: usize, const UDP: usize, const TCP_RX: usize> Resources<TCP, UDP, TCP_RX> {
    pub const fn new() -> Self {
        const { assert!(TCP > 0 && TCP <= MAX_TCP && UDP > 0 && UDP <= MAX_UDP && TCP_RX > 0) };
        Self {
            output: Output::new(),
            queries: [const { None }; 2],
            echo_rx: [0; 16],
            echo_tx: [0; 16],
            echo_rx_meta: [icmp::PacketMetadata::EMPTY],
            echo_tx_meta: [icmp::PacketMetadata::EMPTY],
            tcp: [const {
                TcpBuffers {
                    rx: [0; TCP_RX],
                    tx: [0; 2920],
                }
            }; TCP],
            udp: [const {
                UdpBuffers {
                    rx: [0; 1472],
                    tx: [0; 1472],
                    rx_meta: [udp::PacketMetadata::EMPTY; 2],
                    tx_meta: [udp::PacketMetadata::EMPTY; 2],
                }
            }; UDP],
        }
    }
}
impl<const TCP: usize, const UDP: usize, const TCP_RX: usize> Default
    for Resources<TCP, UDP, TCP_RX>
{
    fn default() -> Self {
        Self::new()
    }
}

struct Pool<const N: usize> {
    handles: [Option<SocketHandle>; N],
    // Keep the reservation until the owner drops, even if a lease is lost.
    ports: [u16; N],
}

impl<const N: usize> Pool<N> {
    fn new(handles: impl Iterator<Item = SocketHandle>) -> Self {
        let mut pool = Self {
            handles: [None; N],
            ports: [0; N],
        };
        for (slot, handle) in pool.handles.iter_mut().zip(handles) {
            *slot = Some(handle);
        }
        pool
    }

    fn handle(&self, index: usize) -> SocketHandle {
        self.handles[index].expect("reserved socket")
    }
}

pub struct Stack<'a> {
    iface: Interface,
    sockets: SocketSet<'a>,
    dhcp: Option<SocketHandle>,
    udp: Pool<MAX_UDP>,
    tcp: Pool<MAX_TCP>,
    dns: SocketHandle,
    echo: Option<SocketHandle>,
    // Detached only while the runner owns a frame for asynchronous transmission.
    output: Option<&'a mut Output>,
    active: Option<Config>,
    generation: u64,
}

impl<'a> Stack<'a> {
    /// Use a fresh unpredictable seed for each real session. The caller owns
    /// the time source, link and retry policy.
    pub fn new<const TCP: usize, const UDP: usize, const TCP_RX: usize>(
        mac: [u8; 6],
        seed: u64,
        now: Instant,
        config: Config,
        slots: &'a mut Slots<'a>,
        buffers: &'a mut Resources<TCP, UDP, TCP_RX>,
    ) -> Result<Self, Error> {
        let mac = EthernetAddress(mac);
        if !mac.is_unicast() || mac.0 == [0; 6] {
            return Err(Error::InvalidMac);
        }
        let mut settings = iface::Config::new(mac.into());
        settings.random_seed = seed;
        buffers.output.len = 0;
        buffers.output.id = 0;
        buffers.queries.fill_with(|| None);
        let iface = Interface::new(
            settings,
            &mut Port {
                rx: None,
                tx: &mut buffers.output,
            },
            now,
        );
        slots.0.fill_with(|| SocketStorage::EMPTY);
        let mut sockets = SocketSet::new(&mut slots.0[..3 + TCP + UDP]);
        let dhcp = (config == Config::Dhcp).then(|| sockets.add(dhcpv4::Socket::new()));
        let dns = sockets.add(dns::Socket::new(&[], &mut buffers.queries[..]));
        let echo = sockets.add(icmp::Socket::new(
            icmp::PacketBuffer::new(&mut buffers.echo_rx_meta[..], &mut buffers.echo_rx[..]),
            icmp::PacketBuffer::new(&mut buffers.echo_tx_meta[..], &mut buffers.echo_tx[..]),
        ));
        let udp = Pool::new(buffers.udp.iter_mut().map(|buf| {
            sockets.add(udp::Socket::new(
                udp::PacketBuffer::new(&mut buf.rx_meta[..], &mut buf.rx[..]),
                udp::PacketBuffer::new(&mut buf.tx_meta[..], &mut buf.tx[..]),
            ))
        }));
        let tcp = Pool::new(buffers.tcp.iter_mut().map(|buf| {
            sockets.add(tcp::Socket::new(
                tcp::SocketBuffer::new(&mut buf.rx[..]),
                tcp::SocketBuffer::new(&mut buf.tx[..]),
            ))
        }));
        let mut stack = Self {
            iface,
            sockets,
            dhcp,
            udp,
            tcp,
            dns,
            echo: Some(echo),
            output: Some(&mut buffers.output),
            active: None,
            generation: 0,
        };
        if config != Config::Dhcp {
            stack.apply(Some(config))?;
        }
        Ok(stack)
    }

    fn apply(&mut self, config: Option<Config>) -> Result<(), Error> {
        if config == self.active {
            return Ok(());
        }
        // A lease lost and reacquired with identical values is still a new session.
        self.generation = self.generation.wrapping_add(1);
        if self.active.is_some() {
            for &handle in self.tcp.handles.iter().flatten() {
                self.sockets.get_mut::<tcp::Socket>(handle).abort();
            }
            for &handle in self.udp.handles.iter().flatten() {
                self.sockets.get_mut::<udp::Socket>(handle).close();
            }
            self.tx_done();
        }
        self.active = None;
        self.iface.update_ip_addrs(|ips| ips.clear());
        self.iface.routes_mut().remove_default_ipv4_route();
        self.dns().0.update_servers(&[]);
        if let Some(Config::Static {
            address,
            gateway,
            dns,
        }) = config
        {
            if !IpAddress::Ipv4(address.address()).is_unicast()
                || gateway
                    .into_iter()
                    .chain(dns)
                    .any(|ip| !IpAddress::Ipv4(ip).is_unicast())
            {
                return Err(Error::InvalidAddress);
            }
            if let Some(router) = gateway {
                self.iface
                    .routes_mut()
                    .add_default_ipv4_route(router)
                    .map_err(|_| Error::RouteFull)?;
            }
            self.iface.update_ip_addrs(|ips| {
                ips.push(IpCidr::Ipv4(address)).expect("one IPv4 slot");
            });
            if let Some(ip) = dns {
                self.dns().0.update_servers(&[IpAddress::Ipv4(ip)]);
            }
            self.active = config;
        }
        Ok(())
    }

    /// At most one incoming and one outgoing frame per call. A rejected RX
    /// stays with the caller until the current TX has been handed off.
    pub fn poll(&mut self, now: Instant, rx: Option<&[u8]>) -> Result<(), Error> {
        let output = self.output.as_deref_mut().ok_or(Error::TxPending)?;
        if let Some(frame) = rx {
            if !(14..=port::MTU).contains(&frame.len()) {
                return Err(Error::InvalidFrame);
            }
            if output.len != 0 {
                return Err(Error::TxPending);
            }
        }
        self.iface
            .poll(now, &mut Port { rx, tx: output }, &mut self.sockets);
        if let Some(handle) = self.dhcp {
            let config = match self.sockets.get_mut::<dhcpv4::Socket>(handle).poll() {
                None => return Ok(()),
                Some(dhcpv4::Event::Deconfigured) => None,
                Some(dhcpv4::Event::Configured(lease)) => Some(Config::Static {
                    address: lease.address,
                    gateway: lease.router,
                    dns: lease.dns_servers.first().copied(),
                }),
            };
            self.apply(config)?;
        }
        Ok(())
    }

    /// Next protocol timer deadline. Also poll on RX, TX completion or socket activity.
    pub fn poll_at(&mut self, now: Instant) -> Option<Instant> {
        self.iface.poll_at(now, &self.sockets)
    }
    pub fn config(&self) -> Option<Config> {
        self.active
    }
    pub fn state(&self) -> State {
        match self.active {
            Some(Config::Static { address, .. }) => State::Online(address.address()),
            _ => State::Configuring,
        }
    }
    pub fn tx(&self) -> Option<&[u8]> {
        let output = self.output.as_deref()?;
        (output.len != 0).then(|| &output.bytes[..output.len])
    }
    pub fn tx_done(&mut self) {
        if let Some(output) = self.output.as_deref_mut() {
            output.len = 0;
            output.id = 0;
        }
    }
    pub fn udp(&mut self) -> &mut udp::Socket<'a> {
        self.udp_at(0)
    }
    fn udp_at(&mut self, index: usize) -> &mut udp::Socket<'a> {
        self.sockets.get_mut(self.udp.handle(index))
    }
    pub fn tcp(&mut self) -> (&mut tcp::Socket<'a>, &mut Context) {
        self.tcp_at(0)
    }
    fn tcp_at(&mut self, index: usize) -> (&mut tcp::Socket<'a>, &mut Context) {
        (
            self.sockets.get_mut(self.tcp.handle(index)),
            self.iface.context(),
        )
    }
    pub fn dns(&mut self) -> (&mut dns::Socket<'a>, &mut Context) {
        (self.sockets.get_mut(self.dns), self.iface.context())
    }
}
