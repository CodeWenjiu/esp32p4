//! USB metadata locates candidates; only a ROM response identifies the chip.
use std::{
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use espflash::{
    connection::{Connection, ResetAfterOperation, ResetBeforeOperation},
    flasher::Flasher,
    target::Chip,
};
use miette::{Context, IntoDiagnostic, Result, ensure};
use serde::{Deserialize, Serialize};
use serialport::{SerialPortType, UsbPortInfo};

use crate::workspace::board::{Console, valid_board_name};

#[cfg(unix)]
pub(crate) mod mini_course;
#[cfg(unix)]
pub(crate) mod mini_course_check;
#[cfg(unix)]
pub(crate) mod mini_key_status;
#[cfg(unix)]
pub(crate) mod mini_profile;
#[cfg(unix)]
pub(crate) mod mini_setup;

#[cfg(test)]
mod tests;

const DIRECTORY: &str = ".p4flash";
const NATIVE_USB: (u16, u16) = (0x303a, 0x1001);

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    mac: String,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<String>,
    location: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Port {
    name: String,
    usb: UsbPortInfo,
    location: Option<String>,
}

fn ports() -> Result<Vec<Port>> {
    let mut ports: Vec<_> = serialport::available_ports()
        .into_diagnostic()?
        .into_iter()
        .filter_map(|p| {
            let SerialPortType::UsbPort(usb) = p.port_type else {
                return None;
            };
            Some(Port {
                name: p.port_name,
                usb,
                location: None,
            })
        })
        .collect();
    // Linux by-path includes the USB interface, unlike a bridge serial number.
    if let Ok(links) = fs::read_dir("/dev/serial/by-path") {
        for link in links.flatten() {
            let Ok(tty) = link.path().canonicalize() else {
                continue;
            };
            if let Some(port) = ports.iter_mut().find(|p| Path::new(&p.name) == tty) {
                let name = link.file_name().to_string_lossy().into_owned();
                if port.location.as_ref().is_none_or(|old| name < *old) {
                    port.location = Some(name);
                }
            }
        }
    }
    ports.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ports)
}

pub(super) fn binding_path(root: &Path, board: &str) -> Result<PathBuf> {
    ensure!(valid_board_name(board), "invalid board name");
    Ok(root.join(DIRECTORY).join(format!("{board}.toml")))
}

fn lookup<'a>(ports: &'a [Port], name: &str) -> Result<&'a Port> {
    let path = fs::canonicalize(name).into_diagnostic()?;
    ports
        .iter()
        .find(|p| Path::new(&p.name) == path)
        .ok_or_else(|| miette::miette!("not a listed USB serial port: {name}"))
}

impl std::fmt::Display for Port {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {:04x}:{:04x} serial={:?} path={:?}",
            self.name, self.usb.vid, self.usb.pid, self.usb.serial_number, self.location
        )
    }
}

fn choose<'a>(
    ports: &'a [Port],
    binding: Option<&Binding>,
    console: Console,
    input: Option<&mut dyn io::BufRead>,
) -> Result<&'a Port> {
    let label = match console {
        Console::Uart => "UART-DEBUG",
        Console::UsbSerialJtag => "USB Serial/JTAG",
    };
    ensure!(
        !ports.is_empty(),
        "no USB serial port found; connect {label} or specify --port"
    );
    if let Some(bound) = binding {
        match bound.locate(ports) {
            Ok(port) => return Ok(port),
            Err(err) => eprintln!("{err}"),
        }
    } else if let [port] = ports {
        let expected = match console {
            Console::Uart => (0x1a86, 0x7523),
            Console::UsbSerialJtag => NATIVE_USB,
        };
        if (port.usb.vid, port.usb.pid) == expected {
            return Ok(port);
        }
    }
    let input = input.ok_or_else(|| {
        miette::miette!("cannot select {label} automatically; use --port or ESPFLASH_PORT")
    })?;
    eprintln!("Select a trusted {label} port (unverified; flash/probe will reset it):");
    for (index, port) in ports.iter().enumerate() {
        eprintln!("  {}) {port}", index + 1);
    }
    loop {
        eprint!("Port [1-{}], Enter to cancel: ", ports.len());
        let mut line = String::new();
        input.read_line(&mut line).into_diagnostic()?;
        let line = line.trim();
        ensure!(!line.is_empty(), "port selection cancelled");
        if let Ok(index) = line.parse::<usize>()
            && (1..=ports.len()).contains(&index)
        {
            return Ok(&ports[index - 1]);
        }
    }
}

