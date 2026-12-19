use super::*;

fn usb_port(name: &str, vid: u16, pid: u16) -> SerialPortInfo {
    SerialPortInfo {
        port_name: name.into(),
        port_type: SerialPortType::UsbPort(serialport::UsbPortInfo {
            vid,
            pid,
            serial_number: None,
            manufacturer: None,
            product: None,
        }),
    }
}

fn non_usb_port(name: &str) -> SerialPortInfo {
    SerialPortInfo {
        port_name: name.into(),
        port_type: SerialPortType::PciPort,
    }
}

#[cfg(unix)]
#[path = "rom_tests.rs"]
mod rom;

#[test]
fn flash_mode_uses_app_size_and_never_loads_a_stub_for_probe_or_monitor() {
    let args = |action: &str, mode: &str| {
        Args::try_parse_from(["p4flash", action, "app.elf", "--flash-mode", mode]).unwrap()
    };
    for action in ["flash", "check"] {
        let auto = args(action, "auto");
        assert!(!auto.use_stub(95_696));
        assert!(!auto.use_stub(STUB_THRESHOLD - 1));
        assert!(auto.use_stub(STUB_THRESHOLD));
        assert!(auto.use_stub(507_984));
        assert!(!args(action, "rom").use_stub(507_984));
        assert!(args(action, "stub").use_stub(95_696));
    }
    assert!(!args("probe", "stub").use_stub(507_984));
    let monitor = Args::try_parse_from([
        "p4flash",
        "monitor",
        "app.elf",
        "--flash-mode",
        "stub",
        "--capture-ms",
        "1000",
    ])
    .unwrap();
    assert!(!monitor.use_stub(507_984));
}

#[test]
fn transport_uses_selected_loader_and_uart_monitor() {
    for use_stub in [false, true] {
        let args = transport("test-port", 921_600, use_stub).unwrap();
        assert_eq!(args.connect.chip, Some(Chip::Esp32p4));
        assert_eq!(args.connect.port.as_deref(), Some("test-port"));
        assert_eq!(args.connect.baud, Some(921_600));
        assert_eq!(args.connect.no_stub, !use_stub);
        assert!(args.connect.non_interactive);
        assert_eq!(args.monitor.monitor_baud, 115_200);
        assert!(transport("test-port", 115_200, use_stub).is_ok());
        assert!(transport("test-port", 0, use_stub).is_err());
    }
}

#[test]
fn auto_port_accepts_lone_ch340x_and_ignores_non_usb() {
    let ports = vec![
        non_usb_port("/dev/ttyS0"),
        usb_port("/dev/ttyUSB0", 0x1a86, 0x7523),
    ];
    assert_eq!(auto_port(ports).unwrap(), "/dev/ttyUSB0");
}

#[test]
fn auto_port_rejects_missing_nonmatching_and_multiple_usb() {
    assert!(auto_port(Vec::new()).is_err());
    assert!(auto_port(vec![non_usb_port("/dev/ttyS0")]).is_err());
    assert!(auto_port(vec![usb_port("/dev/ttyUSB0", 0x10c4, 0xea60)]).is_err());
    assert!(
        auto_port(vec![
            usb_port("/dev/ttyUSB0", 0x1a86, 0x7523),
            usb_port("/dev/ttyUSB1", 0x1a86, 0x7523),
        ])
        .is_err()
    );
    assert!(
        auto_port(vec![
            usb_port("/dev/ttyUSB0", 0x1a86, 0x7523),
            usb_port("/dev/ttyUSB1", 0x10c4, 0xea60),
        ])
        .is_err()
    );
    assert!(
        auto_port(vec![
            usb_port("/dev/ttyUSB0", 0x10c4, 0xea60),
            usb_port("/dev/ttyUSB1", 0x1a86, 0x7523),
        ])
        .is_err()
    );
}

#[test]
fn args_parse_runner_invocation() {
    let args = Args::try_parse_from([
        "p4flash",
        "flash",
        "target/app.elf",
        "--port",
        "/dev/ttyUSB0",
        "--no-monitor",
    ])
    .unwrap();
    assert!(matches!(args.action, Action::Flash));
    assert_eq!(args.elf, PathBuf::from("target/app.elf"));
    assert_eq!(args.port.as_deref(), Some("/dev/ttyUSB0"));
    assert!(args.no_monitor);
}

