//! Bounded, receive-only monitor. Never polls stdin or changes terminal mode.
use std::{
    io::{ErrorKind, Write},
    time::{Duration, Instant},
};

use espflash::cli::monitor::parser::InputParser;
use miette::{IntoDiagnostic, Result, bail};
use serialport::SerialPort;

// EspDefmt also prints plain UART bytes. Only let complete esp-println frames
// reach it here, so a raw boot log cannot trigger a write or echo a profile.
#[derive(Default)]
pub(crate) struct Framed<P> {
    parser: P,
    pending: Vec<u8>,
}

impl<P: InputParser> Framed<P> {
    pub(crate) fn new(parser: P) -> Self {
        Self {
            parser,
            pending: Vec::new(),
        }
    }
}

impl<P: InputParser> InputParser for Framed<P> {
    fn feed(&mut self, bytes: &[u8], out: &mut dyn Write) {
        for &byte in bytes {
            match (self.pending.len(), byte) {
                (0, 0xff) | (1, 0) => self.pending.push(byte),
                (0, _) | (1, 0xff) | (2, 0) => (),
                (1, _) => self.pending.clear(),
                (_, 0) => {
                    self.pending.push(byte);
                    self.parser.feed(&self.pending, out);
                    self.pending.clear();
                }
                (4096, _) => self.pending.clear(),
                _ => self.pending.push(byte),
            }
        }
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_byte(pair: &[u8]) -> Result<u8> {
    let [hi, lo] = pair else {
        bail!("invalid hexadecimal byte");
    };
    let (Some(hi), Some(lo)) = (hex_nibble(*hi), hex_nibble(*lo)) else {
        bail!("invalid hexadecimal byte");
    };
    Ok((hi << 4) | lo)
}

pub(crate) fn parse_hex_list(bytes: &str) -> Result<Vec<u8>> {
    bytes
        .split(", ")
        .map(|part| parse_hex_byte(part.as_bytes()))
        .collect()
}

pub(crate) fn parse_hex_string(bytes: &str) -> Result<Vec<u8>> {
    let bytes = bytes.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        bail!("invalid hexadecimal string");
    }
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| parse_hex_byte(pair))
        .collect()
}

pub(crate) fn read_slice(
    serial: &mut dyn SerialPort,
    buf: &mut [u8],
    timeout: Duration,
) -> Result<usize> {
    serial.set_timeout(timeout).into_diagnostic()?;
    match serial.read(buf) {
        Ok(0) => {
            bail!("serial port closed");
        }
        Ok(n) => Ok(n),
        Err(error) if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => Ok(0),
        Err(error) => Err(error).into_diagnostic(),
    }
}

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
        let n = read_slice(serial, &mut raw, left.min(Duration::from_millis(50)))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_unframed_markers_and_handles_split_delimiters() {
        #[derive(Default)]
        struct Echo;
        impl InputParser for Echo {
            fn feed(&mut self, data: &[u8], out: &mut dyn Write) {
                out.write_all(data).unwrap();
            }
        }
        let mut parser = Framed::<Echo>::default();
        let mut output = Vec::new();
        parser.feed(b"raw ready\r\n", &mut output);
        parser.feed(b"\xff", &mut output);
        parser.feed(b"\0abc", &mut output);
        assert!(output.is_empty());
        parser.feed(b"\0raw", &mut output);
        assert_eq!(output, b"\xff\0abc\0");
    }

    #[test]
    fn parses_strict_hex_lists_and_strings() {
        assert_eq!(parse_hex_list("00, ff, A5").unwrap(), [0, 255, 0xa5]);
        assert_eq!(parse_hex_string("00ffA5").unwrap(), [0, 255, 0xa5]);
        for invalid in ["", "0", "000", "+1", "zz", "00, ", "00,0"] {
            assert!(parse_hex_list(invalid).is_err(), "{invalid}");
        }
        for invalid in ["0", "000", "+1", "zz", "é"] {
            assert!(parse_hex_string(invalid).is_err(), "{invalid}");
        }
    }
}
