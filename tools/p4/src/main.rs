//! ESP32-P4 development tool. Application updates never install a bootloader or partition table.
use std::{fs, io};

use clap::Parser;
use espflash::cli::{self as esp, monitor::parser::esp_defmt::EspDefmt};
use miette::{Context, IntoDiagnostic, Result};

mod ble_virtual;
mod capture;
mod cli;
mod combo;
mod coprocessor_probe;
mod devices;
mod flash;
mod ram;
#[cfg(test)]
mod tests;
mod wifi;
mod workspace;

use cli::{Action, Cli, Provision, Request};
use flash::image::{FACTORY, image};
use flash::{Progress, preflight, transport, write_app};

fn main() -> Result<()> {
    Cli::parse().run()
}

pub(crate) fn execute(request: Request, port: Option<String>, baud: u32) -> Result<()> {
    let (elf_path, binding_path, hardware) = request.source.resolve()?;
    let elf = fs::read(&elf_path)
        .into_diagnostic()
        .wrap_err_with(|| format!("read firmware ELF {}", elf_path.display()))?;
    if let Some(early) = flash::mini_v1::image(&elf)? {
        return early.execute(&request, port.as_deref(), binding_path.as_deref(), hardware);
    }
    // Reject unmarked v1.3/legacy ELFs here rather than treating them as normal
    // applications: the generic path requires esp-hal metadata and an app descriptor.
    miette::ensure!(
        request.action != Action::Ram,
        "not a v1.3 Mini application; refusing to reset"
    );
    let image = image(&elf, hardware.flash_mib)?;
    let mut progress = Progress::new();
    progress.log(format_args!(
        "ESP32-P4 app: {} bytes at {FACTORY:#x}, {} MiB flash{}, minimum revision {}.{}",
        image.app.size(),
        hardware.flash_mib,
        if binding_path.is_none() {
            " (default for boardless --elf)"
        } else {
            ""
        },
        image.min_rev / 100,
        image.min_rev % 100
    ));
    let use_stub = request.use_stub(image.app.size());
    let loader = if use_stub { "RAM stub" } else { "ROM" };
    if request.action == Action::Check {
        progress.log(format_args!("flash transport: {loader}"));
        return Ok(());
    }

    // Validate bounded capture before any reset or write.
    let capture = request
        .duration
        .map(|duration| {
            let parser = EspDefmt::new(Some(&elf), Some("[{L}] {s}".into()))?;
            Ok::<_, miette::Report>((parser, duration))
        })
        .transpose()?;
    let binding = devices::Binding::load(binding_path.as_deref())?;
    let (port, adapter) = devices::select(port.as_deref(), binding.as_ref(), hardware.console)?;
    if request.action == Action::Monitor {
        let (mut parser, duration) =
            capture.ok_or_else(|| miette::miette!("missing capture duration"))?;
        progress.log(format_args!(
            "listening on {port} at 115200 baud (identity not verified)"
        ));
        let mut serial = serialport::new(&port, 115200)
            .preserve_dtr_on_open()
            .open_native()
            .into_diagnostic()?;
        return capture::run(
            &mut serial,
            &mut parser,
            duration,
            request.expect.as_deref(),
            io::stdout().lock(),
        );
    }
    // Reject absent, mixed or malformed component sets before any target reset.
    let bundle = match &request.provision {
        Some(Provision::BleCold(_, dir)) => Some(combo::bundle(dir)?),
        _ => None,
    };
    let transport = transport(&port, baud, use_stub)?;
    let coprocessor = matches!(request.provision, Some(Provision::Coprocessor { .. }));
    let survey = matches!(
        request.provision,
        Some(Provision::Coprocessor { survey: true })
    );
    let peer = if matches!(request.provision, Some(Provision::BleVirtual)) {
        Some(ble_virtual::Peer::start()?)
    } else {
        None
    };
    let (profile, diagnostics) = match request.provision {
        Some(Provision::Sdio(frame) | Provision::Ble(frame) | Provision::BleCold(frame, _)) => {
            (Some(frame), None)
        }
        Some(Provision::Wifi {
            ssid,
            password,
            check,
        }) => {
            if matches!(check, Some(wifi::Check::Lan(_) | wifi::Check::Bench(_))) {
                wifi::lan::preflight()?;
            }
            (Some(wifi::profile(&ssid, password, check.as_ref())?), check)
        }
        Some(Provision::BleVirtual | Provision::Coprocessor { .. }) | None => (None, None),
    };
    progress.log(format_args!(
        "connecting to {port} via {loader}, baud {baud}"
    ));
    let mut device = esp::connect(&transport.connect, &Default::default(), false, false)?;
    progress.log("connected; checking chip and security");
    let mac = preflight(&mut device, &image, &progress, binding.as_ref())?;
    progress.log("factory partition table verified");
    let profile = if let Some(frame) = profile {
        let actual = device.checksum_md5(FACTORY, image.app.size())?;
        let mut checked = wifi::verify(frame, image.app.data(), actual)?;
        if let Some(bundle) = bundle {
            checked.attach_combo(bundle)?;
        }
        progress.log("application matches local ELF");
        Some(checked)
    } else {
        if peer.is_some() || coprocessor {
            let actual = device.checksum_md5(FACTORY, image.app.size())?;
            wifi::verify_image(image.app.data(), actual)?;
            progress.log("diagnostic application matches local ELF");
        }
        None
    };
    if let Some(file) = binding_path {
        devices::remember(&file, binding.as_ref(), mac, adapter.as_ref())?;
    }
    if matches!(request.action, Action::Flash | Action::Run) {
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
        if coprocessor {
            return coprocessor_probe::run(&mut serial, parser, duration, survey);
        }
        if let Some(peer) = peer {
            return peer.run(&mut serial, parser, duration);
        }
        if let Some(profile) = profile {
            return wifi::run(
                &mut serial,
                parser,
                profile,
                duration,
                request.expect.as_deref(),
                diagnostics,
            );
        }
        return capture::run(
            &mut serial,
            &mut parser,
            duration,
            request.expect.as_deref(),
            io::stdout().lock(),
        );
    }
    if request.action == Action::Run {
        let pid = connection.usb_pid();
        esp::monitor::monitor(
            connection.into_serial(),
            vec![&elf],
            pid,
            transport.monitor,
            false,
        )?;
    }
    Ok(())
}