#[test]
fn layout_accepts_expected_factory_image() {
    assert!(check_layout(TABLE, 1, FACTORY, 1).is_ok());
    assert!(check_layout(TABLE, 4096, FACTORY, FACTORY_SIZE).is_ok());
    // 95696 bytes: a real-sized application that is not a whole number of sectors.
    assert!(check_layout(TABLE, 32, FACTORY, 95_696).is_ok());
}

#[test]
fn layout_rejects_wrong_addresses_and_sizes() {
    for (table, table_len, app, app_len) in [
        (TABLE + 0x1000, 32, FACTORY, 1024),
        (TABLE, 0, FACTORY, 1024),
        (TABLE, 4097, FACTORY, 1024),
        (TABLE, 32, FACTORY + 0x1000, 1024),
        (TABLE, 32, FACTORY, 0),
        (TABLE, 32, FACTORY, FACTORY_SIZE + 1),
    ] {
        assert!(
            check_layout(table, table_len, app, app_len).is_err(),
            "layout {table:#x}/{table_len} + {app:#x}/{app_len} should be rejected"
        );
    }
}

#[test]
fn security_accepts_plain_boot() {
    assert!(check_security(0, 0).is_ok());
    assert!(check_security(0b010, 0).is_ok());
    assert!(check_security(0, 0x03).is_ok());
}

#[test]
fn security_rejects_secure_boot_download_and_encryption() {
    for (flags, crypt_count) in [
        (0b001, 0),
        (0b100, 0),
        (0b101, 0),
        (0, 1),
        (0, 2),
        (0, 7),
        (0xFF, 1),
    ] {
        assert!(
            check_security(flags, crypt_count).is_err(),
            "security flags {flags:#b} crypt {crypt_count} should be rejected"
        );
    }
}

#[test]
fn wifi_only_on_explicit_bounded_probe() {
    for action in ["probe", "monitor", "flash", "check"] {
        let args = Args::try_parse_from([
            "p4flash",
            action,
            "app.elf",
            "--capture-ms",
            "5000",
            "--wifi-ssid",
            "Test",
        ])
        .unwrap();
        assert_eq!(args.validate().is_ok(), action == "probe");
    }
    assert!(Args::try_parse_from(["p4flash", "probe", "app.elf", "--wifi-ssid", "Test"]).is_err());
    for ssid in ["", &"x".repeat(33)] {
        let args = Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "5000",
            "--wifi-ssid",
            ssid,
        ])
        .unwrap();
        assert!(args.validate().is_err());
    }
}

#[test]
fn wifi_password_requires_ssid_and_probe_capture() {
    let base = ["p4flash", "probe", "app.elf", "--capture-ms", "5000"];
    assert!(
        Args::try_parse_from(
            base.into_iter()
                .chain(["--wifi-password", "fictional-pass"])
        )
        .is_err()
    );
    assert!(
        Args::try_parse_from(base.into_iter().chain([
            "--wifi-ssid",
            "Test",
            "--wifi-password",
            "fictional-pass"
        ]))
        .is_ok_and(|args| args.validate().is_ok())
    );
    for action in ["monitor", "flash", "check"] {
        let args = Args::try_parse_from([
            "p4flash",
            action,
            "app.elf",
            "--capture-ms",
            "5000",
            "--wifi-ssid",
            "Test",
            "--wifi-password",
            "fictional-pass",
        ])
        .unwrap();
        assert!(args.validate().is_err());
    }
}

#[test]
fn wifi_password_argument_accepts_special_characters_non_interactively() {
    const PASSWORD: &str = "fict@pss w0rd!#%&'*+-./:=?[]^_`{|}~\"";
    let args = Args::try_parse_from([
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "5000",
        "--wifi-ssid",
        "Test",
        "--wifi-password",
        PASSWORD,
    ])
    .unwrap();
    assert_eq!(args.wifi_password.as_deref(), Some(PASSWORD));
    assert!(args.validate().is_ok());
    let frame = wifi::profile("Test", args.wifi_password, None).unwrap();
    let (ssid, _) = wireless::provision::decode(&frame).unwrap();
    assert_eq!(ssid, b"Test");
    assert_eq!(&frame[..4], b"P4W\x01");
}

