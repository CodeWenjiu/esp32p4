use core::{
    net::Ipv4Addr,
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::{cell::Cell, collections::VecDeque, rc::Rc};

use network::{
    Buffers, Config, Device, Instant, Ipv4Cidr, Network, Slots, Stack,
    diagnostics::{Event, NtpError, SelfCheck, Service},
    tcp,
};
use smoltcp::wire::{
    DnsFlags, DnsOpcode, DnsPacket, DnsQueryType, DnsQuestion, EthernetFrame, EthernetProtocol,
    IpProtocol, Ipv4Packet,
};

const A_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const B_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 2];
const A_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const B_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const UNREACHABLE_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 3);
const ANSWER_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 42);
const NAME_WIRE: &[u8] = b"\x07example\x04test\x00";
const HOST: &str = "example.test";
const HTTP_HOST: &str = "http.example.test";
const HTTP_NAME_WIRE: &[u8] = b"\x04http\x07example\x04test\x00";
const NTP_HOST: &str = "ntp.example.test";
const NTP_NAME_WIRE: &[u8] = b"\x03ntp\x07example\x04test\x00";
const NONCE: u64 = 0x0123_4567_89ab_cdef;
const HEAD_REQUEST: &[u8] =
    b"HEAD / HTTP/1.1\r\nHost: http.example.test\r\nConnection: close\r\n\r\n";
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

fn build_a_response_many(query: &[u8], expected_name: &[u8], answers: &[Ipv4Addr]) -> Vec<u8> {
    let packet = DnsPacket::new_checked(query).expect("DNS query");
    assert_eq!(packet.opcode(), DnsOpcode::Query);
    assert!(!packet.flags().contains(DnsFlags::RESPONSE));
    assert!(packet.flags().contains(DnsFlags::RECURSION_DESIRED));
    assert_eq!(packet.question_count(), 1);

    let (rest, question) = DnsQuestion::parse(packet.payload()).expect("DNS question");
    assert_eq!(question.name, expected_name);
    assert_eq!(question.type_, DnsQueryType::A);

    let question_end = query.len() - rest.len();
    let mut response = Vec::with_capacity(question_end + 16 * answers.len());
    response.extend_from_slice(&query[..question_end]);
    for answer in answers {
        response.extend_from_slice(&[0xC0, 0x0C]); // pointer to question name
        response.extend_from_slice(&1u16.to_be_bytes()); // A
        response.extend_from_slice(&1u16.to_be_bytes()); // IN
        response.extend_from_slice(&60u32.to_be_bytes()); // TTL
        response.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
        response.extend_from_slice(&answer.octets());
    }

    {
        let mut response_packet = DnsPacket::new_checked(response.as_mut_slice()).unwrap();
        response_packet.set_flags(DnsFlags::RESPONSE | DnsFlags::RECURSION_AVAILABLE);
        response_packet.set_opcode(DnsOpcode::Query);
        response_packet.set_question_count(1);
        response_packet.set_answer_record_count(answers.len() as u16);
        response_packet.set_authority_record_count(0);
        response_packet.set_additional_record_count(0);
    }

    response
}

fn build_a_response(query: &[u8], expected_name: &[u8], answer: Ipv4Addr) -> Vec<u8> {
    build_a_response_many(query, expected_name, &[answer])
}

fn build_ntp_reply(nonce: u64, stratum: u8, reference: [u8; 4], transmit: u64) -> [u8; 48] {
    let mut reply = [0u8; 48];
    reply[0] = 0x24; // NTPv4 server
    reply[1] = stratum;
    reply[12..16].copy_from_slice(&reference);
    reply[24..32].copy_from_slice(&nonce.to_be_bytes());
    reply[40..48].copy_from_slice(&transmit.to_be_bytes());
    reply
}

