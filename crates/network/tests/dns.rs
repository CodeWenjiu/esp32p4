use core::net::Ipv4Addr;
use std::collections::VecDeque;

use network::{
    Buffers, Config, Instant, Ipv4Cidr, Slots, Stack,
    diagnostics::{Event, SelfCheck, Service},
    dns, tcp,
};
use smoltcp::wire::{
    DnsFlags, DnsOpcode, DnsPacket, DnsQueryType, DnsQuestion, EthernetFrame, EthernetProtocol,
    IpAddress, IpProtocol, Ipv4Packet,
};

const A_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const B_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
const A_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const B_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const ANSWER_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 42);
const NAME_WIRE: &[u8] = b"\x07example\x04test\x00";
const HOST: &str = "example.test";
const NONCE: u64 = 0x0123_4567_89ab_cdef;
const HEAD_REQUEST: &[u8] = b"HEAD / HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
const HTTP_PART_ONE: &[u8] = b"HTTP/1.1 ";
const HTTP_PART_TWO: &[u8] = b"200 OK\r\nContent-Length: 0\r\n\r\n";

fn config(ip: Ipv4Addr, dns: Option<Ipv4Addr>) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(ip, 24),
        gateway: None,
        dns,
    }
}

fn config_via(ip: Ipv4Addr, gateway: Ipv4Addr) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(ip, 24),
        gateway: Some(gateway),
        dns: Some(gateway),
    }
}

fn is_icmp(frame: &[u8]) -> bool {
    let Ok(eth) = EthernetFrame::new_checked(frame) else {
        return false;
    };
    if eth.ethertype() != EthernetProtocol::Ipv4 {
        return false;
    }
    Ipv4Packet::new_checked(eth.payload()).is_ok_and(|ip| ip.next_header() == IpProtocol::Icmp)
}

fn forward(stack: &mut Stack, out: &mut VecDeque<Vec<u8>>, drop_icmp: bool) {
    if let Some(frame) = stack.tx() {
        if !(drop_icmp && is_icmp(frame)) {
            out.push_back(frame.to_vec());
        }
        stack.tx_done();
    }
}

fn flush(stack: &mut Stack, out: &mut VecDeque<Vec<u8>>) {
    forward(stack, out, false);
}

fn build_a_response(query: &[u8], answer: Ipv4Addr) -> Vec<u8> {
    let packet = DnsPacket::new_checked(query).expect("DNS query");
    assert_eq!(packet.opcode(), DnsOpcode::Query);
    assert!(!packet.flags().contains(DnsFlags::RESPONSE));
    assert!(packet.flags().contains(DnsFlags::RECURSION_DESIRED));
    assert_eq!(packet.question_count(), 1);

    let (rest, question) = DnsQuestion::parse(packet.payload()).expect("DNS question");
    assert_eq!(question.name, NAME_WIRE);
    assert_eq!(question.type_, DnsQueryType::A);

    let question_end = query.len() - rest.len();
    let mut response = Vec::with_capacity(question_end + 16);
    response.extend_from_slice(&query[..question_end]);
    response.extend_from_slice(&[0xC0, 0x0C]); // pointer to question name
    response.extend_from_slice(&1u16.to_be_bytes()); // A
    response.extend_from_slice(&1u16.to_be_bytes()); // IN
    response.extend_from_slice(&60u32.to_be_bytes()); // TTL
    response.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
    response.extend_from_slice(&answer.octets());

    {
        let mut response_packet = DnsPacket::new_checked(response.as_mut_slice()).unwrap();
        response_packet.set_flags(DnsFlags::RESPONSE | DnsFlags::RECURSION_AVAILABLE);
        response_packet.set_opcode(DnsOpcode::Query);
        response_packet.set_question_count(1);
        response_packet.set_answer_record_count(1);
        response_packet.set_authority_record_count(0);
        response_packet.set_additional_record_count(0);
    }

    response
}

