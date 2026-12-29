use std::{path::Path, time::Duration};

use clap::{
    CommandFactory, FromArgMatches,
    builder::{OsStr, Resettable},
};
use wireless::provision::{self, Frame, SdioTiming};

use crate::diagnostics::radio::Check;

use super::*;

// Strip env defaults so they cannot leak into tests; never call run/resolve here.
fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    fn clean(c: clap::Command) -> clap::Command {
        c.mut_args(|a| a.env(Resettable::<OsStr>::Reset))
            .mut_subcommands(clean)
    }
    let m = clean(Cli::command())
        .try_get_matches_from(std::iter::once("p4").chain(args.iter().copied()))?;
    Cli::from_arg_matches(&m)
}
fn words(s: &str) -> Vec<&str> {
    s.split_ascii_whitespace().collect()
}
fn req(args: &[&str]) -> Result<Request, String> {
    let cli = parse(args).map_err(|e| e.to_string())?;
    cli.command.request().map_err(|e| e.to_string())
}
fn req_words(s: &str) -> Result<Request, String> {
    req(&words(s))
}
fn reject(args: &[&str]) {
    assert!(parse(args).is_err(), "accepted {args:?}");
}
fn reject_words(s: &str) {
    reject(&words(s));
}
fn req_err(s: &str) -> String {
    req_words(s)
        .err()
        .unwrap_or_else(|| panic!("accepted {s:?}"))
}
fn wifi_parts(r: &Request) -> (&str, Option<&str>) {
    match r.provision.as_ref().unwrap() {
        Provision::Wifi { ssid, password, .. } => (ssid, password.as_deref()),
        _ => panic!(),
    }
}
fn wifi_check(r: &Request) -> Option<&Check> {
    match r.provision.as_ref().unwrap() {
        Provision::Wifi { check, .. } => check.as_ref(),
        _ => panic!(),
    }
}
fn board_frame(r: &Request) -> &Frame {
    match wifi_check(r) {
        Some(Check::Board(f)) => f,
        _ => panic!(),
    }
}
fn sdio_frame(r: &Request) -> &Frame {
    match r.provision.as_ref().unwrap() {
        Provision::Sdio(f) => f,
        _ => panic!(),
    }
}
fn ble_frame(r: &Request) -> &Frame {
    match r.provision.as_ref().unwrap() {
        Provision::Ble(f) => f,
        _ => panic!(),
    }
}

#[test]
#[cfg(unix)]
fn mini_key_status_is_an_explicit_diagnostic_without_register_arguments() {
    let cli = parse(&["mini-key-status"]).unwrap();
    assert!(matches!(cli.command, Command::MiniKeyStatus));
    assert!(cli.port.is_none());
    for arg in [
        "--identify",
        "--capture-ms 50",
        "--address 0",
        "--write",
        "espp4-a",
    ] {
        reject_words(&format!("mini-key-status {arg}"));
    }
}

#[test]
#[cfg(unix)]
fn course_account_never_accepts_credentials_on_the_command_line() {
    assert!(parse(&["mini-course"]).unwrap().port.is_none());
    let cli = parse(&words("mini-course --port /dev/ttyACM0")).unwrap();
    assert_eq!(cli.port.as_deref(), Some("/dev/ttyACM0"));
    assert!(
        matches!(cli.command, Command::MiniCourse { capture_ms } if capture_ms.get() == 60_000)
    );
    for args in [
        "--username fake",
        "--password fake",
        "fake",
        "--capture-ms 0",
        "--identify",
        "--elf a.elf",
    ] {
        reject_words(&format!("mini-course {args}"));
    }
}

#[test]
#[cfg(unix)]
fn course_check_defaults_to_the_public_clock_and_has_no_credential_or_target_options() {
    for (args, login, schedule) in [
        ("mini-course-check", false, false),
        ("mini-course-check --login", true, false),
        ("mini-course-check --schedule", false, true),
    ] {
        let cli = parse(&words(args)).unwrap();
        assert!(
            matches!(cli.command, Command::MiniCourseCheck { login: l, schedule: s } if (l,s) == (login,schedule))
        );
        assert!(cli.command.request().is_err());
    }
    for arg in [
        "--username fake",
        "--password fake",
        "--login fake",
        "--login --schedule",
        "--host example.test",
        "--insecure",
        "--capture-ms 10",
        "--submit",
    ] {
        reject_words(&format!("mini-course-check {arg}"));
    }
}

