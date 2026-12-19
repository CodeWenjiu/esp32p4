//! One diagnostic session. UART stays on the capture thread while the LAN is probed.
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use espflash::cli::monitor::parser::InputParser;
use miette::{IntoDiagnostic, Result, bail, ensure};
use serialport::SerialPort;
use wireless::provision::BENCH_SIZE;

use super::lan;
use crate::capture;

#[cfg(test)]
#[path = "check_tests.rs"]
mod tests;

const PORT: u16 = 42424;
const TIMEOUT: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy)]
struct Board {
    ip: Ipv4Addr,
    mac: [u8; 6],
    cookie: u64,
}

impl Board {
    fn parse(fields: &str) -> Result<Self> {
        let mut fields = fields.split_whitespace();
        let ip = fields
            .next()
            .unwrap_or_default()
            .parse::<Ipv4Addr>()
            .into_diagnostic()?;
        let mac = u64::from_str_radix(fields.next().unwrap_or_default(), 16).into_diagnostic()?;
        let cookie =
            u64::from_str_radix(fields.next().unwrap_or_default(), 16).into_diagnostic()?;
        ensure!(
            fields.next().is_none()
                && ip.is_private()
                && mac != 0
                && mac < (1 << 48)
                && mac & (1 << 40) == 0,
            "invalid diagnostic address or MAC"
        );
        let mut bytes = [0; 6];
        bytes.copy_from_slice(&mac.to_be_bytes()[2..]);
        Ok(Self {
            ip,
            mac: bytes,
            cookie,
        })
    }
}

fn udp(addr: SocketAddr, request: &[u8; 9], expected: &[u8; 9]) -> Result<()> {
    let deadline = Instant::now() + 2 * TIMEOUT;
    udp_exchange(
        addr,
        request,
        expected,
        TIMEOUT,
        deadline,
        &AtomicBool::new(false),
    )
    .map(|_| ())
    .into_diagnostic()
}

fn tcp(addr: SocketAddr, request: &[u8; 9], expected: &[u8; 9]) -> Result<()> {
    let deadline = Instant::now() + 2 * TIMEOUT;
    let mut stream = None;
    tcp_exchange(
        &mut stream,
        addr,
        request,
        expected,
        TIMEOUT,
        deadline,
        &AtomicBool::new(false),
    )
    .map(|_| ())
    .into_diagnostic()
}

fn probe(board: Board, rounds: u8, deadline: Instant, stop: &AtomicBool) -> Result<()> {
    let ip = board.ip;
    let dev = lan::interface(ip)?;
    let addr = SocketAddr::from((ip, PORT));
    let mut passed = 0;
    for round in 1..=rounds {
        let budget = |cost| !stop.load(Ordering::Relaxed) && Instant::now() + cost < deadline;
        ensure!(
            budget(2 * TIMEOUT),
            "network check stopped before round {round}/{rounds}"
        );
        // Ping triggers neighbor resolution. Even if ICMP is blocked, check the
        // kernel's mapping before sending any application traffic to this IP.
        let ping = lan::ping(ip, &dev);
        let arp = lan::neighbor(ip, &dev, board.mac);
        let report = |name: &str, result: Result<()>| match result {
            Ok(()) => {
                eprintln!("[net {round}/{rounds}] {name}: OK");
                true
            }
            Err(e) => {
                eprintln!("[net {round}/{rounds}] {name}: {e}");
                false
            }
        };
        let icmp = report("ping", ping);
        if !report("ARP neighbor", arp) {
            eprintln!("[net {round}/{rounds}] UDP/TCP skipped: unverified neighbor");
            continue;
        }
        let mut request = [0; 9];
        request[..8].copy_from_slice(&board.cookie.to_be_bytes());
        request[8] = round;
        let mut expected = request;
        expected[8] |= 0x80;
        ensure!(budget(TIMEOUT), "network check stopped before UDP");
        let datagram = report("UDP", udp(addr, &request, &expected));
        ensure!(budget(2 * TIMEOUT), "network check stopped before TCP");
        let stream = report("TCP", tcp(addr, &request, &expected));
        if icmp && datagram && stream {
            passed += 1;
        }
    }
    ensure!(
        passed == rounds,
        "{ip} on {dev}: {passed}/{rounds} rounds passed; see protocol errors and NET: stats"
    );
    Ok(())
}

