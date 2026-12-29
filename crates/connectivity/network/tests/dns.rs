use core::{
    future::{Future, poll_fn},
    net::Ipv4Addr,
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::{cell::Cell, collections::VecDeque, rc::Rc};

use network::{
    Buffers, Config, Device, Instant, IoError, Ipv4Cidr, Network, Resources, Slots, Stack,
    diagnostics::{DownloadError, Event, HttpError, NtpError, SelfCheck, Service, download},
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
const SELF_CHECK_ROUNDS: u8 = 30;
const HEAD_REQUEST: &[u8] =
    b"HEAD / HTTP/1.1\r\nHost: http.example.test\r\nConnection: close\r\n\r\n";
const HTTP_PART_ONE: &[u8] = b"HTTP/1.1 ";
const HTTP_PART_TWO: &[u8] = b"200 OK\r\nContent-Length: 0\r\n\r\n";
const HTTP_STATUS_503: &[u8] = b"503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
const HTTP_BAD_STATUS: &[u8] = b"nope\r\n\r\n";
const LISTEN_PORT: u16 = 8080;
const LISTEN_REQUEST: &[u8] = b"ping";
const LISTEN_REPLY: &[u8] = b"pong";
const DOWNLOAD_PATH: &str = "/firmware.bin";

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
    ReplayDns(&'static [u8]),
    Bulk,
    TcpListen,
    TcpListenReply,
    DnsHttp,
    HttpRequest,
    HttpChunkTwo,
    DnsDownload,
    DownloadRequest,
    DownloadChunks,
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
    http_dns: &'static [Ipv4Addr],
    http_reply: &'static [u8],
    download_response: Vec<u8>,
    download_split: usize,
    download_sent: usize,
    download_keep_open: bool,
    ntp_script: NtpScript,
    ntp_dns_dual: bool,
    ntp_queries: Vec<(i64, u64)>,
    restarts: u8,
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
            http_dns: &[B_IP],
            http_reply: HTTP_PART_TWO,
            download_response: Vec::new(),
            download_split: 0,
            download_sent: 0,
            download_keep_open: false,
            ntp_script: NtpScript::Normal,
            ntp_dns_dual: false,
            ntp_queries: Vec::new(),
            restarts: 0,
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
            http_dns,
            http_reply,
            download_response,
            download_split,
            download_sent,
            download_keep_open,
            ntp_script,
            ntp_dns_dual,
            ntp_queries,
            restarts,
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
                Phase::ReplayDns(reply) => {
                    let response = [&query[..2], reply].concat();
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    *phase = Phase::Done;
                }
                Phase::DnsHttp => {
                    let response = build_a_response_many(query, HTTP_NAME_WIRE, http_dns);
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    *phase = Phase::HttpRequest;
                }
                Phase::DnsDownload => {
                    let response = build_a_response_many(query, HTTP_NAME_WIRE, http_dns);
                    peer.udp().send_slice(&response, meta.endpoint).unwrap();
                    *phase = Phase::DownloadRequest;
                }
                Phase::DnsNtp | Phase::HttpRequest => {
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
                            let allowed = (usize::from(*restarts) + 1).max(2);
                            assert!(index < allowed, "unexpected extra NTP request");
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
                            // 2020-01-01 00:00:00.500 UTC, distinct from the request nonce.
                            let valid = build_ntp_reply(
                                nonce,
                                2,
                                [0; 4],
                                (3_786_825_600u64 << 32) | (1 << 31),
                            );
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
                    if *phase == Phase::Done && index < usize::from(*restarts) {
                        http_buf.clear();
                        peer.udp().close();
                        peer.udp().bind(53).unwrap();
                        let tcp = peer.tcp().0;
                        tcp.abort();
                        tcp.listen(80).unwrap();
                        *phase = Phase::DnsHttp;
                    }
                }
                other => panic!("unexpected UDP in {other:?}"),
            }
        }

        match *phase {
            Phase::TcpListen => {
                let tcp = peer.tcp().0;
                if matches!(tcp.state(), tcp::State::Established | tcp::State::CloseWait) {
                    assert_eq!(
                        tcp.send_slice(LISTEN_REQUEST).unwrap(),
                        LISTEN_REQUEST.len()
                    );
                    *phase = Phase::TcpListenReply;
                }
            }
            Phase::TcpListenReply => {
                let tcp = peer.tcp().0;
                let mut chunk = [0u8; 16];
                if let Ok(n) = tcp.recv_slice(&mut chunk) {
                    http_buf.extend_from_slice(&chunk[..n]);
                }
                if http_buf.len() >= LISTEN_REPLY.len() {
                    assert_eq!(http_buf.as_slice(), LISTEN_REPLY);
                    tcp.close();
                    *phase = Phase::Done;
                }
            }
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
                    assert_eq!(tcp.send_slice(http_reply).unwrap(), http_reply.len());
                    *phase = Phase::DnsNtp;
                }
            }
            Phase::DownloadRequest => {
                let tcp = peer.tcp().0;
                if matches!(tcp.state(), tcp::State::Established | tcp::State::CloseWait) {
                    let mut chunk = [0u8; 256];
                    if let Ok(n) = tcp.recv_slice(&mut chunk) {
                        http_buf.extend_from_slice(&chunk[..n]);
                    }
                    if http_buf.windows(4).any(|window| window == b"\r\n\r\n") {
                        assert_eq!(
                            tcp.send_slice(&download_response[..*download_split])
                                .unwrap(),
                            *download_split
                        );
                        *download_sent = *download_split;
                        *phase = Phase::DownloadChunks;
                    }
                }
            }
            Phase::DownloadChunks => {
                let tcp = peer.tcp().0;
                if tcp.may_send() {
                    let sent = tcp
                        .send_slice(&download_response[*download_sent..])
                        .unwrap();
                    *download_sent += sent;
                    if *download_sent == download_response.len() {
                        if !*download_keep_open {
                            tcp.close();
                        }
                        *phase = Phase::Done;
                    }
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
        if self.steps == 2 && self.phase == Phase::TcpListen {
            let (tcp, cx) = self.peer.tcp();
            tcp.abort();
            tcp.connect(cx, (A_IP, LISTEN_PORT), 40000).unwrap();
        }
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

fn run_app_resources<R>(
    device: &mut Mock<'_, '_>,
    config: Config,
    app: impl AsyncFnOnce(&Network<'_>) -> R,
) -> Result<R, network::Exit<LinkError>> {
    let clock = device.clock.clone();
    let mut resources = Resources::<2, 2>::new();
    let mut task = pin!(network::run_with(
        device,
        1,
        config,
        &mut resources,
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
fn tcp_listener_exchanges_data_with_dual_stack_peer() {
    with_peer(B_IP, 0, 10, 400, false, Phase::TcpListen, |device| {
        run_app_resources(device, config(A_IP, None), async |net: &Network<'_>| {
            let listener = net.tcp_listen(LISTEN_PORT).expect("listen");
            let mut stream = listener.accept().await.expect("accept");
            let mut buf = [0u8; 16];
            let mut received = Vec::new();
            while received.len() < LISTEN_REQUEST.len() {
                let n = stream.read(&mut buf).await.expect("read");
                assert!(n > 0);
                received.extend_from_slice(&buf[..n]);
            }
            assert_eq!(received, LISTEN_REQUEST);
            stream.write_all(LISTEN_REPLY).await.expect("write");
            stream.flush().await.expect("flush");
            assert_eq!(stream.read(&mut buf).await, Ok(0));
            net.timeout(1000, stream.close()).await.unwrap();
            assert!(net.tcp_listen(LISTEN_PORT).is_ok());
        })
        .unwrap();
        assert_eq!(device.phase, Phase::Done);
        assert_eq!(device.http_buf, LISTEN_REPLY);
    });
}

#[test]
fn two_udp_send_to_futures_complete_together() {
    with_peer(B_IP, 0, 10, 400, false, Phase::Done, |device| {
        let result = run_app_resources(device, config(A_IP, None), async |net: &Network<'_>| {
            let mut first_socket = net.udp_bind(40000).expect("first udp bind");
            let mut second_socket = net.udp_bind(40001).expect("second udp bind");
            let mut first = pin!(first_socket.send_to(b"first", (B_IP, 9)));
            let mut second = pin!(second_socket.send_to(b"second", (B_IP, 9)));
            let (mut first_done, mut second_done) = (None, None);
            poll_fn(|cx| {
                if first_done.is_none()
                    && let Poll::Ready(result) = first.as_mut().poll(cx)
                {
                    first_done = Some(result);
                }
                if second_done.is_none()
                    && let Poll::Ready(result) = second.as_mut().poll(cx)
                {
                    second_done = Some(result);
                }
                match (first_done, second_done) {
                    (Some(first), Some(second)) => Poll::Ready((first, second)),
                    _ => Poll::Pending,
                }
            })
            .await
        })
        .unwrap();
        assert_eq!(result, (Ok(()), Ok(())));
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
fn resolve_accepts_the_routers_iclass_a_reply() {
    // Captured UDP payload without the transaction ID, supplied by the live query.
    let reply = b"\x81\x80\x00\x01\x00\x01\x00\x00\x00\x00\
        \x06iclass\x04ucas\x03edu\x02cn\x00\x00\x01\x00\x01\
        \xc0\x0c\x00\x01\x00\x01\x00\x00\x0a\x68\x00\x04\x7c\x10\x4b\x6a";
    with_peer(B_IP, 0, 10, 64, false, Phase::ReplayDns(reply), |device| {
        let resolved = run_app(device, config_via(A_IP, B_IP), async |net| {
            net.resolve("iclass.ucas.edu.cn").await
        })
        .unwrap();
        assert_eq!(resolved, Ok(Ipv4Addr::new(124, 16, 75, 106)));
        assert_eq!(device.phase, Phase::Done);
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
            Event::Http {
                ip: B_IP,
                result: Ok(200),
            },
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
fn self_check_paces_thirty_rounds_with_distinct_ntp_nonces() {
    with_peer(B_IP, 1_000, 10, 100_000, false, Phase::DnsHttp, |device| {
        device.restarts = SELF_CHECK_ROUNDS - 1;
        let mut events = Vec::new();
        let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
            SelfCheck::new(HTTP_HOST, NTP_HOST, NONCE)
                .run_rounds(net, SELF_CHECK_ROUNDS, |event| events.push(event))
                .await;
        });
        assert!(result.is_ok(), "self-check failed: {result:?}");
        let finished: Vec<_> = events
            .iter()
            .filter(|event| matches!(event, Event::Finished(_)))
            .collect();
        assert_eq!(finished, [&Event::Finished(true)], "{events:?}");
        assert_eq!(events.last(), Some(&Event::Finished(true)));
        let rounds: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Round(round, total) => Some((*round, *total)),
                _ => None,
            })
            .collect();
        assert_eq!(
            rounds,
            (1..=SELF_CHECK_ROUNDS)
                .map(|round| (round, SELF_CHECK_ROUNDS))
                .collect::<Vec<_>>()
        );
        let expected_nonces: Vec<_> = (0..SELF_CHECK_ROUNDS)
            .map(|round| NONCE.wrapping_add(u64::from(round) * 2))
            .collect();
        let nonces: Vec<_> = device.ntp_queries.iter().map(|&(_, nonce)| nonce).collect();
        assert_eq!(nonces, expected_nonces);
        for (round, pair) in device.ntp_queries.windows(2).enumerate() {
            let interval = pair[1].0 - pair[0].0;
            assert!(
                (16_000..17_000).contains(&interval),
                "round {} interval {interval} ms",
                round + 2
            );
        }
        assert_eq!(device.phase, Phase::Done);
    });
}

#[test]
fn self_check_stops_after_failing_first_round() {
    with_peer(B_IP, 1_000, 10, 2_000, true, Phase::DnsHttp, |device| {
        device.restarts = SELF_CHECK_ROUNDS - 1;
        let mut events = Vec::new();
        let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
            SelfCheck::new(HTTP_HOST, NTP_HOST, NONCE)
                .run_rounds(net, SELF_CHECK_ROUNDS, |event| events.push(event))
                .await;
        });
        assert!(result.is_ok(), "self-check failed: {result:?}");
        assert_eq!(events.first(), Some(&Event::Round(1, SELF_CHECK_ROUNDS)));
        assert_eq!(events.last(), Some(&Event::Finished(false)));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::Finished(_)))
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Round(2, _)))
        );
        assert_eq!(device.ntp_queries.len(), 1, "{events:?}");
        assert_eq!(device.ntp_queries[0].1, NONCE);
    });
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
            Event::Http {
                ip: B_IP,
                result: Ok(200),
            },
            Event::Dns(Service::Ntp, Some(B_IP)),
            Event::Ntp {
                ip: B_IP,
                result: Ok(()),
            },
            Event::Finished(false),
        ]
    );
}