#[test]
#[cfg(unix)]
fn mini_profile_is_a_listener_only() {
    assert!(parse(&["mini-profile"]).unwrap().port.is_none());
    let cli = parse(&words("mini-profile --port /dev/ttyACM0")).unwrap();
    assert_eq!(cli.port.as_deref(), Some("/dev/ttyACM0"));
    assert!(
        matches!(cli.command, Command::MiniProfile { capture_ms } if capture_ms.get() == 60_000)
    );
    reject_words("mini-profile --capture-ms 0");
    reject_words("mini-profile --elf unsafe.elf");
    reject_words("mini-profile espp4-a");
    reject_words("mini-profile --identify");
}

#[test]
fn ram_requires_a_named_target_and_never_accepts_an_external_elf() {
    assert_eq!(
        req_words("ram spotpear-mini mini-v1").unwrap().action,
        Action::Ram
    );
    let cli = parse(&words(
        "ram spotpear-mini mini-v1 --release --port /dev/ttyACM0",
    ))
    .unwrap();
    assert_eq!(cli.port.as_deref(), Some("/dev/ttyACM0"));
    let request = cli.command.request().unwrap();
    assert_eq!(request.action, Action::Ram);
    assert!(request.source.is_workspace_build("spotpear-mini"));
    assert_eq!(request.source.app.as_deref(), Some("mini-v1"));
    assert!(request.source.release);
    assert!(!request.use_stub(256 * 1024));
    reject_words("ram spotpear-mini");
    reject_words("ram spotpear-mini mini-v1 --elf arbitrary.elf");
    reject_words("ram spotpear-mini mini-v1 --stub");
}

#[test]
fn test_command_is_a_workspace_test_without_flash_options() {
    let cli = parse(&words(
        "--port /dev/ttyUSB0 --baud 460800 test espp4-a math --release",
    ))
    .unwrap();
    assert_eq!(
        (cli.port.as_deref(), cli.baud),
        (Some("/dev/ttyUSB0"), 460_800)
    );
    let r = cli.command.request().unwrap();
    assert_eq!(r.action, Action::Test);
    assert_eq!(
        r.source,
        Source {
            board: Some("espp4-a".into()),
            app: Some("math".into()),
            elf: None,
            release: true,
        }
    );
    assert_eq!(
        (r.mode, r.duration, r.expect.as_ref(), r.provision.as_ref()),
        (FlashMode::Auto, None, None, None)
    );
    assert!(!r.use_stub(u32::MAX));
    assert!(!Action::Test.updates());
    for cmd in [
        "test",
        "test b --elf /tmp/a.elf",
        "test b --capture-ms 1000",
        "test b --expect READY",
        "test b --flash-mode stub",
        "test b --app math",
        "test b --survey",
    ] {
        reject_words(cmd);
    }
    assert!(parse(&words("test b")).is_ok());
    assert!(parse(&words("test b app --release")).is_ok());
}

#[test]
fn only_flash_and_run_update_the_device() {
    for (action, updates) in [
        (Action::Check, false),
        (Action::Ram, false),
        (Action::Test, false),
        (Action::Flash, true),
        (Action::Run, true),
        (Action::Probe, false),
        (Action::Monitor, false),
    ] {
        assert_eq!(action.updates(), updates, "{action:?}");
    }
}

