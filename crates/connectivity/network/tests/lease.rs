mod common;

use network::{Buffers, Config, Instant, Slots, Stack, State, tcp};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    DHCP_CLIENT_PORT, DHCP_SERVER_PORT, DhcpMessageType, DhcpPacket, DhcpRepr, ETHERNET_HEADER_LEN,
    EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr, IPV4_HEADER_LEN, IpAddress,
    IpProtocol, Ipv4Address, Ipv4Packet, Ipv4Repr, UDP_HEADER_LEN, UdpPacket, UdpRepr,
};

const CLIENT_MAC: EthernetAddress = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
const SERVER_MAC: EthernetAddress = EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0x02]);

const OFFERED_IP: Ipv4Address = Ipv4Address::new(192, 168, 1, 50);
const NETMASK: Ipv4Address = Ipv4Address::new(255, 255, 255, 0);
const GATEWAY: Ipv4Address = Ipv4Address::new(192, 168, 1, 1);
const DNS: Ipv4Address = Ipv4Address::new(192, 168, 1, 53);
const SERVER_IP: Ipv4Address = GATEWAY;
const LEASE_SECS: u32 = 5;

struct ClientDhcp {
    message_type: DhcpMessageType,
    transaction_id: u32,
    client_hardware_address: EthernetAddress,
    client_ip: Ipv4Address,
    requested_ip: Option<Ipv4Address>,
    server_identifier: Option<Ipv4Address>,
}

fn drive(stack: &mut Stack, now: Instant, rx: Option<&[u8]>) -> Option<Vec<u8>> {
    stack.poll(now, rx).unwrap();
    let frame = stack.tx().map(|bytes| bytes.to_vec());
    if frame.is_some() {
        stack.tx_done();
    }
    frame
}

fn drive_expect(stack: &mut Stack, now: Instant, rx: Option<&[u8]>) -> Vec<u8> {
    if let Some(frame) = drive(stack, now, rx) {
        return frame;
    }
    drive(stack, now, None).expect("stack did not emit a frame")
}

fn parse_client_frame(frame: &[u8]) -> ClientDhcp {
    let caps = ChecksumCapabilities::default();

    let eth = EthernetFrame::new_checked(frame).expect("ethernet frame");
    let eth_repr = EthernetRepr::parse(&eth).expect("ethernet header");
    assert_eq!(eth_repr.ethertype, EthernetProtocol::Ipv4);
    assert_eq!(eth_repr.src_addr, CLIENT_MAC);

    let ip = Ipv4Packet::new_checked(eth.payload()).expect("ipv4 packet");
    let ip_repr = Ipv4Repr::parse(&ip, &caps).expect("ipv4 header");
    assert_eq!(ip_repr.next_header, IpProtocol::Udp);

    let src = IpAddress::Ipv4(ip_repr.src_addr);
    let dst = IpAddress::Ipv4(ip_repr.dst_addr);
    let udp = UdpPacket::new_checked(ip.payload()).expect("udp packet");
    let udp_repr = UdpRepr::parse(&udp, &src, &dst, &caps).expect("udp header");
    assert_eq!(udp_repr.src_port, DHCP_CLIENT_PORT);
    assert_eq!(udp_repr.dst_port, DHCP_SERVER_PORT);

    let dhcp = DhcpPacket::new_checked(udp.payload()).expect("dhcp packet");
    let repr = DhcpRepr::parse(&dhcp).expect("dhcp payload");

    ClientDhcp {
        message_type: repr.message_type,
        transaction_id: repr.transaction_id,
        client_hardware_address: repr.client_hardware_address,
        client_ip: repr.client_ip,
        requested_ip: repr.requested_ip,
        server_identifier: repr.server_identifier,
    }
}

