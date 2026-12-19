use std::{path::Path, time::Duration};

use clap::{
    CommandFactory, FromArgMatches,
    builder::{OsStr, Resettable},
};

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
    for w in ["boards", "devices", "unbind b", "build b"] {
        assert!(
            req_words(w)
                .err()
                .unwrap()
                .contains("expected a firmware operation")
        );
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