fn assert_http_outcomes(
    http_dns: &'static [Ipv4Addr],
    http_reply: &'static [u8],
    expected: &[(Ipv4Addr, Result<u16, HttpError>)],
    passed: bool,
) {
    let events = with_peer(B_IP, 1_000, 10, 2_000, false, Phase::DnsHttp, |device| {
        device.http_dns = http_dns;
        device.http_reply = http_reply;
        run_check(device)
    });
    let actual: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Http { ip, result } => Some((*ip, *result)),
            _ => None,
        })
        .collect();
    assert_eq!(actual, expected, "{events:?}");
    assert!(
        events.contains(&Event::Ntp {
            ip: B_IP,
            result: Ok(())
        }),
        "{events:?}"
    );
    assert_eq!(events.last(), Some(&Event::Finished(passed)), "{events:?}");
}

#[test]
fn http_retries_second_a_record_after_connect_timeout() {
    assert_http_outcomes(
        &[UNREACHABLE_IP, B_IP],
        HTTP_PART_TWO,
        &[
            (UNREACHABLE_IP, Err(HttpError::Connect(IoError::Timeout))),
            (B_IP, Ok(200)),
        ],
        true,
    );
}

#[test]
fn http_status_and_format_errors_do_not_retry_and_keep_ntp() {
    for (reply, expected) in [
        (HTTP_STATUS_503, Ok(503)),
        (HTTP_BAD_STATUS, Err(HttpError::InvalidStatus)),
        (&[b'x'; 128][..], Err(HttpError::StatusTooLong)),
    ] {
        assert_http_outcomes(&[B_IP, UNREACHABLE_IP], reply, &[(B_IP, expected)], false);
    }
}