pub(super) fn select(
    explicit: Option<&str>,
    binding: Option<&Binding>,
    console: Console,
) -> Result<(String, Option<Port>)> {
    if let Some(name) = explicit {
        // An explicitly selected UART may have no USB metadata at all.
        let adapter = ports()
            .ok()
            .and_then(|ports| lookup(&ports, name).ok().cloned());
        return Ok((name.to_owned(), adapter));
    }
    let ports = ports()?;
    let mut stdin = io::stdin().lock();
    let interactive = stdin.is_terminal() && io::stderr().is_terminal();
    let port = choose(&ports, binding, console, interactive.then_some(&mut stdin))?;
    Ok((port.name.clone(), Some(port.clone())))
}

// Never hold the cache lock during UART I/O or user input.
fn lock_directory(file: &Path) -> Result<fs::File> {
    let dir = fs::File::open(file.parent().expect("binding directory")).into_diagnostic()?;
    dir.lock().into_diagnostic()?;
    Ok(dir)
}

impl Binding {
    fn new(mac: String, port: Option<&Port>) -> Self {
        Self {
            mac,
            vid: port.map(|p| p.usb.vid),
            pid: port.map(|p| p.usb.pid),
            serial: port.and_then(|p| p.usb.serial_number.clone()),
            location: port.and_then(|p| p.location.clone()),
        }
    }

    pub(super) fn load(file: Option<&Path>) -> Result<Option<Self>> {
        let Some(file) = file else { return Ok(None) };
        Self::read(file)
    }

    fn read(path: &Path) -> Result<Option<Self>> {
        let text = match fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result.into_diagnostic()?,
        };
        let binding = toml::from_str(&text)
            .into_diagnostic()
            .wrap_err_with(|| format!("invalid binding: {}", path.display()))?;
        Ok(Some(binding))
    }

    fn matches(&self, port: &Port) -> bool {
        if (self.vid, self.pid) != (Some(port.usb.vid), Some(port.usb.pid)) {
            return false;
        }
        match self.serial.as_deref() {
            Some(serial) if !serial.is_empty() => {
                port.usb.serial_number.as_deref().is_some_and(|s| {
                    s == serial
                        || ((port.usb.vid, port.usb.pid) == NATIVE_USB
                            && serial.eq_ignore_ascii_case(&self.mac)
                            && s.eq_ignore_ascii_case(serial))
                })
            }
            _ => self.location.is_some() && self.location == port.location,
        }
    }

    fn locate<'a>(&self, ports: &'a [Port]) -> Result<&'a Port> {
        let mut found = ports.iter().filter(|p| self.matches(p));
        match (found.next(), found.next()) {
            (Some(port), None) => Ok(port),
            (None, _) => Err(miette::miette!(
                "bound adapter not found; specify --port for {}",
                self.mac
            )),
            _ => Err(miette::miette!(
                "ambiguous bound adapter; specify --port for {}",
                self.mac
            )),
        }
    }

    fn store(
        file: &Path,
        previous: Option<&Self>,
        mac: String,
        port: Option<&Port>,
    ) -> Result<bool> {
        fs::create_dir_all(file.parent().expect("binding directory")).into_diagnostic()?;
        let _lock = lock_directory(file)?;
        ensure!(
            Self::read(file)?.as_ref() == previous,
            "binding changed during device identification; retry the operation"
        );
        let updated = Self::new(mac, port);
        if let Some(old) = previous {
            old.verify(&updated.mac)?;
            if old == &updated || !port.is_some_and(|p| updated.matches(p)) {
                return Ok(false);
            }
        }
        let data = toml::to_string(&updated).into_diagnostic()?;
        let tmp = file.with_extension(format!("tmp-{}", std::process::id()));
        let mut output = fs::File::create_new(&tmp).into_diagnostic()?;
        if let Err(err) = output
            .write_all(data.as_bytes())
            .and_then(|()| fs::rename(&tmp, file))
        {
            let _ = fs::remove_file(tmp);
            return Err(err).into_diagnostic();
        }
        Ok(true)
    }

    pub(super) fn verify(&self, actual: &str) -> Result<()> {
        ensure!(
            self.mac.eq_ignore_ascii_case(actual),
            "expected bound ESP32-P4 {}, got {actual}; refusing operation",
            self.mac
        );
        Ok(())
    }
}

