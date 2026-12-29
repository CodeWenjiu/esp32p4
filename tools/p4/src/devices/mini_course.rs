//! Interactive enrollment on a physically trusted USB link. No raw UART
//! output, no credentials on the command line and no plaintext profile file.
use std::{
    io::{self, IsTerminal},
    time::{Duration, Instant},
};

use console::Term;
use miette::{IntoDiagnostic, Result, ensure, miette};
use serialport::{ClearBuffer, SerialPort};
use settings::course::{Credentials, PART_LEN, PARTS, PASSWORD_MAX, Profile, READY, USERNAME_MAX};
use zeroize::Zeroizing;

use super::{lock_directory, mini_profile};
use crate::capture::read_slice;

// Match course_signin::config::DEFAULT_PASSWORD at the host prompt only.
const DEFAULT_COURSE_PASSWORD: &str = "Ucas@2025";

pub(crate) fn run(port: Option<&str>, duration: Duration) -> Result<()> {
    let (file, binding, mut usb) = mini_profile::prepare(port, mini_profile::COURSE)?;
    eprintln!("Only use a trusted Mini and direct USB cable. Enrollment sends plaintext over USB.");
    eprintln!("USB serial matched the local binding. No reset or ROM identity check.");
    let credentials = prompt()?;
    // Discard any token left by an earlier enrollment before asking the user
    // to approve this one. Never send anything on timeout or malformed logs.
    usb.clear(ClearBuffer::Input).into_diagnostic()?;
    eprintln!("On the Mini, open 应用列表 → 课程签到 and tap 配置账号.");
    let profile = enroll(&mut usb, duration, credentials, || {
        let guard = lock_directory(&file)?;
        ensure!(
            mini_profile::bound_mini(&file)? == binding,
            "Mini binding changed before enrollment"
        );
        Ok(guard)
    })?;
    mini_profile::save_course(&file, &binding, &profile)?;
    println!(
        "Saved sealed course profile to {}",
        file.with_file_name(mini_profile::COURSE).display()
    );
    Ok(())
}

pub(super) fn prompt() -> Result<Credentials> {
    let term = Term::stderr();
    ensure!(
        term.is_term() && io::stdin().is_terminal(),
        "entering course credentials requires an interactive terminal"
    );
    term.write_str("Course account (hidden): ")
        .into_diagnostic()?;
    let username = Zeroizing::new(term.read_secure_line().into_diagnostic()?);
    term.write_str("Course password (hidden, press Enter for the UCAS default): ")
        .into_diagnostic()?;
    let password = Zeroizing::new(term.read_secure_line().into_diagnostic()?);
    course_credentials(&username, &password)
}

fn course_credentials(username: &str, password: &str) -> Result<Credentials> {
    let password = if password.is_empty() {
        DEFAULT_COURSE_PASSWORD
    } else {
        password
    };
    Credentials::new(username, password).ok_or_else(|| miette!(
        "enter a nonempty account without whitespace (up to {USERNAME_MAX} bytes) and a password of up to {PASSWORD_MAX} bytes, both without control characters"
    ))
}

fn enroll<G>(
    serial: &mut dyn SerialPort,
    duration: Duration,
    credentials: Credentials,
    verify: impl FnOnce() -> Result<G>,
) -> Result<Profile> {
    lines(serial, duration, |line| Ok((line == READY).then_some(())))?;
    let guard = verify()?;
    serial
        .set_timeout(Duration::from_secs(2))
        .into_diagnostic()?;
    for packet in credentials.input().chunks(56) {
        serial.write_all(packet).into_diagnostic()?;
    }
    drop(credentials);
    drop(guard);

    let mut packets = [[0; PART_LEN]; PARTS];
    let mut index = 0;
    lines(serial, Duration::from_secs(10), |line| {
        if !line.starts_with(b"P4C1:") {
            return Ok(None);
        }
        ensure!(
            line.len() == PART_LEN && line[5] == b'0' + index as u8,
            "unexpected course profile packet"
        );
        packets[index].copy_from_slice(line);
        index += 1;
        if index < PARTS {
            Ok(None)
        } else {
            Profile::from_parts(&packets)
                .map(Some)
                .ok_or_else(|| miette!("invalid Mini course profile"))
        }
    })
}