#[test]
fn http_same_address_retry_caps_at_two_timeouts() {
    assert_http_outcomes(
        &[UNREACHABLE_IP],
        HTTP_PART_TWO,
        &[(UNREACHABLE_IP, Err(HttpError::Connect(IoError::Timeout))); 2],
        false,
    );
}

#[test]
fn partial_http_status_times_out_in_receive_before_fallback() {
    assert_http_outcomes(
        &[B_IP, UNREACHABLE_IP],
        b"20",
        &[
            (B_IP, Err(HttpError::Receive(IoError::Timeout))),
            (UNREACHABLE_IP, Err(HttpError::Connect(IoError::Timeout))),
        ],
        false,
    );
}

fn http_download_response(content_length: usize, body_len: usize) -> (Vec<u8>, usize) {
    let mut response = b"HTTP/1.1 200 OK\r\nContent-Length: ".to_vec();
    let split = response.len();
    response.extend_from_slice(format!("{content_length}\r\nConnection: close\r\n\r\n").as_bytes());
    response.extend((0..body_len).map(|i| i as u8));
    (response, split)
}

fn assert_download_request(request: &[u8]) {
    let text = core::str::from_utf8(request).expect("ASCII GET request");
    let (head, trailing) = text.split_once("\r\n\r\n").expect("complete GET headers");
    assert_eq!(trailing, "");
    let mut lines = head.split("\r\n");
    let request_line = format!("GET {DOWNLOAD_PATH} HTTP/1.1");
    assert_eq!(lines.next(), Some(request_line.as_str()));
    let host = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then_some(value.trim())
        })
        .expect("Host header");
    let host_with_port = format!("{HTTP_HOST}:80");
    assert!(
        host == HTTP_HOST || host == host_with_port.as_str(),
        "unexpected Host header: {host:?}"
    );
}

