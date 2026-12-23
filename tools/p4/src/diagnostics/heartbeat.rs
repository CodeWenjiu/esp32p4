//! Correlate the current firmware's 1 Hz b2 samples with host time. A polling
//! loop can print increasing timestamps but cannot satisfy the IRQ and WFI checks.
use miette::{IntoDiagnostic, Result, bail, ensure};
use std::{
    io::ErrorKind,
    num::NonZeroU32,
    time::{Duration, Instant},
};

const INTERVALS: usize = 10;
const FRESH_APP_IRQS: u32 = 3;
const MAX_LINE: usize = 512;
const RECENT_BYTES: usize = 4096;
const DYNAMIC_MHZ: [u32; 3] = [90, 180, 360];
const FAULT: &str = "p4-v1 fault ";

pub(crate) type Source = &'static str;
pub(crate) const RAM: Source = "RAM";
pub(crate) const APP: Source = "APP";

#[derive(Clone, Copy, Debug)]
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
        let us = fields.next()?.strip_prefix("us=")?.parse().ok()?;
        let irq = fields.next()?.strip_prefix("i=")?.parse().ok()?;
        let idle = fields.next()?.strip_prefix("w=")?.parse().ok()?;
        let mhz = fields.next()?.strip_prefix("b2=")?.parse().ok()?;
        if !DYNAMIC_MHZ.contains(&mhz) || !temperature(fields.next()?) {
            return None;
        }
        fields
            .next()
            .is_none()
            .then_some((source, Self { us, irq, idle, mhz }))
    }

    fn follows(&self, previous: &Self, irqs_per_second: NonZeroU32) -> bool {
        (990_000..=1_010_000).contains(&self.us.wrapping_sub(previous.us))
            && self.irq == previous.irq.wrapping_add(irqs_per_second.get())
            && (900_000..=1_010_000).contains(&self.idle)
            && DYNAMIC_MHZ.contains(&self.mhz)
    }

    fn busy_percent(&self, previous: &Self) -> f64 {
        let elapsed = self.us.wrapping_sub(previous.us);
        elapsed.saturating_sub(self.idle) as f64 * 100.0 / elapsed as f64
    }
}

fn temperature(token: &str) -> bool {
    if token == "C=-----" {
        return true;
    }
    let Some(raw) = token
        .strip_prefix("C=")
        .or_else(|| token.strip_prefix("U="))
    else {
        return false;
    };
    let Ok([sign, a, b, b'.', c]) = <[u8; 5]>::try_from(raw.as_bytes()) else {
        return false;
    };
    if !matches!(sign, b'+' | b'-') || ![a, b, c].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let tenths = i16::from(a - b'0') * 100 + i16::from(b - b'0') * 10 + i16::from(c - b'0');
    (-100..=800).contains(&(if sign == b'-' { -tenths } else { tenths }))
}

fn at_least_three(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|byte| byte.is_ascii_digit())
        && raw.parse::<u32>().is_ok_and(|value| value >= 3)
}

#[derive(Default, Debug)]
struct Checks {
    memory_and_clocks: bool,
    dma_ok: bool,
    rmt_ok: bool,
    flash_and_sha: bool,
    adc_and_aes: bool,
    core1: bool,
}

