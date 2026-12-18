//! Explicit, one-shot provisioning on a trusted UART. No credentials in the ELF.
use console::Term;
use espflash::cli::monitor::parser::InputParser;
use miette::{IntoDiagnostic, Result, ensure};
use serialport::SerialPort;
use std::{
    io::{self, IsTerminal, Write},
    time::{Duration, Instant},
};
use wireless::provision::{self, Frame};
use zeroize::Zeroizing;

use crate::capture;

const READY: &str = "AIC: Wi-Fi provisioning ready v1\r\n";
const RECEIVED: &str = "AIC: Wi-Fi profile received\r\n";
const RESET_VERIFIED: &str = "AIC: SDIO recovery verified\r\n";

const TARGETS_READY: &str = "SELF: targets ready v1\r\n";
const PASSED: &str = "SELF: PASS\r\n";

pub(super) enum Check {
    Lan(u8),
    Board(Frame),
}

fn prompt() -> Result<String> {
    let term = Term::stderr();
    ensure!(
        term.is_term() && io::stdin().is_terminal(),
        "Wi-Fi provisioning requires an interactive terminal or --wifi-password"
    );
    term.write_str("WPA2 passphrase (hidden; use only a trusted UART): ")
        .into_diagnostic()?;
    term.read_secure_line().into_diagnostic()
}

pub(super) fn profile(
    ssid: &str,
    password: Option<String>,
    check: Option<&Check>,
) -> Result<Frame> {
    if let Some(Check::Board(targets)) = check
        && let Some((http, ntp)) = provision::decode_targets(targets)
    {
        eprintln!("[net] board will query DNS, HTTP {http}:80 and NTP {ntp}:123");
    }
    let password = Zeroizing::new(match password {
        Some(value) => value,
        None => prompt()?,
    });
    let mut profile = derive(ssid.as_bytes(), password.as_bytes())?;
    let valid = match check {
        Some(Check::Lan(_)) => provision::enable_net_check(&mut profile),
        Some(Check::Board(_)) => provision::enable_self_check(&mut profile),
        None => true,
    };
    ensure!(valid, "invalid diagnostic profile");
    Ok(profile)
}

fn derive(ssid: &[u8], password: &[u8]) -> Result<Frame> {
    ensure!(
        (8..=63).contains(&password.len()),
        "WPA2 passphrase must be 8–63 bytes"
    );
    let mut pmk = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, ssid, 4096, &mut pmk[..]);
    provision::encode(ssid, &pmk).ok_or_else(|| miette::miette!("invalid SSID length"))
}

