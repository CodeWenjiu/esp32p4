//! Mini v1.3 expansion diagnostic. Only display sanitized status lines;
//! credentials require an exact CRLF marker after image and device verification.
use std::{
    io,
    time::{Duration, Instant},
};

use miette::{Context, IntoDiagnostic, Result, bail, ensure, miette};
use serialport::SerialPort;
use wireless::provision::{self, Frame};

use crate::{
    cli::{Action, Provision, Request},
    diagnostics::radio::{self, Check},
};

const APP_PREFIX: &[u8] = b"p4-v1 APP ";
const MAGIC: &[u8] = b"mini-ext-c6\n";
const READY: &[u8] = b"p4-sys ext profile-ready";
const PASSED: &[u8] = b"p4-sys ext net-pass";
const EXT_ERROR: &[u8] = b"p4-sys ext error=";
const FAULT: &[u8] = b"p4-v1 fault";
const MAX_LINE: usize = 512;
const CLI_NET_DEFAULT: Duration = Duration::from_millis(90_000);

pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const NET_TIMEOUT: Duration = Duration::from_secs(100);

pub(super) enum Job {
    Probe {
        timeout: Duration,
    },
    Net {
        profile: Frame,
        targets: Frame,
        timeout: Duration,
    },
}

impl Job {
    fn timeout(&self) -> Duration {
        match self {
            Self::Probe { timeout } | Self::Net { timeout, .. } => *timeout,
        }
    }
}

pub(super) fn prepare(request: &Request) -> Result<Option<Job>> {
    if !request.source.is_mini_ext() {
        ensure!(
            request.provision.is_none(),
            "Mini wireless diagnostics require --app mini-ext"
        );
        return Ok(None);
    }
    ensure!(
        request.action != Action::Probe || request.expect.is_none(),
        "mini-ext uses its own completion markers, not --expect"
    );
    prepare_for(request.action, request.provision.as_ref(), request.duration)
}

fn prepare_for(
    action: Action,
    provision: Option<&Provision>,
    duration: Option<Duration>,
) -> Result<Option<Job>> {
    if provision.is_none() {
        return Ok((action == Action::Probe).then_some(Job::Probe {
            timeout: duration.unwrap_or(PROBE_TIMEOUT),
        }));
    }
    ensure!(
        action == Action::Probe,
        "mini-v1 diagnostics require a read-only probe"
    );
    let Some(Provision::Wifi {
        ssid,
        password,
        check,
    }) = provision
    else {
        return Err(miette!(
            "mini-v1 only supports a plain probe scan or a single net self-check"
        ));
    };
    let Some(Check::Board(targets)) = check.as_ref() else {
        return Err(miette!(
            "mini-v1 net requires a single normal-speed non-download self-check"
        ));
    };
    ensure!(
        provision::decode_download(targets).is_none()
            && provision::decode_targets(targets).is_some(),
        "mini-v1 net requires a single normal-speed non-download self-check"
    );
    let profile = radio::profile(ssid, password.clone(), check.as_ref())?;
    ensure!(
        provision::is_self_check(&profile),
        "invalid Mini ext self-check profile"
    );
    let timeout = match duration {
        Some(d) if d != CLI_NET_DEFAULT => d,
        _ => NET_TIMEOUT,
    };
    Ok(Some(Job::Net {
        profile,
        targets: targets.clone(),
        timeout,
    }))
}

fn app_line(line: &[u8], crlf: bool) -> bool {
    crlf && line.iter().all(|&b| (0x20..=0x7e).contains(&b)) && line.starts_with(APP_PREFIX)
}

#[derive(Default)]
struct Lines {
    line: Vec<u8>,
    overflow: bool,
}

impl Lines {
    fn feed(&mut self, bytes: &[u8], mut on_line: impl FnMut(&[u8], bool)) {
        for &byte in bytes {
            if byte == b'\n' {
                if !self.overflow {
                    let crlf = self.line.ends_with(b"\r");
                    let content = if crlf {
                        &self.line[..self.line.len() - 1]
                    } else {
                        &self.line[..]
                    };
                    on_line(content, crlf);
                }
                self.line.clear();
                self.overflow = false;
            } else if self.overflow {
                continue;
            } else if self.line.len() >= MAX_LINE {
                self.line.clear();
                self.overflow = true;
            } else {
                self.line.push(byte);
            }
        }
    }
}