impl Checks {
    fn record(&mut self, source: Source, line: &str) {
        let mut fields = line.split_ascii_whitespace();
        match fields.next() {
            Some("dfs=90/180/360") => {
                let expected = if source == RAM {
                    "psram=32MiB/full"
                } else {
                    "psram=32MiB/pages"
                };
                self.memory_and_clocks |= fields.next() == Some(expected)
                    && fields
                        .next()
                        .and_then(|s| s.strip_prefix("b="))
                        .is_some_and(|s| s.parse::<u32>().is_ok())
                    && fields.eq(["mhz=80", "dma=1"]);
            }
            Some("dma=ok") => {
                self.dma_ok |= fields.next() == Some("irq=5") && fields.next().is_none();
            }
            Some(s) if s.starts_with("sram=") => self.rmt_ok |= fields.last() == Some("rmt=ok"),
            Some("core1=ok") => {
                let ticks = fields
                    .next()
                    .and_then(|field| field.strip_prefix("ticks="))
                    .is_some_and(at_least_three);
                let ipi = fields
                    .next()
                    .and_then(|field| field.strip_prefix("ipi="))
                    .and_then(|field| field.split_once('/'))
                    .is_some_and(|(a, b)| at_least_three(a) && at_least_three(b));
                self.core1 |= ticks && ipi && fields.next().is_none();
            }
            Some(id) if id.starts_with("jedec=") => {
                self.flash_and_sha |= fields.next() == Some("flash=32MiB")
                    && fields
                        .next()
                        .and_then(|s| s.strip_prefix("sha256_us="))
                        .is_some_and(|s| s.parse::<u32>().is_ok());
            }
            Some(reset) if reset.starts_with("reset=") => {
                self.adc_and_aes |=
                    fields.any(|s| s == "adc_rng=ok") && fields.next() == Some("aes=128/256");
            }
            _ => {}
        }
    }
}

struct Progress {
    source: Source,
    irqs_per_second: NonZeroU32,
    checks: Checks,
    first: Duration,
    previous: Option<Sample>,
    intervals: usize,
}

impl Progress {
    fn new(source: Source, irqs_per_second: NonZeroU32) -> Self {
        Self {
            source,
            irqs_per_second,
            checks: Checks::default(),
            first: Duration::ZERO,
            previous: None,
            intervals: 0,
        }
    }