#[test]
fn local_setup_is_opt_in_for_release_mini_ui_updates_only() {
    for command in ["flash", "run"] {
        let base = format!("{command} spotpear-mini ui --release");
        let plain = req_words(&base).unwrap();
        assert!(!plain.local_setup && !plain.keep_wifi && !plain.keep_setup);
        reject_words(&format!("{base} --keep-wifi"));
        reject_words(&format!("{base} --keep-setup"));
        reject_words(&format!("{base} --local-setup --keep-wifi --keep-setup"));
        for (setup, keep_wifi, keep_setup) in [
            ("--local-setup", false, false),
            ("--local-setup --keep-wifi", true, false),
            ("--local-setup --keep-setup", false, true),
        ] {
            for app in ["ui", "bin:spotpear-mini-ui"] {
                let args = format!("{command} spotpear-mini {app} --release {setup}");
                let request = req_words(&args).unwrap();
                assert!(request.local_setup && request.action.updates());
                assert!(request.source.release && request.source.elf.is_none());
                assert_eq!(
                    (request.keep_wifi, request.keep_setup),
                    (keep_wifi, keep_setup),
                    "{args}"
                );
            }
            reject_words(&format!("{command} spotpear-mini ui {setup}"));
            reject_words(&format!("{command} spotpear-mini --elf a.elf {setup}"));
            reject_words(&format!("{base} {setup} --password fake"));
            assert!(req_err(&format!("{base} {setup} --flash-mode rom")).contains("stub"));
            for target in [
                "spotpear-mini",
                "spotpear-mini mini-v1",
                "spotpear-mini mini-ext",
                "espp4-a ui",
            ] {
                assert!(
                    req_err(&format!("{command} {target} --release {setup}"))
                        .contains("--local-setup requires spotpear-mini ui")
                );
            }
        }
    }
    for command in ["build", "check", "probe", "monitor", "ram", "test"] {
        for arg in ["--local-setup", "--keep-wifi", "--keep-setup"] {
            reject_words(&format!("{command} spotpear-mini ui --release {arg}"));
        }
    }
    let run = req_words(
        "run spotpear-mini ui --release --flash-mode stub --local-setup --capture-ms 450",
    )
    .unwrap();
    assert!(run.local_setup);
    assert_eq!(run.mode, FlashMode::Stub);
    assert_eq!(run.duration, Some(Duration::from_millis(450)));
}

#[test]
fn run_leaves_default_monitoring_to_the_image_backend() {
    let r = req_words("run spotpear-mini mini-v1").unwrap();
    assert_eq!(
        (r.action, r.duration, r.expect.as_deref(), r.provision),
        (Action::Run, None, None, None)
    );
    assert_eq!(
        req_words("run spotpear-mini mini-v1 --capture-ms 250")
            .unwrap()
            .duration,
        Some(Duration::from_millis(250))
    );
    assert!(req_words("run spotpear-mini mini-v1 --expect READY").is_err());
    assert_eq!(req_words("run spotpear-mini").unwrap().duration, None);
    assert_eq!(req_words("run b").unwrap().duration, None);
}

#[test]
fn clap_and_device_boundaries() {
    Cli::command().debug_assert();
    let c = parse(&[
        "--port",
        "/dev/ttyUSB0",
        "--baud",
        "460800",
        "check",
        "board",
    ])
    .unwrap();
    assert_eq!((c.port.as_deref(), c.baud), (Some("/dev/ttyUSB0"), 460_800));
    let c = parse(&words("check board")).unwrap();
    assert_eq!((c.port, c.baud), (None, 921_600));
    reject(&["--port", "", "devices"]);
    reject(&["--baud", "x", "devices"]);
    for w in [
        "devices --identify --listen-ms 1",
        "devices --listen-ms 0",
        "unbind",
        "unbind b x",
        "unbind b --identify",
        "unbind b --listen-ms 1",
    ] {
        reject_words(w);
    }
    for w in [
        "devices",
        "devices --identify --port /dev/ttyUSB0",
        "devices --listen-ms 1",
        "unbind b",
    ] {
        assert!(parse(&words(w)).is_ok(), "{w}");
    }
    for w in [
        "boards",
        "devices",
        "unbind b",
        "combo-check /tmp/sdk",
        "build b",
    ] {
        assert!(
            req_words(w)
                .err()
                .unwrap()
                .contains("expected a firmware operation")
        );
    }
}

#[test]
fn combo_check_takes_one_local_directory() {
    let cli = parse(&words("combo-check /tmp/sifli-fw")).unwrap();
    match cli.command {
        Command::ComboCheck { dir } => assert_eq!(dir, Path::new("/tmp/sifli-fw")),
        _ => panic!("expected combo-check"),
    }
    for w in ["combo-check", "combo-check a b", "combo-check --elf x"] {
        reject_words(w);
    }
}