#[derive(Debug)]
enum ExchangeError {
    Lost,
    Bad(&'static str),
    Io(io::Error),
    Stop(&'static str),
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lost => f.write_str("reply timed out"),
            Self::Bad(message) => f.write_str(message),
            Self::Io(error) => error.fmt(f),
            Self::Stop(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for ExchangeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Stats {
    attempts: u32,
    ok: u32,
    rtt_total: Duration,
    max_rtt: Duration,
}

impl Stats {
    fn record_ok(&mut self, rtt: Duration) {
        self.ok += 1;
        self.rtt_total += rtt;
        if rtt > self.max_rtt {
            self.max_rtt = rtt;
        }
    }

    fn average_ms(&self) -> f64 {
        if self.ok == 0 {
            0.0
        } else {
            self.rtt_total.as_secs_f64() * 1000.0 / f64::from(self.ok)
        }
    }

    fn throughput_mib(&self) -> f64 {
        if self.rtt_total.is_zero() {
            0.0
        } else {
            let bytes = f64::from(self.ok) * 2.0 * BENCH_SIZE as f64;
            bytes / self.rtt_total.as_secs_f64() / (1024.0 * 1024.0)
        }
    }
}

fn bench_frame(cookie: u64, round: u8, reply: bool) -> [u8; BENCH_SIZE] {
    let mut frame = [0x5a; BENCH_SIZE];
    frame[..8].copy_from_slice(&cookie.to_be_bytes());
    frame[8] = if reply { round | 0x80 } else { round };
    frame
}

fn halted(deadline: Instant, stop: &AtomicBool) -> Option<&'static str> {
    if stop.load(Ordering::Relaxed) {
        Some("stopped")
    } else if Instant::now() >= deadline {
        Some("deadline reached")
    } else {
        None
    }
}

fn remaining(deadline: Instant, stop: &AtomicBool) -> std::result::Result<Duration, ExchangeError> {
    if stop.load(Ordering::Relaxed) {
        return Err(ExchangeError::Stop("stopped"));
    }
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(ExchangeError::Stop("deadline reached"));
    }
    Ok(left)
}

fn poll_slice(
    deadline: Instant,
    stop: &AtomicBool,
    attempt_end: Instant,
) -> std::result::Result<Duration, ExchangeError> {
    let left = remaining(deadline, stop)?;
    let attempt_left = attempt_end.saturating_duration_since(Instant::now());
    if attempt_left.is_zero() {
        return Err(ExchangeError::Lost);
    }
    Ok(left.min(attempt_left).min(POLL))
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn udp_exchange(
    addr: SocketAddr,
    request: &[u8],
    expected: &[u8],
    timeout: Duration,
    deadline: Instant,
    stop: &AtomicBool,
) -> std::result::Result<Duration, ExchangeError> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(ExchangeError::Io)?;
    socket.connect(addr).map_err(ExchangeError::Io)?;
    let started = Instant::now();
    let attempt_end = started + timeout;
    loop {
        let slice = poll_slice(deadline, stop, attempt_end)?;
        socket
            .set_write_timeout(Some(slice))
            .map_err(ExchangeError::Io)?;
        match socket.send(request) {
            Ok(n) if n == request.len() => break,
            Ok(_) => return Err(ExchangeError::Io(io::ErrorKind::WriteZero.into())),
            Err(e) if retryable(&e) => {}
            Err(e) => return Err(ExchangeError::Io(e)),
        }
    }
    // Extra capacity detects an oversized datagram instead of matching a prefix.
    let mut reply = vec![0; expected.len() + 1];
    loop {
        let slice = poll_slice(deadline, stop, attempt_end)?;
        socket
            .set_read_timeout(Some(slice))
            .map_err(ExchangeError::Io)?;
        match socket.recv(&mut reply) {
            Ok(n) => {
                if n != expected.len() || &reply[..n] != expected {
                    return Err(ExchangeError::Bad("unexpected UDP reply"));
                }
                return Ok(started.elapsed());
            }
            Err(e) if retryable(&e) => {}
            Err(e) => return Err(ExchangeError::Io(e)),
        }
    }
}

fn tcp_exchange(
    stream: &mut Option<TcpStream>,
    addr: SocketAddr,
    request: &[u8],
    expected: &[u8],
    timeout: Duration,
    deadline: Instant,
    stop: &AtomicBool,
) -> std::result::Result<Duration, ExchangeError> {
    if stream.is_none() {
        let left = remaining(deadline, stop)?;
        let connected = TcpStream::connect_timeout(&addr, left.min(timeout)).map_err(|e| {
            if Instant::now() >= deadline {
                ExchangeError::Stop("deadline reached")
            } else {
                ExchangeError::Io(e)
            }
        })?;
        *stream = Some(connected);
    }
    let Some(stream) = stream.as_mut() else {
        unreachable!("TCP stream connected above");
    };
    let started = Instant::now();
    let attempt_end = started + timeout;
    let mut written = 0;
    while written < request.len() {
        let slice = poll_slice(deadline, stop, attempt_end)?;
        stream
            .set_write_timeout(Some(slice))
            .map_err(ExchangeError::Io)?;
        match stream.write(&request[written..]) {
            Ok(0) => return Err(ExchangeError::Bad("short TCP write")),
            Ok(n) => written += n,
            Err(e) if retryable(&e) => {}
            Err(e) => return Err(ExchangeError::Io(e)),
        }
    }
    let mut reply = vec![0; expected.len()];
    let mut used = 0;
    while used < reply.len() {
        let slice = poll_slice(deadline, stop, attempt_end)?;
        stream
            .set_read_timeout(Some(slice))
            .map_err(ExchangeError::Io)?;
        match stream.read(&mut reply[used..]) {
            Ok(0) => return Err(ExchangeError::Bad("short TCP reply")),
            Ok(n) => used += n,
            Err(e) if retryable(&e) => {}
            Err(e) => return Err(ExchangeError::Io(e)),
        }
    }
    if reply.as_slice() != expected {
        return Err(ExchangeError::Bad("unexpected TCP reply"));
    }
    Ok(started.elapsed())
}

fn bench_rounds(
    addr: SocketAddr,
    cookie: u64,
    rounds: u8,
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<()> {
    ensure!(
        (1..=30).contains(&rounds),
        "network benchmark rounds must be 1-30"
    );
    let mut udp = Stats::default();
    let mut tcp = Stats::default();
    let mut lost = 0;
    let mut unmatched = 0;
    let mut io_errors = 0;
    let mut stream = None;
    let outcome = (|| -> Result<()> {
        for round in 1..=rounds {
            if let Some(reason) = halted(deadline, stop) {
                bail!("network benchmark {reason} before round {round}/{rounds}");
            }
            let request = bench_frame(cookie, round, false);
            let expected = bench_frame(cookie, round, true);

            udp.attempts += 1;
            match udp_exchange(addr, &request, &expected, TIMEOUT, deadline, stop) {
                Ok(rtt) => udp.record_ok(rtt),
                Err(ExchangeError::Stop(reason)) => {
                    bail!("network benchmark {reason} during round {round}/{rounds}");
                }
                Err(ExchangeError::Lost) => {
                    lost += 1;
                    eprintln!("[bench {round}/{rounds}] UDP: reply lost (timeout)");
                }
                Err(ExchangeError::Bad(message)) => {
                    unmatched += 1;
                    eprintln!("[bench {round}/{rounds}] UDP: {message}");
                }
                Err(ExchangeError::Io(error)) => {
                    io_errors += 1;
                    eprintln!("[bench {round}/{rounds}] UDP: {error}");
                }
            }

            if let Some(reason) = halted(deadline, stop) {
                bail!("network benchmark {reason} before TCP in round {round}/{rounds}");
            }
            tcp.attempts += 1;
            match tcp_exchange(
                &mut stream,
                addr,
                &request,
                &expected,
                TIMEOUT,
                deadline,
                stop,
            ) {
                Ok(rtt) => tcp.record_ok(rtt),
                Err(ExchangeError::Stop(reason)) => {
                    bail!("network benchmark {reason} during round {round}/{rounds}");
                }
                Err(e) => {
                    stream = None;
                    eprintln!("[bench {round}/{rounds}] TCP: {e}");
                }
            }
        }
        Ok(())
    })();
    eprintln!(
        "[bench] UDP: {}/{} ok, avg RTT {:.3} ms, max RTT {:.3} ms, {:.2} MiB/s round-trip, lost={lost}, unmatched={unmatched}, io={io_errors}",
        udp.ok,
        udp.attempts,
        udp.average_ms(),
        udp.max_rtt.as_secs_f64() * 1000.0,
        udp.throughput_mib()
    );
    eprintln!(
        "[bench] TCP: {}/{} ok, avg RTT {:.3} ms, max RTT {:.3} ms, {:.2} MiB/s round-trip",
        tcp.ok,
        tcp.attempts,
        tcp.average_ms(),
        tcp.max_rtt.as_secs_f64() * 1000.0,
        tcp.throughput_mib()
    );
    outcome?;
    let expected = u32::from(rounds);
    ensure!(
        udp.attempts == expected
            && udp.ok == expected
            && lost == 0
            && unmatched == 0
            && io_errors == 0
            && tcp.attempts == expected
            && tcp.ok == expected,
        "network benchmark failed: UDP {}/{} ok (lost={lost}, unmatched={unmatched}, io={io_errors}), TCP {}/{} ok",
        udp.ok,
        udp.attempts,
        tcp.ok,
        tcp.attempts
    );
    Ok(())
}

fn bench_probe(board: Board, rounds: u8, deadline: Instant, stop: &AtomicBool) -> Result<()> {
    let ip = board.ip;
    let dev = lan::interface(ip)?;
    ensure!(
        !stop.load(Ordering::Relaxed) && Instant::now() + 2 * TIMEOUT < deadline,
        "network benchmark stopped before LAN verification"
    );
    // Verify the direct private route and MAC before sending benchmark traffic.
    if let Err(e) = lan::ping(ip, &dev) {
        eprintln!("[bench] ping: {e}");
    }
    lan::neighbor(ip, &dev, board.mac)?;
    bench_rounds(
        SocketAddr::from((ip, PORT)),
        board.cookie,
        rounds,
        deadline,
        stop,
    )
}

#[derive(Default)]
struct Log {
    partial: Vec<u8>,
    received: bool,
    board: Option<Board>,
    counts: (u32, u32),
}

impl Log {
    fn feed(&mut self, bytes: &[u8], received: &str) -> Result<()> {
        for &byte in bytes {
            if byte != b'\n' {
                ensure!(self.partial.len() < 4096, "oversize diagnostic log line");
                self.partial.push(byte);
                continue;
            }
            let decoded = std::str::from_utf8(&self.partial).into_diagnostic()?;
            let line = console::strip_ansi_codes(decoded.trim_end());
            if line.ends_with(received.trim_end()) {
                self.received = true;
            } else if line.contains("[ERROR]")
                || line.contains("NET: stopped")
                || line.contains("AIC: no matching AP")
            {
                bail!("firmware stopped network check: {line}");
            } else if let Some((_, fields)) = line.split_once("NET: ready ") {
                ensure!(
                    self.received && self.board.is_none(),
                    "unexpected network check session"
                );
                self.board = Some(Board::parse(fields)?);
            } else if self.board.is_some()
                && let Some((_, stats)) = line.split_once("NET: stats ")
            {
                let count = |key| {
                    stats
                        .split_whitespace()
                        .find_map(|s| s.strip_prefix(key))
                        .unwrap_or_default()
                        .parse::<u32>()
                        .into_diagnostic()
                };
                self.counts = (count("udp=")?, count("tcp=")?);
            }
            self.partial.clear();
        }
        Ok(())
    }
}

pub(super) fn run(
    serial: &mut dyn SerialPort,
    parser: &mut impl InputParser,
    duration: Duration,
    rounds: u8,
    received: &str,
) -> Result<()> {
    run_with(serial, parser, duration, rounds, received, probe)
}

pub(super) fn bench(
    serial: &mut dyn SerialPort,
    parser: &mut impl InputParser,
    duration: Duration,
    rounds: u8,
    received: &str,
) -> Result<()> {
    ensure!(
        (1..=30).contains(&rounds),
        "network benchmark rounds must be 1-30"
    );
    run_with(serial, parser, duration, rounds, received, bench_probe)
}

fn run_with(
    serial: &mut dyn SerialPort,
    parser: &mut impl InputParser,
    duration: Duration,
    rounds: u8,
    received: &str,
    check: impl Fn(Board, u8, Instant, &AtomicBool) -> Result<()> + Sync,
) -> Result<()> {
    let start = Instant::now();
    let deadline = start + duration;
    let stop = AtomicBool::new(false);
    let mut log = Log::default();
    thread::scope(|scope| {
        let mut worker = None;
        let mut host_ok = false;
        let result = capture::watch(serial, parser, duration, io::stdout().lock(), |chunk| {
            log.feed(chunk, received)?;
            if !log.received {
                ensure!(
                    start.elapsed() < Duration::from_secs(3),
                    "missing Wi-Fi profile acknowledgement"
                );
            }
            if let Some(board) = log.board
                && worker.is_none()
                && !host_ok
            {
                eprintln!(
                    "[net] DHCP address {}, checking {rounds} round(s)",
                    board.ip
                );
                let (check, cancel) = (&check, &stop);
                worker = Some(scope.spawn(move || check(board, rounds, deadline, cancel)));
            }
            if let Some(handle) = worker.take_if(|w| w.is_finished()) {
                handle
                    .join()
                    .map_err(|_| miette::miette!("network worker panicked"))??;
                host_ok = true;
            }
            let required = u32::from(rounds);
            Ok(host_ok && log.counts.0 >= required && log.counts.1 >= required)
        });
        stop.store(true, Ordering::Relaxed);
        if !result? {
            let stage = if log.board.is_none() {
                "DHCP and NET: ready"
            } else if host_ok {
                "board counters"
            } else {
                "LAN probes"
            };
            bail!("network check timed out waiting for {stage}");
        }
        eprintln!("[net] PASS: {rounds}/{rounds} rounds confirmed by host and board");
        Ok(())
    })
}
