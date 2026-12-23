//! Prepare local resources before reset. No diagnostic may talk to an unverified app.
use std::{io, time::Duration};

use espflash::cli::monitor::parser::InputParser;
use miette::{Result, bail, ensure};
use serialport::SerialPort;

use crate::{
    capture::{self, Framed},
    cli::Provision,
    flash::Installed,
    workspace::board::Test,
};

mod ble_virtual;
pub(crate) mod combo;
mod coprocessor_probe;
pub(crate) mod heartbeat;
pub(crate) mod radio;

enum Job {
    Lines(Vec<String>),
    Profile(radio::Profile, Option<radio::Check>),
    Virtual(ble_virtual::Peer),
    Coprocessor { survey: bool },
}

pub(crate) struct Session {
    job: Job,
    duration: Duration,
}

impl Session {
    pub fn test(spec: Option<Test>) -> Result<Self> {
        let Some(Test::Lines { pass, timeout_ms }) = spec else {
            bail!("no defmt line test declared for this target in package.metadata.board.tests");
        };
        Ok(Self {
            job: Job::Lines(pass),
            duration: Duration::from_millis(timeout_ms.get().into()),
        })
    }

    pub fn prepare(provision: Provision, duration: Duration) -> Result<Self> {
        let job = match provision {
            Provision::Wifi {
                ssid,
                password,
                check,
            } => {
                if matches!(check, Some(radio::Check::Lan(_) | radio::Check::Bench(_))) {
                    radio::lan::preflight()?;
                }
                let frame = radio::profile(&ssid, password, check.as_ref())?;
                Job::Profile(radio::Profile::new(frame), check)
            }
            Provision::Sdio(frame) | Provision::Ble(frame) => {
                Job::Profile(radio::Profile::new(frame), None)
            }
            Provision::BleCold(frame, dir) => {
                let mut profile = radio::Profile::new(frame);
                profile.attach_combo(combo::bundle(&dir)?)?;
                Job::Profile(profile, None)
            }
            Provision::BleVirtual => Job::Virtual(ble_virtual::Peer::start()?),
            Provision::Coprocessor { survey } => Job::Coprocessor { survey },
        };
        Ok(Self { job, duration })
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn run(
        self,
        _: Installed,
        serial: &mut dyn SerialPort,
        parser: impl InputParser,
    ) -> Result<()> {
        let duration = self.duration;
        match self.job {
            Job::Lines(mut pending) => {
                let done = capture::watch(
                    serial,
                    &mut Framed::new(parser),
                    duration,
                    io::stdout().lock(),
                    |chunk| consume(&mut pending, chunk),
                )?;
                ensure!(done, "test timed out; missing records: {pending:?}");
                println!("firmware test passed");
                Ok(())
            }
            Job::Virtual(peer) => peer.run(serial, parser, duration),
            Job::Coprocessor { survey } => coprocessor_probe::run(serial, parser, duration, survey),
            Job::Profile(profile, check) => radio::run(serial, parser, profile, duration, check),
        }
    }
}

fn message(line: &str) -> &str {
    line.strip_prefix('[')
        .and_then(|s| s.split_once("] "))
        .map_or(line, |(_, s)| s)
}

// Only decoded complete records reach here. A failure anywhere in the batch
// wins even if the preceding record fulfilled the final expectation.
fn consume(pending: &mut Vec<String>, chunk: &[u8]) -> Result<bool> {
    let decoded = String::from_utf8_lossy(chunk);
    for line in console::strip_ansi_codes(&decoded).lines() {
        let text = message(line);
        ensure!(
            !line.contains("[ERROR]") && text != "FAIL" && !text.starts_with("FAIL "),
            "firmware failed: {line}"
        );
        pending.retain(|marker| marker != text);
    }
    Ok(pending.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defmt_tests_require_a_compatible_target_and_use_its_deadline() {
        let n = std::num::NonZeroU32::new(1234).unwrap();
        assert!(Session::test(None).is_err());
        assert!(Session::test(Some(Test::Heartbeat { irqs_per_second: n })).is_err());
        let session = Session::test(Some(Test::Lines {
            pass: vec!["done".into()],
            timeout_ms: n,
        }))
        .unwrap();
        assert_eq!(session.duration(), Duration::from_millis(1234));
    }

    #[test]
    fn requires_all_complete_messages_and_prioritizes_errors() {
        let mut pending = vec!["first".into(), "second".into()];
        assert!(!consume(&mut pending, b"[INFO ] first half\n[INFO ] second\r\n").unwrap());
        assert!(consume(&mut pending, b"[\x1b[32mINFO\x1b[0m ] first\n").unwrap());
        for failure in ["[ERROR] fault", "[INFO ] FAIL clock"] {
            let mut pending = vec!["done".into()];
            assert!(
                consume(
                    &mut pending,
                    format!("[INFO ] done\n{failure}\n").as_bytes()
                )
                .is_err()
            );
        }
    }
}