fn flush_peer(peer: &mut Stack<'_>, to_a: &mut VecDeque<Vec<u8>>, drop_icmp: bool, now: Instant) {
    for _ in 0..8 {
        peer.poll(now, None).unwrap();
        if peer.tx().is_none() {
            break;
        }
        forward(peer, to_a, drop_icmp);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LinkError {
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Resolve,
    Bulk,
    DnsHttp,
    HttpRequest,
    HttpChunkTwo,
    DnsNtp,
    Ntp,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NtpScript {
    Normal,
    DropFirst,
    DropAll,
    WrongNonceThenValid,
    KissOfDeath,
}

struct Mock<'a, 'b> {
    peer: &'a mut Stack<'b>,
    clock: Rc<Cell<i64>>,
    step_ms: i64,
    max_steps: u32,
    steps: u32,
    to_b: VecDeque<Vec<u8>>,
    to_a: VecDeque<Vec<u8>>,
    drop_icmp: bool,
    phase: Phase,
    http_buf: Vec<u8>,
    ntp_script: NtpScript,
    ntp_dns_dual: bool,
    ntp_queries: Vec<(i64, u64)>,
}

impl<'a, 'b> Mock<'a, 'b> {
    fn new(
        peer: &'a mut Stack<'b>,
        clock: Rc<Cell<i64>>,
        step_ms: i64,
        max_steps: u32,
        drop_icmp: bool,
        phase: Phase,
    ) -> Self {
        Self {
            peer,
            clock,
            step_ms,
            max_steps,
            steps: 0,
            to_b: VecDeque::new(),
            to_a: VecDeque::new(),
            drop_icmp,
            phase,
            http_buf: Vec::new(),
            ntp_script: NtpScript::Normal,
            ntp_dns_dual: false,
            ntp_queries: Vec::new(),
        }
    }

    fn step_peer(&mut self, frame: Option<&[u8]>) {
        let now = Instant::from_millis(self.clock.get());
        self.peer.poll(now, frame).unwrap();
        forward(self.peer, &mut self.to_a, self.drop_icmp);
        self.respond(now);
    }

    fn respond(&mut self, now: Instant) {
        let Self {
            peer,
            to_a,
            drop_icmp,
            phase,
            http_buf,
            ntp_script,
            ntp_dns_dual,
            ntp_queries,
            ..
        } = self;

        let mut udp_buf = [0u8; 512];
        let received = peer.udp().recv_slice(&mut udp_buf).ok();
        if let Some((len, meta)) = received {
            let query = &udp_buf[..len];
            match *phase {
                Phase::Resolve => {
                    let response = build_a_response(query, NAME_WIRE, ANSWER_IP);
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    *phase = Phase::Done;
                }
                Phase::DnsHttp => {
                    let response = build_a_response(query, HTTP_NAME_WIRE, B_IP);
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    *phase = Phase::HttpRequest;
                }
                Phase::DnsNtp => {
                    let response = if *ntp_dns_dual {
                        build_a_response_many(query, NTP_NAME_WIRE, &[ANSWER_IP, B_IP])
                    } else {
                        build_a_response(query, NTP_NAME_WIRE, B_IP)
                    };
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    flush_peer(peer, to_a, *drop_icmp, now);
                    peer.udp().close();
                    peer.udp().bind(123).unwrap();
                    *phase = Phase::Ntp;
                }
                Phase::Ntp => {
                    assert_eq!(query.len(), 48);
                    assert_eq!(query[0], 0x23);
                    let nonce = u64::from_be_bytes(query[40..48].try_into().unwrap());
                    let index = ntp_queries.len();
                    ntp_queries.push((now.total_millis(), nonce));
                    match *ntp_script {
                        NtpScript::Normal | NtpScript::DropFirst => {
                            assert!(index < 2, "unexpected extra NTP request");
                            if !(index == 0 && *ntp_script == NtpScript::DropFirst) {
                                let reply =
                                    build_ntp_reply(nonce, 2, [0; 4], nonce.wrapping_add(1));
                                peer.udp().send_slice(&reply, meta.endpoint).unwrap();
                                flush_peer(peer, to_a, *drop_icmp, now);
                                *phase = Phase::Done;
                            }
                        }
                        NtpScript::DropAll => {
                            assert!(index < 2, "unexpected extra NTP request");
                            if index == 1 {
                                *phase = Phase::Done;
                            }
                        }
                        NtpScript::WrongNonceThenValid => {
                            assert_eq!(index, 0, "unexpected NTP retry");
                            let wrong =
                                build_ntp_reply(nonce ^ 1, 2, [0; 4], nonce.wrapping_add(2));
                            peer.udp().send_slice(&wrong, meta.endpoint).unwrap();
                            let valid = build_ntp_reply(nonce, 2, [0; 4], nonce.wrapping_add(1));
                            peer.udp().send_slice(&valid, meta.endpoint).unwrap();
                            flush_peer(peer, to_a, *drop_icmp, now);
                            *phase = Phase::Done;
                        }
                        NtpScript::KissOfDeath => {
                            assert_eq!(index, 0, "unexpected NTP retry");
                            let reply = build_ntp_reply(nonce, 0, *b"RATE", nonce.wrapping_add(1));
                            peer.udp().send_slice(&reply, meta.endpoint).unwrap();
                            flush_peer(peer, to_a, *drop_icmp, now);
                            *phase = Phase::Done;
                        }
                    }
                }
                other => panic!("unexpected UDP in {other:?}"),
            }
        }

        match *phase {
            Phase::Bulk => {
                let tcp = peer.tcp().0;
                let mut bytes = [0; 901];
                if let Ok(n) = tcp.recv_slice(&mut bytes) {
                    http_buf.extend_from_slice(&bytes[..n]);
                    if http_buf.len() == 10_000 {
                        tcp.close();
                        *phase = Phase::Done;
                    }
                }
            }
            Phase::HttpRequest => {
                let tcp = peer.tcp().0;
                if matches!(tcp.state(), tcp::State::Established | tcp::State::CloseWait) {
                    let mut chunk = [0u8; 128];
                    if let Ok(n) = tcp.recv_slice(&mut chunk) {
                        http_buf.extend_from_slice(&chunk[..n]);
                    }
                    if http_buf.len() >= HEAD_REQUEST.len() {
                        assert_eq!(http_buf.as_slice(), HEAD_REQUEST);
                        assert_eq!(tcp.send_slice(HTTP_PART_ONE).unwrap(), HTTP_PART_ONE.len());
                        *phase = Phase::HttpChunkTwo;
                    }
                }
            }
            Phase::HttpChunkTwo => {
                let tcp = peer.tcp().0;
                if matches!(tcp.state(), tcp::State::Established | tcp::State::CloseWait) {
                    assert_eq!(tcp.send_slice(HTTP_PART_TWO).unwrap(), HTTP_PART_TWO.len());
                    *phase = Phase::DnsNtp;
                }
            }
            _ => {}
        }
    }
}

impl Device for Mock<'_, '_> {
    type Error = LinkError;

    fn mac(&self) -> [u8; 6] {
        A_MAC
    }

    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Self::Error> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(LinkError::Exhausted);
        }
        self.clock.set(self.clock.get() + self.step_ms);
        let frame = self.to_b.pop_front();
        self.step_peer(frame.as_deref());
        let Some(frame) = self.to_a.pop_front() else {
            return Ok(None);
        };
        out[..frame.len()].copy_from_slice(&frame);
        Ok(Some(frame.len()))
    }

    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Self::Error> {
        self.to_b.push_back(frame.to_vec());
        Ok(true)
    }

    async fn wait_ms(&mut self, ms: u32) {
        self.clock.set(self.clock.get() + i64::from(ms));
    }
}

fn with_peer<R>(
    peer_ip: Ipv4Addr,
    start_ms: i64,
    step_ms: i64,
    max_steps: u32,
    drop_icmp: bool,
    phase: Phase,
    f: impl FnOnce(&mut Mock<'_, '_>) -> R,
) -> R {
    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut peer = Stack::new(
        B_MAC,
        2,
        Instant::from_millis(start_ms),
        config(peer_ip, None),
        &mut slots,
        &mut buffers,
    )
    .unwrap();
    peer.udp().bind(53).unwrap();
    peer.tcp().0.listen(80).unwrap();
    let mut mock = Mock::new(
        &mut peer,
        Rc::new(Cell::new(start_ms)),
        step_ms,
        max_steps,
        drop_icmp,
        phase,
    );
    f(&mut mock)
}

fn run_app<R>(
    device: &mut Mock<'_, '_>,
    config: Config,
    app: impl AsyncFnOnce(&Network<'_>) -> R,
) -> Result<R, network::Exit<LinkError>> {
    let clock = device.clock.clone();
    let mut buffers = Buffers::new();
    let mut task = pin!(network::run_with(
        device,
        1,
        config,
        &mut buffers,
        || Instant::from_millis(clock.get()),
        app,
    ));
    let Poll::Ready(result) = task.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("scripted device should not suspend");
    };
    result
}

fn run_check(device: &mut Mock<'_, '_>) -> Vec<Event> {
    let mut events = Vec::new();
    let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
        SelfCheck::new(HTTP_HOST, NTP_HOST, NONCE)
            .run(net, |event| events.push(event))
            .await;
    });
    assert!(result.is_ok(), "self-check failed: {result:?}");
    events
}