#[test]
fn source_board_elf_and_runner_rules() {
    for cmd in ["flash", "run", "probe", "monitor"] {
        reject_words(cmd);
    }
    for cmd in ["check", "flash", "run", "probe", "monitor"] {
        assert!(parse(&words(&format!("{cmd} b"))).is_ok());
        assert_eq!(
            parse(&words(&format!("{cmd} --elf /tmp/a.elf"))).is_ok(),
            cmd == "check"
        );
        reject_words(&format!("{cmd} b app --elf /tmp/a.elf"));
        reject_words(&format!("{cmd} b --release --elf /tmp/a.elf"));
    }
    for w in ["build", "wifi", "net", "sdio reset", "sdio timing"] {
        reject_words(w);
    }
    let r = req_words("check --elf /tmp/a.elf").unwrap();
    assert_eq!(
        r.source,
        Source {
            board: None,
            app: None,
            elf: Some(PathBuf::from("/tmp/a.elf")),
            release: false
        }
    );
    for cmd in ["flash", "run", "probe", "monitor"] {
        assert!(req(&words(&format!("{cmd} --elf /tmp/a.elf"))).is_err());
    }
    let r = req_words("run b --elf /tmp/a.elf").unwrap();
    assert_eq!(
        r.source,
        Source {
            board: Some("b".into()),
            app: None,
            elf: Some(PathBuf::from("/tmp/a.elf")),
            release: false
        }
    );
    let r = req_words("run b app --release").unwrap();
    assert_eq!(
        r.source,
        Source {
            board: Some("b".into()),
            app: Some("app".into()),
            elf: None,
            release: true
        }
    );
}

#[test]
fn flash_mode_and_stub_threshold() {
    const K: u32 = 128 * 1024;
    for cmd in ["check", "flash", "run"] {
        let r = req_words(&format!("{cmd} b")).unwrap();
        assert!(matches!(r.mode, FlashMode::Auto));
        assert_eq!(
            (r.use_stub(K - 1), r.use_stub(K), r.use_stub(K + 1)),
            (false, true, true)
        );
    }
    let auto = req_words("check b --flash-mode auto").unwrap();
    assert_eq!(
        (auto.use_stub(0), auto.use_stub(K - 1), auto.use_stub(K)),
        (false, false, true)
    );
    assert!(
        !req_words("run b --flash-mode rom")
            .unwrap()
            .use_stub(u32::MAX)
    );
    let stub = req_words("flash b --flash-mode stub").unwrap();
    assert_eq!((stub.use_stub(0), stub.use_stub(u32::MAX)), (true, true));
    for cmd in ["probe", "monitor"] {
        assert!(!req_words(&format!("{cmd} b")).unwrap().use_stub(u32::MAX));
    }
    for w in [
        "check b --flash-mode fast",
        "probe b --flash-mode stub",
        "monitor b --flash-mode rom",
    ] {
        reject_words(w);
    }
}

#[test]
fn capture_and_expect_rules() {
    let m = req_words("monitor b").unwrap();
    assert_eq!(
        (m.action, m.duration, m.expect),
        (Action::Monitor, Some(Duration::from_secs(15)), None)
    );
    let m = req_words("monitor b --expect READY").unwrap();
    assert_eq!(
        (m.duration, m.expect.as_deref()),
        (Some(Duration::from_secs(15)), Some("READY"))
    );
    assert_eq!(
        req_words("monitor b --capture-ms 250").unwrap().duration,
        Some(Duration::from_millis(250))
    );
    for cmd in ["run", "probe"] {
        let r = req_words(&format!("{cmd} b --capture-ms 250 --expect READY")).unwrap();
        assert_eq!(
            (r.duration, r.expect.as_deref()),
            (Some(Duration::from_millis(250)), Some("READY"))
        );
        assert!(
            req_err(&format!("{cmd} b --expect READY")).contains("--expect requires --capture-ms")
        );
    }
    let r = req(&["run", "b", "--capture-ms", "250", "--expect", "READY ok"]).unwrap();
    assert_eq!(
        (r.duration, r.expect.as_deref()),
        (Some(Duration::from_millis(250)), Some("READY ok"))
    );
    assert_eq!(
        (
            req_words("probe b").unwrap().duration,
            req_words("run b").unwrap().duration
        ),
        (None, None)
    );
    for w in [
        "check b --capture-ms 1",
        "flash b --capture-ms 1",
        "check b --expect READY",
        "run b --capture-ms 0",
        "monitor b --capture-ms 0",
        "monitor b --capture-ms x",
        "wifi b ssid --expect READY",
        "sdio b reset --expect READY",
    ] {
        reject_words(w);
    }
    reject(&["run", "b", "--capture-ms", "1", "--expect", ""]);
}