#[test]
fn download_literal_ipv4_uses_custom_port_without_dns() {
    with_peer(
        B_IP,
        1_000,
        10,
        1_000,
        false,
        Phase::DownloadRequest,
        |device| {
            let tcp = device.peer.tcp().0;
            tcp.abort();
            tcp.listen(8080).unwrap();
            (device.download_response, device.download_split) = http_download_response(17, 17);
            let host = B_IP.to_string();
            let data = run_app(device, config(A_IP, None), async |net| {
                download(net, &host, 8080, DOWNLOAD_PATH).await
            })
            .unwrap()
            .unwrap();
            assert_eq!(data.bytes, 17);
            let request = core::str::from_utf8(&device.http_buf).unwrap();
            assert!(request.contains(&format!("\r\nHost: {host}:8080\r\n")));
        },
    );
}

#[test]
fn download_streams_large_http_body_and_parses_split_headers() {
    const BODY_LEN: usize = 64 * 1024;
    let (response, split) = http_download_response(BODY_LEN, BODY_LEN);
    with_peer(
        B_IP,
        1_000,
        10,
        4_000,
        false,
        Phase::DnsDownload,
        |device| {
            device.download_response = response;
            device.download_split = split;
            let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
                download(net, HTTP_HOST, 80, DOWNLOAD_PATH).await
            })
            .unwrap();
            let result = result.unwrap();
            assert_download_request(&device.http_buf);
            assert_eq!(result.bytes, BODY_LEN as u32);
            assert!(result.connect_ms > 0 && result.connect_ms < result.elapsed_ms);
            assert_eq!(result.kbps(), 8 * BODY_LEN as u64 / result.elapsed_ms);
            assert_eq!(device.phase, Phase::Done);
        },
    );
}