#[test]
fn wifi_profile_selects_expected_frame_markers() {
    let ordinary = wifi::profile("Test", Some("fictional-pass".into()), None).unwrap();
    let targets = wireless::provision::targets("example.test", "ntp.test").unwrap();
    let board = wifi::profile(
        "Test",
        Some("fictional-pass".into()),
        Some(&wifi::Check::Board(targets)),
    )
    .unwrap();
    let lan = wifi::profile(
        "Test",
        Some("fictional-pass".into()),
        Some(&wifi::Check::Lan(2)),
    )
    .unwrap();
    assert_eq!(&ordinary[..4], b"P4W\x01");
    assert_eq!(&board[..4], b"P4S\x01");
    assert_eq!(&lan[..4], b"P4N\x01");
    assert!(wireless::provision::is_self_check(&board));
    assert!(wireless::provision::is_net_check(&lan));
    assert!(!wireless::provision::is_self_check(&ordinary));
    assert!(!wireless::provision::is_net_check(&ordinary));
    let decoded = wireless::provision::decode(&ordinary).unwrap();
    assert_eq!(wireless::provision::decode(&board).unwrap(), decoded);
    assert_eq!(wireless::provision::decode(&lan).unwrap(), decoded);
}

#[test]
fn self_check_requires_probe_wifi_capture_and_excludes_other_modes() {
    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--self-check",
        "--wifi-ssid",
        "Test",
        "--capture-ms",
        "5000",
    ];
    assert!(Args::try_parse_from(base).is_ok_and(|args| args.validate().is_ok()));

    for action in ["monitor", "flash", "check"] {
        let mut argv = base.to_vec();
        argv[1] = action;
        assert!(!Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()));
    }
    assert!(
        Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--self-check",
            "--capture-ms",
            "5000",
        ])
        .is_err()
    );
    assert!(
        Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--self-check",
            "--wifi-ssid",
            "Test",
        ])
        .is_err()
    );
    for extra in [
        &["--expect", "Online"][..],
        &["--net-check", "1"][..],
        &["--bench", "10"][..],
        &["--reset-sdio"][..],
    ] {
        let argv = base.iter().copied().chain(extra.iter().copied());
        assert!(
            Args::try_parse_from(argv).is_err(),
            "--self-check must conflict with {extra:?}"
        );
    }
}

#[test]
fn self_check_hosts_require_flag_and_reject_crlf_or_33_byte_targets() {
    let host = format!("{}.test", "a".repeat(27));
    let long = format!("{}.test", "x".repeat(28));
    for flag in ["--http-host", "--ntp-host"] {
        assert!(
            Args::try_parse_from(["p4flash", "probe", "app.elf", flag, "host"]).is_err(),
            "{flag} must require --self-check"
        );
        let argv = vec![
            "p4flash",
            "probe",
            "app.elf",
            "--self-check",
            "--wifi-ssid",
            "Test",
            "--capture-ms",
            "5000",
            flag,
            host.as_str(),
        ];
        assert!(
            Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()),
            "{flag} should accept a 32-byte target"
        );
        for target in ["bad\r\ntarget", long.as_str()] {
            let argv = vec![
                "p4flash",
                "probe",
                "app.elf",
                "--self-check",
                "--wifi-ssid",
                "Test",
                "--capture-ms",
                "5000",
                flag,
                target,
            ];
            let args = Args::try_parse_from(argv).unwrap();
            assert!(
                args.validate().is_err(),
                "{flag} must reject target {target:?}"
            );
        }
    }
}

#[test]
fn net_check_requires_bounded_wifi_probe_and_owns_completion() {
    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "30000",
        "--net-check",
    ];
    for n in ["0", "1", "30", "31"] {
        let args = Args::try_parse_from(base.into_iter().chain([n, "--wifi-ssid", "Test"]));
        assert_eq!(
            args.is_ok_and(|a| a.validate().is_ok()),
            matches!(n, "1" | "30")
        );
    }
    assert!(Args::try_parse_from(base.into_iter().chain(["1"])).is_err());
    assert!(
        Args::try_parse_from(base.into_iter().chain([
            "1",
            "--wifi-ssid",
            "Test",
            "--expect",
            "Online"
        ]))
        .is_err()
    );
}

