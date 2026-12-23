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
const DYNAMIC_MHZ: [u32; 3] = [90, 180, 360];
const FAULT: &str = "p4-v1 fault ";

type Source = &'static str;
const RAM: Source = "RAM";
const APP: Source = "APP";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Fixed,
    Dynamic,
    Dual,
}
#[derive(Debug)]
struct Sample {
    us: u32,
    irq: u32,
    idle: u32,
    mhz: u32,
    mode: Mode,
}

impl Sample {
    fn parse(line: &str) -> Option<(Source, Self)> {
        let (source, rest) = line.strip_prefix("p4-v1 ")?.split_once(' ')?;
        let source = [RAM, APP].into_iter().find(|&s| s == source)?;
        let mut fields = rest.split_ascii_whitespace();
        let us = fields.next()?.strip_prefix("us=")?.parse().ok()?;
        let irq_field = fields.next()?;
        let short = irq_field.starts_with("i=");
        let irq = irq_field
            .strip_prefix(if short { "i=" } else { "irq=" })?
            .parse()
            .ok()?;
        let idle = fields
            .next()?
            .strip_prefix(if short { "w=" } else { "idle=" })?
            .parse()
            .ok()?;
        let speed = fields.next()?;
        let (mode, mhz) = if short {
            if let Some(raw) = speed.strip_prefix("d2=") {
                (Mode::Dual, raw.parse().ok()?)
            } else if let Some(raw) = speed.strip_prefix("d=") {
                (Mode::Dynamic, raw.parse().ok()?)
            } else {
                (Mode::Fixed, speed.strip_prefix("f=")?.parse().ok()?)
            }
        } else {
            (Mode::Fixed, speed.strip_prefix("MHz=")?.parse().ok()?)
        };
        if mode != Mode::Fixed && !DYNAMIC_MHZ.contains(&mhz) {
            return None;
        }
        let sample = Self {
            us,
            irq,
            idle,
            mhz,
            mode,
        };
        if short && !temperature(fields.next()?) {
            return None;
        }
        fields.next().is_none().then_some((source, sample))
    }

    fn follows(&self, previous: &Self) -> bool {
        let step = match self.mode {
            Mode::Fixed => 1,
            Mode::Dynamic => 2,
            Mode::Dual => 3,
        };
        (990_000..=1_010_000).contains(&self.us.wrapping_sub(previous.us))
            && self.mode == previous.mode
            && self.irq == previous.irq.wrapping_add(step)
            && (900_000..=1_010_000).contains(&self.idle)
            && if self.mode != Mode::Fixed {
                DYNAMIC_MHZ.contains(&self.mhz)
            } else {
                self.mhz != 0 && self.mhz == previous.mhz
            }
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

fn valid_clock_fields<'a>(fields: impl Iterator<Item = &'a str>) -> Option<bool> {
    let mut mhz = false;
    let mut dma = false;

    for field in fields {
        let (key, value) = match field.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (field, None),
        };
        if dma {
            return None;
        }
        match key {
            "mhz" if !mhz && value == Some("80") => mhz = true,
            "mhz" => return None,
            "dma" if mhz && value == Some("1") => dma = true,
            "dma" => return None,
            _ => {}
        }
    }
    Some(dma)
}

#[derive(Default, Debug)]
struct Checks {
    memory_and_clocks: bool,
    dma: bool,
    dma_ok: bool,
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
                if fields.next() == Some(expected)
                    && let Some(has_dma) = valid_clock_fields(fields)
                {
                    self.memory_and_clocks = true;
                    self.dma |= has_dma;
                }
            }
            Some("dma=ok") => {
                self.dma_ok |= fields.next() == Some("irq=5") && fields.next().is_none();
            }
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
    checks: Checks,
    first: Duration,
    previous: Option<Sample>,
    intervals: usize,
}

impl Progress {
    fn new(source: Source) -> Self {
        Self {
            source,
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
            sample.follows(previous),
            "timer, IRQ or idle check failed: {previous:?} -> {sample:?}"
        );
        println!("{line} busy={:.4}%", sample.busy_percent(previous));
        let dynamic = sample.mode != Mode::Fixed;
        let dual = sample.mode == Mode::Dual;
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
        if dynamic {
            let checks = &self.checks;
            ensure!(
                checks.memory_and_clocks
                    && checks.flash_and_sha
                    && checks.adc_and_aes
                    && (!checks.dma || checks.dma_ok)
                    && (!dual || (checks.dma && checks.core1)),
                "incomplete v1.3 {expected} self-tests: {checks:?}"
            );
        }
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
    fn short(source: Source, us: u32, irq: u32, idle: u32, speed: &str, temp: &str) -> String {
        format!("p4-v1 {source} us={us:010} i={irq:010} w={idle:07} {speed} {temp}\r\n")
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
            b = Sample {
                us,
                irq,
                idle,
                mhz,
                mode: Mode::Fixed,
            };
            assert!(!b.follows(&a));
        }
        let mut p = Progress::new(APP);
        assert!(!p.feed(&line(APP, 0, 3), Duration::ZERO).unwrap());
        assert!(!p.feed(&line(APP, 1, 4), Duration::from_secs(1)).unwrap());
        let err = p.feed(&line(APP, 0, 0), Duration::from_secs(1));
        assert!(msg(err).contains("timer, IRQ or idle check failed"));
    }