#[test]
fn dns_a_query_reaches_configured_server_and_resolves() {
    let mut buffers_a = Buffers::new();
    let mut slots_a = Slots::new();
    let mut buffers_b = Buffers::new();
    let mut slots_b = Slots::new();
    let mut a = Stack::new(
        A_MAC,
        1,
        Instant::from_millis(0),
        config(A_IP, Some(B_IP)),
        &mut slots_a,
        &mut buffers_a,
    )
    .unwrap();
    let mut b = Stack::new(
        B_MAC,
        2,
        Instant::from_millis(0),
        config(B_IP, None),
        &mut slots_b,
        &mut buffers_b,
    )
    .unwrap();
    let now = Instant::from_millis(1_000);

    b.udp().bind(53).unwrap();
    let handle = {
        let (socket, cx) = a.dns();
        socket
            .start_query(cx, "example.test", DnsQueryType::A)
            .unwrap()
    };

    let mut to_a: VecDeque<Vec<u8>> = VecDeque::new();
    let mut to_b: VecDeque<Vec<u8>> = VecDeque::new();
    let mut answered = false;
    let mut resolved = None;

    for _ in 0..64 {
        let rx = to_a.pop_front();
        a.poll(now, rx.as_deref()).unwrap();
        flush(&mut a, &mut to_b);

        let rx = to_b.pop_front();
        b.poll(now, rx.as_deref()).unwrap();

        let mut buf = [0u8; 512];
        let received = b.udp().recv_slice(&mut buf).ok();
        let mut responded = false;
        if let Some((len, meta)) = received {
            let response = build_a_response(&buf[..len], ANSWER_IP);
            b.udp().send_slice(&response, meta.endpoint).unwrap();
            answered = true;
            responded = true;
        }
        flush(&mut b, &mut to_a);
        if responded {
            b.poll(now, None).unwrap();
            flush(&mut b, &mut to_a);
        }

        let outcome = {
            let (socket, _) = a.dns();
            socket.get_query_result(handle)
        };
        match outcome {
            Ok(addrs) => {
                resolved = Some(addrs);
                break;
            }
            Err(dns::GetQueryResultError::Pending) => {}
            Err(dns::GetQueryResultError::Failed) => panic!("DNS query failed"),
        }
    }

    assert!(answered, "DNS server never received the query");
    let addrs = resolved.expect("DNS query did not resolve");
    assert_eq!(addrs.len(), 1);
    assert_eq!(addrs[0], IpAddress::Ipv4(ANSWER_IP));
    assert!(
        to_a.is_empty() && to_b.is_empty(),
        "frames left undelivered"
    );
}

#[test]
fn unreachable_gateway_and_dns_time_out_without_false_success() {
    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut stack = Stack::new(
        A_MAC,
        1,
        Instant::from_millis(0),
        config_via(A_IP, B_IP),
        &mut slots,
        &mut buffers,
    )
    .unwrap();
    let mut check = SelfCheck::new(HOST, HOST, NONCE);
    let mut events = Vec::new();
    for step in 0..200 {
        let now = Instant::from_millis(step * 100);
        stack.poll(now, None).unwrap();
        stack.tx_done();
        events.extend(check.poll(&mut stack, now));
    }
    assert_eq!(
        events,
        [
            Event::Lease {
                gateway: B_IP,
                dns: B_IP
            },
            Event::GatewayArp(false),
            Event::Dns(Service::Http, None),
            Event::Dns(Service::Ntp, None),
            Event::Finished(false),
        ]
    );
}