#[test]
fn bench_requires_bounded_wifi_probe_and_conflicts_with_net_check() {
    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "30000",
        "--bench",
    ];
    for n in ["0", "1", "30", "31"] {
        let args = Args::try_parse_from(base.into_iter().chain([n, "--wifi-ssid", "Test"]));
        assert_eq!(
            args.is_ok_and(|a| a.validate().is_ok()),
            matches!(n, "1" | "30")
        );
    }
    let args = Args::try_parse_from(base.into_iter().chain(["10", "--wifi-ssid", "Test"])).unwrap();
    assert!(matches!(
        args.validate().unwrap(),
        Some(wifi::Check::Bench(10))
    ));
    assert!(Args::try_parse_from(base.into_iter().chain(["10"])).is_err());
    for extra in [&["--net-check", "1"][..], &["--expect", "Online"][..]] {
        let argv = base
            .into_iter()
            .chain(["10", "--wifi-ssid", "Test"])
            .chain(extra.iter().copied());
        assert!(
            Args::try_parse_from(argv).is_err(),
            "--bench must conflict with {extra:?}"
        );
    }
    assert!(
        Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "30000",
            "--wifi-ssid",
            "Test",
            "--self-check",
            "--bench",
            "10",
        ])
        .is_err()
    );
}

#[test]
fn stress_requires_self_check_and_bounded_rounds() {
    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "240000",
        "--wifi-ssid",
        "Test",
        "--self-check",
        "--stress",
    ];
    for n in ["1", "2", "30", "31"] {
        let args = Args::try_parse_from(base.into_iter().chain([n]));
        assert_eq!(
            args.is_ok_and(|a| a.validate().is_ok()),
            matches!(n, "2" | "30")
        );
    }
    assert!(
        Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "240000",
            "--wifi-ssid",
            "Test",
            "--stress",
            "3",
        ])
        .is_err()
    );
    let args = Args::try_parse_from(base.into_iter().chain([
        "3",
        "--http-host",
        "http.test",
        "--ntp-host",
        "ntp.test",
    ]))
    .unwrap();
    let Some(wifi::Check::Board(plan)) = args.validate().unwrap() else {
        panic!("stress must stay a board self-check");
    };
    let plan = wireless::provision::decode_plan(&plan).unwrap();
    assert_eq!(
        (plan.http, plan.ntp, plan.rounds, plan.high_speed),
        ("http.test", "ntp.test", 3, false)
    );
    let single = Args::try_parse_from([
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "90000",
        "--wifi-ssid",
        "Test",
        "--self-check",
    ])
    .unwrap();
    let Some(wifi::Check::Board(plan)) = single.validate().unwrap() else {
        panic!("self-check must be a board check");
    };
    let plan = wireless::provision::decode_plan(&plan).unwrap();
    assert_eq!(
        (plan.http, plan.ntp, plan.rounds, plan.high_speed),
        ("example.com", "time.cloudflare.com", 1, false)
    );
}

