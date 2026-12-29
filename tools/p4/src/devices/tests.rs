use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const MAC: &str = "02:aa:bb:cc:dd:01";
const VID: u16 = 0x1a86;
const PID: u16 = 0x7523;
const JTAG_VID: u16 = 0x303a;
const JTAG_PID: u16 = 0x1001;

fn port(name: &str, serial: Option<&str>, location: Option<&str>) -> Port {
    Port {
        name: name.into(),
        usb: UsbPortInfo {
            vid: VID,
            pid: PID,
            serial_number: serial.map(Into::into),
            manufacturer: None,
            product: None,
        },
        location: location.map(Into::into),
    }
}

fn usb_port(name: &str, vid: u16, pid: u16, serial: Option<&str>, location: Option<&str>) -> Port {
    let mut port = port(name, serial, location);
    port.usb.vid = vid;
    port.usb.pid = pid;
    port
}

fn binding(serial: Option<&str>, location: Option<&str>) -> Binding {
    Binding {
        mac: MAC.into(),
        vid: Some(VID),
        pid: Some(PID),
        serial: serial.map(str::to_owned),
        location: location.map(str::to_owned),
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "p4flash-devices-{}-{}-{nonce}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_binding(file: &Path) -> Option<Binding> {
    fs::read_to_string(file)
        .ok()
        .map(|text| toml::from_str(&text).unwrap())
}

#[cfg(unix)]
#[test]
fn mini_profile_publishes_once_for_the_same_binding_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = TempDir::new();
    let file = binding_path(&dir.0, "spotpear-mini").unwrap();
    let path = file.with_file_name("mini-wifi.profile");
    let record = settings::WifiProfile::wrap(&[0; 32], &[42; 32]).unwrap();
    let bound = binding(Some(MAC), None);
    fs::create_dir(file.parent().unwrap()).unwrap();
    assert!(mini_profile::save(&file, &bound, &record).is_err());
    fs::write(&file, toml::to_string(&bound).unwrap()).unwrap();
    assert!(mini_profile::save(&file, &binding(None, None), &record).is_err());
    assert!(!path.exists());

    let external = dir.0.join("outside");
    symlink(&external, &path).unwrap();
    assert!(mini_profile::save(&file, &bound, &record).is_err());
    assert!(!external.exists());
    fs::remove_file(&path).unwrap();
    mini_profile::save(&file, &bound, &record).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let other = settings::WifiProfile::wrap(&[0; 32], &[43; 32]).unwrap();
    assert!(mini_profile::save(&file, &bound, &other).is_err());
    assert_eq!(fs::read(&path).unwrap(), record.record());
}

#[test]
fn binding_matches_ids_serial_path_and_renumbering() {
    let serial = binding(Some("SER-1"), Some("pci-0:1"));
    assert!(serial.matches(&port("/dev/ttyUSB0", Some("SER-1"), None)));
    let mut wrong = port("/dev/ttyUSB0", Some("SER-1"), None);
    for (vid, pid) in [(VID + 1, PID), (VID, PID + 1)] {
        wrong.usb.vid = vid;
        wrong.usb.pid = pid;
        assert!(!serial.matches(&wrong));
    }
    for (vid, pid) in [(None, Some(PID)), (Some(VID), None)] {
        let mut incomplete = binding(Some("SER-1"), None);
        incomplete.vid = vid;
        incomplete.pid = pid;
        assert!(!incomplete.matches(&port("/dev/ttyUSB0", Some("SER-1"), None)));
    }
    assert!(!serial.matches(&port("/dev/ttyUSB0", Some("SER-2"), Some("pci-0:1"))));
    let path = binding(None, Some("pci-0:1"));
    assert!(path.matches(&port("/dev/ttyUSB0", None, Some("pci-0:1"))));
    assert!(!path.matches(&port("/dev/ttyUSB0", None, Some("pci-0:2"))));
    let empty = binding(Some(""), Some("pci-0:1"));
    assert!(empty.matches(&port("/dev/ttyUSB0", None, Some("pci-0:1"))));
    assert!(!empty.matches(&port("/dev/ttyUSB0", None, None)));
    let ports = [
        port("/dev/ttyUSB7", Some("SER-1"), None),
        port("/dev/ttyACM9", None, Some("pci-0:1")),
    ];
    assert_eq!(
        binding(Some("SER-1"), None).locate(&ports).unwrap().name,
        "/dev/ttyUSB7"
    );
    assert_eq!(
        binding(None, Some("pci-0:1")).locate(&ports).unwrap().name,
        "/dev/ttyACM9"
    );
}

