use std::{num::NonZeroU32, path::PathBuf, time::Duration};

use clap::{Args, Parser, Subcommand, ValueEnum};
use miette::{Result, ensure};

use crate::workspace::{
    self,
    board::{Hardware, Test},
};

mod radio;
pub(crate) use radio::Provision;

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
    /// Override automatic port selection without bypassing identity checks.
    /// An unbound v1.3 Mini requires an explicit port.
    #[arg(long, global = true, env = "ESPFLASH_PORT", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub port: Option<String>,
    /// Loader baud; the application UART stays at 115200.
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
    /// Reset the bound Mini v1.3 and check KEY5 configuration via ROM.
    ///
    /// Only reads status flags. No key data, Flash access or eFuse programming.
    /// Resets back to normal boot afterwards, disconnecting Wi-Fi.
    #[cfg(unix)]
    MiniKeyStatus,
    /// Save a bound Mini's Wi-Fi export in .p4flash/ (listen only, no ROM MAC check).
    ///
    /// Automatically selects the uniquely bound Mini. Checks the USB serial
    /// without resetting the device or verifying its ROM MAC.
    #[cfg(unix)]
    MiniProfile {
        /// Maximum wait for the export button in milliseconds.
        #[arg(long, default_value = "60000")]
        capture_ms: NonZeroU32,
    },
    /// Seal one course account on a trusted, bound Mini over direct USB.
    ///
    /// Automatically selects the uniquely bound Mini. Press Enter at the hidden
    /// course password prompt for the UCAS default. Then enable enrollment on
    /// the Mini screen. The USB link carries plaintext. No reset or ROM MAC
    /// check. Saves only the envelope.
    #[cfg(unix)]
    MiniCourse {
        /// Maximum wait for the board's on-screen confirmation in milliseconds.
        #[arg(long, default_value = "60000")]
        capture_ms: NonZeroU32,
    },
    /// Check the iClass time endpoint from this computer using the Mini's TLS and HTTP code.
    ///
    /// No USB access, saved profile or attendance submission.
    #[cfg(unix)]
    MiniCourseCheck {
        /// Check one login instead. Enter credentials at a trusted terminal.
        #[arg(long)]
        login: bool,
        /// Log in once and verify the session by reading today's timetable. No details are printed.
        #[arg(long, conflicts_with = "login")]
        schedule: bool,
    },
    /// Verify local SiFli af8bdb4a U02C files and simulate combo boot offline.
    ComboCheck {
        /// Directory containing eight U02C .h files or eight same-named .bin files.
        dir: PathBuf,
    },
    /// Build one firmware target or report an existing ELF.
    Build(BuildCommand),
    /// Check the local image without touching hardware.
    Check(CheckCommand),
    /// Reset, verify the installed workspace image and run its test without writing Flash.
    Test {
        board: String,
        /// Alias, bin:NAME or example:NAME (default: firmware).
        app: Option<String>,
        #[arg(long)]
        release: bool,
    },
    /// Reset a v1.3 P4, run the verified Mini v1 SRAM target, then reset back to Flash.
    Ram {
        board: String,
        app: String,
        #[arg(long)]
        release: bool,
    },
    /// Write the factory application, verify and reset, without monitoring.
    Flash(FlashCommand),
    /// Flash and monitor. Without --capture-ms: interactive defmt, or 10 s of logs for mini-v1.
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
    #[command(flatten)]
    Radio(radio::Command),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    board: Option<String>,
    app: Option<String>,
    elf: Option<PathBuf>,
    release: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub elf: PathBuf,
    pub binding: Option<PathBuf>,
    pub hardware: Hardware,
    pub test: Option<Test>,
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
        Request::with_options(action, self.source.into(), FlashMode::Auto, capture)
    }
}

#[derive(Args)]
pub(crate) struct FlashCommand {
    #[command(flatten)]
    source: SourceArgs,
    /// Auto uses a RAM stub for mini-v1 (required) or apps of at least 128 KiB.
    #[arg(long, value_enum, env = "P4FLASH_MODE", default_value = "auto")]
    flash_mode: FlashMode,
    /// Configure local credentials for spotpear-mini ui --release.
    ///
    /// By default, prompt for both Wi-Fi and course credentials.
    /// Press Enter at the course password prompt for the UCAS default.
    /// This installation uses a software key and starts without an unlock prompt.
    /// Anyone who can read the device's Flash can recover the credentials.
    #[arg(long, requires = "release", conflicts_with = "elf")]
    local_setup: bool,
    /// Keep this verified Mini's local Wi-Fi settings and prompt only for the course account.
    #[arg(long, requires = "local_setup")]
    keep_wifi: bool,
    /// Keep this verified Mini's local Wi-Fi settings and course account without prompting.
    #[arg(long, requires = "local_setup", conflicts_with = "keep_wifi")]
    keep_setup: bool,
}