#[test]
fn download_requires_probe_wifi_capture_valid_url_and_excludes_other_modes() {
    for (url, host, port) in [
        ("http://example.test/1MB.zip", "example.test", 80),
        ("http://example.test:8080/1MB.zip", "example.test", 8080),
    ] {
        let args = Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "180000",
            "--wifi-ssid",
            "Test",
            "--download",
            url,
            "--sdio-high-speed",
        ])
        .unwrap();
        let Some(wifi::Check::Board(targets)) = args.validate().unwrap() else {
            panic!("download must be a board check");
        };
        let plan = wireless::provision::decode_download(&targets).unwrap();
        assert_eq!((plan.host, plan.port, plan.high_speed), (host, port, true));
        assert!(wireless::provision::decode_plan(&targets).is_none());
    }
    let self_targets = wireless::provision::targets("example.test", "ntp.test").unwrap();
    assert!(wireless::provision::decode_download(&self_targets).is_none());

    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "180000",
        "--wifi-ssid",
        "Test",
        "--download",
        "http://example.test:8080/1MB.zip",
    ];
    let args = Args::try_parse_from(base).unwrap();
    let Some(wifi::Check::Board(targets)) = args.validate().unwrap() else {
        panic!("download must be a board check");
    };
    let plan = wireless::provision::decode_download(&targets).unwrap();
    assert_eq!(
        (plan.host, plan.port, plan.high_speed),
        ("example.test", 8080, false)
    );

    for action in ["monitor", "flash", "check"] {
        let mut argv = base;
        argv[1] = action;
        assert!(!Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()));
    }
    for missing in [
        &[
            "p4flash",
            "probe",
            "app.elf",
            "--wifi-ssid",
            "Test",
            "--download",
            "http://example.test/1MB.zip",
        ][..],
        &[
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "5000",
            "--download",
            "http://example.test/1MB.zip",
        ][..],
        &[
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "5000",
            "--wifi-ssid",
            "Test",
            "--sdio-high-speed",
        ][..],
    ] {
        assert!(!Args::try_parse_from(missing).is_ok_and(|args| args.validate().is_ok()));
    }
    for extra in [
        &["--self-check"][..],
        &["--self-check", "--stress", "2"][..],
        &["--http-host", "http.test"][..],
        &["--ntp-host", "ntp.test"][..],
        &["--net-check", "1"][..],
        &["--bench", "10"][..],
        &["--reset-sdio"][..],
        &["--sdio-timing", "40"][..],
        &["--sdio-timing", "40", "--sdio-phase", "1"][..],
        &["--sdio-timing", "40", "--sdio-divider", "2"][..],
        &["--expect", "Online"][..],
    ] {
        let argv = base.iter().copied().chain(extra.iter().copied());
        assert!(
            !Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()),
            "--download must conflict with {extra:?}"
        );
    }

    let long = format!("http://example.test/{}", "x".repeat(45));
    for url in [
        "ftp://example.test/1MB.zip",
        "https://example.test/1MB.zip",
        "http://example.test",
        "http://user:secret@example.test/1MB.zip",
        "http://example.test/a b",
        long.as_str(),
    ] {
        let args = Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "180000",
            "--wifi-ssid",
            "Test",
            "--download",
            url,
        ])
        .unwrap();
        assert!(
            args.validate().is_err(),
            "--download must reject {url:?} before device access"
        );
    }
}

#[test]
fn sdio_high_speed_requires_probe_wifi_self_check_and_excludes_other_modes() {
    let base = [
        "p4flash",
        "probe",
        "app.elf",
        "--capture-ms",
        "90000",
        "--wifi-ssid",
        "Test",
        "--self-check",
    ];
    let args = Args::try_parse_from(base.into_iter().chain(["--sdio-high-speed"])).unwrap();
    let Some(wifi::Check::Board(plan)) = args.validate().unwrap() else {
        panic!("sdio high-speed self-check must be a board check");
    };
    let plan = wireless::provision::decode_plan(&plan).unwrap();
    assert_eq!(
        (plan.http, plan.ntp, plan.rounds, plan.high_speed),
        ("example.com", "time.cloudflare.com", 1, true)
    );

    let args = Args::try_parse_from(base.into_iter().chain([
        "--sdio-high-speed",
        "--stress",
        "5",
        "--http-host",
        "http.test",
        "--ntp-host",
        "ntp.test",
    ]))
    .unwrap();
    let Some(wifi::Check::Board(plan)) = args.validate().unwrap() else {
        panic!("sdio high-speed stress must be a board check");
    };
    let plan = wireless::provision::decode_plan(&plan).unwrap();
    assert_eq!(
        (plan.http, plan.ntp, plan.rounds, plan.high_speed),
        ("http.test", "ntp.test", 5, true)
    );

    assert!(
        !Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "90000",
            "--wifi-ssid",
            "Test",
            "--sdio-high-speed",
        ])
        .is_ok_and(|args| args.validate().is_ok())
    );
    assert!(
        !Args::try_parse_from([
            "p4flash",
            "probe",
            "app.elf",
            "--capture-ms",
            "90000",
            "--self-check",
            "--sdio-high-speed",
        ])
        .is_ok_and(|args| args.validate().is_ok())
    );
    for action in ["monitor", "flash", "check"] {
        let argv = [
            "p4flash",
            action,
            "app.elf",
            "--capture-ms",
            "90000",
            "--wifi-ssid",
            "Test",
            "--self-check",
            "--sdio-high-speed",
        ];
        assert!(
            !Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()),
            "--sdio-high-speed must reject {action}"
        );
    }
    for extra in [
        &["--reset-sdio"][..],
        &["--sdio-timing", "40"][..],
        &["--net-check", "1"][..],
        &["--bench", "10"][..],
        &["--expect", "Online"][..],
    ] {
        let argv = base
            .iter()
            .copied()
            .chain(["--sdio-high-speed"])
            .chain(extra.iter().copied());
        assert!(
            !Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()),
            "--sdio-high-speed must conflict with {extra:?}"
        );
    }
}

