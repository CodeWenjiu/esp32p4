//! Explicit, one-shot provisioning on a trusted UART. No credentials in the ELF.
pub(crate) mod check;
pub(crate) mod lan;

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
const BLE_READY: &str = "BLE: ready v1";
const BLE_BUNDLE: &str = "BLE: awaiting U02C bundle v1";
const BLE_SCAN: &str = "BLE: scan complete";
const BLE_INSPECTED: &str = "BLE: inspection complete";
const BLE_CONNECTED: &str = "BLE: GATT read and disconnect complete";
const RECEIVED: &str = "AIC: Wi-Fi profile received\r\n";
const RESET_VERIFIED: &str = "AIC: SDIO recovery verified\r\n";
const TIMING_VERIFIED: &str = "AIC: SDIO timing verified\r\n";

const TARGETS_READY: &str = "SELF: targets ready v1\r\n";
const PASSED: &str = "SELF: PASS\r\n";
const SDIO40_PASSED: &str = "SELF: PASS SDIO40\r\n";
const DOWNLOAD_PASSED_SDIO20: &str = "DOWNLOAD: PASS SDIO20\r\n";
const DOWNLOAD_PASSED_SDIO40: &str = "DOWNLOAD: PASS SDIO40\r\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Check {
    Lan(u8),
    Bench(u8),
    Board(Frame),
}

