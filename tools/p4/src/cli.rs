use std::{num::NonZeroU32, path::PathBuf, time::Duration};

use clap::{Args, Parser, Subcommand, ValueEnum};
use miette::{Result, ensure};
use wireless::provision::{self, Frame, SdioTiming};

use crate::{combo, devices, wifi::Check, workspace, workspace::board::Hardware};

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;

#[derive(Parser)]
#[command(
    bin_name = "just p4",
    about = "Build, inspect and deploy ESP32-P4 firmware"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Trusted serial port (UART bridge or native USB). Does not bypass MAC verification.
    #[arg(long, global = true, env = "ESPFLASH_PORT", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub port: Option<String>,
    /// Download baud; the application UART stays at 115200.
    #[arg(long, global = true, env = "ESPFLASH_BAUD", default_value_t = 921600)]
    pub baud: u32,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List boards, packages, visible applications and aliases.
    Boards,
    /// List USB serial ports without opening them unless explicitly requested.
    Devices {
        /// Reset the selected device into ROM and read chip identity (requires --port).
        #[arg(long, conflicts_with = "listen_ms")]
        identify: bool,
        /// Listen for a boot banner without requesting reset (requires --port).
        #[arg(long)]
        listen_ms: Option<NonZeroU32>,
    },
    /// Forget a local MAC binding when replacing a board. No hardware access.
    Unbind { board: String },
    /// Verify local SiFli af8bdb4a U02C files and simulate combo boot offline.
    ComboCheck {
        /// Directory containing eight U02C .h files or eight same-named .bin files.
        dir: PathBuf,
    },
    /// Build one firmware target or report an existing ELF.
    Build(BuildCommand),
    /// Check the local image without touching hardware.
    Check(CheckCommand),
    /// Reset a v1.3 P4, run the verified Mini v1 SRAM target, then reset back to Flash (requires --port).
    Ram {
        board: String,
        app: String,
        #[arg(long)]
        release: bool,
    },
    /// Write the factory application, verify and reset, without monitoring.
    Flash(FlashCommand),
    /// Flash and monitor. Without --capture-ms: interactive defmt, or a 10 s boot test for mini-v1.
    Run {
        #[command(flatten)]
        flash: FlashCommand,
        #[command(flatten)]
        capture: Capture,
    },
    /// Reset and check chip, flash and partition layout without writing.
    Probe {
        #[command(flatten)]
        device: Device,
        #[command(flatten)]
        capture: Capture,
    },
    /// Listen for defmt or mini-v1 USB text without requesting reset (default 15000 ms).
    Monitor {
        #[command(flatten)]
        device: Device,
        #[command(flatten)]
        capture: Capture,
    },
    /// Reset and provision Wi-Fi on the running firmware, without flashing.
    Wifi(Credentials),
    /// Reset, provision Wi-Fi and check connectivity (default: board self-check).
    Net {
        #[command(flatten)]
        credentials: Credentials,
        #[command(flatten)]
        options: Network,
    },
    /// Reset into the installed BLE example or UI. Passive scan unless --inspect or --peer is set.
    Ble {
        #[command(flatten)]
        target: Diagnostic,
        /// Only connect to this exact public:AA:BB:CC:DD:EE:FF or random:... address.
        #[arg(long)]
        peer: Option<String>,
        /// Read the running firmware configuration without scanning or HCI commands.
        #[arg(long, conflicts_with_all = ["peer", "cold_combo", "sdio_coant_base"])]
        inspect: bool,
        /// Cold start only after a module power cycle. Supply the authorized combo-check directory (eight .h or eight .bin files).
        #[arg(long, requires = "sdio_coant_base")]
        cold_combo: Option<PathBuf>,
        /// Confirm SDIO COANT (mode 5, port 1, power 0x6f2f) and known post-patch settings base (0x...); never use a preflight guess.
        #[arg(long, requires = "cold_combo", value_parser = parse_settings_base)]
        sdio_coant_base: Option<u32>,
    },
    /// Reset into virtual BLE. With --app combo-virtual, also scan real Wi-Fi.
    BleVirtual(Diagnostic),
    /// Reset into the installed coprocessor diagnostic example without flashing.
    Coprocessor {
        #[command(flatten)]
        target: Diagnostic,
        /// Request a single passive channel survey on warm Wi-Fi firmware; no credentials.
        #[arg(long)]
        survey: bool,
    },
    /// Reset the P4 and run an SDIO diagnostic without provisioning Wi-Fi.
    Sdio {
        #[command(flatten)]
        target: Diagnostic,
        #[command(subcommand)]
        command: Sdio,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    board: Option<String>,
    app: Option<String>,
    elf: Option<PathBuf>,
    release: bool,
}

