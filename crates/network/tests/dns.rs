use core::net::Ipv4Addr;
use std::collections::VecDeque;

use network::{Buffers, Config, Instant, Ipv4Cidr, Slots, Stack, dns};
use smoltcp::wire::{DnsFlags, DnsOpcode, DnsPacket, DnsQueryType, DnsQuestion, IpAddress};

const A_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const B_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
const A_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const B_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const ANSWER_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 42);
const NAME_WIRE: &[u8] = b"\x07example\x04test\x00";

fn config(ip: Ipv4Addr, dns: Option<Ipv4Addr>) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(ip, 24),
        gateway: None,
        dns,
    }
}

fn flush(stack: &mut Stack, out: &mut VecDeque<Vec<u8>>) {
    if let Some(frame) = stack.tx() {
        out.push_back(frame.to_vec());
        stack.tx_done();
    }
}

fn build_a_response(query: &[u8]) -> Vec<u8> {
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
    response.extend_from_slice(&ANSWER_IP.octets());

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
            let response = build_a_response(&buf[..len]);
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