#[test]
fn wifi_ssid_password_and_defaults() {
    let r = req_words("wifi b Test").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(30_000)),
            Some("wifi")
        )
    );
    assert_eq!(wifi_parts(&r), ("Test", None));
    assert!(wifi_check(&r).is_none());
    let special = " p@ss \"wörd\" $HOME\\x;!' ";
    let r = req(&["wifi", "b", "é ssid", special]).unwrap();
    assert_eq!(wifi_parts(&r), ("é ssid", Some(special)));
    assert_eq!(
        wifi_parts(&req(&["wifi", "b", "ssid", ""]).unwrap()).1,
        None
    );
    assert_eq!(wifi_parts(&req_words("wifi b ssid").unwrap()).1, None);
    for (ssid, ok) in [
        (String::new(), false),
        ("a".repeat(32), true),
        ("a".repeat(33), false),
        ("é".repeat(16), true),
        ("é".repeat(17), false),
    ] {
        assert_eq!(
            req(&["wifi", "b", ssid.as_str()]).is_ok(),
            ok,
            "SSID len {}",
            ssid.len()
        );
    }
    assert!(req_words("wifi b").is_err());
    assert!(req_err("wifi b").contains("byte SSID"));
}

#[test]
fn net_self_check_hosts_and_download() {
    let r = req_words("net b ssid").unwrap();
    assert_eq!(
        (r.duration, r.source.app.as_deref()),
        (Some(Duration::from_millis(90_000)), Some("wifi"))
    );
    assert_eq!(
        provision::decode_targets(board_frame(&r)),
        Some(("example.com", "time.cloudflare.com"))
    );
    for (extra, rounds, high, ms) in [
        ("--rounds 2", 2, false, 180_000),
        ("--rounds 30", 30, false, 1_860_000),
        ("--sdio 40", 1, true, 90_000),
        ("--sdio 40 --rounds 3", 3, true, 240_000),
        ("--sdio 20 --rounds 2", 2, false, 180_000),
    ] {
        let r = req_words(&format!("net b ssid {extra}")).unwrap();
        assert_eq!(r.duration, Some(Duration::from_millis(ms)), "{extra}");
        let p = provision::decode_plan(board_frame(&r)).unwrap();
        assert_eq!(
            (p.http, p.ntp, p.rounds, p.high_speed),
            ("example.com", "time.cloudflare.com", rounds, high),
            "{extra}"
        );
    }
    let r = req_words("net b ssid --http-host example.org --ntp-host time.example").unwrap();
    let p = provision::decode_plan(board_frame(&r)).unwrap();
    assert_eq!((p.http, p.ntp), ("example.org", "time.example"));
    let host32 = format!("{}.com", "a".repeat(28));
    let host33 = format!("{}.com", "a".repeat(29));
    assert!(req(&["net", "b", "ssid", "--http-host", host32.as_str()]).is_ok());
    for bad in [
        "",
        "localhost",
        "127.0.0.1",
        "http://a.b",
        "a.b:80",
        "a..b",
        "-a.b",
        "a_b.c",
        "a b.c",
        host33.as_str(),
    ] {
        assert!(
            req(&["net", "b", "ssid", "--http-host", bad]).is_err(),
            "host {bad:?}"
        );
    }
    assert!(req_words("net b ssid --sdio 40 --ntp-host 127.0.0.1").is_err());

    let r = req_words("net b ssid --download").unwrap();
    assert_eq!(r.duration, Some(Duration::from_millis(180_000)));
    let d = provision::decode_download(board_frame(&r)).unwrap();
    assert_eq!(
        (d.host, d.port, d.path, d.high_speed),
        ("speed.cloudflare.com", 80, "/__down?bytes=5242880", false)
    );
    let r = req_words("net b ssid --download http://192.168.1.10:8080/file.bin --sdio 40").unwrap();
    let d = provision::decode_download(board_frame(&r)).unwrap();
    assert_eq!(
        (d.host, d.port, d.path, d.high_speed),
        ("192.168.1.10", 8080, "/file.bin", true)
    );
    let r = req_words("net b ssid --download --sdio 40").unwrap();
    assert!(
        provision::decode_download(board_frame(&r))
            .unwrap()
            .high_speed
    );
    let prefix = "http://example.com/";
    let u64 = format!("{prefix}{}", "a".repeat(64 - prefix.len()));
    let u65 = format!("{prefix}{}", "a".repeat(65 - prefix.len()));
    assert!(req(&["net", "b", "ssid", "--download", u64.as_str()]).is_ok());
    assert!(req(&["net", "b", "ssid", "--download", u65.as_str()]).is_err());
    for bad in [
        "",
        "https://example.com/x",
        "http://example.com",
        "http://example.com:0/x",
        "http://example.com:65536/x",
        "http://example.com/a b",
        "http://example.com/a#b",
        r"http://example.com/a\b",
    ] {
        assert!(
            req(&["net", "b", "ssid", "--download", bad]).is_err(),
            "url {bad:?}"
        );
    }
    assert!(req_err("net b ssid --download https://example.com/x").contains("http://host"));
}

