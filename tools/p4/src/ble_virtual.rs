//! In-memory Bumble controllers only. Only decoded, sequenced defmt messages
//! from the matching diagnostic can enable traffic back to the board.
use espflash::cli::monitor::parser::InputParser;
use miette::{Context, IntoDiagnostic, Result, bail, ensure};
use serialport::SerialPort;
use std::{
    io::{BufRead, BufReader, ErrorKind, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    thread,
    time::{Duration, Instant},
};
use wireless::provision::virtual_hci::{Direction::*, MAX};

use crate::wifi::Framed;

pub(crate) struct Peer {
    child: Child,
    events: Receiver<String>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Peer {
    pub fn start() -> Result<Self> {
        let mut child = Command::new("python3")
            .args([
                "-c",
                include_str!("../../../crates/connectivity/bluetooth/tests/peer.py"),
                "--stream",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .into_diagnostic()?;
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (tx, events) = sync_channel(16);
        let peer = Self { child, events };
        thread::Builder::new()
            .spawn(move || {
                for line in output.lines().map_while(std::result::Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .into_diagnostic()?;
        let ready = peer
            .events
            .recv_timeout(Duration::from_secs(5))
            .into_diagnostic()
            .wrap_err("Bumble not ready; run under uv run --no-project --with bumble==0.0.236")?;
        ensure!(ready == "ready", "unexpected virtual controller banner");
        Ok(peer)
    }

    pub fn run(
        mut self,
        serial: &mut dyn SerialPort,
        parser: impl InputParser,
        duration: Duration,
    ) -> Result<()> {
        let mut parser = Framed::new(parser);
        let mut raw = [0; 1024];
        let mut decoded = Vec::new();
        let mut state = Session::default();
        let input = self.child.stdin.as_mut().expect("piped stdin");
        let start = Instant::now();
        while let Some(left) = duration.checked_sub(start.elapsed()) {
            serial
                .set_timeout(left.min(Duration::from_millis(5)))
                .into_diagnostic()?;
            match serial.read(&mut raw) {
                Ok(0) => {
                    bail!("UART closed during virtual BLE session");
                }
                Ok(n) => {
                    decoded.clear();
                    parser.feed(&raw[..n], &mut decoded);
                    let text = String::from_utf8_lossy(&decoded);
                    if state.feed(&console::strip_ansi_codes(&text), input)? {
                        eprintln!("{}", state.summary());
                        return Ok(());
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => (),
                Err(e) => return Err(e).into_diagnostic(),
            }
            if state.mode.is_none() || state.tx == 0 {
                continue;
            }
            match self.events.try_recv() {
                Ok(line) => {
                    ensure!(
                        line.len() <= 520 && line.len().is_multiple_of(2) && line.is_ascii(),
                        "invalid Bumble packet"
                    );
                    let packet = (0..line.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&line[i..i + 2], 16))
                        .collect::<Result<Vec<_>, _>>()
                        .into_diagnostic()?;
                    let mut buf = [0; MAX];
                    let frame = ToHost
                        .encode(state.rx, &packet, &mut buf)
                        .ok_or_else(|| miette::miette!("invalid HCI event/ACL"))?;
                    serial
                        .set_timeout(Duration::from_millis(250))
                        .into_diagnostic()?;
                    serial.write_all(frame).into_diagnostic()?;
                    state.rx = state.rx.wrapping_add(1);
                }
                Err(TryRecvError::Empty) => (),
                Err(TryRecvError::Disconnected) => {
                    bail!("Bumble terminated");
                }
            }
        }
        bail!(
            "virtual BLE session timed out: tx={} rx={}",
            state.tx,
            state.rx
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Virtual,
    Mixed,
}

#[derive(Default)]
struct Session {
    mode: Option<Mode>,
    complete: bool,
    tx: u16,
    rx: u16,
}

impl Session {
    fn start(&mut self, mode: Mode) -> Result<()> {
        ensure!(self.mode.is_none(), "virtual BLE firmware restarted");
        self.mode = Some(mode);
        Ok(())
    }

    fn complete(&mut self, mode: Mode) -> Result<()> {
        ensure!(
            self.mode == Some(mode),
            "completion does not match ready mode"
        );
        ensure!(self.tx > 0 && self.rx > 0, "premature completion");
        ensure!(!self.complete, "duplicate completion");
        self.complete = true;
        Ok(())
    }

    fn summary(&self) -> String {
        match self.mode {
            Some(Mode::Mixed) => format!(
                "[virtual] H4: {} sent, {} received; real SDIO Wi-Fi, virtual BLE",
                self.tx, self.rx
            ),
            _ => format!(
                "[virtual] H4: {} sent, {} received; no radio",
                self.tx, self.rx
            ),
        }
    }

    fn feed(&mut self, text: &str, input: &mut impl Write) -> Result<bool> {
        ensure!(
            !text.contains("[ERROR]"),
            "virtual BLE firmware stopped: {text}"
        );
        for line in text.lines() {
            let Some(message) = line.strip_prefix("[INFO ] BV: ") else {
                continue;
            };
            if let Some(payload) = message
                .strip_prefix("tx [")
                .and_then(|s| s.strip_suffix(']'))
            {
                ensure!(
                    self.mode.is_some() && !self.complete,
                    "unexpected virtual HCI packet"
                );
                let bytes = payload
                    .split(", ")
                    .map(|b| u8::from_str_radix(b, 16))
                    .collect::<Result<Vec<_>, _>>()
                    .into_diagnostic()?;
                let packet = ToController.decode(self.tx, &bytes).ok_or_else(|| {
                    miette::miette!("invalid HCI command/ACL or sequence {}", self.tx)
                })?;
                let mut line = String::new();
                for byte in packet {
                    use std::fmt::Write;
                    write!(line, "{byte:02x}").unwrap();
                }
                writeln!(input, "{line}").into_diagnostic()?;
                self.tx = self.tx.wrapping_add(1);
            } else {
                eprintln!("{line}");
                match message {
                    "virtual controller ready v1" => self.start(Mode::Virtual)?,
                    "SDIO Wi-Fi + virtual controller ready v1" => self.start(Mode::Mixed)?,
                    "virtual GATT and disconnect complete" => self.complete(Mode::Virtual)?,
                    "SDIO scan + virtual GATT and disconnect complete" => {
                        self.complete(Mode::Mixed)?;
                    }
                    _ if message.starts_with("tx ") => {
                        bail!("invalid defmt packet format");
                    }
                    _ => (),
                }
            }
        }
        Ok(self.complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ready_sequence_and_terminal_errors() {
        let mut session = Session::default();
        let mut input = Vec::new();
        let mut buf = [0; MAX];
        let reset = ToController.encode(0, &[1, 3, 12, 0], &mut buf).unwrap();
        let tx = format!("[INFO ] BV: tx {reset:02x?}");
        let ready = "[INFO ] BV: virtual controller ready v1";
        let done = "[INFO ] BV: virtual GATT and disconnect complete";
        assert!(session.feed(&tx, &mut input).is_err());
        assert!(
            session
                .feed(&format!("{ready}\n[ERROR] stop"), &mut input)
                .is_err()
        );
        assert!(session.mode.is_none() && input.is_empty());
        assert!(!session.feed(&format!("{ready}\n{tx}"), &mut input).unwrap());
        assert!(session.feed(&tx, &mut input).is_err());
        assert!(session.feed(done, &mut input).is_err());
        assert_eq!(input, b"01030c00\n");
        session.rx = 1;
        assert!(session.feed(done, &mut input).unwrap());
        assert_eq!(session.mode, Some(Mode::Virtual));
        assert_eq!(
            session.summary(),
            "[virtual] H4: 1 sent, 1 received; no radio"
        );
    }

    #[test]
    fn mixed_mode_handshake_and_terminal_are_exclusive() {
        let mut session = Session::default();
        let mut input = Vec::new();
        let mut buf = [0; MAX];
        let reset = ToController.encode(0, &[1, 3, 12, 0], &mut buf).unwrap();
        let tx = format!("[INFO ] BV: tx {reset:02x?}");
        let pure_ready = "[INFO ] BV: virtual controller ready v1";
        let mixed_ready = "[INFO ] BV: SDIO Wi-Fi + virtual controller ready v1";
        let pure_done = "[INFO ] BV: virtual GATT and disconnect complete";
        let mixed_done = "[INFO ] BV: SDIO scan + virtual GATT and disconnect complete";

        assert!(session.feed(mixed_done, &mut input).is_err());
        assert!(!session.feed(mixed_ready, &mut input).unwrap());
        assert_eq!(session.mode, Some(Mode::Mixed));
        assert!(session.feed(mixed_ready, &mut input).is_err());
        assert!(session.feed(pure_ready, &mut input).is_err());
        assert!(!session.feed(&tx, &mut input).unwrap());
        assert!(session.feed(pure_done, &mut input).is_err());
        session.rx = 1;
        assert!(session.feed(mixed_done, &mut input).unwrap());
        assert!(session.feed(mixed_done, &mut input).is_err());
        let summary = session.summary();
        assert!(
            summary.contains("real SDIO Wi-Fi, virtual BLE"),
            "{summary}"
        );
        assert!(!summary.contains("no radio"), "{summary}");

        let mut wrong = Session::default();
        assert!(!wrong.feed(mixed_ready, &mut input).unwrap());
        assert!(!wrong.feed(&tx, &mut input).unwrap());
        wrong.rx = 1;
        assert!(wrong.feed(pure_done, &mut input).is_err());
        assert!(!wrong.complete);
        assert!(wrong.feed(mixed_done, &mut input).unwrap());
    }

    #[test]
    fn reused_and_crossed_sessions_reject_restarts() {
        let mut input = Vec::new();
        let mut buf = [0; MAX];
        let reset = ToController.encode(0, &[1, 3, 12, 0], &mut buf).unwrap();
        let tx = format!("[INFO ] BV: tx {reset:02x?}");
        let pure_ready = "[INFO ] BV: virtual controller ready v1";
        let mixed_ready = "[INFO ] BV: SDIO Wi-Fi + virtual controller ready v1";
        let pure_done = "[INFO ] BV: virtual GATT and disconnect complete";

        let mut session = Session::default();
        assert!(!session.feed(pure_ready, &mut input).unwrap());
        assert!(session.feed(mixed_ready, &mut input).is_err());
        assert!(!session.feed(&tx, &mut input).unwrap());
        assert!(session.feed(mixed_ready, &mut input).is_err());
        assert!(session.feed(pure_done, &mut input).is_err());
        session.rx = 1;
        assert!(session.feed(pure_done, &mut input).unwrap());
        assert!(session.feed(pure_ready, &mut input).is_err());
        assert!(session.feed(mixed_ready, &mut input).is_err());
        assert!(session.feed(&tx, &mut input).is_err());

        let mut unready = Session::default();
        assert!(unready.feed(&tx, &mut input).is_err());
        assert!(unready.feed("[INFO ] BV: tx [00]", &mut input).is_err());
    }
}