fn run_self_check(drop_icmp: bool) -> Vec<Event> {
    let mut buffers_a = Buffers::new();
    let mut slots_a = Slots::new();
    let mut buffers_b = Buffers::new();
    let mut slots_b = Slots::new();
    let mut a = Stack::new(
        A_MAC,
        1,
        Instant::from_millis(0),
        config_via(A_IP, B_IP),
        &mut slots_a,
        &mut buffers_a,
    )
    .unwrap();
    let mut b = Stack::new(
        B_MAC,
        2,
        Instant::from_millis(0),
        config(B_IP, None),
        &mut slots_b,
        &mut buffers_b,
    )
    .unwrap();
    b.udp().bind(53).unwrap();
    b.tcp().0.listen(80).unwrap();

    let mut check = SelfCheck::new(HOST, HOST, NONCE);
    let mut events = Vec::new();
    let mut to_a: VecDeque<Vec<u8>> = VecDeque::new();
    let mut to_b: VecDeque<Vec<u8>> = VecDeque::new();
    let mut dns_answers = 0u32;
    let mut ntp_requests = 0u32;
    let mut http_stage = 0u8;
    let mut http_buf = Vec::new();
    let mut udp_port = 53u16;
    let mut switch_pending = false;

    for step in 0..600 {
        let now = Instant::from_millis(1_000 + step * 10);
        let rx = to_a.pop_front();
        a.poll(now, rx.as_deref()).unwrap();
        flush(&mut a, &mut to_b);
        if let Some(event) = check.poll(&mut a, now) {
            let done = matches!(&event, Event::Finished(_));
            events.push(event);
            if done {
                assert_eq!(check.poll(&mut a, now), None);
                break;
            }
        }

        let rx = to_b.pop_front();
        b.poll(now, rx.as_deref()).unwrap();
        forward(&mut b, &mut to_a, drop_icmp);

        let mut udp_buf = [0u8; 512];
        let received = b.udp().recv_slice(&mut udp_buf).ok();
        if let Some((len, meta)) = received {
            if udp_port == 53 {
                let response = build_a_response(&udp_buf[..len], B_IP);
                b.udp().send_slice(&response, meta.endpoint).unwrap();
                dns_answers += 1;
                switch_pending = dns_answers == 2;
            } else {
                assert_eq!(udp_port, 123);
                let request = &udp_buf[..len];
                assert_eq!(request.len(), 48);
                assert_eq!(request[0], 0x23);
                assert_eq!(&request[40..48], &NONCE.to_be_bytes());
                let mut reply = [0u8; 48];
                reply[0] = 0x24; // NTPv4 server
                reply[1] = 2; // stratum 2
                reply[24..32].copy_from_slice(&request[40..48]);
                reply[40..48].copy_from_slice(&(NONCE + 1).to_be_bytes());
                assert_ne!(&reply[40..48], &[0u8; 8]);
                b.udp().send_slice(&reply, meta.endpoint).unwrap();
                ntp_requests += 1;
            }
        }

        {
            let tcp = b.tcp().0;
            if matches!(tcp.state(), tcp::State::Established | tcp::State::CloseWait) {
                let mut chunk = [0u8; 128];
                if let Ok(n) = tcp.recv_slice(&mut chunk) {
                    http_buf.extend_from_slice(&chunk[..n]);
                }
                if http_stage == 0 && http_buf.len() >= HEAD_REQUEST.len() {
                    assert_eq!(http_buf.as_slice(), HEAD_REQUEST);
                    assert_eq!(tcp.send_slice(HTTP_PART_ONE).unwrap(), HTTP_PART_ONE.len());
                    http_stage = 1;
                } else if http_stage == 1 {
                    assert_eq!(tcp.send_slice(HTTP_PART_TWO).unwrap(), HTTP_PART_TWO.len());
                    http_stage = 2;
                }
            }
        }

        if switch_pending {
            for _ in 0..8 {
                b.poll(now, None).unwrap();
                if b.tx().is_none() {
                    break;
                }
                forward(&mut b, &mut to_a, drop_icmp);
            }
            b.udp().close();
            b.udp().bind(123).unwrap();
            udp_port = 123;
            switch_pending = false;
        }
    }

    assert_eq!(
        events.last(),
        Some(&Event::Finished(!drop_icmp)),
        "self-check did not finish as expected: {events:?}"
    );
    assert_eq!(dns_answers, 2);
    assert_eq!(ntp_requests, 1);
    assert_eq!(http_stage, 2);
    assert_eq!(udp_port, 123);
    events
}

#[test]
fn self_check_passes_against_dual_stack_peer() {
    assert_eq!(
        run_self_check(false),
        vec![
            Event::Lease {
                gateway: B_IP,
                dns: B_IP,
            },
            Event::GatewayArp(true),
            Event::Ping(true),
            Event::Dns(Service::Http, Some(B_IP)),
            Event::Http(Some(200)),
            Event::Dns(Service::Ntp, Some(B_IP)),
            Event::Ntp(true),
            Event::Finished(true),
        ]
    );
}

#[test]
fn self_check_continues_and_fails_when_icmp_reply_is_dropped() {
    assert_eq!(
        run_self_check(true),
        vec![
            Event::Lease {
                gateway: B_IP,
                dns: B_IP,
            },
            Event::GatewayArp(true),
            Event::Ping(false),
            Event::Dns(Service::Http, Some(B_IP)),
            Event::Http(Some(200)),
            Event::Dns(Service::Ntp, Some(B_IP)),
            Event::Ntp(true),
            Event::Finished(false),
        ]
    );
}
