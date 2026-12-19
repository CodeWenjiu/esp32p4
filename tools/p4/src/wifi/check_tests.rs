use super::*;
use std::net::TcpListener;

const REQUEST: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 1];
const EXPECTED: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 0x81];
const RECEIVED: &str = "AIC: Wi-Fi profile received\r\n";
const READY: &str = "[INFO ] NET: ready 192.168.1.2 020102030405 102030405060708\r\n";
const BENCH_COOKIE: u64 = 0x0102_0304_0506_0708;

#[test]
fn diagnostic_log_requires_one_valid_session() {
    let mut log = Log::default();
    assert!(log.feed(READY.as_bytes(), RECEIVED).is_err());
    for bad in [
        "8.8.8.8 20102030405 1",
        "127.0.0.1 20102030405 1",
        "10.0.0.1 ffffffffffff 1",
        "10.0.0.1 0 1",
        "10.0.0.1 20102030405 1 extra",
    ] {
        assert!(Board::parse(bad).is_err());
    }
    let mut log = Log::default();
    for chunk in format!("[INFO ] {RECEIVED}{READY}").as_bytes().chunks(3) {
        log.feed(chunk, RECEIVED).unwrap();
    }
    let board = log.board.unwrap();
    assert_eq!(board.ip, Ipv4Addr::new(192, 168, 1, 2));
    assert_eq!(board.mac, [2, 1, 2, 3, 4, 5]);
    assert_eq!(board.cookie.to_be_bytes(), REQUEST[..8]);
    assert!(log.feed(READY.as_bytes(), RECEIVED).is_err());
}

#[test]
fn colored_firmware_error_stops_check_even_across_reads() {
    let mut log = Log::default();
    log.feed(b"[\x1b[31", RECEIVED).unwrap();
    let error = log
        .feed(b"mERROR\x1b[0m] AIC: boot failed\r\n", RECEIVED)
        .unwrap_err();
    assert!(error.to_string().contains("[ERROR] AIC: boot failed"));
}

#[cfg(unix)]
#[test]
fn serial_check_needs_both_host_and_board_confirmation() {
    use espflash::cli::monitor::parser::serial::Serial;
    for (tail, success, host_ok) in [
        ("NET: stats udp=2 tcp=2\r\n", true, true),
        ("NET: stats udp=2 tcp=1\r\n", false, true),
        ("NET: stats udp=2 tcp=2\r\n", false, false),
        (
            "[ERROR] AIC: session ended: Transport(Crc)\r\n",
            false,
            true,
        ),
        ("[WARN ] NET: stopped (address changed)\r\n", false, true),
    ] {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.write_all(format!("{RECEIVED}{READY}{tail}").as_bytes())
            .unwrap();
        let result = run_with(
            &mut client,
            &mut Serial,
            Duration::from_millis(300),
            2,
            RECEIVED,
            |_, rounds, _, _| {
                assert_eq!(rounds, 2);
                ensure!(host_ok, "synthetic failed round");
                Ok(())
            },
        );
        assert_eq!(result.is_ok(), success, "{tail}: {result:?}");
    }
}

#[test]
fn udp_accepts_matching_reply() {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = server.local_addr().unwrap();
    let handle = thread::spawn(move || {
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut buf = [0; 9];
        let (n, peer) = server.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], &REQUEST);
        server.send_to(&EXPECTED, peer).unwrap();
    });
    udp(addr, &REQUEST, &EXPECTED).unwrap();
    handle.join().unwrap();
}

#[test]
fn udp_rejects_oversized_reply() {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = server.local_addr().unwrap();
    let handle = thread::spawn(move || {
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut buf = [0; 9];
        let (_, peer) = server.recv_from(&mut buf).unwrap();
        let mut oversized = [0; 10];
        oversized[..9].copy_from_slice(&EXPECTED);
        server.send_to(&oversized, peer).unwrap();
    });
    let err = udp(addr, &REQUEST, &EXPECTED).unwrap_err();
    assert!(err.to_string().contains("unexpected UDP reply"));
    handle.join().unwrap();
}

#[test]
fn tcp_accepts_fragmented_reply() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut request = [0; 9];
        stream.read_exact(&mut request).unwrap();
        assert_eq!(request, REQUEST);
        stream.write_all(&EXPECTED[..4]).unwrap();
        thread::sleep(Duration::from_millis(20));
        stream.write_all(&EXPECTED[4..]).unwrap();
    });
    tcp(addr, &REQUEST, &EXPECTED).unwrap();
    handle.join().unwrap();
}

