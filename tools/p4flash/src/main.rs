//! ESPP4-A application updater. No erase-all, arbitrary offsets or persistent provisioning.

use std::{
    fs,
    io::{self, IsTerminal},
    num::NonZeroU32,
    path::PathBuf,
    time::{Duration, Instant},
};

use clap::{Parser, ValueEnum};
use espflash::{
    cli::{self, ConnectArgs, MonitorConfigArgs, monitor::parser::esp_defmt::EspDefmt},
    flasher::{FlashData, FlashSettings, FlashSize, Flasher, SpiAttachParams},
    image_format::{
        Metadata, Segment,
        idf::{IdfBootloaderFormat, check_idf_bootloader},
    },
    target::{Chip, ProgressCallbacks, XtalFrequency},
};
use md5::{Digest, Md5};
use miette::{Context, IntoDiagnostic, Result, ensure};
use serialport::{SerialPortInfo, SerialPortType};

mod capture;
mod lan;
mod net_check;
#[cfg(test)]
mod tests;
mod wifi;

const MIN_REV: u16 = 300;
const FLASH: FlashSize = FlashSize::_16Mb;
const TABLE: u32 = 0x8000;
const FACTORY: u32 = 0x10000;
const FACTORY_SIZE: usize = 0xfa0000;
// Heuristic for UART-DEBUG: the initial stub upload is still at 115200 baud.
const STUB_THRESHOLD: u32 = 128 * 1024;

#[derive(Clone, Copy, ValueEnum)]
enum FlashMode {
    Auto,
    Rom,
    Stub,
}

#[derive(Clone, Copy, ValueEnum)]
enum Action {
    /// Inspect the local ELF without opening a serial port.
    Check,
    /// Reset the board and verify chip, flash and partition table without writing.
    Probe,
    /// Write the factory application, verify, reset and monitor defmt.
    Flash,
    /// Capture UART0 on a running board without requesting a reset (requires --capture-ms).
    Monitor,
}

#[derive(Parser)]
#[command(about = "ESPP4-A 16 MiB factory app updater (UART ROM or RAM stub)")]
struct Args {
    #[arg(value_enum)]
    action: Action,
    elf: PathBuf,
    /// UART-DEBUG device. Defaults to a lone CH340X USB serial port (1a86:7523).
    #[arg(long, env = "ESPFLASH_PORT", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    port: Option<String>,
    #[arg(long, env = "ESPFLASH_BAUD", default_value_t = 921600)]
    baud: u32,
    /// Flash transport (also previewed by check). Probe always uses the ROM.
    #[arg(long, value_enum, env = "P4FLASH_MODE", default_value = "auto")]
    flash_mode: FlashMode,
    /// Exit after resetting the board instead of starting the defmt monitor.
    #[arg(long, conflicts_with = "capture_ms")]
    no_monitor: bool,
    /// Capture decoded logs without a TTY for this many milliseconds after reset or attach.
    #[arg(long, required_if_eq("action", "monitor"))]
    capture_ms: Option<NonZeroU32>,
    /// Stop on this literal log substring; fail if absent at the capture deadline.
    #[arg(long, requires = "capture_ms", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    expect: Option<String>,
    /// Probe only: send a volatile WPA2 profile over trusted UART.
    #[arg(long, requires = "capture_ms")]
    wifi_ssid: Option<String>,
    /// WPA2 passphrase (visible in argv and shell history). Omit for a hidden prompt.
    #[arg(long, requires = "wifi_ssid")]
    wifi_password: Option<String>,
    /// Linux: check the board's LAN neighbor, ping and UDP/TCP replies for 1–30 rounds.
    #[arg(long, requires = "wifi_ssid", conflicts_with = "expect", value_parser = clap::value_parser!(u8).range(1..=30))]
    net_check: Option<u8>,
    /// Linux: benchmark the board's LAN UDP/TCP round trips for 1–30 rounds.
    #[arg(long, requires = "wifi_ssid", conflicts_with_all = ["expect", "net_check"], value_parser = clap::value_parser!(u8).range(1..=30))]
    bench: Option<u8>,
    /// Probe only: have the board check gateway, DNS, HTTP and NTP over Wi-Fi.
    #[arg(long, requires = "wifi_ssid", conflicts_with_all = ["expect", "net_check", "bench", "reset_sdio"])]
    self_check: bool,
    /// Repeat the board self-check for 2–30 rounds; pass only if every round passes.
    #[arg(long, requires = "self_check", value_parser = clap::value_parser!(u8).range(2..=30))]
    stress: Option<u8>,
    /// Probe self-check or download: use SDIO 40 MHz high-speed transfers.
    #[arg(long)]
    sdio_high_speed: bool,
    /// Probe only: explicitly HTTP GET an http:// URL over TCP using the board's Wi-Fi link.
    #[arg(
        long,
        value_name = "URL",
        requires_all = ["wifi_ssid", "capture_ms"],
        conflicts_with_all = [
            "self_check",
            "stress",
            "http_host",
            "ntp_host",
            "net_check",
            "bench",
            "reset_sdio",
            "sdio_timing",
            "sdio_phase",
            "sdio_divider",
            "expect",
            "no_monitor"
        ]
    )]
    download: Option<String>,
    /// HTTP HEAD host for --self-check (default: example.com).
    #[arg(long, requires = "self_check")]
    http_host: Option<String>,
    /// NTP host for --self-check (default: time.cloudflare.com).
    #[arg(long, requires = "self_check")]
    ntp_host: Option<String>,
    /// Probe only: ask aic8800_boot to restart SDIO F1 and verify the running FullMAC.
    #[arg(long, requires = "capture_ms", conflicts_with = "wifi_ssid")]
    reset_sdio: bool,
    /// Probe only: stress F1 RX with passive scans at 20 or 40 MHz.
    #[arg(long, value_name = "MHZ", requires = "capture_ms")]
    sdio_timing: Option<u8>,
    /// SDIO sampling phase (0–3, default 1 at 40 MHz; only 0 at 20 MHz).
    #[arg(long, requires = "sdio_timing")]
    sdio_phase: Option<u8>,
    /// PLL160M module divider (2 or 4, default 4).
    #[arg(long, requires = "sdio_timing")]
    sdio_divider: Option<u8>,
}