fn prompt() -> Result<String> {
    let term = Term::stderr();
    ensure!(
        term.is_term() && io::stdin().is_terminal(),
        "Wi-Fi provisioning requires an interactive terminal or a password after the SSID"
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
    if let Some(Check::Board(targets)) = check {
        if let Some(plan) = provision::decode_download(targets) {
            eprintln!(
                "[net] board will HTTP GET over TCP {}:{} (up to 16 MiB){}",
                plan.host,
                plan.port,
                if plan.high_speed {
                    " over SDIO 40 MHz"
                } else {
                    ""
                }
            );
        } else if let Some(plan) = provision::decode_plan(targets) {
            eprintln!(
                "[net] board will query DNS, HTTP {}:80 and NTP {}:123 for {} round(s){}",
                plan.http,
                plan.ntp,
                plan.rounds,
                if plan.high_speed {
                    " over SDIO 40 MHz"
                } else {
                    ""
                }
            );
        }
    }
    let password = Zeroizing::new(match password {
        Some(value) => value,
        None => prompt()?,
    });
    let mut profile = derive(ssid.as_bytes(), password.as_bytes())?;
    let valid = match check {
        Some(Check::Lan(_)) => provision::enable_net_check(&mut profile),
        Some(Check::Bench(_)) => provision::enable_bench(&mut profile),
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
pub(crate) struct Framed<P> {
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

fn has_marker(text: &str, marker: &str) -> bool {
    let marker = marker.trim_end_matches(['\r', '\n']);
    text.lines().any(|line| {
        line == marker
            || line
                .strip_prefix('[')
                .and_then(|rest| rest.split_once("] "))
                .is_some_and(|(_, message)| message == marker)
    })
}

impl<P: InputParser> Framed<P> {
    pub(crate) fn new(parser: P) -> Self {
        Self {
            parser,
            pending: Vec::new(),
        }
    }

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
            Ok(has_marker(&text, marker))
        })?;
        let stage = if marker == PASSED || marker == SDIO40_PASSED {
            "board self-check"
        } else if marker == DOWNLOAD_PASSED_SDIO20 || marker == DOWNLOAD_PASSED_SDIO40 {
            "board download"
        } else {
            marker.trim_end()
        };
        ensure!(matched, "capture timed out waiting for {stage}");
        Ok(())
    }
}

pub(super) struct CheckedProfile(Frame, Option<Vec<u8>>);

impl CheckedProfile {
    pub(super) fn attach_combo(&mut self, bundle: Vec<u8>) -> Result<()> {
        ensure!(
            provision::BleRequest::decode_combo(&self.0).is_some()
                && bundle.len() == wireless::aic8800::boot::combo::BUNDLE_SIZE,
            "invalid cold BLE request or bundle length"
        );
        self.1 = Some(bundle);
        Ok(())
    }
}

pub(super) fn verify(profile: Frame, app: &[u8], actual: u128) -> Result<CheckedProfile> {
    verify_image(app, actual)?;
    Ok(CheckedProfile(profile, None))
}

pub(super) fn verify_image(app: &[u8], actual: u128) -> Result<()> {
    use md5::{Digest, Md5};
    ensure!(
        Md5::digest(app)[..] == actual.to_be_bytes(),
        "application differs from ELF; refusing UART request"
    );
    Ok(())
}

pub(super) fn run(
    serial: &mut dyn SerialPort,
    parser: impl InputParser,
    CheckedProfile(profile, bundle): CheckedProfile,
    duration: Duration,
    expect: Option<&str>,
    check: Option<Check>,
) -> Result<()> {
    let mut parser = Framed::new(parser);
    let start = Instant::now();
    let remaining = || duration.saturating_sub(start.elapsed());
    let cold = provision::BleRequest::decode_combo(&profile);
    ensure!(
        cold.is_some() == bundle.is_some(),
        "missing or unexpected U02C bundle"
    );
    let ble = cold
        .map(|(request, _)| request)
        .or_else(|| provision::BleRequest::decode(&profile));
    let ready = if ble.is_some() { BLE_READY } else { READY };
    parser.wait_for(serial, remaining().min(Duration::from_secs(5)), ready)?;
    serial
        .set_timeout(Duration::from_millis(250))
        .into_diagnostic()?;
    let reset = provision::is_sdio_reset(&profile);
    let timing = provision::SdioTiming::decode(&profile).is_some();
    serial.write_all(&profile[..]).into_diagnostic()?;
    drop(profile);
    if let Some(request) = ble {
        if let Some(bundle) = bundle {
            parser.wait_for(serial, remaining().min(Duration::from_secs(3)), BLE_BUNDLE)?;
            serial
                .set_timeout(Duration::from_millis(500))
                .into_diagnostic()?;
            for chunk in bundle.chunks(1024) {
                ensure!(!remaining().is_zero(), "timeout sending U02C bundle");
                serial.write_all(chunk).into_diagnostic()?;
            }
        }
        let marker = match request {
            provision::BleRequest::Inspect => BLE_INSPECTED,
            provision::BleRequest::Scan => BLE_SCAN,
            provision::BleRequest::Connect { .. } => BLE_CONNECTED,
        };
        return parser.wait_for(serial, remaining(), marker);
    }
    if reset {
        return parser.wait_for(serial, remaining(), RESET_VERIFIED);
    }
    if timing {
        return parser.wait_for(serial, remaining(), TIMING_VERIFIED);
    }
    match check {
        Some(Check::Board(targets)) => {
            let download = provision::decode_download(&targets);
            let high_speed = download
                .as_ref()
                .map(|plan| plan.high_speed)
                .unwrap_or_else(|| {
                    provision::decode_plan(&targets).is_some_and(|plan| plan.high_speed)
                });
            parser.wait_for(
                serial,
                remaining().min(Duration::from_secs(3)),
                TARGETS_READY,
            )?;
            serial
                .set_timeout(Duration::from_millis(250))
                .into_diagnostic()?;
            serial.write_all(&targets[..]).into_diagnostic()?;
            let marker = match (download.is_some(), high_speed) {
                (true, true) => DOWNLOAD_PASSED_SDIO40,
                (true, false) => DOWNLOAD_PASSED_SDIO20,
                (false, true) => SDIO40_PASSED,
                (false, false) => PASSED,
            };
            parser.wait_for(serial, remaining(), marker)?;
            if let Some(plan) = download {
                eprintln!(
                    "[net] PASS: board download {}:{} (up to 16 MiB){}",
                    plan.host,
                    plan.port,
                    if high_speed { " (SDIO 40 MHz)" } else { "" }
                );
            } else {
                eprintln!(
                    "[net] PASS: board self-check{}",
                    if high_speed { " (SDIO 40 MHz)" } else { "" }
                );
            }
            return Ok(());
        }
        Some(Check::Lan(rounds)) => {
            return crate::wifi::check::run(serial, &mut parser, remaining(), rounds, RECEIVED);
        }
        Some(Check::Bench(rounds)) => {
            return crate::wifi::check::bench(serial, &mut parser, remaining(), rounds, RECEIVED);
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
            // Like the real decoder, emit the payload, not the UART envelope.
            let payload = bytes
                .strip_prefix(&[0xff, 0])
                .unwrap()
                .strip_suffix(&[0])
                .unwrap();
            out.write_all(payload).unwrap();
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
    fn checked(frame: provision::Frame) -> CheckedProfile {
        use md5::{Digest, Md5};
        let app = b"application";
        verify(frame, app, u128::from_be_bytes(Md5::digest(app).into())).unwrap()
    }

    #[cfg(unix)]
    fn checked_reset() -> CheckedProfile {
        checked(provision::sdio_reset())
    }

    #[cfg(unix)]
    fn timing_frame() -> provision::Frame {
        provision::SdioTiming {
            mhz: 40,
            phase: 3,
            divider: 2,
        }
        .encode()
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
    fn board_exchange(targets: provision::Frame, reply: &[u8], duration: Duration) -> Result<()> {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let expected = targets.clone();
        let reply = reply.to_vec();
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
            peer.write_all(&reply).unwrap();
            peer
        });
        let result = run(
            &mut client,
            Passthrough,
            checked_self(),
            duration,
            None,
            Some(Check::Board(targets)),
        );
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
        result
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
    fn cold_ble_waits_for_a_second_framed_request_before_sending_bundle() {
        use wireless::aic8800::boot::combo::BUNDLE_SIZE;
        let request = provision::BleRequest::Scan;
        let frame = request.encode_combo(0x8000_0000).unwrap();
        let mut profile = checked(frame.clone());
        assert!(profile.attach_combo(vec![0; BUNDLE_SIZE - 1]).is_err());
        let bundle: Vec<_> = (0..BUNDLE_SIZE).map(|i| i as u8).collect();
        assert!(
            checked(request.encode().unwrap())
                .attach_combo(bundle.clone())
                .is_err()
        );
        profile.attach_combo(bundle.clone()).unwrap();
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.set_timeout(Duration::from_secs(2)).unwrap();
        let responder = std::thread::spawn(move || {
            peer.write_all(&framed(BLE_READY)).unwrap();
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *frame);
            peer.write_all(BLE_BUNDLE.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            assert_eq!(peer.bytes_to_read().unwrap(), 0);
            peer.write_all(&framed(BLE_BUNDLE)).unwrap();
            let mut received = vec![0; BUNDLE_SIZE];
            peer.read_exact(&mut received).unwrap();
            assert_eq!(received, bundle);
            peer.write_all(&framed("[ERROR] BLE: invalid U02C bundle; radio untouched"))
                .unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(peer.bytes_to_read().unwrap(), 0);
        });
        let error = run(
            &mut client,
            Passthrough,
            profile,
            Duration::from_secs(3),
            None,
            None,
        )
        .unwrap_err();
        responder.join().unwrap();
        assert!(error.to_string().contains("invalid U02C bundle"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn ble_requires_its_own_ready_and_completion_markers() {
        for request in [
            provision::BleRequest::Scan,
            provision::BleRequest::Connect {
                random: true,
                address: [0xc1, 1, 2, 3, 4, 5],
            },
        ] {
            let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
            let frame = request.encode().unwrap();
            peer.write_all(&framed(READY)).unwrap();
            peer.write_all(BLE_READY.as_bytes()).unwrap();
            peer.set_timeout(Duration::from_secs(1)).unwrap();
            let responder = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                assert_eq!(peer.bytes_to_read().unwrap(), 0);
                peer.write_all(&framed(BLE_READY)).unwrap();
                let mut got = [0; provision::SIZE];
                peer.read_exact(&mut got).unwrap();
                assert_eq!(got, *request.encode().unwrap());
                let done = if request == provision::BleRequest::Scan {
                    BLE_SCAN
                } else {
                    BLE_CONNECTED
                };
                peer.write_all(&framed(done)).unwrap();
                peer
            });
            run(
                &mut client,
                Passthrough,
                checked(frame),
                Duration::from_secs(2),
                None,
                None,
            )
            .unwrap();
            assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn ble_inspect_requires_its_own_ready_and_exact_completion_marker() {
        let request = provision::BleRequest::Inspect;
        let frame = request.encode().unwrap();
        for wrong in [
            BLE_SCAN,
            "BLE: inspection",
            "BLE: inspection complete extra",
            "inspection complete",
        ] {
            let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
            peer.write_all(&framed(READY)).unwrap();
            peer.write_all(&framed(BLE_READY)).unwrap();
            peer.set_timeout(Duration::from_secs(1)).unwrap();
            let expected = frame.clone();
            let responder = std::thread::spawn(move || {
                let mut got = [0; provision::SIZE];
                peer.read_exact(&mut got).unwrap();
                assert_eq!(got, *expected);
                peer.write_all(&framed(wrong)).unwrap();
                std::thread::sleep(Duration::from_millis(120));
                peer
            });
            let error = run(
                &mut client,
                Passthrough,
                checked(frame.clone()),
                Duration::from_millis(80),
                None,
                None,
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("timed out waiting for BLE: inspection complete"),
                "{wrong}: {error}"
            );
            responder.join().unwrap();
        }
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.write_all(&framed(BLE_READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let expected = frame.clone();
        let responder = std::thread::spawn(move || {
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *expected);
            peer.write_all(&framed(&format!("{BLE_INSPECTED}\r\n")))
                .unwrap();
            peer
        });
        run(
            &mut client,
            Passthrough,
            checked(frame),
            Duration::from_secs(2),
            None,
            None,
        )
        .unwrap();
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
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
    fn sdio_timing_handshake_writes_frame_once_and_requires_timing_marker() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        // Raw ROM/console text must not abort a valid framed exchange.
        peer.write_all(FIRMWARE_ERROR.as_bytes()).unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *timing_frame());
            peer.write_all(FIRMWARE_ERROR.as_bytes()).unwrap();
            peer.write_all(&framed(TIMING_VERIFIED)).unwrap();
            peer
        });
        run(
            &mut client,
            Passthrough,
            checked(timing_frame()),
            Duration::from_secs(2),
            None,
            None,
        )
        .unwrap();
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn sdio_timing_rejects_reset_marker_and_unframed_timing_marker() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *timing_frame());
            peer.write_all(TIMING_VERIFIED.as_bytes()).unwrap();
            peer.write_all(&framed(RESET_VERIFIED)).unwrap();
            peer
        });
        let err = run(
            &mut client,
            Passthrough,
            checked(timing_frame()),
            Duration::from_millis(150),
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(responder.join().unwrap().bytes_to_read().unwrap(), 0);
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

    #[cfg(unix)]
    #[test]
    fn board_sdio_high_speed_handshake_requires_framed_sdio40_passed() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let targets = provision::high_speed_targets("example.test", "ntp.test", 2).unwrap();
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
            peer.write_all(&framed(SDIO40_PASSED)).unwrap();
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
    fn board_download_handshake_requires_matching_framed_marker() {
        for (high_speed, marker) in [
            (false, DOWNLOAD_PASSED_SDIO20),
            (true, DOWNLOAD_PASSED_SDIO40),
        ] {
            let targets =
                provision::download_targets("http://example.test/1MB.zip", high_speed).unwrap();
            for reply in [framed(marker), framed(&format!("[INFO] {marker}"))] {
                board_exchange(targets.clone(), &reply, Duration::from_secs(2)).unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn board_download_rejects_wrong_and_unframed_markers() {
        for (high_speed, marker) in [
            (false, DOWNLOAD_PASSED_SDIO20),
            (true, DOWNLOAD_PASSED_SDIO40),
        ] {
            let targets =
                provision::download_targets("http://example.test/1MB.zip", high_speed).unwrap();
            let wrong = if high_speed {
                DOWNLOAD_PASSED_SDIO20
            } else {
                DOWNLOAD_PASSED_SDIO40
            };
            for reply in [
                framed(wrong),
                framed(PASSED),
                framed(SDIO40_PASSED),
                framed(&format!("x{marker}")),
                marker.as_bytes().to_vec(),
            ] {
                let err = board_exchange(targets.clone(), &reply, Duration::from_millis(150))
                    .unwrap_err();
                assert!(err.to_string().contains("timed out"), "{err}");
            }
        }
        let self_targets = provision::targets("example.test", "ntp.test").unwrap();
        for marker in [DOWNLOAD_PASSED_SDIO20, DOWNLOAD_PASSED_SDIO40] {
            let err = board_exchange(
                self_targets.clone(),
                &framed(marker),
                Duration::from_millis(150),
            )
            .unwrap_err();
            assert!(err.to_string().contains("timed out"), "{err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn board_sdio_high_speed_rejects_ordinary_pass_and_unframed_marker() {
        let (mut client, mut peer) = serialport::TTYPort::pair().unwrap();
        let targets = provision::high_speed_targets("example.test", "ntp.test", 1).unwrap();
        let expected = targets.clone();
        peer.write_all(&framed(READY)).unwrap();
        peer.set_timeout(Duration::from_secs(1)).unwrap();
        let responder = std::thread::spawn(move || {
            let mut profile = [0; provision::SIZE];
            peer.read_exact(&mut profile).unwrap();
            peer.write_all(&framed(TARGETS_READY)).unwrap();
            let mut got = [0; provision::SIZE];
            peer.read_exact(&mut got).unwrap();
            assert_eq!(got, *expected);
            peer.write_all(&framed(PASSED)).unwrap();
            peer.write_all(SDIO40_PASSED.as_bytes()).unwrap();
            peer
        });
        let err = run(
            &mut client,
            Passthrough,
            checked_self(),
            Duration::from_millis(150),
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