#[derive(Default)]
struct Failures {
    tail: Vec<u8>,
}

impl Failures {
    fn push(&mut self, chunk: &[u8]) -> Option<&'static str> {
        self.tail.extend_from_slice(chunk);
        let found = if self.tail.windows(FAULT.len()).any(|w| w == FAULT) {
            Some("p4-v1 fault")
        } else if self.tail.windows(EXT_ERROR.len()).any(|w| w == EXT_ERROR) {
            Some("p4-sys ext error=")
        } else {
            None
        };
        if found.is_none() {
            let keep = FAULT.len().max(EXT_ERROR.len()).saturating_sub(1);
            if self.tail.len() > keep {
                self.tail.drain(..self.tail.len() - keep);
            }
        }
        found
    }
}

fn timed_out(total: Duration, stage: &str) -> miette::Report {
    miette!(
        "mini-v1 ext timed out after {} ms waiting for {stage}",
        total.as_millis()
    )
}

fn remaining(deadline: Instant, total: Duration, stage: &str) -> Result<Duration> {
    let now = Instant::now();
    if now >= deadline {
        return Err(timed_out(total, stage));
    }
    Ok(deadline.duration_since(now))
}

fn send(
    serial: &mut dyn SerialPort,
    bytes: &[u8],
    deadline: Instant,
    total: Duration,
    stage: &str,
) -> Result<()> {
    let left = remaining(deadline, total, stage)?;
    serial
        .set_timeout(left.min(Duration::from_millis(500)))
        .into_diagnostic()?;
    match serial.write_all(bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(timed_out(total, stage)),
        Err(error) => Err(error)
            .into_diagnostic()
            .wrap_err_with(|| format!("mini-v1 ext write failed while sending {stage}")),
    }
}

fn wait_for(
    serial: &mut dyn SerialPort,
    lines: &mut Lines,
    failures: &mut Failures,
    deadline: Instant,
    total: Duration,
    stage: &str,
    mut expected: impl FnMut(&[u8], bool) -> bool,
) -> Result<()> {
    loop {
        let left = remaining(deadline, total, stage)?;
        let mut raw = [0u8; 1024];
        let n = crate::capture::read_slice(serial, &mut raw, left.min(Duration::from_millis(50)))?;
        if n == 0 {
            continue;
        }
        let chunk = &raw[..n];
        let failure = failures.push(chunk);
        let mut found = false;
        lines.feed(chunk, |line, crlf| {
            if crlf
                && line.starts_with(b"p4-sys ext ")
                && let Ok(text) = std::str::from_utf8(line)
                && !text.contains(char::is_control)
            {
                eprintln!("{text}");
            }
            if expected(line, crlf) {
                found = true;
            }
        });
        if let Some(kind) = failure {
            bail!("mini-v1 ext failed: {kind}");
        }
        if found {
            return Ok(());
        }
    }
}