impl Args {
    fn use_stub(&self, app_size: u32) -> bool {
        if !matches!(self.action, Action::Flash | Action::Check) {
            return false;
        }
        match self.flash_mode {
            FlashMode::Auto => app_size >= STUB_THRESHOLD,
            FlashMode::Rom => false,
            FlashMode::Stub => true,
        }
    }

    fn diagnostics(&self) -> Result<Option<wifi::Check>> {
        if let Some(url) = &self.download {
            let targets = wireless::provision::download_targets(url, self.sdio_high_speed)
                .ok_or_else(|| {
                    miette::miette!("download URL must be http://host[:port]/path, up to 64 bytes")
                })?;
            Ok(Some(wifi::Check::Board(targets)))
        } else if self.self_check {
            let http = self.http_host.as_deref().unwrap_or("example.com");
            let ntp = self.ntp_host.as_deref().unwrap_or("time.cloudflare.com");
            let targets = if self.sdio_high_speed {
                wireless::provision::high_speed_targets(http, ntp, self.stress.unwrap_or(1))
            } else {
                match self.stress {
                    Some(rounds) => wireless::provision::stress_targets(http, ntp, rounds),
                    None => wireless::provision::targets(http, ntp),
                }
            }
            .ok_or_else(|| miette::miette!("self-check targets must be DNS names up to 32 ASCII bytes, without scheme, port or path"))?;
            Ok(Some(wifi::Check::Board(targets)))
        } else if let Some(rounds) = self.bench {
            Ok(Some(wifi::Check::Bench(rounds)))
        } else {
            Ok(self.net_check.map(wifi::Check::Lan))
        }
    }

    fn sdio_frame(&self) -> Result<Option<wireless::provision::Frame>> {
        if self.reset_sdio {
            return Ok(Some(wireless::provision::sdio_reset()));
        }
        self.sdio_timing
            .map(|mhz| {
                let high = wireless::provision::SdioTiming::HIGH_SPEED;
                wireless::provision::SdioTiming {
                    mhz,
                    phase: self
                        .sdio_phase
                        .unwrap_or(if mhz == high.mhz { high.phase } else { 0 }),
                    divider: self.sdio_divider.unwrap_or(high.divider),
                }
                .encode()
                .ok_or_else(|| {
                    miette::miette!(
                        "SDIO timing: 20 MHz phase 0 or 40 MHz phase 0–3; divider 2 or 4"
                    )
                })
            })
            .transpose()
    }