fn server_frame(
    message_type: DhcpMessageType,
    transaction_id: u32,
    client_hardware_address: EthernetAddress,
) -> Vec<u8> {
    let dhcp = DhcpRepr {
        message_type,
        transaction_id,
        secs: 0,
        client_hardware_address,
        client_ip: Ipv4Address::UNSPECIFIED,
        your_ip: OFFERED_IP,
        server_ip: SERVER_IP,
        router: Some(GATEWAY),
        subnet_mask: Some(NETMASK),
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: false,
        requested_ip: None,
        client_identifier: Some(client_hardware_address),
        server_identifier: Some(SERVER_IP),
        parameter_request_list: None,
        dns_servers: Some([DNS].into_iter().collect()),
        max_size: None,
        lease_duration: Some(LEASE_SECS),
        renew_duration: None,
        rebind_duration: None,
        additional_options: &[],
    };

    let dhcp_len = dhcp.buffer_len();
    let udp_len = UDP_HEADER_LEN + dhcp_len;
    let total_len = ETHERNET_HEADER_LEN + IPV4_HEADER_LEN + udp_len;
    let mut frame = vec![0u8; total_len];
    let caps = ChecksumCapabilities::default();

    let eth_repr = EthernetRepr {
        src_addr: SERVER_MAC,
        dst_addr: EthernetAddress::BROADCAST,
        ethertype: EthernetProtocol::Ipv4,
    };
    eth_repr.emit(&mut EthernetFrame::new_unchecked(
        &mut frame[..ETHERNET_HEADER_LEN],
    ));

    let ip_start = ETHERNET_HEADER_LEN;
    let ip_repr = Ipv4Repr {
        src_addr: SERVER_IP,
        dst_addr: Ipv4Address::BROADCAST,
        next_header: IpProtocol::Udp,
        payload_len: udp_len,
        hop_limit: 64,
    };
    ip_repr.emit(
        &mut Ipv4Packet::new_unchecked(&mut frame[ip_start..ip_start + IPV4_HEADER_LEN]),
        &caps,
    );

    let udp_start = ip_start + IPV4_HEADER_LEN;
    let udp_repr = UdpRepr {
        src_port: DHCP_SERVER_PORT,
        dst_port: DHCP_CLIENT_PORT,
    };
    udp_repr.emit(
        &mut UdpPacket::new_unchecked(&mut frame[udp_start..udp_start + udp_len]),
        &IpAddress::Ipv4(SERVER_IP),
        &IpAddress::Ipv4(Ipv4Address::BROADCAST),
        dhcp_len,
        |payload| dhcp.emit(&mut DhcpPacket::new_unchecked(payload)).unwrap(),
        &caps,
    );

    frame
}

fn acquire_lease(stack: &mut Stack) {
    assert_eq!(stack.state(), State::Configuring);
    let discover_frame = drive_expect(stack, Instant::from_millis(0), None);
    let discover = parse_client_frame(&discover_frame);
    assert_eq!(discover.message_type, DhcpMessageType::Discover);
    assert_eq!(discover.client_hardware_address, CLIENT_MAC);

    let offer = server_frame(
        DhcpMessageType::Offer,
        discover.transaction_id,
        discover.client_hardware_address,
    );
    let request_frame = drive_expect(stack, Instant::from_millis(10), Some(&offer));
    let request = parse_client_frame(&request_frame);
    assert_eq!(request.message_type, DhcpMessageType::Request);
    assert_eq!(request.transaction_id, discover.transaction_id);
    assert_eq!(request.client_hardware_address, CLIENT_MAC);
    assert_eq!(request.requested_ip, Some(OFFERED_IP));
    assert_eq!(request.server_identifier, Some(SERVER_IP));
    assert_eq!(stack.state(), State::Configuring);

    let ack = server_frame(
        DhcpMessageType::Ack,
        request.transaction_id,
        request.client_hardware_address,
    );
    let _ = drive(stack, Instant::from_millis(20), Some(&ack));
    if stack.config().is_none() {
        let _ = drive(stack, Instant::from_millis(20), None);
    }

    match stack.config().expect("expected DHCP configuration") {
        Config::Static {
            address,
            gateway,
            dns,
        } => {
            assert_eq!(address.address(), OFFERED_IP);
            assert_eq!(address.prefix_len(), 24);
            assert_eq!(gateway, Some(GATEWAY));
            assert_eq!(dns, Some(DNS));
        }
        _ => panic!("expected static configuration"),
    }
    assert_eq!(stack.state(), State::Online(OFFERED_IP));
}

