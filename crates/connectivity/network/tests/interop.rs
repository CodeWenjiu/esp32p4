use core::net::Ipv4Addr;
use std::collections::VecDeque;

use network::{Buffers, Config, Instant, Ipv4Cidr, Resources, Slots, Stack};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::tcp;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr, Icmpv4Packet, Icmpv4Repr, IpAddress, IpProtocol, Ipv4Address, Ipv4Packet,
    Ipv4Repr, TcpPacket,
};

const A_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const B_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
const A_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const B_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const A_IP_OCTETS: [u8; 4] = [192, 0, 2, 1];
const B_IP_OCTETS: [u8; 4] = [192, 0, 2, 2];

fn config(ip: Ipv4Addr) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(ip, 24),
        gateway: None,
        dns: None,
    }
}

fn new_stack<'a, const TCP_RX: usize>(
    mac: [u8; 6],
    seed: u64,
    ip: Ipv4Addr,
    slots: &'a mut Slots<'a>,
    buffers: &'a mut Resources<1, 1, TCP_RX>,
) -> Stack<'a> {
    Stack::new(
        mac,
        seed,
        Instant::from_millis(0),
        config(ip),
        slots,
        buffers,
    )
    .unwrap()
}

fn with_stack(mac: [u8; 6], seed: u64, ip: Ipv4Addr, f: impl FnOnce(&mut Stack<'_>, Instant)) {
    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut stack = new_stack(mac, seed, ip, &mut slots, &mut buffers);
    f(&mut stack, Instant::from_millis(1_000));
}

fn with_pair(f: impl FnOnce(&mut Stack<'_>, &mut Stack<'_>, Instant)) {
    let mut buffers_a = Buffers::new();
    let mut slots_a = Slots::new();
    let mut buffers_b = Buffers::new();
    let mut slots_b = Slots::new();
    let mut a = new_stack(A_MAC, 1, A_IP, &mut slots_a, &mut buffers_a);
    let mut b = new_stack(B_MAC, 2, B_IP, &mut slots_b, &mut buffers_b);
    f(&mut a, &mut b, Instant::from_millis(1_000));
}

fn take_tx(stack: &mut Stack<'_>, what: &str) -> Vec<u8> {
    let frame = stack
        .tx()
        .unwrap_or_else(|| panic!("missing {what}"))
        .to_vec();
    stack.tx_done();
    frame
}

fn exchange(
    stack: &mut Stack<'_>,
    peer: &mut VecDeque<Vec<u8>>,
    now: Instant,
    rx: Option<Vec<u8>>,
) {
    stack.poll(now, rx.as_deref()).unwrap();
    for _ in 0..8 {
        let Some(frame) = stack.tx() else { break };
        peer.push_back(frame.to_vec());
        stack.tx_done();
    }
    assert!(stack.tx().is_none(), "stack left tx pending");
}

fn pump(a: &mut Stack<'_>, b: &mut Stack<'_>, now: Instant) {
    let mut to_a: VecDeque<Vec<u8>> = VecDeque::new();
    let mut to_b: VecDeque<Vec<u8>> = VecDeque::new();
    for _ in 0..64 {
        let rx = to_a.pop_front();
        exchange(a, &mut to_b, now, rx);
        let rx = to_b.pop_front();
        exchange(b, &mut to_a, now, rx);
    }
    assert!(
        to_a.is_empty() && to_b.is_empty(),
        "frames left undelivered"
    );
}

fn arp_request() -> Vec<u8> {
    let eth = EthernetRepr {
        src_addr: EthernetAddress(A_MAC),
        dst_addr: EthernetAddress(B_MAC),
        ethertype: EthernetProtocol::Arp,
    };
    let arp = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Request,
        source_hardware_addr: EthernetAddress(A_MAC),
        source_protocol_addr: Ipv4Address::new(192, 0, 2, 1),
        target_hardware_addr: EthernetAddress([0; 6]),
        target_protocol_addr: Ipv4Address::new(192, 0, 2, 2),
    };
    let eth_len = eth.buffer_len();
    let mut frame = vec![0u8; eth_len + arp.buffer_len()];
    eth.emit(&mut EthernetFrame::new_unchecked(&mut frame[..eth_len]));
    arp.emit(&mut ArpPacket::new_unchecked(&mut frame[eth_len..]));
    frame
}