    fn validate(&self) -> Result<Option<wifi::Check>> {
        ensure!(
            !matches!(self.action, Action::Check) || self.capture_ms.is_none(),
            "check is local only; use flash, probe or monitor with --capture-ms"
        );
        // A clap conflict can waive another flag's `requires` (for example
        // --self-check requires --wifi-ssid). Check mode exclusivity here.
        if self.download.is_some() {
            ensure!(
                self.wifi_ssid.is_some() && self.capture_ms.is_some(),
                "--download requires --wifi-ssid and --capture-ms"
            );
        }
        if self.sdio_high_speed {
            ensure!(
                self.wifi_ssid.is_some() && self.self_check != self.download.is_some(),
                "--sdio-high-speed requires --wifi-ssid and --self-check or --download"
            );
        }
        if self.sdio_timing.is_some() {
            ensure!(
                !self.reset_sdio && self.wifi_ssid.is_none(),
                "--sdio-timing cannot be combined with Wi-Fi provisioning or --reset-sdio"
            );
        }
        if self.reset_sdio || self.sdio_timing.is_some() {
            ensure!(
                matches!(self.action, Action::Probe) && self.expect.is_none(),
                "SDIO diagnostics require probe and a fixed completion marker; omit --expect"
            );
        }
        if let Some(ssid) = &self.wifi_ssid {
            ensure!(
                matches!(self.action, Action::Probe),
                "--wifi-ssid is only valid for probe"
            );
            ensure!((1..=32).contains(&ssid.len()), "SSID must be 1–32 bytes");
        }

        ensure!(
            !self.no_monitor || matches!(self.action, Action::Flash),
            "--no-monitor applies only to flash"
        );
        self.diagnostics()
    }
}

// Build espflash's non-exhaustive argument types without exposing its erase,
// reset or chip overrides to the runner.
#[derive(Parser)]
struct Transport {
    #[command(flatten)]
    connect: ConnectArgs,
    #[command(flatten)]
    monitor: MonitorConfigArgs,
}

struct Image<'a> {
    app: Segment<'a>,
    table: Segment<'a>,
    min_rev: u16,
}

fn image(elf: &Vec<u8>) -> Result<Image<'_>> {
    let metadata = Metadata::from_bytes(Some(elf));
    ensure!(
        metadata.chip_name() == Some("esp32p4"),
        "expected an ESP32-P4 esp-hal ELF"
    );
    check_idf_bootloader(elf)?;
    let min_rev = metadata.min_chip_revision().unwrap_or(0).max(MIN_REV);
    let settings = FlashSettings::new(None, Some(FLASH), None);
    let data = FlashData::new(
        settings,
        min_rev,
        None,
        Chip::Esp32p4,
        XtalFrequency::_40Mhz,
    );
    let format = IdfBootloaderFormat::new(elf, &data, None, None, None, None)?;
    let segments: Vec<_> = format.flash_segments().collect();
    let [_boot, table, app] = segments
        .try_into()
        .map_err(|_| miette::miette!("unexpected image layout"))?;
    check_layout(table.addr, table.data().len(), app.addr, app.data().len())?;
    Ok(Image {
        app,
        table,
        min_rev,
    })
}

fn check_layout(table: u32, table_len: usize, app: u32, app_len: usize) -> Result<()> {
    ensure!(
        table == TABLE && (1..=4096).contains(&table_len),
        "unexpected partition table"
    );
    ensure!(
        app == FACTORY && (1..=FACTORY_SIZE).contains(&app_len),
        "application outside factory partition"
    );
    Ok(())
}

fn check_security(flags: u32, crypt_count: u8) -> Result<()> {
    // GET_SECURITY_INFO: secure boot (bit 0), secure download (bit 2).
    ensure!(
        flags & 0b101 == 0 && crypt_count.count_ones().is_multiple_of(2),
        "secure boot, secure download or encrypted flash is not supported"
    );
    Ok(())
}