#[test]
fn tcp_write_larger_than_the_ring_flushes_in_order_and_reads_eof() {
    let payload: [u8; 10_000] = core::array::from_fn(|i| i as u8);
    with_peer(B_IP, 0, 10, 600, false, Phase::Bulk, |device| {
        run_app(device, config(A_IP, None), async |net| {
            let mut stream = net.tcp_connect(B_IP, 80).await.unwrap();
            assert!(matches!(
                net.tcp_connect(B_IP, 80).await,
                Err(network::IoError::Busy)
            ));
            stream.write_all(&payload).await.unwrap();
            stream.flush().await.unwrap();
            assert_eq!(stream.read(&mut [0; 8]).await, Ok(0));
        })
        .unwrap();
        assert_eq!(device.phase, Phase::Done);
        assert_eq!(device.http_buf, payload);
    });
}

#[test]
fn dns_a_query_reaches_configured_server_and_resolves() {
    with_peer(B_IP, 0, 10, 64, false, Phase::Resolve, |device| {
        let resolved = run_app(
            device,
            config(A_IP, Some(B_IP)),
            async |net: &Network<'_>| net.resolve(HOST).await,
        )
        .unwrap()
        .unwrap();
        assert_eq!(resolved, ANSWER_IP);
        assert!(
            device.to_a.is_empty() && device.to_b.is_empty(),
            "frames left undelivered"
        );
    });
}

