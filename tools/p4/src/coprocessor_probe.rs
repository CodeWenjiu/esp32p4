//! PC as host, ESP32-P4 as a reference coprocessor.
use crate::{capture, wifi::Framed};
use coprocessor::{
    CAP_CHECKSUM, CAP_PACKETS, CAP_STATUS, CAP_SURVEY, Client, Denial, Frame, Link, MAX_PAYLOAD,
    REVISION, Reply, Request, SessionError,
    packet::{BulkLink, MTU, SURVEY_PORT, SURVEY_REQUEST, Window},
};
use espflash::cli::monitor::parser::InputParser;
use miette::{IntoDiagnostic, Result, bail, ensure};
use serialport::SerialPort;
use std::{
    collections::VecDeque,
    io,
    pin::pin,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
enum Record {
    Control(Frame),
    Data(Vec<u8>),
}

fn records(text: &str, queue: &mut VecDeque<Record>) -> Result<()> {
    for line in text.lines() {
        ensure!(!line.contains("[ERROR]"), "firmware stopped: {line}");
        let Some(message) = line.strip_prefix("[INFO ] CP: ") else {
            continue;
        };
        let Some((kind, bytes)) = message.strip_suffix(']').and_then(|s| s.split_once(" [")) else {
            bail!("unexpected coprocessor message; update the example");
        };
        let mut data = Vec::new();
        for part in bytes.split(", ") {
            ensure!(
                part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid coprocessor byte"
            );
            data.push(u8::from_str_radix(part, 16).into_diagnostic()?);
        }
        queue.push_back(match kind {
            "frame" if queue.is_empty() => Record::Control(
                data.try_into()
                    .map_err(|_| miette::miette!("incorrect control length"))?,
            ),
            "data" if data.len() <= 128 => Record::Data(data),
            _ => return Err(miette::miette!("unexpected coprocessor record: {kind}")),
        });
    }
    Ok(())
}

struct Uart<'a, P> {
    serial: &'a mut dyn SerialPort,
    parser: Framed<P>,
    duration: Duration,
    start: Instant,
    queue: VecDeque<Record>,
}

impl<P: InputParser> Uart<'_, P> {
    fn remaining(&self) -> Result<Duration> {
        self.duration
            .checked_sub(self.start.elapsed())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| miette::miette!("coprocessor session timed out"))
    }

    fn read(&mut self) -> Result<Record> {
        let left = self.remaining()?;
        if self.queue.is_empty() {
            capture::watch(self.serial, &mut self.parser, left, io::sink(), |chunk| {
                records(
                    &console::strip_ansi_codes(&String::from_utf8_lossy(chunk)),
                    &mut self.queue,
                )?;
                Ok(!self.queue.is_empty())
            })?;
        }
        self.queue
            .pop_front()
            .ok_or_else(|| miette::miette!("coprocessor response timed out"))
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.queue.is_empty(),
            "unexpected bytes before UART transmission"
        );
        self.serial
            .set_timeout(self.remaining()?.min(Duration::from_millis(500)))
            .into_diagnostic()?;
        self.serial.write_all(bytes).into_diagnostic()
    }
}

impl<P: InputParser> Link for Uart<'_, P> {
    type Error = miette::Report;
    async fn send(&mut self, frame: &Frame) -> Result<()> {
        self.write(frame)
    }
    async fn receive(&mut self) -> Result<Frame> {
        let Record::Control(frame) = self.read()? else {
            bail!("expected control frame");
        };
        Ok(frame)
    }
}

impl<P: InputParser> BulkLink for Uart<'_, P> {
    async fn send_data(&mut self, bytes: &[u8]) -> Result<()> {
        self.write(bytes)
    }
    async fn receive_data(&mut self, out: &mut [u8]) -> Result<()> {
        for chunk in out.chunks_mut(128) {
            let Record::Data(bytes) = self.read()? else {
                bail!("missing packet body");
            };
            ensure!(
                bytes.len() == chunk.len(),
                "wrong UART packet fragment length"
            );
            chunk.copy_from_slice(&bytes);
        }
        ensure!(
            self.queue.is_empty(),
            "unexpected trailing UART packet data"
        );
        Ok(())
    }
}

// This diagnostic owns a blocking serial port on its own CLI thread. Every
// operation finishes in one poll; never spin on a truly asynchronous adapter.
fn finish<T>(op: impl Future<Output = Result<T, SessionError<miette::Report>>>) -> Result<T> {
    match pin!(op).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Ok(value)) => Ok(value),
        Poll::Ready(Err(SessionError::Link(error))) => Err(error),
        Poll::Ready(Err(error)) => Err(miette::miette!("coprocessor protocol: {error:?}")),
        Poll::Pending => Err(miette::miette!("unexpected pending serial operation")),
    }
}

pub(crate) fn run(
    serial: &mut dyn SerialPort,
    parser: impl InputParser,
    duration: Duration,
    survey: bool,
) -> Result<()> {
    let uart = Uart {
        serial,
        parser: Framed::new(parser),
        duration,
        start: Instant::now(),
        queue: VecDeque::new(),
    };
    let (mut client, ready) = finish(Client::connect(uart))?;
    let [major, minor, patch] = ready.firmware;
    eprintln!("CP: Ready firmware {major}.{minor}.{patch}");
    let features = CAP_CHECKSUM | CAP_STATUS | CAP_PACKETS | if survey { CAP_SURVEY } else { 0 };
    check_session(
        |request| {
            let reply = finish(client.call(request))?;
            match reply {
                Reply::Checksum(crc) => eprintln!("CP: CRC32: {crc:#010x}"),
                _ => eprintln!("CP: {reply:?}"),
            }
            Ok(reply)
        },
        features,
    )?;
    check_packets(&mut client)?;
    if survey {
        ensure!(
            finish(client.transmit(SURVEY_PORT, SURVEY_REQUEST))?,
            "survey blocked"
        );
        let mut data = [0; MTU];
        let Some((SURVEY_PORT, n)) = finish(client.receive_packet(&mut data))? else {
            bail!("no channel report");
        };
        let counts = channel_counts(&data[..n])?;
        let total: u32 = counts.iter().copied().map(u32::from).sum();
        eprintln!("CP: passive Wi-Fi reports={total}, channels 1–11: {counts:?}");
    }
    eprintln!(
        "CP: PASS (UART, P4 endpoint; {})",
        if survey { "warm AIC Wi-Fi" } else { "no radio" }
    );
    Ok(())
}