// EspDefmt also prints plain UART bytes. Only let complete esp-println frames
// reach it here, so a raw boot log cannot trigger a write or echo a profile.
#[derive(Default)]
struct Framed<P> {
    parser: P,
    pending: Vec<u8>,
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

impl<P: InputParser> Framed<P> {
    fn wait_for(
        &mut self,
        serial: &mut dyn SerialPort,
        duration: Duration,
        marker: &str,
    ) -> Result<()> {
        // Framed feeds whole defmt records. Check the entire batch for errors
        // before trusting READY, even if both arrived in the same serial read.
        let matched = capture::watch(serial, self, duration, io::stdout(), |chunk| {
            let decoded = String::from_utf8_lossy(chunk);
            let text = console::strip_ansi_codes(&decoded);
            if let Some(reason) = text
                .lines()
                .find(|line| line.contains("[ERROR]") || line.contains("AIC: no matching AP"))
            {
                miette::bail!("firmware stopped: {reason}");
            }
            Ok(text.contains(marker))
        })?;
        let stage = if marker == PASSED {
            "board self-check"
        } else {
            marker.trim_end()
        };
        ensure!(matched, "capture timed out waiting for {stage}");
        Ok(())
    }
}

pub(super) struct CheckedProfile(Frame);

pub(super) fn verify(profile: Frame, app: &[u8], actual: u128) -> Result<CheckedProfile> {
    use md5::{Digest, Md5};
    ensure!(
        Md5::digest(app)[..] == actual.to_be_bytes(),
        "application differs from ELF; refusing UART request"
    );
    Ok(CheckedProfile(profile))
}

pub(super) fn run(
    serial: &mut dyn SerialPort,
    parser: impl InputParser,
    CheckedProfile(profile): CheckedProfile,
    duration: Duration,
    expect: Option<&str>,
    check: Option<Check>,
) -> Result<()> {
    let mut parser = Framed {
        parser,
        pending: Vec::new(),
    };
    let start = Instant::now();
    let remaining = || duration.saturating_sub(start.elapsed());
    parser.wait_for(serial, remaining().min(Duration::from_secs(5)), READY)?;
    serial
        .set_timeout(Duration::from_millis(250))
        .into_diagnostic()?;
    let reset = provision::is_sdio_reset(&profile);
    serial.write_all(&profile[..]).into_diagnostic()?;
    drop(profile);
    if reset {
        return parser.wait_for(serial, remaining(), RESET_VERIFIED);
    }
    match check {
        Some(Check::Board(targets)) => {
            parser.wait_for(
                serial,
                remaining().min(Duration::from_secs(3)),
                TARGETS_READY,
            )?;
            serial
                .set_timeout(Duration::from_millis(250))
                .into_diagnostic()?;
            serial.write_all(&targets[..]).into_diagnostic()?;
            parser.wait_for(serial, remaining(), PASSED)?;
            eprintln!("[net] PASS: board self-check");
            return Ok(());
        }
        Some(Check::Lan(rounds)) => {
            return crate::net_check::run(serial, &mut parser, remaining(), rounds, RECEIVED);
        }
        None => {}
    }
    parser.wait_for(serial, remaining().min(Duration::from_secs(3)), RECEIVED)?;
    capture::run(serial, &mut parser, remaining(), expect, io::stdout())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Read;

    #[cfg(unix)]
    struct Passthrough;
    #[cfg(unix)]
    impl InputParser for Passthrough {
        fn feed(&mut self, bytes: &[u8], out: &mut dyn Write) {
            out.write_all(bytes).unwrap();
        }
    }

    #[cfg(unix)]
    fn framed(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xff, 0];
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(0);
        bytes
    }

    #[cfg(unix)]
    fn checked_reset() -> CheckedProfile {
        use md5::{Digest, Md5};
        let app = b"application";
        verify(
            provision::sdio_reset(),
            app,
            u128::from_be_bytes(Md5::digest(app).into()),
        )
        .unwrap()
    }

    #[cfg(unix)]
    fn checked_self() -> CheckedProfile {
        use md5::{Digest, Md5};
        let app = b"application";
        let mut frame = provision::encode(b"Test", &[5; 32]).unwrap();
        assert!(provision::enable_self_check(&mut frame));
        verify(frame, app, u128::from_be_bytes(Md5::digest(app).into())).unwrap()
    }

    #[cfg(unix)]
    const FIRMWARE_ERROR: &str = "[\x1b[31mERROR\x1b[0m] AIC: UART RX failed\r\n";

