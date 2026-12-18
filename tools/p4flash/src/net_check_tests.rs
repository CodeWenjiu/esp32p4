use super::*;
use std::net::TcpListener;

const REQUEST: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 1];
const EXPECTED: [u8; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 0x81];
const RECEIVED: &str = "AIC: Wi-Fi profile received\r\n";
const READY: &str = "[INFO ] NET: ready 192.168.1.2 020102030405 102030405060708\r\n";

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