fn icmp_echo_request() -> Vec<u8> {
    let caps = ChecksumCapabilities::default();
    let eth = EthernetRepr {
        src_addr: EthernetAddress(A_MAC),
        dst_addr: EthernetAddress(B_MAC),
        ethertype: EthernetProtocol::Ipv4,
    };
    let ip = Ipv4Repr {
        src_addr: Ipv4Address::new(192, 0, 2, 1),
        dst_addr: Ipv4Address::new(192, 0, 2, 2),
        next_header: IpProtocol::Icmp,
        payload_len: Icmpv4Repr::EchoRequest {
            ident: 0x1234,
            seq_no: 7,
            data: b"ping",
        }
        .buffer_len(),
        hop_limit: 64,
    };
    let icmp = Icmpv4Repr::EchoRequest {
        ident: 0x1234,
        seq_no: 7,
        data: b"ping",
    };
    let eth_len = eth.buffer_len();
    let ip_len = ip.buffer_len();
    let mut frame = vec![0u8; eth_len + ip_len + icmp.buffer_len()];
    eth.emit(&mut EthernetFrame::new_unchecked(&mut frame[..eth_len]));
    ip.emit(
        &mut Ipv4Packet::new_unchecked(&mut frame[eth_len..eth_len + ip_len]),
        &caps,
    );
    icmp.emit(
        &mut Icmpv4Packet::new_unchecked(&mut frame[eth_len + ip_len..]),
        &caps,
    );
    frame
}

#[test]
fn arp_and_udp_round_trip() {
    with_pair(|a, b, now| {
        a.udp().bind(40_000).unwrap();
        b.udp().bind(40_001).unwrap();
        a.udp()
            .send_slice(b"ping", (IpAddress::v4(192, 0, 2, 2), 40_001))
            .unwrap();

        a.poll(now, None).unwrap();
        let request = take_tx(a, "ARP request");
        let frame = EthernetFrame::new_checked(request.as_slice()).unwrap();
        assert_eq!(frame.ethertype(), EthernetProtocol::Arp);
        let arp = ArpPacket::new_checked(frame.payload()).unwrap();
        assert_eq!(arp.operation(), ArpOperation::Request);
        assert_eq!(arp.source_hardware_addr(), A_MAC.as_slice());
        assert_eq!(arp.source_protocol_addr(), A_IP_OCTETS.as_slice());
        assert_eq!(arp.target_protocol_addr(), B_IP_OCTETS.as_slice());

        b.poll(now, Some(&request)).unwrap();
        let reply = take_tx(b, "ARP reply");
        let frame = EthernetFrame::new_checked(reply.as_slice()).unwrap();
        assert_eq!(frame.ethertype(), EthernetProtocol::Arp);
        let arp = ArpPacket::new_checked(frame.payload()).unwrap();
        assert_eq!(arp.operation(), ArpOperation::Reply);
        assert_eq!(arp.source_hardware_addr(), B_MAC.as_slice());
        assert_eq!(arp.source_protocol_addr(), B_IP_OCTETS.as_slice());

        a.poll(now, Some(&reply)).unwrap();
        let datagram = take_tx(a, "UDP datagram after ARP");

        b.poll(now, Some(&datagram)).unwrap();
        let mut buf = [0u8; 64];
        let (len, meta) = b.udp().recv_slice(&mut buf).unwrap();
        assert_eq!(&buf[..len], b"ping");
        assert_eq!(meta.endpoint.addr, IpAddress::v4(192, 0, 2, 1));
        assert_eq!(meta.endpoint.port, 40_000);

        b.udp()
            .send_slice(b"pong", (IpAddress::v4(192, 0, 2, 1), 40_000))
            .unwrap();
        b.poll(now, None).unwrap();
        let pong = take_tx(b, "UDP reply datagram");

        a.poll(now, Some(&pong)).unwrap();
        let (len, meta) = a.udp().recv_slice(&mut buf).unwrap();
        assert_eq!(&buf[..len], b"pong");
        assert_eq!(meta.endpoint.addr, IpAddress::v4(192, 0, 2, 2));
        assert_eq!(meta.endpoint.port, 40_001);
    });
}