    #[test]
    fn accepts_short_receipts_validates_fields_and_wraps() -> Result<()> {
        for (prefix, step) in [("f", 1), ("d", 2)] {
            let mut p = Progress::new(APP);
            for i in 0..=INTERVALS as u32 {
                if prefix == "d" && i == 1 {
                    for report in [
                        "dfs=90/180/360 psram=32MiB/pages used=512 mhz=80",
                        "jedec=c84019 flash=32MiB sha256_us=12",
                        "reset=0x17 wdt=true adc_rng=ok aes=128/256",
                    ] {
                        assert!(!p.feed(&format!("p4-sys {report}"), Duration::from_millis(500))?);
                    }
                }
                let temp = ["C=+32.1", "U=-05.0", "C=-----"][i as usize % 3];
                let idle = u32::from(i != 0) * 999_960;
                let mhz = if prefix == "d" {
                    DYNAMIC_MHZ[i as usize % DYNAMIC_MHZ.len()]
                } else {
                    90
                };
                let speed = format!("{prefix}={mhz:03}");
                let line = short(APP, 1_123 + i * 1_000_000, i * step, idle, &speed, temp);
                let done = p.feed(&line, Duration::from_secs(i.into()))?;
                assert_eq!(done, i as usize == INTERVALS);
            }
        }
        for temp in ["C=~32.1", "C=_32.1", "C=+80.1", "C=-10.1"] {
            assert!(Sample::parse(&short(RAM, 0, 0, 0, "f=090", temp)).is_none());
        }
        for speed in ["d=000", "d=120", "d=361", "d=090x"] {
            assert!(Sample::parse(&short(RAM, 0, 0, 0, speed, "C=+32.1")).is_none());
        }
        assert!(Sample::parse("p4-v1 RAM us=0 i=0 w=0 f=90").is_none());
        let first = Sample {
            us: u32::MAX - 999_999,
            irq: u32::MAX,
            idle: 999_960,
            mhz: 90,
            mode: Mode::Fixed,
        };
        let mut next = Sample {
            us: 0,
            irq: 0,
            idle: 999_960,
            mhz: 90,
            mode: Mode::Fixed,
        };
        assert!(next.follows(&first));
        assert_eq!(format!("{:.4}", next.busy_percent(&first)), "0.0040");
        next.idle = 1_000_000;
        assert_eq!(next.busy_percent(&first), 0.0);
        Ok(())
    }

    #[test]
    fn accepts_dual_core_heartbeat_with_strict_irq_and_fixed_mode() -> Result<()> {
        for (source, psram) in [(APP, "pages"), (RAM, "full")] {
            let mut p = Progress::new(source);
            for i in 0..=INTERVALS as u32 {
                if i == 1 {
                    for report in [
                        format!("dfs=90/180/360 psram=32MiB/{psram} b=66176 mhz=80 dma=1"),
                        "jedec=c84019 flash=32MiB sha256_us=12".into(),
                        "reset=0x17 wdt=true adc_rng=ok aes=128/256".into(),
                        "dma=ok irq=5".into(),
                        "core1=ok ticks=3 ipi=3/3".into(),
                    ] {
                        assert!(!p.feed(&format!("p4-sys {report}"), Duration::from_millis(500))?);
                    }
                }
                let idle = u32::from(i != 0) * 999_960;
                let mhz = DYNAMIC_MHZ[i as usize % DYNAMIC_MHZ.len()];
                let heartbeat = short(
                    source,
                    1_123 + i * 1_000_000,
                    i * 3,
                    idle,
                    &format!("d2={mhz:03}"),
                    "C=+32.1",
                );
                let done = p.feed(&heartbeat, Duration::from_secs(i.into()))?;
                assert_eq!(done, i as usize == INTERVALS);
            }
        }
        let (_, first) = Sample::parse(&short(APP, 1_123, 0, 0, "d2=090", "C=+32.1")).unwrap();
        for (speed, irq, follows) in [
            ("d2=180", 3, true),
            ("d2=180", 2, false),
            ("d2=180", 4, false),
            ("d=180", 3, false),
            ("f=180", 3, false),
        ] {
            let (_, next) =
                Sample::parse(&short(APP, 1_001_123, irq, 999_960, speed, "C=+32.1")).unwrap();
            assert_eq!(next.follows(&first), follows, "{speed} irq={irq}");
        }
        for speed in ["d2=000", "d2=120", "d2=361", "d2=090x"] {
            assert!(Sample::parse(&short(RAM, 0, 0, 0, speed, "C=+32.1")).is_none());
        }
        Ok(())
    }