#[test]
fn net_modes_rounds_and_conflicts() {
    for (mode, rounds) in [("--lan", 5u8), ("--bench", 10u8)] {
        let r = req_words(&format!("net b ssid {mode}")).unwrap();
        assert_eq!(r.duration, Some(Duration::from_millis(45_000)));
        match (mode, wifi_check(&r).unwrap()) {
            ("--lan", Check::Lan(n)) => assert_eq!(*n, rounds),
            ("--bench", Check::Bench(n)) => assert_eq!(*n, rounds),
            _ => panic!(),
        }
        let r = req_words(&format!("net b ssid {mode} --rounds 30")).unwrap();
        match wifi_check(&r).unwrap() {
            Check::Lan(n) | Check::Bench(n) => assert_eq!(*n, 30),
            _ => panic!(),
        }
    }
    for c in [
        "--lan --bench",
        "--lan --download",
        "--bench --download",
        "--lan --http-host example.com",
        "--bench --ntp-host example.com",
        "--download --http-host example.com",
        "--download --ntp-host example.com",
        "--lan --sdio 20",
        "--bench --sdio 40",
        "--download --rounds 2",
    ] {
        reject_words(&format!("net b ssid {c}"));
    }
    for c in [
        "--lan --rounds 1",
        "--bench --rounds 30",
        "--download --sdio 40",
        "--sdio 20 --rounds 2",
        "--http-host example.com --ntp-host example.com",
    ] {
        assert!(req_words(&format!("net b ssid {c}")).is_ok(), "{c}");
    }
    for b in ["0", "31", "-1", "x"] {
        reject_words(&format!("net b ssid --rounds {b}"));
        reject_words(&format!("net b ssid --lan --rounds {b}"));
    }
    for b in ["10", "30", "41", "x"] {
        reject_words(&format!("net b ssid --sdio {b}"));
    }
}

#[test]
fn sdio_reset_timing_frames_and_parameters() {
    let r = req_words("sdio b reset").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(15_000)),
            Some("wifi")
        )
    );
    let f = sdio_frame(&r);
    assert!(provision::is_sdio_reset(f));
    assert_eq!(
        (
            SdioTiming::decode(f),
            provision::decode_plan(f).is_some(),
            provision::decode(f).is_some()
        ),
        (None, false, false)
    );
    let r = req_words("sdio b timing").unwrap();
    assert_eq!(
        (r.duration, SdioTiming::decode(sdio_frame(&r))),
        (
            Some(Duration::from_millis(30_000)),
            Some(SdioTiming::HIGH_SPEED)
        )
    );
    for (args, expected) in [
        (
            "--mhz 20",
            SdioTiming {
                mhz: 20,
                phase: 0,
                divider: 4,
            },
        ),
        (
            "--mhz 20 --phase 0 --divider 2",
            SdioTiming {
                mhz: 20,
                phase: 0,
                divider: 2,
            },
        ),
        (
            "--mhz 40 --phase 3 --divider 2",
            SdioTiming {
                mhz: 40,
                phase: 3,
                divider: 2,
            },
        ),
        (
            "--mhz 40 --divider 2",
            SdioTiming {
                mhz: 40,
                phase: 1,
                divider: 2,
            },
        ),
    ] {
        let r = req_words(&format!("sdio b timing {args}")).unwrap();
        let f = sdio_frame(&r);
        let canonical = expected.encode().unwrap();
        assert_eq!(SdioTiming::decode(f), Some(expected), "{args}");
        assert_eq!(f[..], canonical[..], "{args}");
    }
    for a in [
        "--mhz 20 --phase 1",
        "--mhz 40 --phase 4",
        "--mhz 40 --divider 0",
        "--mhz 40 --divider 1",
        "--mhz 40 --divider 3",
        "--mhz 30",
        "--mhz 256",
    ] {
        assert!(req_words(&format!("sdio b timing {a}")).is_err(), "{a}");
    }
}