fn tcp_fields(frame: &[u8]) -> (bool, bool, u16, Option<u8>) {
    let frame = EthernetFrame::new_checked(frame).unwrap();
    assert_eq!(frame.ethertype(), EthernetProtocol::Ipv4);
    let caps = ChecksumCapabilities::default();
    let ip_packet = Ipv4Packet::new_checked(frame.payload()).unwrap();
    let ip = Ipv4Repr::parse(&ip_packet, &caps).unwrap();
    assert_eq!(ip.next_header, IpProtocol::Tcp);
    let tcp_packet = TcpPacket::new_checked(ip_packet.payload()).unwrap();
    let summary = tcp_packet.options_summary().unwrap();
    (
        tcp_packet.syn(),
        tcp_packet.ack(),
        tcp_packet.window_len(),
        summary.window_scale,
    )
}

fn connect_syn(a: &mut Stack<'_>, b: &mut Stack<'_>, now: Instant) -> Vec<u8> {
    {
        let (socket, cx) = a.tcp();
        socket.connect(cx, (B_IP, 50_001), 40_000).unwrap();
    }
    a.poll(now, None).unwrap();
    let request = take_tx(a, "ARP request");
    b.poll(now, Some(&request)).unwrap();
    let reply = take_tx(b, "ARP reply");
    a.poll(now, Some(&reply)).unwrap();
    take_tx(a, "TCP SYN")
}

fn assert_syn_window<const TCP_RX: usize>(
    b: &mut Stack<'_>,
    now: Instant,
    expected_window: u16,
    expected_shift: u8,
) {
    b.tcp().0.abort();
    b.tcp().0.listen(50_001).unwrap();

    let mut buffers = Resources::<1, 1, TCP_RX>::new();
    let mut slots = Slots::new();
    let mut a = new_stack(A_MAC, 1, A_IP, &mut slots, &mut buffers);
    let syn = connect_syn(&mut a, b, now);

    let (is_syn, is_ack, observed, scale) = tcp_fields(&syn);
    assert!(is_syn && !is_ack);
    assert_eq!(
        observed, expected_window,
        "TCP SYN advertised window {observed}, expected {expected_window} for TCP_RX={TCP_RX}"
    );
    assert_eq!(
        scale,
        Some(expected_shift),
        "TCP SYN window scale for TCP_RX={TCP_RX}"
    );

    b.poll(now, Some(&syn)).unwrap();
    let syn_ack = take_tx(b, "TCP SYN-ACK");
    let (is_syn, is_ack, _, _) = tcp_fields(&syn_ack);
    assert!(is_syn && is_ack);

    a.poll(now, Some(&syn_ack)).unwrap();
    let ack = take_tx(&mut a, "TCP ACK");
    let (is_syn, is_ack, window, ack_scale) = tcp_fields(&ack);
    assert!(!is_syn && is_ack);
    assert_eq!(
        ack_scale, None,
        "window scale is only carried on SYN segments"
    );
    assert_eq!(
        usize::from(window) << expected_shift,
        TCP_RX,
        "final ACK window {window} scaled by {expected_shift} should restore TCP_RX={TCP_RX}"
    );

    b.poll(now, Some(&ack)).unwrap();
    assert_eq!(a.tcp().0.state(), tcp::State::Established);
    assert_eq!(b.tcp().0.state(), tcp::State::Established);
}

#[test]
fn tcp_window_syn_advertises_configured_rx_capacity() {
    with_stack(B_MAC, 2, B_IP, |b, now| {
        assert_syn_window::<32768>(b, now, 32_768, 0);
        assert_syn_window::<65536>(b, now, 65_535, 1);
        assert_syn_window::<131072>(b, now, 65_535, 2);
    });
}

