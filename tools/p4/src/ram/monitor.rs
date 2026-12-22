//! Correlate the early firmware's 1 Hz samples with host time. A polling loop
//! can print increasing timestamps but cannot satisfy the IRQ and WFI checks.
use miette::{IntoDiagnostic, Result, bail, ensure};
use std::{
    io::{ErrorKind, Read},
    time::{Duration, Instant},
};

const INTERVALS: usize = 10;
const FRESH_APP_IRQS: u32 = 3;
const MAX_LINE: usize = 512;
const RECENT_BYTES: usize = 4096;

type Source = &'static str;
const RAM: Source = "RAM";
const APP: Source = "APP";
#[derive(Debug)]
struct Sample {
    us: u32,
    irq: u32,
    idle: u32,
    mhz: u32,
}

impl Sample {
    fn parse(line: &str) -> Option<(Source, Self)> {
        let (source, rest) = line.strip_prefix("p4-v1 ")?.split_once(' ')?;
        let source = [RAM, APP].into_iter().find(|&s| s == source)?;
        let mut fields = rest.split_ascii_whitespace();
        let mut number = |prefix| fields.next()?.strip_prefix(prefix)?.parse::<u32>().ok();
        let sample = Self {
            us: number("us=")?,
            irq: number("irq=")?,
            idle: number("idle=")?,
            mhz: number("MHz=")?,
        };
        fields.next().is_none().then_some((source, sample))
    }

    fn follows(&self, previous: &Self) -> bool {
        (990_000..=1_010_000).contains(&self.us.wrapping_sub(previous.us))
            && self.irq == previous.irq.wrapping_add(1)
            && (900_000..=1_010_000).contains(&self.idle)
            && self.mhz != 0
            && self.mhz == previous.mhz
    }
}

struct Progress {
    source: Source,
    first: Duration,
    previous: Option<Sample>,
    intervals: usize,
}

impl Progress {
    fn new(source: Source) -> Self {
        Self {
            source,
            first: Duration::ZERO,
            previous: None,
            intervals: 0,
        }
    }

    fn feed(&mut self, raw: &str, elapsed: Duration) -> Result<bool> {
        let Some(offset) = raw.find("p4-v1 ") else {
            return Ok(false);
        };
        let line = raw[offset..].trim_end();
        println!("{line}");
        let expected = self.source;
        if line.starts_with("p4-v1 fault ") {
            bail!("unexpected v1.3 {expected} receipt (fault): {line}");
        }
        let Some((source, sample)) = Sample::parse(line) else {
            bail!("unexpected v1.3 {expected} receipt: {line}");
        };
        ensure!(
            source == self.source,
            "expected v1.3 {expected} receipt, got {source}: {line}"
        );
        let Some(previous) = &self.previous else {
            ensure!(
                self.source != APP || sample.irq <= FRESH_APP_IRQS,
                "fresh p4-v1 APP boot requires irq <= {FRESH_APP_IRQS}, got {sample:?}: {line}"
            );
            self.first = elapsed;
            self.previous = Some(sample);
            return Ok(false);
        };
        ensure!(
            sample.follows(previous),
            "timer, IRQ or idle check failed: {previous:?} -> {sample:?}"
        );
        self.previous = Some(sample);
        self.intervals += 1;
        if self.intervals < INTERVALS {
            return Ok(false);
        }
        let elapsed = elapsed.saturating_sub(self.first);
        ensure!(
            (9.5..=10.5).contains(&elapsed.as_secs_f64()),
            "10 SYSTIMER seconds took {elapsed:?} on the host"
        );
        Ok(true)
    }
}

fn remember(recent: &mut Vec<u8>, bytes: &[u8]) {
    recent.extend_from_slice(bytes);
    if recent.len() > RECENT_BYTES {
        let excess = recent.len() - RECENT_BYTES;
        recent.drain(..excess);
    }
}

fn receipts_for(reader: &mut dyn Read, source: Source) -> Result<()> {
    let start = Instant::now();
    let mut progress = Progress::new(source);
    let mut chunk = [0; 1024];
    let mut line = [0; MAX_LINE];
    let mut len = 0;
    let mut overflow = false;
    let mut total = 0;
    let mut recent = Vec::new();
    while start.elapsed() < Duration::from_secs(14) {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
            Err(e) => return Err(e).into_diagnostic(),
        };
        total += n;
        remember(&mut recent, &chunk[..n]);
        for &byte in &chunk[..n] {
            if byte == b'\n' {
                if !overflow {
                    let raw = String::from_utf8_lossy(&line[..len]);
                    if progress.feed(&raw, start.elapsed())? {
                        return Ok(());
                    }
                }
                len = 0;
                overflow = false;
            } else if len < MAX_LINE {
                line[len] = byte;
                len += 1;
            } else {
                overflow = true;
            }
        }
    }
    bail!(
        "expected ten v1.3 timer intervals for {source}; got {}, received {total} bytes, recent {} bytes: {}",
        progress.intervals,
        recent.len(),
        String::from_utf8_lossy(&recent)
    );
}