fn preflight(device: &mut Flasher, image: &Image<'_>, progress: &Progress) -> Result<()> {
    ensure!(
        !device.secure_download_mode(),
        "secure download mode is not supported"
    );
    let security = device.security_info()?;
    check_security(security.flags, security.flash_crypt_cnt)?;
    device.verify_minimum_revision(image.min_rev)?;
    let info = device.device_info()?;
    ensure!(
        info.chip == Chip::Esp32p4 && info.flash_size == FLASH,
        "expected ESP32-P4 with 16 MiB flash"
    );
    if let Some((major, minor)) = info.revision {
        progress.log(format_args!(
            "ESP32-P4 v{major}.{minor}, 16 MiB flash; checking partition table"
        ));
    }
    let actual = device.checksum_md5(TABLE, image.table.size())?;
    ensure!(
        Md5::digest(image.table.data())[..] == actual.to_be_bytes(),
        "partition table differs from the expected 16 MiB factory layout; refusing to write"
    );
    Ok(())
}

struct Progress {
    start: Instant,
    bar: Option<cli::EspflashProgress>,
}

impl Progress {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            bar: None,
        }
    }

    fn log(&self, message: impl std::fmt::Display) {
        eprintln!("[{:>5} ms] {message}", self.start.elapsed().as_millis());
    }
}

impl ProgressCallbacks for Progress {
    fn init(&mut self, addr: u32, total: usize) {
        self.log(format_args!("writing {total} blocks at {addr:#x}"));
        if io::stderr().is_terminal() {
            let mut bar = cli::EspflashProgress::default();
            bar.init(addr, total);
            bar.update(0);
            self.bar = Some(bar);
        }
    }
    fn update(&mut self, current: usize) {
        if let Some(bar) = &mut self.bar {
            bar.update(current);
        } else if current.is_multiple_of(128) {
            self.log(format_args!("{current} blocks written"));
        }
    }
    fn verifying(&mut self) {
        if let Some(bar) = &mut self.bar {
            bar.verifying();
        } else {
            self.log("verifying application MD5");
        }
    }
    fn finish(&mut self, skipped: bool) {
        if let Some(mut bar) = self.bar.take() {
            bar.finish(skipped);
        }
        self.log(if skipped {
            "application unchanged"
        } else {
            "application verified"
        });
    }
}

fn write_app(
    connection: &mut espflash::connection::Connection,
    app: Segment<'_>,
    use_stub: bool,
    progress: &mut Progress,
) -> Result<()> {
    let mut target = Chip::Esp32p4.flash_target(SpiAttachParams::default(), use_stub, true, true);
    target.begin(connection)?;
    target.write_segment(connection, app, progress)?;
    // Finalize the stub without rebooting. On ROM, espflash 4.7's FLASH_END
    // can fail after a verified write (esp-rs/espflash#1119). Reset below instead.
    if use_stub {
        target.finish(connection, false)?;
    }
    Ok(())
}

fn auto_port(ports: Vec<SerialPortInfo>) -> Result<String> {
    let mut usb = ports.into_iter().filter_map(|port| match port.port_type {
        SerialPortType::UsbPort(info) => Some((port.port_name, info.vid, info.pid)),
        _ => None,
    });
    match (usb.next(), usb.next()) {
        (Some((name, 0x1a86, 0x7523)), None) => Ok(name),
        (None, _) => Err(miette::miette!(
            "no USB serial port found; connect UART-DEBUG or set ESPFLASH_PORT or --port"
        )),
        (Some((name, vid, pid)), None) => Err(miette::miette!(
            "{name} ({vid:04x}:{pid:04x}) is not the expected UART-DEBUG adapter (1a86:7523); set ESPFLASH_PORT or --port"
        )),
        _ => Err(miette::miette!(
            "multiple USB serial ports found; select UART-DEBUG with ESPFLASH_PORT or --port"
        )),
    }
}

fn transport(port: &str, baud: u32, use_stub: bool) -> Result<Transport> {
    ensure!(baud >= 115200, "baud must be at least 115200");
    let mut transport = Transport::try_parse_from([
        "p4flash",
        "--chip",
        "esp32p4",
        "--port",
        port,
        "--baud",
        &baud.to_string(),
        "--non-interactive",
        "--log-format",
        "defmt",
        "--monitor-baud",
        "115200",
    ])
    .into_diagnostic()?;
    transport.connect.no_stub = !use_stub;
    Ok(transport)
}

