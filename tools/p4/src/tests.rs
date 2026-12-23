use crate::{
    capture, devices,
    diagnostics::radio as wifi,
    flash::image::{FACTORY, FACTORY_SIZE, TABLE, check_layout, image},
    flash::{Progress, check_security, transport, write_app},
};
use espflash::{image_format::Segment, target::Chip};
use md5::{Digest, Md5};
use miette::Result;

#[cfg(unix)]
#[path = "rom_tests.rs"]
mod rom;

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
fn diagnostics_require_the_exact_installed_application() {
    let app = b"application";
    let digest = u128::from_be_bytes(Md5::digest(app).into());
    assert!(crate::flash::verify_image(app, digest).is_ok());
    assert!(crate::flash::verify_image(b"other", digest).is_err());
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
        for mib in [16, 32] {
            assert!(image(&elf, mib).is_err());
        }
    }
}