    #[test]
    fn refuses_different_application() {
        let frame = provision::encode(b"Test", &[5; 32]).unwrap();
        assert!(verify(frame, b"application", 0).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn raw_ready_text_never_triggers_profile_write() {
        use espflash::cli::monitor::parser::serial::Serial;
        use md5::{Digest, Md5};
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let frame = provision::encode(b"Test", &[5; 32]).unwrap();
        let app = b"application";
        let checked = verify(frame, app, u128::from_be_bytes(Md5::digest(app).into())).unwrap();
        peer.write_all(READY.as_bytes()).unwrap();
        let err = run(
            &mut client,
            Serial,
            checked,
            Duration::from_millis(30),
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(peer.bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sdio_reset_handshake_writes_frame_once_after_framed_ready() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        // Raw ROM/console text must not abort a valid framed exchange.
        peer.write_all(FIRMWARE_ERROR.as_bytes()).unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *provision::sdio_reset());
            peer.write_all(FIRMWARE_ERROR.as_bytes()).unwrap();
            peer.write_all(&framed(RESET_VERIFIED)).unwrap();
            peer
        });
        run(
            &mut client,
            Passthrough,
            checked_reset(),
            Duration::from_secs(2),
            None,
            None,
        )
        .unwrap();
        let peer = responder.join().unwrap();
        assert_eq!(peer.bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sdio_reset_ignores_unframed_ready() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.write_all(READY.as_bytes()).unwrap();
        let err = run(
            &mut client,
            Passthrough,
            checked_reset(),
            Duration::from_millis(50),
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(peer.bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sdio_reset_requires_framed_success_marker() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let mut input = framed(READY);
        input.extend_from_slice(RESET_VERIFIED.as_bytes());
        peer.write_all(&input).unwrap();
        let err = run(
            &mut client,
            Passthrough,
            checked_reset(),
            Duration::from_millis(150),
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(peer.bytes_to_read().unwrap() as usize, provision::SIZE);
    }

    #[cfg(unix)]
    #[test]
    fn framed_firmware_error_in_ready_batch_suppresses_write() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let mut input = framed(READY);
        input.extend_from_slice(&framed(FIRMWARE_ERROR));
        peer.write_all(&input).unwrap();
        let err = run(
            &mut client,
            Passthrough,
            checked_reset(),
            Duration::from_secs(2),
            None,
            None,
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("firmware"), "{message}");
        assert_eq!(peer.bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn framed_firmware_error_after_reset_frame_fails_once() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *provision::sdio_reset());
            peer.write_all(&framed(FIRMWARE_ERROR)).unwrap();
            peer
        });
        let err = run(
            &mut client,
            Passthrough,
            checked_reset(),
            Duration::from_secs(2),
            None,
            None,
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("firmware"), "{message}");
        assert!(!message.contains("timed out"), "{message}");
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn board_self_check_handshake_requires_framed_passed() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let targets = provision::targets("example.test", "ntp.test").unwrap();
        let expected = targets.clone();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut profile = [0; provision::SIZE];
            peer.read_exact(&mut profile).unwrap();
            assert!(provision::is_self_check(&provision::Frame::new(profile)));
            peer.write_all(&framed(TARGETS_READY)).unwrap();
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *expected);
            peer.write_all(&framed(PASSED)).unwrap();
            peer
        });
        run(
            &mut client,
            Passthrough,
            checked_self(),
            Duration::from_secs(2),
            None,
            Some(Check::Board(targets)),
        )
        .unwrap();
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn board_self_check_firmware_error_fails_after_targets() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let targets = provision::targets("example.test", "ntp.test").unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut profile = [0; provision::SIZE];
            peer.read_exact(&mut profile).unwrap();
            peer.write_all(&framed(TARGETS_READY)).unwrap();
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            peer.write_all(&framed(FIRMWARE_ERROR)).unwrap();
            peer
        });
        let err = run(
            &mut client,
            Passthrough,
            checked_self(),
            Duration::from_secs(2),
            None,
            Some(Check::Board(targets)),
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("firmware"), "{message}");
        assert!(!message.contains("timed out"), "{message}");
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn board_self_check_ignores_unframed_passed() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let targets = provision::targets("example.test", "ntp.test").unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut profile = [0; provision::SIZE];
            peer.read_exact(&mut profile).unwrap();
            peer.write_all(&framed(TARGETS_READY)).unwrap();
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            peer.write_all(PASSED.as_bytes()).unwrap();
            peer
        });
        let err = run(
            &mut client,
            Passthrough,
            checked_self(),
            Duration::from_secs(1),
            None,
            Some(Check::Board(targets)),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
    }

    #[test]
    fn ieee_psk_vector() {
        let frame = derive(b"IEEE", b"password").unwrap();
        let (ssid, key) = provision::decode(&frame).unwrap();
        assert_eq!(ssid, b"IEEE");
        assert_eq!(
            key,
            &[
                0xf4, 0x2c, 0x6f, 0xc5, 0x2d, 0xf0, 0xeb, 0xef, 0x9e, 0xbb, 0x4b, 0x90, 0xb3, 0x8a,
                0x5f, 0x90, 0x2e, 0x83, 0xfe, 0x1b, 0x13, 0x5a, 0x70, 0xe2, 0x3a, 0xed, 0x76, 0x2e,
                0x97, 0x10, 0xa1, 0x2e
            ]
        );
        assert!(derive(b"IEEE", &[1; 7]).is_err());
        assert!(derive(b"IEEE", &[1; 64]).is_err());
    }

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
        parser.feed(READY.as_bytes(), &mut output);
        parser.feed(b"\xff", &mut output);
        parser.feed(b"\0abc", &mut output);
        assert!(output.is_empty());
        parser.feed(b"\0raw", &mut output);
        assert_eq!(output, b"\xff\0abc\0");
    }
}