    #[test]
    fn dual_core_requires_fresh_dma_and_core1_self_tests() -> Result<()> {
        let good = [
            "p4-sys dfs=90/180/360 psram=32MiB/pages b=66176 mhz=80 dma=1",
            "p4-sys jedec=c84019 flash=32MiB sha256_us=12",
            "p4-sys reset=0x17 wdt=true adc_rng=ok aes=128/256",
            "p4-sys dma=ok irq=5",
            "p4-sys core1=ok ticks=3 ipi=3/3",
        ];
        let run = |before: &[&str], reports: &[&str]| -> Result<()> {
            let mut p = Progress::new(APP);
            for line in before {
                assert!(!p.feed(line, Duration::ZERO)?);
            }
            for i in 0..=INTERVALS as u32 {
                if i == 1 {
                    for line in reports {
                        assert!(!p.feed(line, Duration::from_millis(500))?);
                    }
                }
                let idle = u32::from(i != 0) * 999_960;
                let mhz = DYNAMIC_MHZ[i as usize % DYNAMIC_MHZ.len()];
                let heartbeat = short(
                    APP,
                    1_123 + i * 1_000_000,
                    i * 3,
                    idle,
                    &format!("d2={mhz:03}"),
                    "C=+32.1",
                );
                let done = p.feed(&heartbeat, Duration::from_secs(i.into()))?;
                assert_eq!(done, i as usize == INTERVALS);
            }
            Ok(())
        };
        run(&[], &good).unwrap();
        let without_dma = [
            "p4-sys dfs=90/180/360 psram=32MiB/pages b=66176 mhz=80",
            good[1],
            good[2],
            good[3],
            good[4],
        ];
        assert!(msg(run(&[], &without_dma)).contains("incomplete"));
        assert!(msg(run(&[], &good[..4])).contains("incomplete"));
        assert!(msg(run(&[], &[good[1], good[2], good[3], good[4]])).contains("incomplete"));
        assert!(msg(run(&[], &[good[0], good[1], good[2], good[4]])).contains("incomplete"));
        assert!(msg(run(&good[4..], &good[..4])).contains("incomplete"));
        for dma_ok in [
            "p4-sys dma=ok irq=4",
            "p4-sys dma=ok irq=5 extra",
            "p4-sys dma=ok",
        ] {
            let reports = [good[0], good[1], good[2], dma_ok, good[4]];
            assert!(msg(run(&[], &reports)).contains("incomplete"));
        }
        for core1 in [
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
            let reports = [good[0], good[1], good[2], good[3], core1];
            assert!(msg(run(&[], &reports)).contains("incomplete"), "{core1}");
        }
        Ok(())
    }

    #[test]
    fn clock_diagnostics_accept_legacy_and_mhz_80_and_reject_invalid() {
        for (source, psram) in [(RAM, "32MiB/full"), (APP, "32MiB/pages")] {
            for (suffix, dma) in [("", false), (" mhz=80", false), (" mhz=80 dma=1", true)] {
                let mut checks = Checks::default();
                checks.record(
                    source,
                    &format!("dfs=90/180/360 psram={psram} used=512{suffix}"),
                );
                assert!(checks.memory_and_clocks, "{source} {suffix}");
                assert_eq!(checks.dma, dma, "{source} {suffix}");
            }
            for suffix in [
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
                let mut checks = Checks::default();
                checks.record(
                    source,
                    &format!("dfs=90/180/360 psram={psram} used=512{suffix}"),
                );
                assert!(!checks.memory_and_clocks, "{source} {suffix}");
            }
        }
    }