impl FlashCommand {
    fn request(self, action: Action, capture: Option<Capture>) -> Result<Request> {
        let mut request =
            Request::with_options(action, self.source.into(), self.flash_mode, capture)?;
        if self.local_setup {
            ensure!(
                request.source.is_workspace_build("spotpear-mini")
                    && matches!(
                        request.source.app.as_deref(),
                        Some("ui" | "bin:spotpear-mini-ui")
                    ),
                "--local-setup requires spotpear-mini ui --release"
            );
            ensure!(
                request.mode != FlashMode::Rom,
                "--local-setup requires the Mini RAM stub"
            );
            request.local_setup = true;
            request.keep_wifi = self.keep_wifi;
            request.keep_setup = self.keep_setup;
        }
        Ok(request)
    }
}

impl Source {
    pub fn is_mini_ext(&self) -> bool {
        self.is_workspace_build("spotpear-mini") && self.app.as_deref() == Some("mini-ext")
    }

    pub fn is_workspace_build(&self, board: &str) -> bool {
        self.elf.is_none() && self.board.as_deref() == Some(board)
    }

    pub fn resolve(&self) -> Result<Resolved> {
        let Some(board) = &self.board else {
            let elf = self
                .elf
                .clone()
                .ok_or_else(|| miette::miette!("specify a board or --elf"))?;
            return Ok(Resolved {
                elf,
                binding: None,
                hardware: Hardware::default(),
                test: None,
            });
        };
        let catalog = workspace::catalog()?;
        let hardware = catalog.hardware(board)?;
        let binding = Some(crate::devices::binding_path(&catalog.root, board)?);
        let (elf, test) = if let Some(path) = &self.elf {
            (path.clone(), None)
        } else {
            let target = catalog.resolve(board, self.app.as_deref().unwrap_or("firmware"))?;
            (workspace::build(target, self.release)?, target.test.clone())
        };
        Ok(Resolved {
            elf,
            binding,
            hardware,
            test,
        })
    }

    pub fn build(&self) -> Result<PathBuf> {
        Ok(self.resolve()?.elf)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Check,
    Ram,
    Test,
    Flash,
    Run,
    Probe,
    Monitor,
}

impl Action {
    pub fn updates(self) -> bool {
        matches!(self, Self::Flash | Self::Run)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub source: Source,
    pub action: Action,
    pub mode: FlashMode,
    pub local_setup: bool,
    pub keep_wifi: bool,
    pub keep_setup: bool,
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
            local_setup: false,
            keep_wifi: false,
            keep_setup: false,
            duration: None,
            expect: None,
            provision: None,
        }
    }

    fn with_options(
        action: Action,
        source: Source,
        mode: FlashMode,
        capture: Option<Capture>,
    ) -> Result<Self> {
        let request = Self {
            mode,
            ..Self::new(action, source)
        };
        match capture {
            Some(options) => request.capture(options),
            None => Ok(request),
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
            Self::Test {
                board,
                app,
                release,
            } => Ok(Request::new(
                Action::Test,
                Source {
                    board: Some(board),
                    app,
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
            Self::Radio(command) => command.request(),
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
            } => crate::devices::inspect(
                &workspace::catalog()?.root,
                self.port.as_deref(),
                identify,
                listen_ms,
            ),
            Command::Unbind { board } => {
                crate::devices::unbind(&workspace::catalog()?.root, &board)
            }
            #[cfg(unix)]
            Command::MiniKeyStatus => crate::devices::mini_key_status::run(self.port.as_deref()),
            #[cfg(unix)]
            Command::MiniProfile { capture_ms } => crate::devices::mini_profile::run(
                self.port.as_deref(),
                Duration::from_millis(capture_ms.get().into()),
            ),
            #[cfg(unix)]
            Command::MiniCourse { capture_ms } => crate::devices::mini_course::run(
                self.port.as_deref(),
                Duration::from_millis(capture_ms.get().into()),
            ),
            #[cfg(unix)]
            Command::MiniCourseCheck { login, schedule } => {
                crate::devices::mini_course_check::run(login, schedule)
            }
            Command::ComboCheck { dir } => crate::diagnostics::combo::run(&dir),
            Command::Build(build) => build.run(),
            command => crate::deploy::execute(command.request()?, self.port, self.baud),
        }
    }
}