fn main() -> Result<()> {
    let mut progress = Progress::new();
    let args = Args::parse();
    let diagnostics = args.validate()?;
    let sdio_frame = args.sdio_frame()?;
    if matches!(
        diagnostics,
        Some(wifi::Check::Lan(_) | wifi::Check::Bench(_))
    ) {
        lan::preflight()?;
    }
    let elf = fs::read(&args.elf)
        .into_diagnostic()
        .wrap_err("read firmware ELF")?;
    let image = image(&elf)?;
    progress.log(format_args!(
        "ESP32-P4 app: {} bytes at {FACTORY:#x}, minimum revision {}.{}",
        image.app.size(),
        image.min_rev / 100,
        image.min_rev % 100
    ));
    let use_stub = args.use_stub(image.app.size());
    let loader = if use_stub { "RAM stub" } else { "ROM" };
    if matches!(args.action, Action::Check) {
        progress.log(format_args!("flash transport: {loader}"));
        return Ok(());
    }

    // Validate the defmt table before any reset or write. The interactive
    // monitor owns its own parser and is left unchanged.
    let capture = args
        .capture_ms
        .map(|ms| {
            let parser = EspDefmt::new(Some(&elf), Some("[{L}] {s}".into()))?;
            Ok::<_, miette::Report>((parser, Duration::from_millis(u64::from(ms.get()))))
        })
        .transpose()?;
    let port = match args.port {
        Some(port) => port,
        None => auto_port(serialport::available_ports().into_diagnostic()?)?,
    };
    if matches!(args.action, Action::Monitor) {
        let (mut parser, duration) =
            capture.ok_or_else(|| miette::miette!("monitor requires --capture-ms"))?;
        progress.log(format_args!("listening on {port} at 115200 baud"));
        let mut serial = serialport::new(&port, 115200)
            .preserve_dtr_on_open()
            .open_native()
            .into_diagnostic()?;
        return capture::run(
            &mut serial,
            &mut parser,
            duration,
            args.expect.as_deref(),
            io::stdout().lock(),
        );
    }
    let transport = transport(&port, args.baud, use_stub)?;
    let profile = if let Some(frame) = sdio_frame {
        Some(frame)
    } else {
        args.wifi_ssid
            .as_deref()
            .map(|ssid| wifi::profile(ssid, args.wifi_password, diagnostics.as_ref()))
            .transpose()?
    };
    progress.log(format_args!(
        "connecting to {port} via {loader}, baud {}",
        args.baud
    ));
    let mut device = cli::connect(&transport.connect, &Default::default(), false, false)?;
    progress.log("connected; checking chip and security");
    preflight(&mut device, &image, &progress)?;
    progress.log("factory partition table verified");
    let profile = if let Some(frame) = profile {
        let actual = device.checksum_md5(FACTORY, image.app.size())?;
        let checked = wifi::verify(frame, image.app.data(), actual)?;
        progress.log("application matches local ELF");
        Some(checked)
    } else {
        None
    };
    if matches!(args.action, Action::Flash) {
        progress.log("checking existing application");
        write_app(device.connection(), image.app, use_stub, &mut progress)
            .wrap_err("application update failed; not requesting a boot")?;
    }
    progress.log("resetting to normal boot at 115200 baud");
    let mut connection = device.into_connection();
    connection.set_baud(115200)?;
    connection.reset()?;
    progress.log("reset complete");
    if let Some((mut parser, duration)) = capture {
        let mut serial = connection.into_serial();
        if let Some(profile) = profile {
            return wifi::run(
                &mut serial,
                parser,
                profile,
                duration,
                args.expect.as_deref(),
                diagnostics,
            );
        }
        return capture::run(
            &mut serial,
            &mut parser,
            duration,
            args.expect.as_deref(),
            io::stdout().lock(),
        );
    }
    if matches!(args.action, Action::Flash) && !args.no_monitor {
        let pid = connection.usb_pid();
        cli::monitor::monitor(
            connection.into_serial(),
            vec![&elf],
            pid,
            transport.monitor,
            false,
        )?;
    }
    Ok(())
}
