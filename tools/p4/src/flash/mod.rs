use std::{
    io::{self, IsTerminal},
    time::Instant,
};

use clap::Parser;
use espflash::{
    cli::{self, ConnectArgs, MonitorConfigArgs},
    flasher::{Flasher, SpiAttachParams},
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use md5::{Digest, Md5};
use miette::{IntoDiagnostic, Result, ensure};

pub(crate) mod image;
pub(crate) mod mini_v1;

use self::image::{Image, TABLE};
use crate::devices;

// Build espflash's non-exhaustive argument types without exposing its erase,
// reset or chip overrides to the runner.
#[derive(Parser)]
pub(crate) struct Transport {
    #[command(flatten)]
    pub(crate) connect: ConnectArgs,
    #[command(flatten)]
    pub(crate) monitor: MonitorConfigArgs,
}

pub(crate) fn check_security(flags: u32, crypt_count: u8) -> Result<()> {
    // GET_SECURITY_INFO: secure boot (bit 0), secure download (bit 2).
    ensure!(
        flags & 0b101 == 0 && crypt_count.count_ones().is_multiple_of(2),
        "secure boot, secure download or encrypted flash is not supported"
    );
    Ok(())
}

fn check_device(device: &mut Flasher) -> Result<()> {
    ensure!(
        !device.secure_download_mode(),
        "secure download mode is not supported"
    );
    let security = device.security_info()?;
    devices::check_chip(security.chip_id)?;
    check_security(security.flags, security.flash_crypt_cnt)
}

pub(crate) fn preflight(
    device: &mut Flasher,
    image: &Image<'_>,
    progress: &Progress,
    binding: Option<&devices::Binding>,
) -> Result<String> {
    check_device(device)?;
    device.verify_minimum_revision(image.min_rev)?;
    let info = device.device_info()?;
    let mib = image.flash.size() / (1024 * 1024);
    ensure!(
        info.chip == Chip::Esp32p4 && info.flash_size == image.flash,
        "expected ESP32-P4 with {mib} MiB flash, found {} with {} MiB; refusing to write",
        info.chip,
        info.flash_size.size() / (1024 * 1024)
    );
    let mac = info
        .mac_address
        .ok_or_else(|| miette::miette!("missing chip MAC"))?;
    if let Some(binding) = binding {
        binding.verify(&mac)?;
    }
    if let Some((major, minor)) = info.revision {
        progress.log(format_args!(
            "ESP32-P4 v{major}.{minor}, MAC {mac}, {mib} MiB flash; checking partition table"
        ));
    }
    let actual = device.checksum_md5(TABLE, image.table.size())?;
    ensure!(
        Md5::digest(image.table.data())[..] == actual.to_be_bytes(),
        "partition table differs from the expected {mib} MiB factory layout; refusing to write"
    );
    Ok(mac)
}

/// Proof that the selected application, not just its partition table, matched.
/// Interactive diagnostics may send credentials only after this check.
pub(crate) struct Installed(());

pub(crate) fn verify_installed(device: &mut Flasher, app: &Segment<'_>) -> Result<Installed> {
    verify_image(app.data(), device.checksum_md5(app.addr, app.size())?)?;
    Ok(Installed(()))
}

pub(crate) fn verify_image(app: &[u8], actual: u128) -> Result<()> {
    ensure!(
        Md5::digest(app)[..] == actual.to_be_bytes(),
        "application differs from ELF; refusing diagnostics"
    );
    Ok(())
}

pub(crate) struct Progress {
    start: Instant,
    bar: Option<cli::EspflashProgress>,
}

impl Progress {
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
            bar: None,
        }
    }

    pub(crate) fn log(&self, message: impl std::fmt::Display) {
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

pub(crate) fn write_app(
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

pub(crate) fn transport(port: &str, baud: u32, use_stub: bool) -> Result<Transport> {
    ensure!(baud >= 115200, "baud must be at least 115200");
    let mut transport = Transport::try_parse_from([
        "p4",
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