pub(super) fn receipts(reader: &mut dyn Read) -> Result<()> {
    receipts_for(reader, RAM)
}

pub(crate) fn app_receipts(reader: &mut dyn Read) -> Result<()> {
    receipts_for(reader, APP)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(source: Source, index: u32, irq: u32) -> String {
        let us = 1_123 + index * 1_000_000;
        format!("p4-v1 {source} us={us} irq={irq} idle=999960 MHz=360\r\n")
    }
    fn msg<T: std::fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().to_string()
    }
    fn run(source: Source, step: Duration) -> Result<()> {
        let mut p = Progress::new(source);
        assert!(!p.feed("ESP-ROM\r\n", Duration::ZERO)?);
        for i in 0..=INTERVALS as u32 {
            let done = p.feed(&line(source, i, i), step * i)?;
            assert_eq!(done, i == INTERVALS as u32);
        }
        Ok(())
    }
    #[test]
    fn accepts_ram_and_fresh_app_and_checks_host_time() {
        for source in [RAM, APP] {
            run(source, Duration::from_secs(1)).unwrap();
        }
        for ms in [900, 1100] {
            assert!(msg(run(RAM, Duration::from_millis(ms))).contains("10 SYSTIMER"));
        }
    }
    #[test]
    fn rejects_sources_faults_stale_boot_and_resets() {
        let (ram, app) = (line(RAM, 0, 0), line(APP, 0, 0));
        assert!(msg(receipts(&mut app.as_bytes())).contains("got APP"));
        assert!(msg(app_receipts(&mut ram.as_bytes())).contains("got RAM"));
        assert!(msg(receipts(&mut &b"p4-v1 fault cause=2 pc=1\r\n"[..])).contains("fault"));
        assert!(msg(app_receipts(&mut &b"p4-v1 fault cause=2 pc=1\r\n"[..])).contains("fault"));
        let mut p = Progress::new(APP);
        assert!(msg(p.feed(&line(APP, 0, 4), Duration::ZERO)).contains("irq <= 3"));
        let (_, a) = Sample::parse(&line(RAM, 0, 0)).unwrap();
        let (_, mut b) = Sample::parse(&line(RAM, 1, 1)).unwrap();
        assert!(b.follows(&a));
        for (us, irq, idle, mhz) in [
            (1_001_123, 0, 999_960, 360),
            (1_001_123, 2, 999_960, 360),
            (1_001_123, 1, 0, 360),
            (1_124, 1, 999_960, 360),
            (1_001_123, 1, 999_960, 361),
        ] {
            b = Sample { us, irq, idle, mhz };
            assert!(!b.follows(&a));
        }
        let mut p = Progress::new(APP);
        assert!(!p.feed(&line(APP, 0, 3), Duration::ZERO).unwrap());
        assert!(!p.feed(&line(APP, 1, 4), Duration::from_secs(1)).unwrap());
        let err = p.feed(&line(APP, 0, 0), Duration::from_secs(1));
        assert!(msg(err).contains("timer, IRQ or idle check failed"));
    }

    struct Chunks<'a> {
        data: &'a [u8],
        step: usize,
    }

    impl Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    fn stream(source: Source) -> Vec<u8> {
        (0..=INTERVALS as u32)
            .flat_map(|i| line(source, i, i).into_bytes())
            .collect()
    }

    #[test]
    fn consumes_noise_past_buffer_and_reassembles_split_lines() {
        let mut data = Vec::new();
        for _ in 0..300 {
            data.extend_from_slice(b"ESP-ROM:esp32p4-eco2\r\n");
        }
        data.resize(data.len() + 5000, b'z');
        data.push(b'\n');
        data.extend_from_slice(&stream(RAM));
        let err = msg(receipts(&mut Chunks {
            data: &data,
            step: 7,
        }));
        assert!(err.contains("10 SYSTIMER"), "{err}");
    }

    #[test]
    fn ignores_overlong_receipt_like_line() {
        let mut data = b"p4-v1 ".to_vec();
        data.resize(data.len() + 2000, b'x');
        data.extend_from_slice(b"\r\n");
        data.extend_from_slice(&stream(APP));
        let err = msg(app_receipts(&mut data.as_slice()));
        assert!(err.contains("10 SYSTIMER"), "{err}");
    }

    #[test]
    fn error_output_is_bounded_to_recent_log() {
        let mut data = b"HEAD-MARKER\r\n".to_vec();
        for _ in 0..2000 {
            data.extend_from_slice(b"noise line xxxxxxxxxx\r\n");
        }
        data.extend_from_slice(b"TAIL-MARKER\r\n");
        let err = msg(receipts(&mut data.as_slice()));
        assert!(err.contains("expected ten"), "{err}");
        assert!(err.contains("TAIL-MARKER"), "{err}");
        assert!(!err.contains("HEAD-MARKER"), "{err}");
        assert!(err.len() < RECENT_BYTES + 256, "{}", err.len());
    }
}