pub(super) fn remember(
    file: &Path,
    previous: Option<&Binding>,
    mac: String,
    port: Option<&Port>,
) -> Result<()> {
    if Binding::store(file, previous, mac, port)? {
        eprintln!("saved verified device: {}", file.display());
    }
    Ok(())
}

fn list(root: &Path, ports: &[Port]) -> Result<()> {
    println!("USB serial candidates (not opened; identities unverified):");
    for p in ports {
        println!("{p}");
    }
    let entries = match fs::read_dir(root.join(DIRECTORY)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result.into_diagnostic()?,
    };
    for entry in entries {
        let path = entry.into_diagnostic()?.path();
        if path.extension().is_none_or(|s| s != "toml") {
            continue;
        }
        let Some(board) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if valid_board_name(board)
            && let Some(binding) = Binding::read(&path)?
        {
            let candidate = binding
                .locate(ports)
                .map(|p| p.name.as_str())
                .unwrap_or("missing or ambiguous");
            println!(
                "binding {board}: expected MAC {}, candidate: {candidate}",
                binding.mac
            );
        }
    }
    Ok(())
}

fn listen(reader: &mut impl Read, duration: Duration) -> Result<bool> {
    const BANNER: &[u8] = b"ESP-ROM:esp32p4";
    let start = Instant::now();
    let mut buf = [0; 256];
    let mut matched = 0;
    while start.elapsed() < duration {
        let len = match reader.read(&mut buf) {
            Ok(0) => break,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            result => result.into_diagnostic()?,
        };
        for &byte in &buf[..len] {
            if byte == BANNER[matched] {
                matched += 1;
                if matched == BANNER.len() {
                    return Ok(true);
                }
            } else {
                matched = usize::from(byte == BANNER[0]);
            }
        }
    }
    Ok(false)
}

pub(super) fn check_chip(id: Option<u32>) -> Result<()> {
    ensure!(
        id == Some(u32::from(Chip::Esp32p4.id())),
        "expected ESP32-P4 ROM chip ID, received {id:?}"
    );
    Ok(())
}

pub(super) fn read_identity(rom: &mut Connection) -> Result<((u32, u32), String)> {
    let info = rom.security_info(false)?;
    check_chip(info.chip_id)?;
    crate::flash::check_security(info.flags, info.flash_crypt_cnt)?;
    read_revision_and_mac(rom)
}

// Call after verifying the chip ID and security state with the active loader.
// Read both fields again, rather than using Flasher's cached revision.
pub(super) fn read_revision_and_mac(connection: &mut Connection) -> Result<((u32, u32), String)> {
    let chip = Chip::Esp32p4;
    Ok((chip.revision(connection)?, chip.mac_address(connection)?))
}

// Keep one physical port open from ROM identification through reset.
fn open_rom(port: &Port) -> Result<(Connection, impl Read)> {
    eprintln!("{}: resetting into ROM download mode", port.name);
    let serial = serialport::new(&port.name, 115200)
        .timeout(Duration::from_millis(50))
        .open_native()
        .into_diagnostic()?;
    let rom = Connection::new(
        serial.try_clone_native().into_diagnostic()?,
        port.usb.clone(),
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::DefaultReset,
        115200,
    );
    Ok((rom, serial))
}

fn reset_after_probe<T>(mut rom: Connection, result: Result<T>) -> Result<T> {
    match rom.reset() {
        Ok(()) => result,
        Err(err) => match result {
            Ok(_) => Err(err.into()),
            Err(cause) => Err(cause).wrap_err(format!("reset also failed: {err}")),
        },
    }
}

// Identity and SRAM probes do not need SPI initialization or a stub.
fn with_rom<T>(
    port: &Port,
    action: impl FnOnce(&mut Connection, &mut dyn Read) -> Result<T>,
) -> Result<T> {
    let (mut rom, mut serial) = open_rom(port)?;
    let result = (|| {
        rom.begin()?;
        rom.set_timeout(Duration::from_secs(2))?;
        action(&mut rom, &mut serial)
    })();
    reset_after_probe(rom, result)
}