#[test]
fn tcp_connect_and_transfer() {
    with_pair(|a, b, now| {
        {
            let (socket, _) = b.tcp();
            socket.listen(50_001).unwrap();
        }
        {
            let (socket, cx) = a.tcp();
            socket
                .connect(cx, (IpAddress::v4(192, 0, 2, 2), 50_001), 40_000)
                .unwrap();
        }

        pump(a, b, now);
        {
            let (socket, _) = a.tcp();
            assert_eq!(socket.state(), tcp::State::Established);
        }
        {
            let (socket, _) = b.tcp();
            assert_eq!(socket.state(), tcp::State::Established);
        }

        {
            let (socket, _) = a.tcp();
            assert_eq!(socket.send_slice(b"hello tcp").unwrap(), 9);
        }
        pump(a, b, now);
        let mut buf = [0u8; 64];
        {
            let (socket, _) = b.tcp();
            let len = socket.recv_slice(&mut buf).unwrap();
            assert_eq!(&buf[..len], b"hello tcp");
        }

        {
            let (socket, _) = b.tcp();
            assert_eq!(socket.send_slice(b"world").unwrap(), 5);
        }
        pump(a, b, now);
        {
            let (socket, _) = a.tcp();
            let len = socket.recv_slice(&mut buf).unwrap();
            assert_eq!(&buf[..len], b"world");
        }
    });
}

#[test]
fn pending_tx_is_preserved_and_rx_rejected() {
    with_stack(A_MAC, 1, A_IP, |a, now| {
        a.udp().bind(40_000).unwrap();
        a.udp()
            .send_slice(b"pending", (IpAddress::v4(192, 0, 2, 2), 40_001))
            .unwrap();
        a.poll(now, None).unwrap();
        let pending = a.tx().expect("ARP request pending").to_vec();

        assert!(a.poll(now, Some(&pending)).is_err());
        assert_eq!(
            a.tx().expect("tx kept after rejected rx"),
            pending.as_slice()
        );

        a.poll(now, None).unwrap();
        assert_eq!(
            a.tx().expect("tx kept after poll(None)"),
            pending.as_slice()
        );
        a.tx_done();
    });
}

#[test]
fn oversized_rx_is_rejected() {
    with_stack(A_MAC, 1, A_IP, |a, now| {
        let oversized = vec![0u8; 65_535];
        assert!(a.poll(now, Some(&oversized)).is_err());
        a.poll(now, None).unwrap();
    });
}

#[test]
fn icmp_echo_reply_from_wire_ipv4() {
    with_stack(B_MAC, 2, B_IP, |stack, now| {
        let arp = arp_request();
        stack.poll(now, Some(&arp)).unwrap();
        take_tx(stack, "ARP reply");

        let request = icmp_echo_request();
        stack.poll(now, Some(&request)).unwrap();
        let reply = take_tx(stack, "ICMP echo reply");

        let frame = EthernetFrame::new_checked(reply.as_slice()).unwrap();
        assert_eq!(frame.dst_addr(), EthernetAddress(A_MAC));
        assert_eq!(frame.src_addr(), EthernetAddress(B_MAC));
        assert_eq!(frame.ethertype(), EthernetProtocol::Ipv4);

        let caps = ChecksumCapabilities::default();
        let ip_packet = Ipv4Packet::new_checked(frame.payload()).unwrap();
        let ip = Ipv4Repr::parse(&ip_packet, &caps).unwrap();
        assert_eq!(ip.src_addr, Ipv4Address::new(192, 0, 2, 2));
        assert_eq!(ip.dst_addr, Ipv4Address::new(192, 0, 2, 1));
        assert_eq!(ip.next_header, IpProtocol::Icmp);

        let icmp_packet = Icmpv4Packet::new_checked(ip_packet.payload()).unwrap();
        let icmp = Icmpv4Repr::parse(&icmp_packet, &caps).unwrap();
        assert_eq!(
            icmp,
            Icmpv4Repr::EchoReply {
                ident: 0x1234,
                seq_no: 7,
                data: b"ping",
            }
        );
    });
}