#[test]
fn download_reports_early_eof_before_content_length() {
    let (response, split) = http_download_response(4096, 512);
    with_peer(
        B_IP,
        1_000,
        10,
        3_000,
        false,
        Phase::DnsDownload,
        |device| {
            device.download_response = response;
            device.download_split = split;
            let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
                download(net, HTTP_HOST, 80, DOWNLOAD_PATH).await
            })
            .unwrap();
            assert_eq!(
                result,
                Err(DownloadError::UnexpectedEof {
                    received: 512,
                    expected: Some(4096)
                })
            );
            assert_download_request(&device.http_buf);
            assert_eq!(device.phase, Phase::Done);
        },
    );
}

#[test]
fn download_times_out_when_server_stalls_without_fin() {
    let (response, split) = http_download_response(4096, 512);
    with_peer(
        B_IP,
        1_000,
        10,
        100_000,
        false,
        Phase::DnsDownload,
        |device| {
            device.download_response = response;
            device.download_split = split;
            device.download_keep_open = true;
            let result = run_app(device, config_via(A_IP, B_IP), async |net: &Network<'_>| {
                download(net, HTTP_HOST, 80, DOWNLOAD_PATH).await
            })
            .unwrap();
            assert_eq!(result, Err(DownloadError::Receive(IoError::Timeout)));
            assert_download_request(&device.http_buf);
            assert_eq!(device.phase, Phase::Done);
        },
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
fn ntp_query_returns_server_time_and_never_retries_implicitly() {
    for (script, expected) in [
        (NtpScript::WrongNonceThenValid, Ok(1_577_836_800_500)),
        (NtpScript::DropAll, Err(NtpError::NoReply)),
        (NtpScript::KissOfDeath, Err(NtpError::KissOfDeath(*b"RATE"))),
    ] {
        with_peer(B_IP, 0, 10, 1_000, false, Phase::DnsNtp, |device| {
            device.ntp_script = script;
            run_app(device, config(A_IP, Some(B_IP)), async |net| {
                let ip = net.resolve(NTP_HOST).await.unwrap();
                assert_eq!(network::ntp::query(net, ip, NONCE).await, expected);
                assert!(net.udp_bind(0).is_ok());
            })
            .unwrap();
            assert_single_query(&device.ntp_queries);
        });
    }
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