#[test]
fn ble_scan_and_peer_addresses() {
    let r = req_words("ble b").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(35_000)),
            Some("ble")
        )
    );
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Scan)
    );
    let r = req_words("ble b --peer public:AA:BB:CC:DD:EE:FF").unwrap();
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Connect {
            random: false,
            address: [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
        })
    );
    let r = req_words("ble b --peer random:C2:12:34:56:AB:CD").unwrap();
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Connect {
            random: true,
            address: [0xC2, 0x12, 0x34, 0x56, 0xAB, 0xCD],
        })
    );
    for peer in [
        "AA:BB:CC:DD:EE:FF",
        "public:GG:BB:CC:DD:EE:FF",
        "public:AA:BB:CC:DD:EE",
        "public:AA:BB:CC:DD:EE:FF:00",
        "public:A:BB:CC:DD:EE:FF",
        "public:00:00:00:00:00:00",
        "public:FF:FF:FF:FF:FF:FF",
        "random:80:BB:CC:DD:EE:FF",
    ] {
        assert!(
            req_words(&format!("ble b --peer {peer}")).is_err(),
            "{peer}"
        );
    }
}

#[test]
fn ble_inspect_reads_configuration_and_conflicts_with_active_modes() {
    let r = req_words("ble b --inspect").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(35_000)),
            Some("ble")
        )
    );
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Inspect)
    );
    assert_eq!(
        ble_frame(&r),
        &provision::BleRequest::Inspect.encode().unwrap()
    );
    let r = req_words("ble espp4-a --app ui --release --inspect").unwrap();
    assert_eq!(
        (r.source.app.as_deref(), r.source.release),
        (Some("ui"), true)
    );
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Inspect)
    );
    for extra in [
        "--inspect --peer public:AA:BB:CC:DD:EE:FF",
        "--peer public:AA:BB:CC:DD:EE:FF --inspect",
        "--inspect --cold-combo dir --sdio-coant-base 0x80000000",
        "--inspect --sdio-coant-base 0x80000000",
    ] {
        reject_words(&format!("ble b {extra}"));
    }
    let r = req_words("ble b").unwrap();
    assert_eq!(
        provision::BleRequest::decode(ble_frame(&r)),
        Some(provision::BleRequest::Scan)
    );
}

#[test]
fn cold_combo_needs_both_inputs_and_never_selects_flash() {
    for args in [
        "--cold-combo dir",
        "--sdio-coant-base 0x80000000",
        "--cold-combo dir --sdio-coant-base 0x0",
        "--cold-combo dir --sdio-coant-base 0x123",
        "--cold-combo dir --sdio-coant-base 0xfffffffc",
    ] {
        reject_words(&format!("ble b {args}"));
    }
    let r = req_words("ble b --cold-combo dir --sdio-coant-base 0x80000000").unwrap();
    assert_eq!(r.action, Action::Probe);
    assert_eq!(r.source.app.as_deref(), Some("ble"));
    let Some(Provision::BleCold(frame, dir)) = r.provision else {
        panic!()
    };
    assert_eq!(dir, Path::new("dir"));
    assert_eq!(
        provision::BleRequest::decode_combo(&frame).unwrap().0,
        provision::BleRequest::Scan
    );
}

#[test]
fn ble_virtual_requests_probe_without_peer() {
    let r = req_words("ble-virtual b").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(35_000)),
            Some("ble-virtual")
        )
    );
    assert_eq!(r.provision, Some(Provision::BleVirtual));
    let r = req_words("ble-virtual b --capture-ms 1234").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(1234)),
            Some("ble-virtual")
        )
    );
    let r = req_words("ble-virtual b --app custom --release --capture-ms 1234").unwrap();
    assert_eq!(
        (
            r.action,
            r.source.app.as_deref(),
            r.source.release,
            r.provision
        ),
        (
            Action::Probe,
            Some("custom"),
            true,
            Some(Provision::BleVirtual)
        )
    );
    assert_eq!(
        parse(&["--port", "/dev/ttyUSB0", "ble-virtual", "b"])
            .unwrap()
            .port
            .as_deref(),
        Some("/dev/ttyUSB0")
    );
    reject_words("ble-virtual b --peer public:AA:BB:CC:DD:EE:FF");
    reject_words("ble-virtual b --peer random:C2:12:34:56:AB:CD");
}