#[test]
fn tcp_rejects_truncated_reply() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut request = [0; 9];
        stream.read_exact(&mut request).unwrap();
        assert_eq!(request, REQUEST);
        stream.write_all(&EXPECTED[..4]).unwrap();
        // Dropping the stream closes it, leaving the client with EOF before 9 bytes.
    });
    let err = tcp(addr, &REQUEST, &EXPECTED).unwrap_err();
    assert!(err.to_string().contains("short TCP reply"));
    handle.join().unwrap();
}

#[test]
fn bench_frame_uses_lan_header_and_0x5a_payload() {
    assert_eq!(BENCH_SIZE, 1024);
    let request = bench_frame(BENCH_COOKIE, 30, false);
    assert_eq!(&request[..8], &BENCH_COOKIE.to_be_bytes());
    assert_eq!(request[8], 30);
    assert!(request[9..].iter().all(|&b| b == 0x5a));
    let reply = bench_frame(BENCH_COOKIE, 30, true);
    assert_eq!(&reply[..8], &BENCH_COOKIE.to_be_bytes());
    assert_eq!(reply[8], 30 | 0x80);
    assert!(reply[9..].iter().all(|&b| b == 0x5a));
}

#[test]
fn bench_stats_report_average_max_and_round_trip_throughput() {
    let mut stats = Stats::default();
    assert_eq!(stats.average_ms(), 0.0);
    assert_eq!(stats.throughput_mib(), 0.0);
    stats.record_ok(Duration::from_millis(2));
    stats.record_ok(Duration::from_millis(4));
    assert_eq!(stats.ok, 2);
    assert!((stats.average_ms() - 3.0).abs() < 1e-9);
    assert_eq!(stats.max_rtt, Duration::from_millis(4));
    let expected = (2.0 * 2.0 * BENCH_SIZE as f64) / 0.006 / (1024.0 * 1024.0);
    assert!((stats.throughput_mib() - expected).abs() < 1e-9);
}

fn udp_bench_case(
    reply: impl FnOnce(&[u8; BENCH_SIZE]) -> Option<Vec<u8>> + Send + 'static,
    timeout: Duration,
) -> std::result::Result<Duration, ExchangeError> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = server.local_addr().unwrap();
    let request = bench_frame(BENCH_COOKIE, 1, false);
    let expected = bench_frame(BENCH_COOKIE, 1, true);
    let handle = thread::spawn(move || {
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut buf = [0; BENCH_SIZE];
        let (n, peer) = server.recv_from(&mut buf).unwrap();
        assert_eq!(n, BENCH_SIZE);
        assert_eq!(buf, request);
        match reply(&expected) {
            Some(data) => {
                server.send_to(&data, peer).unwrap();
            }
            None => thread::sleep(Duration::from_millis(150)),
        }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = AtomicBool::new(false);
    let result = udp_exchange(addr, &request, &expected, timeout, deadline, &stop);
    handle.join().unwrap();
    result
}

#[test]
fn bench_udp_rejects_bad_frames_and_reports_timeout() {
    let err = udp_bench_case(
        |reply| {
            let mut bad = reply.to_vec();
            bad[BENCH_SIZE - 1] ^= 1;
            Some(bad)
        },
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(matches!(err, ExchangeError::Bad("unexpected UDP reply")));

    let err = udp_bench_case(
        |reply| Some(reply[..BENCH_SIZE - 1].to_vec()),
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(matches!(err, ExchangeError::Bad("unexpected UDP reply")));

    let err = udp_bench_case(|_| None, Duration::from_millis(30)).unwrap_err();
    assert!(matches!(err, ExchangeError::Lost));
}

fn tcp_bench_case(
    reply: impl FnOnce(&[u8; BENCH_SIZE], &mut TcpStream) + Send + 'static,
    timeout: Duration,
) -> std::result::Result<Duration, ExchangeError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let request = bench_frame(BENCH_COOKIE, 1, false);
    let expected = bench_frame(BENCH_COOKIE, 1, true);
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut buf = [0; BENCH_SIZE];
        stream.read_exact(&mut buf).unwrap();
        assert_eq!(buf, request);
        reply(&expected, &mut stream);
    });
    let mut stream = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = AtomicBool::new(false);
    let result = tcp_exchange(
        &mut stream,
        addr,
        &request,
        &expected,
        timeout,
        deadline,
        &stop,
    );
    handle.join().unwrap();
    result
}