#[test]
fn sdio_reset_requires_explicit_bounded_probe_without_credentials() {
    for action in ["probe", "monitor", "flash", "check"] {
        let args = Args::try_parse_from([
            "p4flash",
            action,
            "app.elf",
            "--capture-ms",
            "5000",
            "--reset-sdio",
        ])
        .unwrap();
        assert_eq!(args.validate().is_ok(), action == "probe");
    }
    let reset = ["p4flash", "probe", "app.elf", "--reset-sdio"];
    assert!(Args::try_parse_from(reset).is_err());
    for extra in [["--wifi-ssid", "Test"], ["--expect", "ready"]] {
        let args = Args::try_parse_from(
            reset
                .into_iter()
                .chain(["--capture-ms", "5000"])
                .chain(extra),
        );
        assert!(!args.is_ok_and(|args| args.validate().is_ok()));
    }
}

#[test]
fn sdio_timing_requires_bounded_probe_valid_phase_divider_and_exclusive_modes() {
    for action in ["probe", "monitor", "flash", "check"] {
        let args = Args::try_parse_from([
            "p4flash",
            action,
            "app.elf",
            "--capture-ms",
            "5000",
            "--sdio-timing",
            "40",
        ])
        .unwrap();
        assert_eq!(args.validate().is_ok(), action == "probe");
    }
    let base = ["p4flash", "probe", "app.elf", "--capture-ms", "5000"];
    assert!(Args::try_parse_from(["p4flash", "probe", "app.elf", "--sdio-timing", "40"]).is_err());
    for option in ["--sdio-divider", "--sdio-phase"] {
        assert!(Args::try_parse_from(base.into_iter().chain([option, "2"])).is_err());
    }
    let plan = |params: &[&str]| {
        let args = Args::try_parse_from(base.into_iter().chain(params.iter().copied())).unwrap();
        let frame = args.sdio_frame().ok()??;
        wireless::provision::SdioTiming::decode(&frame)
    };
    use wireless::provision::SdioTiming;
    for (rate, mhz, phase) in [("20", 20, 0), ("40", 40, 1)] {
        assert_eq!(
            plan(&["--sdio-timing", rate]),
            Some(SdioTiming {
                mhz,
                phase,
                divider: 4
            })
        );
    }
    assert_eq!(
        plan(&["--sdio-timing", "40", "--sdio-phase", "0"])
            .unwrap()
            .phase,
        0
    );
    assert_eq!(
        plan(&[
            "--sdio-timing",
            "40",
            "--sdio-phase",
            "3",
            "--sdio-divider",
            "2"
        ]),
        Some(SdioTiming {
            mhz: 40,
            phase: 3,
            divider: 2
        })
    );
    assert_eq!(plan(&["--sdio-timing", "30"]), None);
    assert_eq!(plan(&["--sdio-timing", "20", "--sdio-phase", "1"]), None);
    assert_eq!(plan(&["--sdio-timing", "40", "--sdio-phase", "4"]), None);
    assert_eq!(plan(&["--sdio-timing", "40", "--sdio-divider", "3"]), None);

    for extra in [
        &["--wifi-ssid", "Test"][..],
        &["--wifi-password", "TestOnly"][..],
        &["--self-check"][..],
        &["--net-check", "1"][..],
        &["--bench", "10"][..],
        &["--expect", "ready"][..],
        &["--reset-sdio"][..],
    ] {
        let argv = base
            .into_iter()
            .chain(["--sdio-timing", "40"])
            .chain(extra.iter().copied());
        assert!(
            !Args::try_parse_from(argv).is_ok_and(|args| args.validate().is_ok()),
            "--sdio-timing must conflict with {extra:?}"
        );
    }
}