#[derive(Args)]
pub(crate) struct LocalSource {
    /// Board name. Required unless using --elf.
    #[arg(required_unless_present = "elf")]
    board: Option<String>,
    /// Alias, bin:NAME or example:NAME (default: firmware).
    app: Option<String>,
    /// Use an existing ELF instead of building the selected application.
    #[arg(long, conflicts_with_all = ["app", "release"])]
    elf: Option<PathBuf>,
    #[arg(long)]
    release: bool,
}

impl From<LocalSource> for Source {
    fn from(value: LocalSource) -> Self {
        Self {
            board: value.board,
            app: value.app,
            elf: value.elf,
            release: value.release,
        }
    }
}

#[derive(Args)]
pub(crate) struct BuildCommand {
    #[command(flatten)]
    source: LocalSource,
}

impl BuildCommand {
    pub fn source(self) -> Source {
        self.source.into()
    }

    pub fn run(self) -> Result<()> {
        println!("{}", self.source().build()?.display());
        Ok(())
    }
}

#[derive(Args)]
pub(crate) struct CheckCommand {
    #[command(flatten)]
    source: LocalSource,
    /// Auto uses a RAM stub for mini-v1 (required) or apps of at least 128 KiB.
    #[arg(long, value_enum, env = "P4FLASH_MODE", default_value = "auto")]
    flash_mode: FlashMode,
}

impl CheckCommand {
    pub fn source(self) -> (Source, FlashMode) {
        (self.source.into(), self.flash_mode)
    }
}

#[derive(Args)]
pub(crate) struct SourceArgs {
    /// Board name, used to verify its bound MAC.
    board: String,
    /// Alias, bin:NAME or example:NAME (default: firmware).
    app: Option<String>,
    /// Use an existing ELF instead of building.
    #[arg(long, conflicts_with_all = ["app", "release"])]
    elf: Option<PathBuf>,
    #[arg(long)]
    release: bool,
}

impl From<SourceArgs> for Source {
    fn from(value: SourceArgs) -> Self {
        Self {
            board: Some(value.board),
            app: value.app,
            elf: value.elf,
            release: value.release,
        }
    }
}

#[derive(Args)]
pub(crate) struct Device {
    #[command(flatten)]
    source: SourceArgs,
}

impl Device {
    fn request(self, action: Action, capture: Option<Capture>) -> Result<Request> {
        let request = Request::new(action, self.source.into());
        match capture {
            Some(options) => request.capture(options),
            None => Ok(request),
        }
    }
}

#[derive(Args)]
pub(crate) struct FlashCommand {
    #[command(flatten)]
    source: SourceArgs,
    /// Auto uses a RAM stub for mini-v1 (required) or apps of at least 128 KiB.
    #[arg(long, value_enum, env = "P4FLASH_MODE", default_value = "auto")]
    flash_mode: FlashMode,
}

impl FlashCommand {
    fn request(self, action: Action, capture: Option<Capture>) -> Result<Request> {
        let request = Request {
            mode: self.flash_mode,
            ..Request::new(action, self.source.into())
        };
        match capture {
            Some(options) => request.capture(options),
            None => Ok(request),
        }
    }
}

impl Source {
    pub fn is_workspace_build(&self, board: &str) -> bool {
        self.elf.is_none() && self.board.as_deref() == Some(board)
    }

    pub fn resolve(&self) -> Result<(PathBuf, Option<PathBuf>, Hardware)> {
        let Some(board) = &self.board else {
            let elf = self
                .elf
                .clone()
                .ok_or_else(|| miette::miette!("specify a board or --elf"))?;
            return Ok((elf, None, Hardware::default()));
        };
        let catalog = workspace::catalog()?;
        let hardware = catalog.hardware(board)?;
        let elf = if let Some(path) = &self.elf {
            path.clone()
        } else {
            let target = catalog.resolve(board, self.app.as_deref().unwrap_or("firmware"))?;
            workspace::build(target, self.release)?
        };
        Ok((
            elf,
            Some(devices::binding_path(&catalog.root, board)?),
            hardware,
        ))
    }

