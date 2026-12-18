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

use crate::{capture, lan};

#[cfg(test)]
#[path = "net_check_tests.rs"]
mod tests;

const PORT: u16 = 42424;
const TIMEOUT: Duration = Duration::from_secs(1);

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
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).into_diagnostic()?;
    socket.connect(addr).into_diagnostic()?;
    socket.set_write_timeout(Some(TIMEOUT)).into_diagnostic()?;
    socket.set_read_timeout(Some(TIMEOUT)).into_diagnostic()?;
    socket.send(request).into_diagnostic()?;
    let mut reply = [0; 10]; // A truncated oversized datagram must not match.
    let n = socket.recv(&mut reply).into_diagnostic()?;
    ensure!(&reply[..n] == expected, "unexpected UDP reply");
    Ok(())
}

fn tcp(addr: SocketAddr, request: &[u8; 9], expected: &[u8; 9]) -> Result<()> {
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).into_diagnostic()?;
    stream.set_write_timeout(Some(TIMEOUT)).into_diagnostic()?;
    stream.write_all(request).into_diagnostic()?;
    let deadline = Instant::now() + TIMEOUT;
    let mut reply = [0; 9];
    let mut used = 0;
    while used < reply.len() {
        stream
            .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
            .into_diagnostic()?;
        let n = stream.read(&mut reply[used..]).into_diagnostic()?;
        ensure!(n != 0, "short TCP reply");
        used += n;
    }
    ensure!(&reply == expected, "unexpected TCP reply");
    Ok(())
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
