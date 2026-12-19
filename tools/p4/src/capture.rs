//! Bounded, receive-only monitor. Never polls stdin or changes terminal mode.
use std::{
    io::{ErrorKind, Write},
    time::{Duration, Instant},
};

use espflash::cli::monitor::parser::InputParser;
use miette::{IntoDiagnostic, Result, bail};
use serialport::SerialPort;

pub(super) fn run(
    serial: &mut dyn SerialPort,
    parser: &mut impl InputParser,
    duration: Duration,
    expect: Option<&str>,
    output: impl Write,
) -> Result<()> {
    let mut window = Vec::new();
    let matched = watch(serial, parser, duration, output, |chunk| {
        let Some(needle) = expect else {
            return Ok(false);
        };
        window.extend_from_slice(chunk);
        if window.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            return Ok(true);
        }
        // A literal can span reads, including split UTF-8 sequences.
        let discard = window.len().saturating_sub(needle.len() - 1);
        window.drain(..discard);
        Ok(false)
    })?;
    if !matched && let Some(needle) = expect {
        bail!(
            "capture timed out after {} ms waiting for {needle:?}",
            duration.as_millis()
        );
    }
    Ok(())
}

/// Observe each decoded chunk, including empty ticks while UART is idle.
/// Returns false if the deadline expired before the observer finished.
pub(super) fn watch(
    serial: &mut dyn SerialPort,
    parser: &mut impl InputParser,
    duration: Duration,
    mut output: impl Write,
    mut done: impl FnMut(&[u8]) -> Result<bool>,
) -> Result<bool> {
    let start = Instant::now();
    let mut raw = [0; 1024];
    let mut decoded = Vec::new();
    while let Some(left) = duration.checked_sub(start.elapsed()) {
        if left.is_zero() {
            break;
        }
        serial
            .set_timeout(left.min(Duration::from_millis(50)))
            .into_diagnostic()?;
        let n = match serial.read(&mut raw) {
            Ok(0) => {
                bail!("serial port closed during capture");
            }
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => 0,
            Err(e) => return Err(e).into_diagnostic(),
        };
        // espflash's parser assumes a never-failing writer. Decode into RAM,
        // then propagate stdout errors and only print each chunk once.
        decoded.clear();
        if n != 0 {
            parser.feed(&raw[..n], &mut decoded);
            output.write_all(&decoded).into_diagnostic()?;
            output.flush().into_diagnostic()?;
        }
        if done(&decoded)? {
            return Ok(true);
        }
    }
    Ok(false)
}