#[test]
fn unreachable_gateway_and_dns_time_out_without_false_success() {
    let events = with_peer(UNREACHABLE_IP, 0, 100, 200, false, Phase::Done, |device| {
        run_check(device)
    });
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
    with_peer(B_IP, 1_000, 10, 600, drop_icmp, Phase::DnsHttp, |device| {
        let events = run_check(device);
        assert_eq!(
            events.last(),
            Some(&Event::Finished(!drop_icmp)),
            "self-check did not finish as expected: {events:?}"
        );
        assert_eq!(device.phase, Phase::Done);
        events
    })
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
            Event::Ntp {
                ip: B_IP,
                result: Ok(()),
            },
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
            Event::Ntp {
                ip: B_IP,
                result: Ok(()),
            },
            Event::Finished(false),
        ]
    );
}

fn assert_ntp_outcomes(
    events: &[Event],
    expected: &[(Ipv4Addr, Result<(), NtpError>)],
    passed: bool,
) {
    let actual: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Ntp { ip, result } => Some((*ip, *result)),
            _ => None,
        })
        .collect();
    assert_eq!(actual, expected, "{events:?}");
    assert_eq!(events.last(), Some(&Event::Finished(passed)), "{events:?}");
}

fn run_ntp_script(script: NtpScript, dual_dns: bool) -> (Vec<Event>, Vec<(i64, u64)>) {
    with_peer(B_IP, 1_000, 10, 3_000, false, Phase::DnsHttp, |device| {
        device.ntp_script = script;
        device.ntp_dns_dual = dual_dns;
        let events = run_check(device);
        assert_eq!(device.phase, Phase::Done);
        (events, device.ntp_queries.clone())
    })
}

fn assert_retry_queries(queries: &[(i64, u64)]) {
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert_eq!(queries[0].1, NONCE);
    assert_ne!(queries[1].1, NONCE);
    let delay = queries[1].0 - queries[0].0;
    assert!((5000..6000).contains(&delay), "retry delay {delay} ms");
}

fn assert_single_query(queries: &[(i64, u64)]) {
    assert_eq!(queries.len(), 1, "{queries:?}");
    assert_eq!(queries[0].1, NONCE);
}

#[test]
fn ntp_retry_succeeds_after_first_reply_is_dropped() {
    let (events, queries) = run_ntp_script(NtpScript::DropFirst, false);
    assert_ntp_outcomes(
        &events,
        &[(B_IP, Err(NtpError::NoReply)), (B_IP, Ok(()))],
        true,
    );
    assert_retry_queries(&queries);
}

#[test]
fn ntp_reports_no_reply_after_two_dropped_requests() {
    let (events, queries) = run_ntp_script(NtpScript::DropAll, false);
    assert_ntp_outcomes(
        &events,
        &[
            (B_IP, Err(NtpError::NoReply)),
            (B_IP, Err(NtpError::NoReply)),
        ],
        false,
    );
    assert_retry_queries(&queries);
}

#[test]
fn ntp_ignores_wrong_nonce_reply_then_accepts_valid_reply() {
    let (events, queries) = run_ntp_script(NtpScript::WrongNonceThenValid, false);
    assert_ntp_outcomes(&events, &[(B_IP, Ok(()))], true);
    assert_single_query(&queries);
}

#[test]
fn ntp_kiss_of_death_rate_is_reported_without_retry() {
    let (events, queries) = run_ntp_script(NtpScript::KissOfDeath, false);
    assert_ntp_outcomes(
        &events,
        &[(B_IP, Err(NtpError::KissOfDeath(*b"RATE")))],
        false,
    );
    assert_single_query(&queries);
}

#[test]
fn self_check_tries_second_a_record_for_ntp() {
    let (events, queries) = run_ntp_script(NtpScript::Normal, true);
    assert_ntp_outcomes(
        &events,
        &[(ANSWER_IP, Err(NtpError::NoReply)), (B_IP, Ok(()))],
        true,
    );
    assert_eq!(queries.len(), 1, "{queries:?}");
    assert_ne!(queries[0].1, NONCE);
}