#[test]
fn bench_tcp_persists_across_rounds() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        for round in 1..=2 {
            let mut request = [0; BENCH_SIZE];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request, bench_frame(BENCH_COOKIE, round, false));
            stream
                .write_all(&bench_frame(BENCH_COOKIE, round, true))
                .unwrap();
        }
    });
    let mut stream = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = AtomicBool::new(false);
    for round in 1..=2 {
        let request = bench_frame(BENCH_COOKIE, round, false);
        let expected = bench_frame(BENCH_COOKIE, round, true);
        tcp_exchange(
            &mut stream,
            addr,
            &request,
            &expected,
            Duration::from_millis(200),
            deadline,
            &stop,
        )
        .unwrap();
    }
    assert!(stream.is_some());
    handle.join().unwrap();
}

#[test]
fn bench_tcp_rejects_bad_and_timed_out_replies() {
    let err = tcp_bench_case(
        |reply, stream| {
            let mut bad = *reply;
            bad[BENCH_SIZE - 1] ^= 1;
            stream.write_all(&bad).unwrap();
        },
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(matches!(err, ExchangeError::Bad("unexpected TCP reply")));

    let err = tcp_bench_case(
        |_, _| thread::sleep(Duration::from_millis(150)),
        Duration::from_millis(30),
    )
    .unwrap_err();
    assert!(matches!(err, ExchangeError::Lost));
}

#[test]
fn bench_rounds_runs_udp_and_persistent_tcp() {
    const ROUNDS: u8 = 2;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let udp = UdpSocket::bind(addr).unwrap();
    let tcp_handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        for round in 1..=ROUNDS {
            let mut request = [0; BENCH_SIZE];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request, bench_frame(BENCH_COOKIE, round, false));
            stream
                .write_all(&bench_frame(BENCH_COOKIE, round, true))
                .unwrap();
        }
    });
    let udp_handle = thread::spawn(move || {
        udp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        for round in 1..=ROUNDS {
            let mut request = [0; BENCH_SIZE];
            let (n, peer) = udp.recv_from(&mut request).unwrap();
            assert_eq!(n, BENCH_SIZE);
            assert_eq!(request, bench_frame(BENCH_COOKIE, round, false));
            udp.send_to(&bench_frame(BENCH_COOKIE, round, true), peer)
                .unwrap();
        }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = AtomicBool::new(false);
    bench_rounds(addr, BENCH_COOKIE, ROUNDS, deadline, &stop).unwrap();
    tcp_handle.join().unwrap();
    udp_handle.join().unwrap();
}

#[test]
fn bench_rounds_rejects_bad_udp_reply() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let udp = UdpSocket::bind(addr).unwrap();
    let tcp_handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; BENCH_SIZE];
        stream.read_exact(&mut request).unwrap();
        stream
            .write_all(&bench_frame(BENCH_COOKIE, 1, true))
            .unwrap();
    });
    let udp_handle = thread::spawn(move || {
        let mut request = [0; BENCH_SIZE];
        let (_, peer) = udp.recv_from(&mut request).unwrap();
        let mut bad = bench_frame(BENCH_COOKIE, 1, true).to_vec();
        bad.push(0x5a);
        udp.send_to(&bad, peer).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = AtomicBool::new(false);
    let err = bench_rounds(addr, BENCH_COOKIE, 1, deadline, &stop).unwrap_err();
    assert!(err.to_string().contains("UDP 0/1"), "{err}");
    tcp_handle.join().unwrap();
    udp_handle.join().unwrap();
}

#[test]
fn bench_rounds_honors_deadline_and_stop() {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = udp.local_addr().unwrap();
    let handle = thread::spawn(move || {
        udp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut buf = [0; BENCH_SIZE];
        udp.recv_from(&mut buf).unwrap();
        thread::sleep(Duration::from_millis(300));
    });
    let start = Instant::now();
    let err = bench_rounds(
        addr,
        BENCH_COOKIE,
        1,
        start + Duration::from_millis(120),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    assert!(err.to_string().contains("deadline"), "{err}");
    handle.join().unwrap();

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
    let stop = AtomicBool::new(true);
    let err = bench_rounds(
        addr,
        BENCH_COOKIE,
        1,
        Instant::now() + Duration::from_secs(1),
        &stop,
    )
    .unwrap_err();
    assert!(err.to_string().contains("stopped"), "{err}");
    let stop = AtomicBool::new(false);
    for rounds in [0, 31] {
        let err = bench_rounds(
            addr,
            BENCH_COOKIE,
            rounds,
            Instant::now() + Duration::from_secs(1),
            &stop,
        )
        .unwrap_err();
        assert!(err.to_string().contains("1-30"), "{err}");
    }
}