#[test]
fn new_stack_reuses_buffers_without_old_session_state() {
    let mut buffers = Buffers::new();
    {
        let mut slots = Slots::new();
        let mut stack = Stack::new(
            CLIENT_MAC.0,
            1,
            Instant::from_millis(0),
            Config::Dhcp,
            &mut slots,
            &mut buffers,
        )
        .unwrap();
        acquire_lease(&mut stack);

        stack.udp().bind(40_000).unwrap();
        stack
            .udp()
            .send_slice(b"stale", (IpAddress::Ipv4(GATEWAY), 40_001))
            .unwrap();
        stack.poll(Instant::from_millis(30), None).unwrap();
        assert!(stack.config().is_some());
        assert_eq!(stack.state(), State::Online(OFFERED_IP));
        assert!(stack.tx().is_some(), "old session should leave pending tx");
        assert!(stack.udp().is_open());
    }

    let mut slots = Slots::new();
    let mut stack = Stack::new(
        CLIENT_MAC.0,
        2,
        Instant::from_millis(40),
        Config::Dhcp,
        &mut slots,
        &mut buffers,
    )
    .unwrap();

    assert_eq!(stack.state(), State::Configuring);
    assert!(
        stack.config().is_none(),
        "old lease leaked into new session"
    );
    assert!(
        stack.tx().is_none(),
        "old pending tx leaked into new session"
    );
    assert!(
        !stack.udp().is_open(),
        "old UDP socket leaked into new session"
    );
    assert_eq!(stack.tcp().0.state(), tcp::State::Closed);

    let discover_frame = drive_expect(&mut stack, Instant::from_millis(40), None);
    let discover = parse_client_frame(&discover_frame);
    assert_eq!(discover.message_type, DhcpMessageType::Discover);
    assert_eq!(discover.client_hardware_address, CLIENT_MAC);
    assert_eq!(stack.state(), State::Configuring);
}

#[test]
fn dhcp_lease_configured_then_expires() {
    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut stack = Stack::new(
        [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
        1,
        Instant::from_millis(0),
        Config::Dhcp,
        &mut slots,
        &mut buffers,
    )
    .unwrap();

    assert!(stack.config().is_none());
    acquire_lease(&mut stack);

    let _ = drive(&mut stack, Instant::from_millis(6020), None);
    if stack.config().is_some() {
        let _ = drive(&mut stack, Instant::from_millis(6020), None);
    }
    assert_eq!(stack.state(), State::Configuring);
    assert!(stack.config().is_none(), "lease should expire");
}

#[test]
fn dhcp_renewal_keeps_address_and_state() {
    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut stack = Stack::new(
        [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
        1,
        Instant::from_millis(0),
        Config::Dhcp,
        &mut slots,
        &mut buffers,
    )
    .unwrap();

    acquire_lease(&mut stack);
    let original = stack.config();

    // Unlike discovery, renewal is unicast. Resolve the server after T1.
    let request = drive_expect(&mut stack, Instant::from_millis(3000), None);
    let eth = EthernetFrame::new_checked(&request[..]).unwrap();
    assert_eq!(eth.ethertype(), EthernetProtocol::Arp);
    let reply = common::arp_reply((SERVER_MAC, SERVER_IP), (CLIENT_MAC, OFFERED_IP));
    let renew_frame = drive_expect(&mut stack, Instant::from_millis(3001), Some(&reply));
    let renew = parse_client_frame(&renew_frame);
    assert_eq!(renew.message_type, DhcpMessageType::Request);
    assert_eq!(renew.client_hardware_address, CLIENT_MAC);
    assert_eq!(renew.client_ip, OFFERED_IP);
    assert_eq!(renew.requested_ip, None);
    assert_eq!(renew.server_identifier, None);
    assert_eq!(stack.state(), State::Online(OFFERED_IP));

    let ack = server_frame(
        DhcpMessageType::Ack,
        renew.transaction_id,
        renew.client_hardware_address,
    );
    let _ = drive(&mut stack, Instant::from_millis(3010), Some(&ack));
    assert_eq!(stack.state(), State::Online(OFFERED_IP));

    // The original lease would expire at 5020 ms; the renewed one runs to 8010 ms.
    assert!(
        drive(&mut stack, Instant::from_millis(5300), None).is_none(),
        "unexpected frame before the next renewal"
    );
    assert_eq!(stack.config(), original);
    assert_eq!(stack.state(), State::Online(OFFERED_IP));
}