/// Consume complete lines only, including their terminator. An oversized
/// line stays oversized until LF, even if its suffix looks like a valid token.
fn lines<T>(
    serial: &mut dyn SerialPort,
    duration: Duration,
    mut process: impl FnMut(&[u8]) -> Result<Option<T>>,
) -> Result<T> {
    let start = Instant::now();
    let mut bytes = Zeroizing::new([0; 256]);
    let mut line = Zeroizing::new([0; PART_LEN + 1]);
    let mut len = 0;
    while let Some(left) = duration.checked_sub(start.elapsed()) {
        if left.is_zero() {
            break;
        }
        let n = read_slice(serial, &mut bytes[..], left.min(Duration::from_millis(100)))?;
        for &byte in &bytes[..n] {
            if len < line.len() {
                line[len] = byte;
                len += 1;
            }
            if byte == b'\n' {
                if let Some(result) = process(&line[..len])? {
                    return Ok(result);
                }
                len = 0;
            }
        }
    }
    Err(miette!("timed out waiting for Mini course enrollment"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serialport::TTYPort;
    use settings::course::INPUT_LEN;
    use std::io::{Read, Write};

    fn sample() -> Credentials {
        Credentials::new("student", "example password").unwrap()
    }

    #[test]
    fn only_an_empty_course_password_selects_the_default() {
        let default = course_credentials("student", "").unwrap();
        assert!(default.password() == DEFAULT_COURSE_PASSWORD);
        let custom = course_credentials("student", " custom password ").unwrap();
        assert!(custom.password() == " custom password ");
        assert!(course_credentials("", "").is_err());
        assert!(course_credentials("student", "invalid\n").is_err());
        assert!(course_credentials("student", &"x".repeat(PASSWORD_MAX + 1)).is_err());
    }

    #[test]
    fn enrollment_handles_split_tokens_and_interleaved_logs() {
        let (mut host, mut peer) = TTYPort::pair().unwrap();
        peer.set_timeout(Duration::from_secs(2)).unwrap();
        let board = std::thread::spawn(move || {
            peer.write_all(b"mini-ui boot\r\nP4C1:REA").unwrap();
            peer.write_all(b"DY\r\n").unwrap();
            let mut input = [0; INPUT_LEN];
            peer.read_exact(&mut input).unwrap();
            let parsed = Credentials::from_input(&input).unwrap();
            assert_eq!(parsed.input(), sample().input());
            let profile = Profile::wrap(&[9; 32], &parsed).unwrap();
            for i in 0..PARTS {
                peer.write_all(b"mini-ui log\r\n").unwrap();
                peer.write_all(&profile.part(i).unwrap()).unwrap();
            }
            peer
        });
        let sealed = enroll(&mut host, Duration::from_secs(2), sample(), || Ok(())).unwrap();
        let _peer = board.join().unwrap();
        assert_eq!(sealed.open(&[9; 32]).unwrap().input(), sample().input());
    }

    #[test]
    fn no_write_before_exact_ready_and_final_binding_check() {
        let (mut host, mut peer) = TTYPort::pair().unwrap();
        peer.set_timeout(Duration::from_millis(40)).unwrap();
        for message in [
            b"P4C1:READY\n".as_slice(),
            b"logs P4C1:READY\r\n",
            b"very long line which must never be truncated and accepted by mistake P4C1:READY\r\n",
            READY,
        ] {
            peer.write_all(message).unwrap();
            let result = enroll(&mut host, Duration::from_millis(50), sample(), || {
                assert_eq!(message, READY);
                Err::<(), _>(miette!("binding changed"))
            });
            let error = result.err().unwrap().to_string();
            assert!(!error.contains("example"));
            assert_eq!(error.contains("binding changed"), message == READY);
            assert_eq!(
                peer.read(&mut [0]).unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
        }
    }
}