fn channel_counts(data: &[u8]) -> Result<[u16; 11]> {
    if let [stage] = data {
        bail!("passive survey failed at stage {stage}; requires warm Wi-Fi only");
    }
    ensure!(data.len() == 23 && data[0] == 0, "malformed channel report");
    Ok(std::array::from_fn(|i| {
        u16::from_le_bytes([data[1 + 2 * i], data[2 + 2 * i]])
    }))
}

fn check_packets<L: BulkLink<Error = miette::Report>>(client: &mut Client<L>) -> Result<()> {
    let idle = Window {
        credits: 2,
        queued: 0,
    };
    ensure!(
        finish(client.window())? == idle,
        "not a fresh packet session"
    );
    let lengths = [1, 129, 1514, MTU];
    let input: [u8; MTU] = std::array::from_fn(|i| i.wrapping_mul(37) as u8);
    for (port, len) in lengths.into_iter().enumerate() {
        ensure!(
            finish(client.transmit(port as u8, &input[..len]))?,
            "premature backpressure"
        );
    }
    ensure!(
        !finish(client.transmit(0, b"full"))?,
        "fifth packet accepted"
    );
    let full = finish(client.window())?;
    ensure!(
        full == Window {
            credits: 0,
            queued: 2
        },
        "incorrect full window"
    );
    ensure!(
        matches!(finish(client.call(Request::Status))?, Reply::Status(_)),
        "control plane stalled"
    );
    let mut out = [0; MTU];
    for (port, len) in lengths.into_iter().enumerate() {
        ensure!(
            finish(client.receive_packet(&mut out))? == Some((port as u8, len))
                && out[..len] == input[..len],
            "incorrect packet {port}"
        );
    }
    ensure!(
        finish(client.receive_packet(&mut out))?.is_none() && finish(client.window())? == idle,
        "queue not drained"
    );
    eprintln!("CP: FIFO {lengths:?} bytes, backpressure and drain OK");
    Ok(())
}

fn check_session(mut call: impl FnMut(Request<'_>) -> Result<Reply>, features: u32) -> Result<()> {
    let open = |min, max, required| Request::Open { min, max, required };
    ensure!(
        call(open(REVISION + 1, REVISION + 1, features))? == Reply::Denied(Denial::Revision),
        "unsupported revision accepted"
    );
    ensure!(
        call(open(REVISION, REVISION, 1 << 31))? == Reply::Denied(Denial::Capabilities),
        "reserved capability accepted"
    );
    let Reply::Opened { .. } = call(open(REVISION, REVISION, features))? else {
        bail!("could not negotiate required capabilities");
    };
    ensure!(
        call(Request::Info)?
            == Reply::Info {
                max_payload: MAX_PAYLOAD as u16
            },
        "incorrect payload size"
    );
    let Reply::Status(before) = call(Request::Status)? else {
        bail!("missing initial status");
    };
    ensure!(
        before.requests == 4 && before.checksum_bytes == 0,
        "unexpected initial counters"
    );
    let data: [u8; MAX_PAYLOAD] = std::array::from_fn(|i| i as u8);
    for (bytes, expected) in [(b"123456789".as_slice(), 0xcbf4_3926), (&data, 0xa984_a67e)] {
        ensure!(
            call(Request::Checksum(bytes))? == Reply::Checksum(expected),
            "expected CRC32 {expected:#010x}"
        );
    }
    let Reply::Status(after) = call(Request::Status)? else {
        bail!("missing final status");
    };
    ensure!(
        after.uptime_ms > before.uptime_ms && after.requests == 7 && after.checksum_bytes == 61,
        "incorrect uptime or counters"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defmt_records_preserve_coalesced_data_and_reject_extra_control() {
        let frame = [0xab; 64];
        let line = format!("[INFO ] CP: frame {frame:02x?}");
        let mut q = VecDeque::new();
        records(
            &format!("CP: ready v1\n{line}\n[INFO ] CP: data [00, ff]"),
            &mut q,
        )
        .unwrap();
        assert_eq!(q.pop_front(), Some(Record::Control(frame)));
        assert_eq!(q.pop_front(), Some(Record::Data(vec![0, 255])));
        for invalid in [
            "[INFO ] CP: ready v1".to_string(),
            format!("{line}\n{line}"),
            format!("{line}\n[ERROR] stopped"),
            line.replace("ab, ", ""),
            line.replace("ab]", "ab, ab]"),
            line.replace("ab", "zz"),
        ] {
            assert!(records(&invalid, &mut VecDeque::new()).is_err());
        }
    }
    #[test]
    fn survey_has_eleven_little_endian_counters() {
        let mut bytes = [0; 23];
        bytes[22] = 2;
        assert_eq!(channel_counts(&bytes).unwrap()[10], 512);
        assert!(channel_counts(&bytes[..22]).is_err());
        assert!(channel_counts(&[4]).is_err());
        bytes[0] = 1;
        assert!(channel_counts(&bytes).is_err());
    }
}