#[test]
fn args_parse_monitor_capture_and_expect() {
    let args = Args::try_parse_from([
        "p4flash",
        "monitor",
        "app.elf",
        "--capture-ms",
        "250",
        "--expect",
        "READY",
    ])
    .unwrap();
    assert!(matches!(args.action, Action::Monitor));
    assert_eq!(args.capture_ms.unwrap().get(), 250);
    assert_eq!(args.expect.as_deref(), Some("READY"));
    assert!(args.validate().is_ok());
}

#[test]
fn args_reject_invalid_capture_and_expect_options() {
    let cases = [
        vec!["p4flash", "monitor", "app.elf"],
        vec!["p4flash", "flash", "app.elf", "--expect", "READY"],
        vec!["p4flash", "flash", "app.elf", "--capture-ms", "0"],
        vec![
            "p4flash",
            "flash",
            "app.elf",
            "--capture-ms",
            "10",
            "--expect",
            "",
        ],
        vec![
            "p4flash",
            "flash",
            "app.elf",
            "--capture-ms",
            "10",
            "--no-monitor",
        ],
    ];
    for argv in cases {
        assert!(
            Args::try_parse_from(argv.iter().copied()).is_err(),
            "{argv:?} should be rejected"
        );
    }
}

#[test]
fn validate_rejects_check_with_capture() {
    let args = Args::try_parse_from(["p4flash", "check", "app.elf", "--capture-ms", "10"]).unwrap();
    assert!(args.validate().is_err());

    let args = Args::try_parse_from(["p4flash", "check", "app.elf"]).unwrap();
    assert!(args.validate().is_ok());
}

#[cfg(unix)]
mod capture_tests {
    use std::{io::Write, time::Duration};

    use espflash::cli::monitor::parser::{InputParser, serial::Serial};
    use serialport::TTYPort;

    use super::*;

    struct SplitParser(usize);

    impl InputParser for SplitParser {
        fn feed(&mut self, bytes: &[u8], out: &mut dyn Write) {
            for chunk in bytes.chunks(self.0) {
                out.write_all(chunk).unwrap();
            }
        }
    }

    #[test]
    fn capture_matches_across_fragments_without_duplicate_output() {
        let (mut client, mut peer) = TTYPort::pair().unwrap();
        // The 1024-byte serial read boundary splits "READY" after "RE"; the
        // parser also fragments its output. The retained match window must not
        // be written to stdout twice.
        let mut payload = vec![b'.'; 1022];
        payload.extend_from_slice(b"READY");
        peer.write_all(&payload).unwrap();

        let mut parser = SplitParser(3);
        let mut output = Vec::new();
        capture::run(
            &mut client,
            &mut parser,
            Duration::from_millis(500),
            Some("READY"),
            &mut output,
        )
        .unwrap();
        assert_eq!(output, payload);
    }

    #[test]
    fn capture_times_out_when_expected_text_is_missing() {
        let (mut client, mut peer) = TTYPort::pair().unwrap();
        peer.write_all(b"READ").unwrap();

        let mut parser = Serial;
        let mut output = Vec::new();
        let error = capture::run(
            &mut client,
            &mut parser,
            Duration::from_millis(20),
            Some("READY"),
            &mut output,
        )
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert_eq!(output.as_slice(), b"READ");
    }

    #[test]
    fn capture_without_expect_prints_data_until_deadline() {
        let (mut client, mut peer) = TTYPort::pair().unwrap();
        let payload = b"hello\r\nworld\r\n";
        peer.write_all(payload).unwrap();

        let mut parser = Serial;
        let mut output = Vec::new();
        capture::run(
            &mut client,
            &mut parser,
            Duration::from_millis(20),
            None,
            &mut output,
        )
        .unwrap();
        assert_eq!(output.as_slice(), payload);
    }
}

#[test]
fn image_rejects_invalid_elf() {
    let truncated_elf = [0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    for elf in [
        Vec::new(),
        b"not an elf image".to_vec(),
        truncated_elf.to_vec(),
        vec![0; 64],
    ] {
        assert!(image(&elf).is_err());
    }
}
