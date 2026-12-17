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
    mut output: impl Write,
) -> Result<()> {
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
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => continue,
            Err(e) => return Err(e).into_diagnostic(),
        };
        // espflash's parser assumes a never-failing writer. Decode into RAM,
        // then propagate stdout errors and only print each chunk once.
        let previous = decoded.len();
        parser.feed(&raw[..n], &mut decoded);
        output.write_all(&decoded[previous..]).into_diagnostic()?;
        output.flush().into_diagnostic()?;
        if let Some(needle) = expect {
            if decoded
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
            {
                return Ok(());
            }
            // A literal can span serial reads, including split UTF-8 sequences.
            let discard = decoded.len().saturating_sub(needle.len() - 1);
            decoded.drain(..discard);
        } else {
            decoded.clear();
        }
    }
    if let Some(needle) = expect {
        bail!(
            "capture timed out after {} ms waiting for {needle:?}",
            duration.as_millis()
        );
    }
    Ok(())
}