pub(super) fn run(serial: &mut dyn SerialPort, job: Job) -> Result<()> {
    let total = job.timeout();
    let deadline = Instant::now() + total;
    let mut lines = Lines::default();
    let mut failures = Failures::default();
    wait_for(
        serial,
        &mut lines,
        &mut failures,
        deadline,
        total,
        "p4-v1 APP",
        app_line,
    )?;
    send(serial, MAGIC, deadline, total, "ext trigger")?;
    wait_for(
        serial,
        &mut lines,
        &mut failures,
        deadline,
        total,
        "profile-ready",
        |line, crlf| crlf && line == READY,
    )?;
    eprintln!("mini-v1 ext: Wi-Fi scan ready");
    if let Job::Net {
        profile, targets, ..
    } = job
    {
        ensure!(
            provision::is_self_check(&profile),
            "invalid Mini ext self-check profile"
        );
        ensure!(
            provision::decode_targets(&targets).is_some(),
            "invalid Mini ext targets"
        );
        send(serial, &profile[..], deadline, total, "self-check profile")?;
        send(serial, &targets[..], deadline, total, "self-check targets")?;
        wait_for(
            serial,
            &mut lines,
            &mut failures,
            deadline,
            total,
            "net-pass",
            |line, crlf| crlf && line == PASSED,
        )?;
        eprintln!("mini-v1 ext: board self-check passed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Read;

    fn net_job(timeout: Duration) -> (Job, Frame, Frame) {
        let targets = provision::targets("example.com", "time.cloudflare.com").unwrap();
        let check = Check::Board(targets.clone());
        let profile =
            radio::profile("Test", Some("synthetic-password".into()), Some(&check)).unwrap();
        (
            Job::Net {
                profile: profile.clone(),
                targets: targets.clone(),
                timeout,
            },
            profile,
            targets,
        )
    }

    #[test]
    fn prepares_only_plain_probe_and_single_normal_speed_net() {
        assert!(matches!(
            prepare_for(Action::Probe, None, None).unwrap(),
            Some(Job::Probe { timeout }) if timeout == PROBE_TIMEOUT
        ));
        assert!(prepare_for(Action::Flash, None, None).unwrap().is_none());

        let targets = provision::targets("example.com", "time.cloudflare.com").unwrap();
        let wifi = |check| Provision::Wifi {
            ssid: "Test".into(),
            password: Some("synthetic-password".into()),
            check,
        };
        let job = prepare_for(
            Action::Probe,
            Some(&wifi(Some(Check::Board(targets)))),
            None,
        )
        .unwrap();
        assert!(matches!(job, Some(Job::Net { timeout, .. }) if timeout == NET_TIMEOUT));

        let short = prepare_for(
            Action::Probe,
            Some(&wifi(Some(Check::Board(
                provision::targets("example.com", "time.cloudflare.com").unwrap(),
            )))),
            Some(Duration::from_secs(120)),
        )
        .unwrap();
        assert!(
            matches!(short, Some(Job::Net { timeout, .. }) if timeout == Duration::from_secs(120))
        );

        let high = provision::high_speed_targets("example.com", "time.cloudflare.com", 1).unwrap();
        let stress = provision::stress_targets("example.com", "time.cloudflare.com", 2).unwrap();
        let download = provision::download_targets("http://example.com/file", false).unwrap();
        for check in [
            None,
            Some(Check::Lan(1)),
            Some(Check::Bench(1)),
            Some(Check::Board(high)),
            Some(Check::Board(stress)),
            Some(Check::Board(download)),
        ] {
            assert!(prepare_for(Action::Probe, Some(&wifi(check)), None).is_err());
        }
        assert!(prepare_for(Action::Flash, Some(&wifi(None)), None).is_err());
        for provision in [
            Provision::Sdio(provision::sdio_reset()),
            Provision::Ble(
                provision::BleRequest::Inspect
                    .encode()
                    .expect("BLE inspect frame"),
            ),
            Provision::BleVirtual,
            Provision::Coprocessor { survey: false },
        ] {
            assert!(prepare_for(Action::Probe, Some(&provision), None).is_err());
        }
    }

    #[test]
    fn lines_require_complete_exact_crlf_and_failure_spans_chunks() {
        let mut lines = Lines::default();
        let mut app = Vec::new();
        lines.feed(b"noise p4-v1 APP us=1\r\n", |line, crlf| {
            app.push(app_line(line, crlf))
        });
        lines.feed(b"p4-v1 APP us=1\r\n", |line, crlf| {
            app.push(app_line(line, crlf))
        });
        assert_eq!(app, [false, true]);

        let mut ready = Vec::new();
        lines.feed(
            b"p4-sys ext profile-ready\nnoise p4-sys ext profile-ready\r\n",
            |line, crlf| ready.push(crlf && line == READY),
        );
        lines.feed(b"p4-sys ext profile-ready\r\n", |line, crlf| {
            ready.push(crlf && line == READY)
        });
        assert_eq!(ready, [false, false, true]);

        let mut failures = Failures::default();
        assert!(failures.push(b"p4-v1 fa").is_none());
        assert_eq!(failures.push(b"ult cause=2\r\n"), Some("p4-v1 fault"));
        let mut failures = Failures::default();
        assert!(failures.push(b"p4-sys ext err").is_none());
        assert_eq!(failures.push(b"or=1\r\n"), Some("p4-sys ext error="));
    }

    #[cfg(unix)]
    fn read_exact(port: &mut serialport::TTYPort, buf: &mut [u8]) {
        port.set_timeout(Duration::from_secs(2)).unwrap();
        let mut at = 0;
        while at < buf.len() {
            let n = port.read(&mut buf[at..]).unwrap();
            assert!(n > 0);
            at += n;
        }
    }

    #[cfg(unix)]
    fn silent(port: &mut serialport::TTYPort) {
        use std::io::{ErrorKind, Read};
        port.set_timeout(Duration::from_millis(100)).unwrap();
        let mut buf = [0; 64];
        match port.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => panic!("unexpected {n} bytes"),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) => {}
            Err(error) => panic!("read failed: {error}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_scan_waits_for_complete_ascii_app_line() {
        use std::{io::Write, thread};
        let (mut host, mut peer) = serialport::TTYPort::pair().unwrap();
        let (done, wait) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            peer.write_all(b"noise p4-v1 APP us=0\r\n").unwrap();
            silent(&mut peer);
            peer.write_all(b"p4-v1 APP us=1 i=0 w=1 b2=090 C=+32.1\r\n")
                .unwrap();
            let mut buf = [0; 32];
            read_exact(&mut peer, &mut buf[..MAGIC.len()]);
            assert_eq!(&buf[..MAGIC.len()], MAGIC);
            peer.write_all(
                b"mini-ext-c6\np4-sys ext profile-ready\nnoise p4-sys ext profile-ready\r\n",
            )
            .unwrap();
            silent(&mut peer);
            peer.write_all(b"p4-sys ext profile-ready\r\n").unwrap();
            wait.recv().unwrap();
        });
        run(
            &mut host,
            Job::Probe {
                timeout: Duration::from_secs(2),
            },
        )
        .unwrap();
        done.send(()).unwrap();
        worker.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn net_sends_frames_only_after_exact_ready_and_waits_for_pass() {
        use std::{io::Write, thread};
        let (mut host, peer) = serialport::TTYPort::pair().unwrap();
        let (job, profile, targets) = net_job(Duration::from_secs(2));
        let (done, wait) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let mut peer = peer;
            peer.write_all(b"p4-v1 APP us=1 i=0 w=1 b2=090 C=+32.1\r\n")
                .unwrap();
            let mut buf = [0; 32];
            read_exact(&mut peer, &mut buf[..MAGIC.len()]);
            assert_eq!(&buf[..MAGIC.len()], MAGIC);
            peer.write_all(b"p4-sys ext profile-ready\nnoise p4-sys ext profile-ready\r\n")
                .unwrap();
            silent(&mut peer);
            peer.write_all(b"p4-sys ext profile-ready\r\n").unwrap();
            let mut sent = vec![0; provision::SIZE * 2];
            read_exact(&mut peer, &mut sent);
            assert!(sent[..provision::SIZE] == profile[..]);
            assert!(sent[provision::SIZE..] == targets[..]);
            peer.write_all(b"p4-sys ext net-pass\r\n").unwrap();
            wait.recv().unwrap();
        });
        run(&mut host, job).unwrap();
        done.send(()).unwrap();
        worker.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn fault_and_timeout_fail_with_recorded_timeout() {
        use std::{io::Write, thread};
        let (mut host, mut peer) = serialport::TTYPort::pair().unwrap();
        let (done, wait) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            peer.write_all(b"p4-v1 APP us=1 i=0 w=1 b2=090 C=+32.1\r\n")
                .unwrap();
            let mut buf = [0; 32];
            read_exact(&mut peer, &mut buf[..MAGIC.len()]);
            peer.write_all(b"p4-v1 fault cause=2 pc=1\r\n").unwrap();
            wait.recv().unwrap();
        });
        let error = run(
            &mut host,
            Job::Probe {
                timeout: Duration::from_secs(2),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("p4-v1 fault"), "{error}");
        done.send(()).unwrap();
        worker.join().unwrap();

        let (mut host, _peer) = serialport::TTYPort::pair().unwrap();
        let error = run(
            &mut host,
            Job::Probe {
                timeout: Duration::from_millis(60),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("timed out after 60 ms"), "{error}");
    }
}