    fn feed(&mut self, raw: &str, elapsed: Duration) -> Result<bool> {
        let raw = raw.trim_end();
        let expected = self.source;
        if let Some(offset) = raw.find(FAULT) {
            bail!(
                "unexpected v1.3 {expected} receipt (fault): {}",
                &raw[offset..]
            );
        }
        if let Some(offset) = raw.find("p4-sys") {
            let line = &raw[offset..];
            ensure!(
                !line.starts_with("p4-sys fail="),
                "v1.3 self-test failed: {line}"
            );
            if let Some(fields) = line.strip_prefix("p4-sys ") {
                // Ignore buffered diagnostics from before the first heartbeat.
                if self.previous.is_some() {
                    self.checks.record(expected, fields);
                }
                println!("{line}");
                return Ok(false);
            }
        }
        let Some(offset) = raw.find("p4-v1 ") else {
            return Ok(false);
        };
        let line = &raw[offset..];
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
            println!("{line}");
            self.first = elapsed;
            self.previous = Some(sample);
            return Ok(false);
        };
        ensure!(
            sample.follows(previous, self.irqs_per_second),
            "timer, IRQ or idle check failed: {previous:?} -> {sample:?}"
        );
        println!("{line} busy={:.4}%", sample.busy_percent(previous));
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
        let checks = &self.checks;
        ensure!(
            checks.memory_and_clocks
                && checks.flash_and_sha
                && checks.adc_and_aes
                && checks.dma_ok
                && checks.core1
                && checks.rmt_ok,
            "incomplete v1.3 {expected} self-tests: {checks:?}"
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

pub(crate) fn check(
    reader: &mut dyn std::io::Read,
    source: Source,
    irqs_per_second: NonZeroU32,
) -> Result<()> {
    let start = Instant::now();
    let mut progress = Progress::new(source, irqs_per_second);
    let mut chunk = [0; 1024];
    let mut line = [0; MAX_LINE];
    let mut len = 0;
    let mut overflow = false;
    let mut fault_match = 0;
    let mut fault_line = false;
    let mut total = 0;
    let mut recent = Vec::new();
    // The SRAM path runs a destructive full PSRAM test before starting its
    // heartbeat. The ten intervals themselves must still take ten host seconds.
    let timeout = Duration::from_secs(if source == RAM { 35 } else { 14 });
    while start.elapsed() < timeout {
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
                if overflow {
                    if fault_line {
                        bail!("unexpected v1.3 {source} receipt (fault)");
                    }
                } else {
                    let raw = String::from_utf8_lossy(&line[..len]);
                    if progress.feed(&raw, start.elapsed())? {
                        return Ok(());
                    }
                }
                len = 0;
                overflow = false;
                fault_match = 0;
                fault_line = false;
                continue;
            }
            let pattern = FAULT.as_bytes();
            if byte == pattern[fault_match] {
                fault_match += 1;
                if fault_match == pattern.len() {
                    fault_line = true;
                    fault_match = 0;
                }
            } else {
                fault_match = usize::from(byte == pattern[0]);
            }
            if len < MAX_LINE {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const IRQS: u32 = 43;

    fn nonzero(value: u32) -> NonZeroU32 {
        NonZeroU32::new(value).unwrap()
    }

    fn msg<T: std::fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().to_string()
    }

    fn temperature(index: u32) -> &'static str {
        ["C=+32.1", "U=-05.0", "C=-----"][index as usize % 3]
    }

    fn receipt(source: Source, us: u32, irq: u32, idle: u32, speed: &str, temp: &str) -> String {
        format!("p4-v1 {source} us={us:010} i={irq:010} w={idle:07} {speed} {temp}\r\n")
    }

    fn sample(source: Source, us: u32, irq: u32, idle: u32, mhz: u32) -> String {
        receipt(source, us, irq, idle, &format!("b2={mhz:03}"), "C=+32.1")
    }

    fn heartbeat(source: Source, index: u32, irq: u32) -> String {
        let mhz = DYNAMIC_MHZ[index as usize % DYNAMIC_MHZ.len()];
        let idle = u32::from(index != 0) * 999_960;
        receipt(
            source,
            1_123 + index * 1_000_000,
            irq,
            idle,
            &format!("b2={mhz:03}"),
            temperature(index),
        )
    }

    fn reports(source: Source) -> Vec<String> {
        let psram = if source == RAM { "full" } else { "pages" };
        vec![
            format!("p4-sys dfs=90/180/360 psram=32MiB/{psram} b=66176 mhz=80 dma=1"),
            "p4-sys sram=49260/65536 sp=944/4096 peak=1224 rmt=ok".into(),
            "p4-sys jedec=c84019 flash=32MiB sha256_us=12".into(),
            "p4-sys reset=0x17 wdt=true adc_rng=ok aes=128/256".into(),
            "p4-sys dma=ok irq=5".into(),
            "p4-sys core1=ok ticks=3 ipi=3/3".into(),
        ]
    }

    fn run_trace(
        source: Source,
        irqs_per_second: u32,
        actual_step: u32,
        before: &[String],
        reports: &[String],
        elapsed: impl Fn(u32) -> Duration,
    ) -> Result<()> {
        let mut progress = Progress::new(source, nonzero(irqs_per_second));
        for line in before {
            assert!(!progress.feed(line, Duration::ZERO)?);
        }
        for index in 0..=INTERVALS as u32 {
            if index == 1 {
                for report in reports {
                    assert!(!progress.feed(report, Duration::from_millis(500))?);
                }
            }
            let line = heartbeat(source, index, index * actual_step);
            let done = progress.feed(&line, elapsed(index))?;
            assert_eq!(done, index as usize == INTERVALS);
        }
        Ok(())
    }

    fn run(source: Source, irqs_per_second: u32) -> Result<()> {
        run_trace(
            source,
            irqs_per_second,
            irqs_per_second,
            &[],
            &reports(source),
            |index| Duration::from_secs(index.into()),
        )
    }

    fn run_reports(source: Source, reports: &[String]) -> Result<()> {
        run_trace(source, IRQS, IRQS, &[], reports, |index| {
            Duration::from_secs(index.into())
        })
    }

    #[test]
    fn accepts_b2_heartbeats_and_checks_host_time() {
        for source in [RAM, APP] {
            for irqs_per_second in [IRQS, 53] {
                run(source, irqs_per_second).unwrap();
            }
        }
        for ms in [900u64, 1100] {
            let err = msg(run_trace(RAM, IRQS, IRQS, &[], &reports(RAM), |index| {
                Duration::from_millis(ms) * index
            }));
            assert!(err.contains("10 SYSTIMER"), "{err}");
        }
    }

    #[test]
    fn rejects_sources_faults_stale_boot_and_resets() -> Result<()> {
        let (ram, app) = (heartbeat(RAM, 0, 0), heartbeat(APP, 0, 0));
        assert!(msg(check(&mut app.as_bytes(), RAM, nonzero(IRQS))).contains("got APP"));
        assert!(msg(check(&mut ram.as_bytes(), APP, nonzero(IRQS))).contains("got RAM"));
        for source in [RAM, APP] {
            assert!(
                msg(check(
                    &mut &b"p4-v1 fault cause=2 pc=1\r\n"[..],
                    source,
                    nonzero(IRQS)
                ))
                .contains("fault")
            );
        }
        let mut progress = Progress::new(APP, nonzero(IRQS));
        assert!(msg(progress.feed(&heartbeat(APP, 0, 4), Duration::ZERO)).contains("irq <= 3"));

        let (_, first) = Sample::parse(&heartbeat(RAM, 0, 0)).unwrap();
        let (_, mut next) = Sample::parse(&heartbeat(RAM, 1, IRQS)).unwrap();
        assert!(next.follows(&first, nonzero(IRQS)));
        for (us, irq, idle, mhz) in [
            (1_001_123, 0, 999_960, 180),
            (1_001_123, IRQS + 1, 999_960, 180),
            (1_001_123, IRQS, 0, 180),
            (1_124, IRQS, 999_960, 180),
            (1_001_123, IRQS, 999_960, 361),
        ] {
            next = Sample { us, irq, idle, mhz };
            assert!(!next.follows(&first, nonzero(IRQS)));
        }

        let mut progress = Progress::new(APP, nonzero(IRQS));
        assert!(!progress.feed(&heartbeat(APP, 0, 3), Duration::ZERO)?);
        assert!(!progress.feed(&heartbeat(APP, 1, 3 + IRQS), Duration::from_secs(1))?);
        let err = progress.feed(&heartbeat(APP, 0, 0), Duration::from_secs(1));
        assert!(msg(err).contains("timer, IRQ or idle check failed"));
        Ok(())
    }

    #[test]
    fn rejects_invalid_fields_and_wraps() -> Result<()> {
        for temp in ["C=~32.1", "C=_32.1", "C=+80.1", "C=-10.1"] {
            let line = receipt(RAM, 0, 0, 0, "b2=090", temp);
            let err = msg(Progress::new(RAM, nonzero(IRQS)).feed(&line, Duration::ZERO));
            assert!(err.contains("unexpected v1.3 RAM receipt"), "{temp}: {err}");
        }
        for speed in [
            "f=090", "d=090", "d=000", "d=120", "d=361", "d=090x", "d2=090", "d2=000", "d2=120",
            "d2=361", "d2=090x", "b2=000", "b2=120", "b2=361", "b2=090x",
        ] {
            let line = receipt(RAM, 0, 0, 0, speed, "C=+32.1");
            let err = msg(Progress::new(RAM, nonzero(IRQS)).feed(&line, Duration::ZERO));
            assert!(
                err.contains("unexpected v1.3 RAM receipt"),
                "{speed}: {err}"
            );
        }
        let missing_temp = "p4-v1 RAM us=0000001123 i=0000000000 w=0000000 b2=090\r\n";
        let err = msg(Progress::new(RAM, nonzero(IRQS)).feed(missing_temp, Duration::ZERO));
        assert!(err.contains("unexpected v1.3 RAM receipt"), "{err}");
        let long = "p4-v1 RAM us=0000001123 irq=0000000000 idle=0000000 MHz=360\r\n";
        let err = msg(Progress::new(RAM, nonzero(IRQS)).feed(long, Duration::ZERO));
        assert!(err.contains("unexpected v1.3 RAM receipt"), "{err}");

        let first = Sample {
            us: u32::MAX - 999_999,
            irq: u32::MAX,
            idle: 999_960,
            mhz: 90,
        };
        let mut next = Sample {
            us: 0,
            irq: 0,
            idle: 999_960,
            mhz: 90,
        };
        assert!(next.follows(&first, nonzero(1)));
        assert_eq!(format!("{:.4}", next.busy_percent(&first)), "0.0040");
        next.idle = 1_000_000;
        assert_eq!(next.busy_percent(&first), 0.0);

        let mut progress = Progress::new(RAM, nonzero(1));
        let wrapped = [
            receipt(
                RAM,
                u32::MAX - 999_999,
                u32::MAX,
                999_960,
                "b2=090",
                "C=+32.1",
            ),
            receipt(RAM, 0, 0, 999_960, "b2=090", "C=+32.1"),
        ];
        assert!(!progress.feed(&wrapped[0], Duration::ZERO)?);
        assert!(!progress.feed(&wrapped[1], Duration::from_secs(1))?);
        assert_eq!(progress.intervals, 1);
        Ok(())
    }

    #[test]
    fn enforces_exact_irq_step_and_rejects_legacy_downgrades() -> Result<()> {
        for irqs_per_second in [IRQS, 53] {
            let (_, first) = Sample::parse(&heartbeat(APP, 0, 0)).unwrap();
            for (irq, follows) in [
                (irqs_per_second, true),
                (irqs_per_second - 1, false),
                (irqs_per_second + 1, false),
            ] {
                let (_, next) = Sample::parse(&sample(APP, 1_001_123, irq, 999_960, 180)).unwrap();
                assert_eq!(
                    next.follows(&first, nonzero(irqs_per_second)),
                    follows,
                    "irqs={irqs_per_second} irq={irq}"
                );
            }
        }
        for (expected, actual) in [(IRQS, 53), (53, IRQS), (IRQS, IRQS + 1)] {
            let err = msg(run_trace(
                APP,
                expected,
                actual,
                &[],
                &reports(APP),
                |index| Duration::from_secs(index.into()),
            ));
            assert!(
                err.contains("timer, IRQ or idle check failed"),
                "{expected}/{actual}: {err}"
            );
        }

        let mut progress = Progress::new(APP, nonzero(IRQS));
        assert!(!progress.feed(&heartbeat(APP, 0, 0), Duration::ZERO)?);
        for speed in ["f=090", "d=090", "d2=090"] {
            let line = receipt(APP, 1_001_123, IRQS, 999_960, speed, temperature(1));
            let err = progress.feed(&line, Duration::from_secs(1));
            assert!(msg(err).contains("unexpected v1.3 APP receipt"), "{speed}");
        }
        let long = "p4-v1 APP us=0001001123 irq=0000000043 idle=0999960 MHz=360\r\n";
        let err = msg(progress.feed(long, Duration::from_secs(1)));
        assert!(err.contains("unexpected v1.3 APP receipt"), "{err}");
        Ok(())
    }

    #[test]
    fn requires_fresh_complete_dma_rmt_and_core1_self_tests() -> Result<()> {
        for index in 0..6 {
            let mut changed = reports(APP);
            changed[index].clear();
            let err = msg(run_reports(APP, &changed));
            assert!(err.contains("incomplete"), "missing {index}: {err}");
        }
        for index in [4, 5] {
            let mut changed = reports(APP);
            let early = vec![std::mem::take(&mut changed[index])];
            let err = msg(run_trace(APP, IRQS, IRQS, &early, &changed, |index| {
                Duration::from_secs(index.into())
            }));
            assert!(err.contains("incomplete"), "early {index}: {err}");
        }
        for bad in [
            "p4-sys sram=49260/65536 sp=944/4096 peak=1224",
            "p4-sys sram=49260/65536 sp=944/4096 peak=1224 rmt=ok extra",
            "p4-sys rmt=ok",
        ] {
            let mut changed = reports(APP);
            changed[1] = bad.into();
            let err = msg(run_reports(APP, &changed));
            assert!(err.contains("incomplete"), "{bad}: {err}");
        }
        for bad in [
            "p4-sys dma=ok irq=4",
            "p4-sys dma=ok irq=6",
            "p4-sys dma=ok irq=abc",
            "p4-sys dma=ok irq=-4",
            "p4-sys dma=ok irq=5 irq=5",
            "p4-sys dma=ok irq=5 extra",
            "p4-sys dma=ok",
            "p4-sys dma=fail irq=4",
        ] {
            let mut changed = reports(APP);
            changed[4] = bad.into();
            let err = msg(run_reports(APP, &changed));
            assert!(err.contains("incomplete"), "{bad}: {err}");
        }
        for bad in [
            "p4-sys core1=ok ticks=2 ipi=3/3",
            "p4-sys core1=ok ticks=3 ipi=2/3",
            "p4-sys core1=ok ticks=3 ipi=3/2",
            "p4-sys core1=ok ticks=0 ipi=3/3",
            "p4-sys core1=ok ticks=3 ipi=0/3",
            "p4-sys core1=ok ticks=3 ipi=3/0",
            "p4-sys core1=ok ticks=+3 ipi=3/3",
            "p4-sys core1=ok ticks=3 ipi=+3/3",
            "p4-sys core1=ok ticks=4294967296 ipi=3/3",
            "p4-sys core1=ok ticks=3 ipi=3",
            "p4-sys core1=ok ticks=3 ipi=3/3/3",
            "p4-sys core1=ok ticks=3",
            "p4-sys core1=ok ipi=3/3",
            "p4-sys core1=ok ticks=3 ipi=3/3 extra",
            "p4-sys core1=fail ticks=3 ipi=3/3",
        ] {
            let mut changed = reports(APP);
            changed[5] = bad.into();
            let err = msg(run_reports(APP, &changed));
            assert!(err.contains("incomplete"), "{bad}: {err}");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_clock_fields_and_wrong_psram() {
        for (source, psram) in [(RAM, "full"), (APP, "pages")] {
            for suffix in [
                "",
                " mhz=80",
                " mhz",
                " mhz=",
                " mhz=79",
                " mhz=081",
                " mhz=+80",
                " mhz=80x",
                " mhz=80 mhz=80",
                " mhz=80 mhz=90",
                " mhz=90 mhz=80",
                " dma=1",
                " dma=0",
                " dma=1 mhz=80",
                " mhz=80 dma",
                " mhz=80 dma=",
                " mhz=80 dma=0",
                " mhz=80 dma=2",
                " mhz=80 dma=1x",
                " mhz=80 dma=+1",
                " mhz=80 dma=1 dma=1",
                " mhz=80 dma=1 dma=0",
                " mhz=80 dma=1 mhz=80",
                " mhz=80 dma=1 extra",
                " mhz=80 dma=1 dma",
            ] {
                let mut changed = reports(source);
                changed[0] = format!("p4-sys dfs=90/180/360 psram=32MiB/{psram} b=66176{suffix}");
                let err = msg(run_reports(source, &changed));
                assert!(err.contains("incomplete"), "{source} {suffix:?}: {err}");
            }
        }
        for (source, wrong) in [(RAM, "pages"), (APP, "full")] {
            let mut changed = reports(source);
            changed[0] = format!("p4-sys dfs=90/180/360 psram=32MiB/{wrong} b=66176 mhz=80 dma=1");
            let err = msg(run_reports(source, &changed));
            assert!(err.contains("incomplete"), "{source}: {err}");
        }
    }

    #[test]
    fn ram_requires_full_psram_test_from_current_boot() -> Result<()> {
        let mut changed = reports(RAM);
        let stale_full = changed[0].clone();
        changed[0] = changed[0].replace("/full", "/pages");
        let err = msg(run_trace(
            RAM,
            IRQS,
            IRQS,
            &[stale_full],
            &changed,
            |index| Duration::from_secs(index.into()),
        ));
        assert!(err.contains("incomplete"), "{err}");
        Ok(())
    }

    #[test]
    fn enforces_system_packets_and_fault_priority() -> Result<()> {
        let mut progress = Progress::new(APP, nonzero(IRQS));
        assert!(!progress.feed(&heartbeat(APP, 0, 0), Duration::ZERO)?);
        assert!(!progress.feed("p4-sys uptime=1\r\n", Duration::from_millis(500))?);
        assert_eq!(progress.intervals, 0);
        assert!(!progress.feed(&heartbeat(APP, 1, IRQS), Duration::from_secs(1))?);
        assert_eq!(progress.intervals, 1);
        let wrong = receipt(APP, 2_001_123, IRQS - 1, 999_960, "b2=360", temperature(2));
        let err = progress.feed(&wrong, Duration::from_secs(2));
        assert!(msg(err).contains("timer, IRQ or idle check failed"));
        let downgrade = receipt(APP, 2_001_123, 2 * IRQS, 999_960, "f=090", temperature(2));
        let err = progress.feed(&downgrade, Duration::from_secs(2));
        assert!(msg(err).contains("unexpected v1.3 APP receipt"));
        for line in [
            "noise p4-v1 noise p4-v1 fault cause=2 pc=1",
            "p4-sys noise p4-v1 fault cause=2 pc=1",
        ] {
            let err = Progress::new(APP, nonzero(IRQS)).feed(line, Duration::ZERO);
            assert!(msg(err).contains("fault"));
        }
        assert!(
            msg(progress.feed("p4-sys fail=psram:data", Duration::ZERO))
                .contains("self-test failed")
        );
        let mut data = vec![b'x'; 2000];
        data.extend_from_slice(b" p4-v1 fault cause=2 pc=1\r\n");
        assert!(msg(check(&mut data.as_slice(), APP, nonzero(IRQS))).contains("fault"));
        Ok(())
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
            .flat_map(|index| heartbeat(source, index, index * IRQS).into_bytes())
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
        let err = msg(check(
            &mut Chunks {
                data: &data,
                step: 7,
            },
            RAM,
            nonzero(IRQS),
        ));
        assert!(err.contains("10 SYSTIMER"), "{err}");
    }

    #[test]
    fn ignores_overlong_receipt_like_line() {
        let mut data = b"p4-v1 ".to_vec();
        data.resize(data.len() + 2000, b'x');
        data.extend_from_slice(b"\r\n");
        data.extend_from_slice(&stream(APP));
        let err = msg(check(&mut data.as_slice(), APP, nonzero(IRQS)));
        assert!(err.contains("10 SYSTIMER"), "{err}");
    }

    #[test]
    fn error_output_is_bounded_to_recent_log() {
        let mut data = b"HEAD-MARKER\r\n".to_vec();
        for _ in 0..2000 {
            data.extend_from_slice(b"noise line xxxxxxxxxx\r\n");
        }
        data.extend_from_slice(b"TAIL-MARKER\r\n");
        let err = msg(check(&mut data.as_slice(), RAM, nonzero(IRQS)));
        assert!(err.contains("expected ten"), "{err}");
        assert!(err.contains("TAIL-MARKER"), "{err}");
        assert!(!err.contains("HEAD-MARKER"), "{err}");
        assert!(err.len() < RECENT_BYTES + 256, "{}", err.len());
    }
}