    #[test]
    fn dma_marker_requires_dma_ok_after_first_heartbeat() -> Result<()> {
        let reports = |dma: bool| {
            [
                format!(
                    "dfs=90/180/360 psram=32MiB/pages b=66176 mhz=80{}",
                    if dma { " dma=1" } else { "" }
                ),
                "jedec=c84019 flash=32MiB sha256_us=12".into(),
                "reset=0x17 wdt=true adc_rng=ok aes=128/256".into(),
            ]
        };
        let run = |dma: bool, extra: &[&str], before: &[&str]| {
            let mut p = Progress::new(APP);
            for line in before {
                p.feed(line, Duration::ZERO)?;
            }
            for i in 0..=INTERVALS as u32 {
                if i == 1 {
                    for report in reports(dma) {
                        p.feed(&format!("p4-sys {report}"), Duration::from_millis(500))?;
                    }
                    for line in extra {
                        p.feed(line, Duration::from_millis(500))?;
                    }
                }
                let mhz = DYNAMIC_MHZ[i as usize % DYNAMIC_MHZ.len()];
                let idle = u32::from(i != 0) * 999_960;
                let heartbeat = short(
                    APP,
                    1_123 + i * 1_000_000,
                    i * 2,
                    idle,
                    &format!("d={mhz:03}"),
                    "C=+32.1",
                );
                let done = p.feed(&heartbeat, Duration::from_secs(i.into()))?;
                assert_eq!(done, i as usize == INTERVALS);
            }
            Ok(())
        };
        run(true, &["p4-sys dma=ok irq=5"], &[]).unwrap();
        run(false, &[], &[]).unwrap();
        for extra in [
            &[][..],
            &["p4-sys dma=ok irq=4"][..],
            &["p4-sys dma=ok irq=6"][..],
            &["p4-sys dma=ok irq=abc"][..],
            &["p4-sys dma=ok irq=-4"][..],
            &["p4-sys dma=ok irq=5 irq=5"][..],
            &["p4-sys dma=ok irq=5 extra"][..],
            &["p4-sys dma=ok"][..],
            &["p4-sys dma=fail irq=4"][..],
        ] {
            let err = msg(run(true, extra, &[]));
            assert!(err.contains("incomplete"), "{extra:?}: {err}");
        }
        let early = ["p4-sys dma=ok irq=5"];
        let err = msg(run(true, &[], &early));
        assert!(err.contains("incomplete"), "{err}");
        Ok(())
    }

    #[test]
    fn ram_requires_full_test_from_current_boot() -> Result<()> {
        let mut p = Progress::new(RAM);
        p.feed(
            "p4-sys dfs=90/180/360 psram=32MiB/full used=512",
            Duration::ZERO,
        )?;
        for i in 0..INTERVALS as u32 {
            p.feed(
                &short(RAM, i * 1_000_000, i * 2, 999_960, "d=090", "C=+30.0"),
                Duration::from_secs(i.into()),
            )?;
        }
        for report in [
            "dfs=90/180/360 psram=32MiB/pages used=512",
            "jedec=c84019 flash=32MiB sha256_us=12",
            "reset=0x17 wdt=true adc_rng=ok aes=128/256",
        ] {
            p.feed(&format!("p4-sys {report}"), Duration::from_millis(9500))?;
        }
        let last = short(RAM, 10_000_000, 20, 999_960, "d=090", "C=+30.0");
        assert!(msg(p.feed(&last, Duration::from_secs(10))).contains("incomplete"));
        Ok(())
    }

    #[test]
    fn enforces_dynamic_mode_system_packets_and_fault_priority() -> Result<()> {
        let mut p = Progress::new(APP);
        let first = short(APP, 1_123, 0, 0, "d=090", "C=+32.1");
        assert!(!p.feed(&first, Duration::ZERO)?);
        assert!(!p.feed("p4-sys uptime=1\r\n", Duration::from_millis(500))?);
        assert_eq!(p.intervals, 0);
        let second = short(APP, 1_001_123, 2, 999_960, "d=180", "C=+32.1");
        assert!(!p.feed(&second, Duration::from_secs(1))?);
        assert_eq!(p.intervals, 1);
        for line in [
            short(APP, 2_001_123, 3, 999_960, "d=360", "C=+32.1"),
            short(APP, 2_001_123, 4, 999_960, "f=090", "C=+32.1"),
        ] {
            let err = p.feed(&line, Duration::from_secs(2));
            assert!(msg(err).contains("timer, IRQ or idle check failed"));
        }
        for line in [
            "noise p4-v1 noise p4-v1 fault cause=2 pc=1",
            "p4-sys noise p4-v1 fault cause=2 pc=1",
        ] {
            assert!(msg(Progress::new(APP).feed(line, Duration::ZERO)).contains("fault"));
        }
        assert!(msg(p.feed("p4-sys fail=psram:data", Duration::ZERO)).contains("self-test failed"));
        let mut data = vec![b'x'; 2000];
        data.extend_from_slice(b" p4-v1 fault cause=2 pc=1\r\n");
        assert!(msg(app_receipts(&mut data.as_slice())).contains("fault"));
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
