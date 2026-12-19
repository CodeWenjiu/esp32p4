//! USB metadata locates candidates; only a ROM response identifies the chip.
use std::{
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use espflash::{
    connection::{Connection, ResetAfterOperation, ResetBeforeOperation},
    target::Chip,
};
use miette::{Context, IntoDiagnostic, Result, ensure};
use serde::{Deserialize, Serialize};
use serialport::{SerialPortType, UsbPortInfo};

use crate::workspace::board::valid_board_name;

#[cfg(test)]
mod tests;

const DIRECTORY: &str = ".p4flash";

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
    input: Option<&mut dyn io::BufRead>,
) -> Result<&'a Port> {
    ensure!(
        !ports.is_empty(),
        "no USB UART found; connect UART-DEBUG or specify --port"
    );
    if let Some(bound) = binding {
        match bound.locate(ports) {
            Ok(port) => return Ok(port),
            Err(err) => eprintln!("{err}"),
        }
    } else if let [port] = ports
        && (port.usb.vid, port.usb.pid) == (0x1a86, 0x7523)
    {
        return Ok(port);
    }
    let input = input.ok_or_else(|| {
        miette::miette!("cannot select UART-DEBUG automatically; use --port or ESPFLASH_PORT")
    })?;
    eprintln!("Select a trusted UART-DEBUG port (unverified; flash/probe will reset it):");
    for (index, port) in ports.iter().enumerate() {
        eprintln!("  {}) {port}", index + 1);
    }
    loop {
        eprint!("Port [1-{}], Enter to cancel: ", ports.len());
        let mut line = String::new();
        input.read_line(&mut line).into_diagnostic()?;
        let line = line.trim();
        ensure!(!line.is_empty(), "UART selection cancelled");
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
    let port = choose(&ports, binding, interactive.then_some(&mut stdin))?;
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
            Some(serial) if !serial.is_empty() => port.usb.serial_number.as_deref() == Some(serial),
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
    let chip = Chip::Esp32p4;
    Ok((chip.revision(rom)?, chip.mac_address(rom)?))
}

// No stub, SPI initialization or partition access is necessary to identify a P4.
fn identify(port: &Port) -> Result<()> {
    eprintln!("{}: resetting into ROM download mode", port.name);
    let serial = serialport::new(&port.name, 115200)
        .open_native()
        .into_diagnostic()?;
    let mut rom = Connection::new(
        serial,
        port.usb.clone(),
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::DefaultReset,
        115200,
    );
    rom.begin()?;
    let identity = read_identity(&mut rom);
    let reset = rom.reset();
    let ((major, minor), mac) = identity?;
    reset?;
    println!("{}: ESP32-P4 v{major}.{minor} MAC {mac}", port.name);
    Ok(())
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