    pub fn build(&self) -> Result<PathBuf> {
        Ok(self.resolve()?.0)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum FlashMode {
    #[default]
    Auto,
    Rom,
    Stub,
}

#[derive(Default, Args)]
pub(crate) struct Capture {
    #[arg(long)]
    capture_ms: Option<NonZeroU32>,
    /// Stop on this literal substring, failing if not seen before the deadline.
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    expect: Option<String>,
}

#[derive(Args)]
pub(crate) struct Diagnostic {
    board: String,
    /// Application hosting the diagnostic (ble, ble-virtual, coprocessor, otherwise wifi).
    #[arg(long, global = true)]
    app: Option<String>,
    #[arg(long, global = true, conflicts_with_all = ["app", "release"])]
    elf: Option<PathBuf>,
    #[arg(long, global = true)]
    release: bool,
    #[arg(long, global = true)]
    capture_ms: Option<NonZeroU32>,
}

#[derive(Args)]
pub(crate) struct Credentials {
    #[command(flatten)]
    target: Diagnostic,
    #[arg(env = "WIFI_SSID", hide_env_values = true)]
    ssid: Option<String>,
    /// Visible in argv and shell history. Omit to prompt securely.
    password: Option<String>,
}

#[derive(Args)]
pub(crate) struct Network {
    /// Repeat the selected check (1–30; default 1, LAN 5, benchmark 10).
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=30))]
    rounds: Option<u8>,
    /// Check the board from Linux via ARP, ping, UDP and TCP.
    #[arg(long, group = "mode")]
    lan: bool,
    /// Benchmark UDP/TCP round trips from Linux.
    #[arg(long, group = "mode")]
    bench: bool,
    /// HTTP GET instead of self-check (default: 5 MiB from Cloudflare).
    #[arg(long, group = "mode", num_args = 0..=1, default_missing_value = "http://speed.cloudflare.com/__down?bytes=5242880", conflicts_with = "rounds")]
    download: Option<String>,
    #[arg(long, conflicts_with = "mode")]
    http_host: Option<String>,
    #[arg(long, conflicts_with = "mode")]
    ntp_host: Option<String>,
    /// SDIO clock in MHz for self-check and download.
    #[arg(long, value_parser = ["20", "40"], conflicts_with_all = ["lan", "bench"])]
    sdio: Option<String>,
}

impl Network {
    fn check(self) -> Result<(Check, u32)> {
        if self.lan {
            return Ok((Check::Lan(self.rounds.unwrap_or(5)), 45_000));
        }
        if self.bench {
            return Ok((Check::Bench(self.rounds.unwrap_or(10)), 45_000));
        }
        let high = self.sdio.as_deref() == Some("40");
        if let Some(url) = self.download {
            let frame = provision::download_targets(&url, high).ok_or_else(|| {
                miette::miette!("expected http://host[:port]/path, up to 64 bytes")
            })?;
            return Ok((Check::Board(frame), 180_000));
        }
        let http = self.http_host.as_deref().unwrap_or("example.com");
        let ntp = self.ntp_host.as_deref().unwrap_or("time.cloudflare.com");
        let rounds = self.rounds.unwrap_or(1);
        let frame = match (high, rounds) {
            (true, _) => provision::high_speed_targets(http, ntp, rounds),
            (false, 1) => provision::targets(http, ntp),
            (false, _) => provision::stress_targets(http, ntp, rounds),
        }
        .ok_or_else(|| miette::miette!("self-check targets must be DNS names up to 32 ASCII bytes, without scheme, port or path"))?;
        let ms = if rounds == 1 {
            90_000
        } else {
            60_000 * (1 + u32::from(rounds))
        };
        Ok((Check::Board(frame), ms))
    }
}