fn identify(port: &Port) -> Result<()> {
    let ((major, minor), mac) = with_rom(port, |rom, _| read_identity(rom))?;
    println!("{}: ESP32-P4 v{major}.{minor} MAC {mac}", port.name);
    Ok(())
}

// Mini operations may reset the board or send credentials. Never fall back
// to another port, even if it is the only attached USB device.
fn native_usb<'a>(
    ports: &'a [Port],
    name: Option<&str>,
    binding: Option<&Binding>,
) -> Result<&'a Port> {
    let port = match name {
        Some(name) => lookup(ports, name)?,
        None => binding
            .ok_or_else(|| miette::miette!("unbound Mini requires --port or ESPFLASH_PORT"))?
            .locate(ports)?,
    };
    ensure!(
        (port.usb.vid, port.usb.pid) == NATIVE_USB,
        "expected native USB Serial/JTAG (303a:1001)"
    );
    if let Some(binding) = binding {
        binding.verify(usb_serial(port)?)?;
    }
    Ok(port)
}

pub(super) fn with_usb_rom(
    name: Option<&str>,
    binding: Option<&Binding>,
    action: impl FnOnce(&mut Connection, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    with_rom(native_usb(&ports()?, name, binding)?, action)
}

fn usb_serial(port: &Port) -> Result<&str> {
    port.usb
        .serial_number
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| miette::miette!("missing native USB serial number"))
}

pub(super) fn listen_usb(
    name: Option<&str>,
    binding: Option<&Binding>,
) -> Result<impl serialport::SerialPort + use<>> {
    let ports = ports()?;
    let port = native_usb(&ports, name, binding)?;
    usb_serial(port)?;
    serialport::new(&port.name, 115200)
        .preserve_dtr_on_open()
        .open_native()
        .into_diagnostic()
}

// A failed preflight must leave download mode. After preflight the caller owns
// the connection and must not request a boot if a write or verification fails.
pub(super) fn checked_usb_flash<T>(
    name: Option<&str>,
    binding: Option<&Binding>,
    use_stub: bool,
    check: impl FnOnce(&mut Flasher, &str, &Port) -> Result<T>,
) -> Result<(Flasher, T)> {
    let ports = ports()?;
    let port = native_usb(&ports, name, binding)?;
    let serial = usb_serial(port)?.to_ascii_lowercase();
    // try_connect performs ROM sync and SPI detection itself. Keep the
    // connection even on failure so the board can leave download mode.
    let (rom, _reader) = open_rom(port)?;
    let mut device =
        match Flasher::try_connect(rom, use_stub, false, false, Some(Chip::Esp32p4), None) {
            Ok(device) => device,
            Err(failure) => {
                let (err, rom) = *failure;
                return reset_after_probe(rom, Err(err.into()));
            }
        };
    match check(&mut device, &serial, port) {
        Ok(value) => Ok((device, value)),
        Err(err) => reset_after_probe(device.into_connection(), Err(err)),
    }
}

pub(super) fn unbind(root: &Path, board: &str) -> Result<()> {
    let file = binding_path(root, board)?;
    let _lock = lock_directory(&file)?;
    fs::remove_file(file).into_diagnostic()?;
    println!("removed local binding for {board}");
    Ok(())
}

pub(super) fn inspect(
    root: &Path,
    port: Option<&str>,
    query: bool,
    listen_ms: Option<std::num::NonZeroU32>,
) -> Result<()> {
    let ports = ports()?;
    if !query && listen_ms.is_none() {
        return list(root, &ports);
    }
    let name =
        port.ok_or_else(|| miette::miette!("specify a trusted --port; will not scan UARTs"))?;
    let port = lookup(&ports, name)?;
    if let Some(ms) = listen_ms {
        let mut serial = serialport::new(&port.name, 115200)
            .preserve_dtr_on_open()
            .timeout(Duration::from_millis(25))
            .open_native()
            .into_diagnostic()?;
        let seen = listen(&mut serial, Duration::from_millis(ms.get().into()))?;
        println!(
            "{name}: {}",
            if seen {
                "ESP32-P4 boot banner (unverified)"
            } else {
                "unknown (no P4 banner)"
            }
        );
        return Ok(());
    }
    identify(port)
}