#[test]
fn missing_ambiguous_and_unclued_bindings_do_not_fall_back() {
    let ports = [
        port("/dev/ttyUSB0", Some("SER-1"), None),
        port("/dev/ttyUSB1", Some("SER-1"), None),
        port("/dev/ttyUSB2", Some("SER-2"), None),
    ];
    for bound in [
        binding(None, None),
        binding(Some("SER-9"), None),
        binding(None, Some("pci-0:9")),
    ] {
        let error = bound.locate(&ports).unwrap_err().to_string();
        assert!(error.contains("not found"), "{error}");
    }
    let error = binding(Some("SER-1"), None)
        .locate(&ports)
        .unwrap_err()
        .to_string();
    assert!(error.contains("ambiguous"), "{error}");
}

#[test]
fn mini_finds_the_bound_native_usb_after_renumbering() {
    let old = usb_port("/dev/ttyACM0", JTAG_VID, JTAG_PID, Some(MAC), Some("old"));
    let bound = Binding::new(MAC.into(), Some(&old));
    let mut ports = [
        usb_port(
            "/dev/ttyACM0",
            JTAG_VID,
            JTAG_PID,
            Some("02:aa:bb:cc:dd:02"),
            Some("old"),
        ),
        port("/dev/ttyUSB0", Some(MAC), None),
        usb_port(
            "/dev/ttyACM7",
            JTAG_VID,
            JTAG_PID,
            Some("02:AA:BB:CC:DD:01"),
            Some("new"),
        ),
    ];
    assert_eq!(
        native_usb(&ports, None, Some(&bound)).unwrap().name,
        "/dev/ttyACM7"
    );
    assert!(native_usb(&ports[..2], None, Some(&bound)).is_err());
    assert!(
        native_usb(&ports[2..], None, None)
            .unwrap_err()
            .to_string()
            .contains("--port")
    );
    ports[0] = old;
    assert!(
        native_usb(&ports, None, Some(&bound))
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
}

#[test]
fn mini_checks_the_serial_even_when_the_adapter_matches_by_location() {
    let mut mini = usb_port("/dev/ttyACM3", JTAG_VID, JTAG_PID, None, Some("socket"));
    let bound = Binding::new(MAC.into(), Some(&mini));
    for serial in [None, Some(""), Some("02:aa:bb:cc:dd:02")] {
        mini.usb.serial_number = serial.map(Into::into);
        assert!(native_usb(std::slice::from_ref(&mini), None, Some(&bound)).is_err());
    }
    mini.usb.serial_number = Some(MAC.into());
    assert!(native_usb(&[mini], None, Some(&bound)).is_ok());
}

#[test]
fn mini_explicit_port_resolves_ambiguity_but_still_checks_usb_and_mac() {
    let dir = TempDir::new();
    let path = dir.0.join("ttyACM1");
    fs::write(&path, []).unwrap();
    let name = path.to_str().unwrap();
    let canonical = path.canonicalize().unwrap();
    let mini = usb_port(
        canonical.to_str().unwrap(),
        JTAG_VID,
        JTAG_PID,
        Some(MAC),
        None,
    );
    let bound = Binding::new(MAC.into(), Some(&mini));
    let mut ports = [mini, usb_port("other", JTAG_VID, JTAG_PID, Some(MAC), None)];
    assert!(native_usb(&ports, None, Some(&bound)).is_err());
    assert!(native_usb(&ports, Some(name), Some(&bound)).is_ok());
    assert!(native_usb(&ports, Some(name), None).is_ok());
    ports[0].usb.serial_number = Some("02:aa:bb:cc:dd:02".into());
    assert!(native_usb(&ports, Some(name), Some(&bound)).is_err());
    ports[0] = port(canonical.to_str().unwrap(), Some(MAC), None);
    assert!(native_usb(&ports, Some(name), Some(&bound)).is_err());
}

#[test]
fn mac_and_chip_checks_reject_mismatch_or_wrong_id() {
    let bound = binding(Some("SER-1"), None);
    bound.verify("02:AA:BB:CC:DD:01").unwrap();
    let error = bound.verify("02:AA:BB:CC:DD:02").unwrap_err().to_string();
    assert!(error.contains("refusing operation"), "{error}");
    let id = u32::from(Chip::Esp32p4.id());
    check_chip(Some(id)).unwrap();
    for bad in [None, Some(id.wrapping_add(1))] {
        let error = check_chip(bad).unwrap_err().to_string();
        assert!(error.contains("ESP32-P4 ROM chip ID"), "{error}");
    }
}

#[test]
fn binding_path_rejects_traversal() {
    let root = Path::new("/tmp/workspace");
    assert_eq!(
        binding_path(root, "board-1_A").unwrap(),
        root.join(".p4flash/board-1_A.toml")
    );
    for bad in ["", "..", "../x", "a/b", "a\\b", "a.toml", "a b", "a:b", "é"] {
        assert!(binding_path(root, bad).is_err(), "{bad:?}");
    }
}

#[test]
fn listen_finds_split_banner_and_rejects_partial_banner() {
    let mut banner = io::Cursor::new(b"boot ESP-R")
        .chain(io::Cursor::new(b"OM:es"))
        .chain(io::Cursor::new(b"p32p4 ready"));
    assert!(listen(&mut banner, Duration::from_secs(1)).unwrap());
    let mut none = io::Cursor::new(b"ESP-ROM:esp32").chain(io::Cursor::new(b"ESP-ROM:esp32s3"));
    assert!(!listen(&mut none, Duration::from_secs(1)).unwrap());
}

#[test]
fn choose_auto_selects_unique_matching_console() {
    let uart = [port("/dev/ttyUSB0", None, None)];
    assert_eq!(
        choose(&uart, None, Console::Uart, None).unwrap().name,
        "/dev/ttyUSB0"
    );
    let jtag = [usb_port("/dev/ttyACM0", JTAG_VID, JTAG_PID, None, None)];
    assert_eq!(
        choose(&jtag, None, Console::UsbSerialJtag, None)
            .unwrap()
            .name,
        "/dev/ttyACM0"
    );
}

#[test]
fn choose_rejects_without_terminal_when_selection_is_needed() {
    let empty: [Port; 0] = [];
    let error = choose(&empty, None, Console::Uart, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("no USB serial port found"), "{error}");

    let unknown = [usb_port("/dev/ttyACM0", VID, PID + 1, None, None)];
    let error = choose(&unknown, None, Console::Uart, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot select"), "{error}");

    for (ports, console) in [
        (
            vec![usb_port("/dev/ttyACM0", JTAG_VID, JTAG_PID, None, None)],
            Console::Uart,
        ),
        (
            vec![port("/dev/ttyUSB0", None, None)],
            Console::UsbSerialJtag,
        ),
        (
            vec![
                port("/dev/ttyUSB0", Some("SER-1"), None),
                port("/dev/ttyUSB1", Some("SER-2"), None),
            ],
            Console::Uart,
        ),
        (
            vec![
                usb_port("/dev/ttyACM0", JTAG_VID, JTAG_PID, Some("SER-1"), None),
                usb_port("/dev/ttyACM1", JTAG_VID, JTAG_PID, Some("SER-2"), None),
            ],
            Console::UsbSerialJtag,
        ),
    ] {
        let error = choose(&ports, None, console, None).unwrap_err().to_string();
        assert!(error.contains("cannot select"), "{error}");
    }

    let ports = [port("/dev/ttyUSB0", Some("SER-1"), None)];
    let missing = binding(Some("SER-9"), None);
    let error = choose(&ports, Some(&missing), Console::Uart, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot select"), "{error}");

    let ambiguous = binding(Some("SER-1"), None);
    let duplicates = [
        port("/dev/ttyUSB0", Some("SER-1"), None),
        port("/dev/ttyUSB1", Some("SER-1"), None),
    ];
    let error = choose(&duplicates, Some(&ambiguous), Console::Uart, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot select"), "{error}");
}

#[test]
fn choose_retries_until_valid_number() {
    let ports = [
        usb_port("/dev/ttyUSB0", 0x10, 0x20, Some("SER-1"), None),
        usb_port("/dev/ttyUSB1", 0x10, 0x21, Some("SER-2"), None),
    ];
    let mut input = io::Cursor::new(b"junk\n0\n3\n 2 \n");
    let chosen = choose(&ports, None, Console::Uart, Some(&mut input)).unwrap();
    assert_eq!(chosen.name, "/dev/ttyUSB1");
}

#[test]
fn choose_cancels_on_empty_line_or_eof() {
    let ports = [
        port("/dev/ttyUSB0", Some("SER-1"), None),
        port("/dev/ttyUSB1", Some("SER-2"), None),
    ];
    for text in [&b"\n"[..], &b"   \n"[..], &b"0\n\n"[..], &b""[..]] {
        let mut input = io::Cursor::new(text);
        let error = choose(&ports, None, Console::Uart, Some(&mut input))
            .unwrap_err()
            .to_string();
        assert!(error.contains("cancelled"), "{error}");
    }
}

#[test]
fn choose_binding_unique_match_skips_prompt() {
    let ports = [
        port("/dev/ttyUSB0", Some("SER-2"), Some("pci-0:2")),
        port("/dev/ttyUSB1", Some("SER-1"), Some("pci-0:1")),
    ];
    let bound = binding(Some("SER-1"), Some("pci-0:1"));
    let chosen = choose(&ports, Some(&bound), Console::Uart, None).unwrap();
    assert_eq!(chosen.name, "/dev/ttyUSB1");
}

#[test]
fn store_creates_binding_then_ignores_unchanged_port() {
    let dir = TempDir::new();
    let file = dir.0.join("nested").join("board.toml");
    let chosen = port("/dev/ttyUSB0", Some("SER-1"), Some("pci-0:1"));
    assert!(Binding::store(&file, None, MAC.into(), Some(&chosen)).unwrap());
    let saved = read_binding(&file).unwrap();
    assert_eq!(saved, binding(Some("SER-1"), Some("pci-0:1")));
    let text = fs::read_to_string(&file).unwrap();
    assert!(!Binding::store(&file, Some(&saved), MAC.into(), Some(&chosen)).unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn store_without_usb_port_keeps_mac_only() {
    let dir = TempDir::new();
    let file = dir.0.join("board.toml");
    assert!(Binding::store(&file, None, MAC.into(), None).unwrap());
    let saved = read_binding(&file).unwrap();
    assert_eq!(
        saved,
        Binding {
            mac: MAC.into(),
            vid: None,
            pid: None,
            serial: None,
            location: None,
        }
    );
    let text = fs::read_to_string(&file).unwrap();
    assert!(!Binding::store(&file, Some(&saved), MAC.into(), None).unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn store_rejects_conflicting_first_and_stale_writes() {
    let dir = TempDir::new();
    let file = dir.0.join("board.toml");
    let chosen = port("/dev/ttyUSB1", Some("SER-9"), None);
    let incumbent = binding(Some("SER-2"), None);
    let text = toml::to_string(&incumbent).unwrap();
    fs::write(&file, &text).unwrap();
    let error = Binding::store(&file, None, MAC.into(), Some(&chosen))
        .unwrap_err()
        .to_string();
    assert!(error.contains("binding changed"), "{error}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);

    let mine = binding(Some("SER-1"), Some("pci-0:1"));
    let concurrent = binding(Some("SER-3"), None);
    let text = toml::to_string(&concurrent).unwrap();
    fs::write(&file, &text).unwrap();
    let error = Binding::store(&file, Some(&mine), MAC.into(), Some(&chosen))
        .unwrap_err()
        .to_string();
    assert!(error.contains("binding changed"), "{error}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);

    let missing = dir.0.join("missing.toml");
    assert!(Binding::store(&missing, Some(&mine), MAC.into(), Some(&chosen)).is_err());
    assert!(!missing.exists());
}

#[test]
fn store_rejects_mac_change_without_modifying_file() {
    let dir = TempDir::new();
    let file = dir.0.join("board.toml");
    let old = binding(Some("SER-1"), Some("pci-0:1"));
    let text = format!("# keep\n{}", toml::to_string(&old).unwrap());
    fs::write(&file, &text).unwrap();
    let moved = port("/dev/ttyUSB0", Some("SER-1"), Some("pci-0:2"));
    let error = Binding::store(&file, Some(&old), "02:aa:bb:cc:dd:02".into(), Some(&moved))
        .unwrap_err()
        .to_string();
    assert!(error.contains("refusing operation"), "{error}");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn store_relocates_only_clued_ports() {
    let dir = TempDir::new();
    let file = dir.0.join("board.toml");
    let old = binding(Some("SER-1"), Some("pci-0:1"));
    fs::write(&file, format!("# keep\n{}", toml::to_string(&old).unwrap())).unwrap();
    let moved = port("/dev/ttyUSB1", Some("SER-1"), Some("pci-0:2"));
    assert!(Binding::store(&file, Some(&old), MAC.into(), Some(&moved)).unwrap());
    let updated = read_binding(&file).unwrap();
    assert_eq!(updated, binding(Some("SER-1"), Some("pci-0:2")));

    let text = fs::read_to_string(&file).unwrap();
    assert!(!Binding::store(&file, Some(&updated), MAC.into(), Some(&moved)).unwrap());
    let unclued = port("/dev/ttyUSB0", None, None);
    assert!(!Binding::store(&file, Some(&updated), MAC.into(), Some(&unclued)).unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), text);

    let path_file = dir.0.join("path.toml");
    let path_old = binding(None, Some("pci-0:1"));
    fs::write(&path_file, toml::to_string(&path_old).unwrap()).unwrap();
    let path_moved = port("/dev/ttyUSB9", None, Some("pci-0:3"));
    assert!(Binding::store(&path_file, Some(&path_old), MAC.into(), Some(&path_moved)).unwrap());
    assert_eq!(
        read_binding(&path_file).unwrap(),
        binding(None, Some("pci-0:3"))
    );
}

#[cfg(unix)]
#[test]
fn mini_course_publishes_only_the_sealed_profile() {
    use settings::course::{Credentials, Profile};
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let file = binding_path(&dir.0, "spotpear-mini").unwrap();
    let bound = binding(Some(MAC), None);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, toml::to_string(&bound).unwrap()).unwrap();
    let user = Credentials::new("student", "example password").unwrap();
    let profile = Profile::wrap(&[9; 32], &user).unwrap();
    let path = file.with_file_name(mini_profile::COURSE);
    assert!(mini_profile::save_course(&file, &binding(None, None), &profile).is_err());
    assert!(!path.exists());
    mini_profile::save_course(&file, &bound, &profile).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(mini_profile::save_course(&file, &bound, &profile).is_err());
    assert_eq!(fs::read(&path).unwrap(), profile.record());
}