#[test]
fn coprocessor_requests_probe_without_peer() {
    let r = req_words("coprocessor b").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(10_000)),
            Some("coprocessor")
        )
    );
    assert_eq!(r.provision, Some(Provision::Coprocessor { survey: false }));
    let r = req_words("coprocessor b --survey").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(20_000)),
            Some("coprocessor")
        )
    );
    assert_eq!(r.provision, Some(Provision::Coprocessor { survey: true }));
    let r = req_words("coprocessor b --survey --capture-ms 1234").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref(), r.provision),
        (
            Action::Probe,
            Some(Duration::from_millis(1234)),
            Some("coprocessor"),
            Some(Provision::Coprocessor { survey: true })
        )
    );
    let r = req_words("coprocessor b --capture-ms 1234").unwrap();
    assert_eq!(
        (r.action, r.duration, r.source.app.as_deref()),
        (
            Action::Probe,
            Some(Duration::from_millis(1234)),
            Some("coprocessor")
        )
    );
    assert_eq!(r.provision, Some(Provision::Coprocessor { survey: false }));
    let r = req_words("coprocessor b --app custom --release --capture-ms 1234").unwrap();
    assert_eq!(
        (
            r.action,
            r.source.app.as_deref(),
            r.source.release,
            r.provision
        ),
        (
            Action::Probe,
            Some("custom"),
            true,
            Some(Provision::Coprocessor { survey: false })
        )
    );
    assert_eq!(
        parse(&["--port", "/dev/ttyUSB0", "coprocessor", "b"])
            .unwrap()
            .port
            .as_deref(),
        Some("/dev/ttyUSB0")
    );
    reject_words("coprocessor b --peer public:AA:BB:CC:DD:EE:FF");
}

#[test]
fn survey_is_coprocessor_only() {
    for args in [
        "wifi b ssid --survey",
        "net b ssid --survey",
        "ble b --survey",
        "ble-virtual b --survey",
        "sdio b reset --survey",
        "probe b --survey",
        "monitor b --survey",
        "run b --survey",
        "flash b --survey",
    ] {
        reject_words(args);
    }
    let r = req_words("coprocessor b --survey --app custom --release --capture-ms 1234").unwrap();
    assert_eq!(
        (
            r.action,
            r.duration,
            r.source.app.as_deref(),
            r.source.release,
            r.provision
        ),
        (
            Action::Probe,
            Some(Duration::from_millis(1234)),
            Some("custom"),
            true,
            Some(Provision::Coprocessor { survey: true })
        )
    );
}

#[test]
fn diagnostic_app_release_elf_and_capture() {
    for (args, app, release, ms) in [
        ("wifi b ssid", "wifi", false, 30_000),
        ("wifi b ssid --capture-ms 1234", "wifi", false, 1234),
        ("wifi b ssid --app custom --release", "custom", true, 30_000),
        (
            "net b ssid --app custom --release --capture-ms 1234",
            "custom",
            true,
            1234,
        ),
        ("sdio b reset --capture-ms 1234", "wifi", false, 1234),
        (
            "sdio b --app custom --release --capture-ms 1234 timing --mhz 20",
            "custom",
            true,
            1234,
        ),
        (
            "sdio b timing --mhz 20 --app custom --capture-ms 1234",
            "custom",
            false,
            1234,
        ),
    ] {
        let r = req_words(args).unwrap();
        assert_eq!(
            (r.action, r.duration),
            (Action::Probe, Some(Duration::from_millis(ms))),
            "{args}"
        );
        assert_eq!(
            (
                r.source.app.as_deref(),
                r.source.release,
                r.source.board.as_deref()
            ),
            (Some(app), release, Some("b")),
            "{args}"
        );
        assert!(r.source.elf.is_none());
    }
    for base in ["wifi b ssid", "net b ssid", "sdio b reset", "sdio b timing"] {
        let r = req_words(&format!("{base} --elf /tmp/a.elf")).unwrap();
        assert_eq!(
            (r.source.board.as_deref(), r.source.elf.as_deref()),
            (Some("b"), Some(Path::new("/tmp/a.elf")))
        );
        for extra in [
            "--elf /tmp/a.elf --app custom",
            "--elf /tmp/a.elf --release",
        ] {
            reject_words(&format!("{base} {extra}"));
        }
    }
}