#[derive(Subcommand)]
pub(crate) enum Sdio {
    /// Restart F1 and verify the running FullMAC. Interrupts Wi-Fi.
    Reset,
    /// Exercise SDIO RX using passive scans.
    Timing {
        #[arg(long, default_value_t = SdioTiming::HIGH_SPEED.mhz)]
        mhz: u8,
        #[arg(long)]
        phase: Option<u8>,
        #[arg(long, default_value_t = SdioTiming::HIGH_SPEED.divider)]
        divider: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Check,
    Ram,
    Flash,
    Run,
    Probe,
    Monitor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Provision {
    Wifi {
        ssid: String,
        password: Option<String>,
        check: Option<Check>,
    },
    Sdio(Frame),
    Ble(Frame),
    BleCold(Frame, PathBuf),
    BleVirtual,
    Coprocessor {
        survey: bool,
    },
}

fn parse_settings_base(value: &str) -> Result<u32, String> {
    let base = value
        .strip_prefix("0x")
        .filter(|digits| digits.len() <= 8 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|digits| u32::from_str_radix(digits, 16).ok());
    use wireless::aic8800::boot::combo::{SDIO_REFERENCE, SdioConfig};
    base.filter(|&v| SdioConfig::new(v, SDIO_REFERENCE).is_some())
        .ok_or_else(|| "expected a confirmed, aligned hexadecimal settings base (0x...)".into())
}

fn ble_frame(inspect: bool, peer: Option<&str>, settings: Option<u32>) -> Result<Frame> {
    use provision::BleRequest;
    let invalid =
        || miette::miette!("expected public:AA:BB:CC:DD:EE:FF or random:AA:BB:CC:DD:EE:FF");
    let request = if inspect {
        BleRequest::Inspect
    } else if let Some(peer) = peer {
        let mut parts = peer.split(':');
        let random = match parts.next() {
            Some("public") => false,
            Some("random") => true,
            _ => return Err(invalid()),
        };
        let mut address = [0; 6];
        for byte in &mut address {
            let part = parts.next().ok_or_else(invalid)?;
            if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            *byte = u8::from_str_radix(part, 16).map_err(|_| invalid())?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        BleRequest::Connect { random, address }
    } else {
        BleRequest::Scan
    };
    match settings {
        Some(base) => request.encode_combo(base),
        None => request.encode(),
    }
    .ok_or_else(invalid)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub source: Source,
    pub action: Action,
    pub mode: FlashMode,
    pub duration: Option<Duration>,
    pub expect: Option<String>,
    pub provision: Option<Provision>,
}

impl Request {
    pub fn check(source: Source, mode: FlashMode) -> Self {
        Self {
            mode,
            ..Self::new(Action::Check, source)
        }
    }

    fn new(action: Action, source: Source) -> Self {
        Self {
            source,
            action,
            mode: FlashMode::Auto,
            duration: None,
            expect: None,
            provision: None,
        }
    }

    fn capture(mut self, options: Capture) -> Result<Self> {
        self.duration = options
            .capture_ms
            .map(|n| Duration::from_millis(n.get().into()))
            .or(self.duration);
        ensure!(
            options.expect.is_none() || self.duration.is_some(),
            "--expect requires --capture-ms"
        );
        self.expect = options.expect;
        Ok(self)
    }

    fn diagnostic(target: Diagnostic, default_ms: u32, provision: Provision) -> Self {
        let source = Source {
            board: Some(target.board),
            app: target.app.or_else(|| {
                Some(
                    match provision {
                        Provision::Ble(_) | Provision::BleCold(_, _) => "ble",
                        Provision::BleVirtual => "ble-virtual",
                        Provision::Coprocessor { .. } => "coprocessor",
                        _ => "wifi",
                    }
                    .into(),
                )
            }),
            elf: target.elf,
            release: target.release,
        };
        let ms = target.capture_ms.map_or(default_ms, NonZeroU32::get);
        Self {
            duration: Some(Duration::from_millis(ms.into())),
            provision: Some(provision),
            ..Self::new(Action::Probe, source)
        }
    }

    fn wifi(credentials: Credentials, network: Option<Network>) -> Result<Self> {
        let Credentials {
            target,
            ssid,
            password,
        } = credentials;
        let ssid = ssid.unwrap_or_default();
        ensure!(
            (1..=32).contains(&ssid.len()),
            "specify a 1–32 byte SSID or set WIFI_SSID"
        );
        let (check, ms) = match network {
            Some(net) => {
                let (check, ms) = net.check()?;
                (Some(check), ms)
            }
            None => (None, 30_000),
        };
        Ok(Self::diagnostic(
            target,
            ms,
            Provision::Wifi {
                ssid,
                password: password.filter(|p| !p.is_empty()),
                check,
            },
        ))
    }

    pub fn use_stub(&self, size: u32) -> bool {
        // The initial stub upload is at 115200 baud even when the transfer is faster.
        matches!(self.action, Action::Check | Action::Flash | Action::Run)
            && match self.mode {
                FlashMode::Auto => size >= 128 * 1024,
                FlashMode::Rom => false,
                FlashMode::Stub => true,
            }
    }
}

impl Command {
    pub fn request(self) -> Result<Request> {
        match self {
            Self::Check(command) => {
                let (source, mode) = command.source();
                Ok(Request::check(source, mode))
            }
            Self::Ram {
                board,
                app,
                release,
            } => Ok(Request::new(
                Action::Ram,
                Source {
                    board: Some(board),
                    app: Some(app),
                    elf: None,
                    release,
                },
            )),
            Self::Flash(command) => command.request(Action::Flash, None),
            Self::Run { flash, capture } => flash.request(Action::Run, Some(capture)),
            Self::Probe { device, capture } => device.request(Action::Probe, Some(capture)),
            Self::Monitor {
                device,
                mut capture,
            } => {
                if capture.capture_ms.is_none() {
                    capture.capture_ms =
                        Some(NonZeroU32::new(15_000).expect("15000 fits in NonZeroU32"));
                }
                device.request(Action::Monitor, Some(capture))
            }
            Self::Wifi(credentials) => Request::wifi(credentials, None),
            Self::Ble {
                target,
                peer,
                inspect,
                cold_combo,
                sdio_coant_base,
            } => {
                let frame = ble_frame(inspect, peer.as_deref(), sdio_coant_base)?;
                Ok(match cold_combo {
                    Some(dir) => {
                        Request::diagnostic(target, 65_000, Provision::BleCold(frame, dir))
                    }
                    None => Request::diagnostic(target, 35_000, Provision::Ble(frame)),
                })
            }
            Self::BleVirtual(target) => {
                Ok(Request::diagnostic(target, 35_000, Provision::BleVirtual))
            }
            Self::Coprocessor { target, survey } => {
                let ms = if survey { 20_000 } else { 10_000 };
                Ok(Request::diagnostic(
                    target,
                    ms,
                    Provision::Coprocessor { survey },
                ))
            }
            Self::Net {
                credentials,
                options,
            } => Request::wifi(credentials, Some(options)),
            Self::Sdio { target, command } => {
                let (frame, ms) = match command {
                    Sdio::Reset => (provision::sdio_reset(), 15_000),
                    Sdio::Timing {
                        mhz,
                        phase,
                        divider,
                    } => {
                        let high = SdioTiming::HIGH_SPEED;
                        let phase = phase.unwrap_or(if mhz == high.mhz { high.phase } else { 0 });
                        let frame = SdioTiming {
                            mhz,
                            phase,
                            divider,
                        }
                        .encode()
                        .ok_or_else(|| {
                            miette::miette!(
                                "SDIO timing: 20 MHz phase 0 or 40 MHz phase 0–3; divider 2 or 4"
                            )
                        })?;
                        (frame, 30_000)
                    }
                };
                Ok(Request::diagnostic(target, ms, Provision::Sdio(frame)))
            }
            _ => Err(miette::miette!("expected a firmware operation")),
        }
    }
}

impl Cli {
    pub fn run(self) -> Result<()> {
        match self.command {
            Command::Boards => {
                print!("{}", workspace::catalog()?.list());
                Ok(())
            }
            Command::Devices {
                identify,
                listen_ms,
            } => devices::inspect(
                &workspace::catalog()?.root,
                self.port.as_deref(),
                identify,
                listen_ms,
            ),
            Command::Unbind { board } => devices::unbind(&workspace::catalog()?.root, &board),
            Command::ComboCheck { dir } => combo::run(&dir),
            Command::Build(build) => build.run(),
            Command::Ram { .. } if self.port.is_none() => Err(miette::miette!(
                "ram requires an explicit --port or ESPFLASH_PORT"
            )),
            command => crate::execute(command.request()?, self.port, self.baud),
        }
    }
}
