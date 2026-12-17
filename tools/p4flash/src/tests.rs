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
fn transport_uses_p4_rom_and_uart_monitor() {
    let args = transport("test-port", 921_600).unwrap();
    assert_eq!(args.connect.chip, Some(Chip::Esp32p4));
    assert_eq!(args.connect.port.as_deref(), Some("test-port"));
    assert_eq!(args.connect.baud, Some(921_600));
    assert!(args.connect.no_stub && args.connect.non_interactive);
    assert_eq!(args.monitor.monitor_baud, 115_200);
    assert!(transport("test-port", 115_200).is_ok());
    assert!(transport("test-port", 0).is_err());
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
