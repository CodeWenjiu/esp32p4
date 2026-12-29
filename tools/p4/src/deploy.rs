//! Select a backend from the ELF, never from an alias or a directory name.
use std::{fs, io};

use espflash::cli::{self as esp, monitor::parser::esp_defmt::EspDefmt};
use miette::{Context, IntoDiagnostic, Result, ensure};

use crate::{
    capture,
    cli::{Action, Request, Resolved},
    devices,
    diagnostics::Session,
    flash::{self, Progress, image::FACTORY},
};

pub(crate) fn execute(request: Request, port: Option<String>, baud: u32) -> Result<()> {
    if request.local_setup {
        ensure!(
            std::env::var_os("P4_MINI_WIFI_PROFILE").is_none()
                && std::env::var_os("P4_MINI_COURSE_PROFILE").is_none(),
            "unset P4_MINI_WIFI_PROFILE and P4_MINI_COURSE_PROFILE before --local-setup"
        );
    }
    let resolved = request.source.resolve()?;
    let elf = fs::read(&resolved.elf)
        .into_diagnostic()
        .wrap_err_with(|| format!("read firmware ELF {}", resolved.elf.display()))?;
    if let Some(early) = flash::mini_v1::image(&elf)? {
        return early.execute(&request, port.as_deref(), &resolved, &elf);
    }
    ensure!(
        !request.local_setup,
        "--local-setup requires the Mini v1.3 UI image"
    );
    ensure!(
        request.action != Action::Ram,
        "not a v1.3 Mini application; refusing to reset"
    );
    let image = flash::image::image(&elf, resolved.hardware.flash_mib)?;
    standard(request, port.as_deref(), baud, resolved, &elf, image)
}

fn standard(
    request: Request,
    port: Option<&str>,
    baud: u32,
    resolved: Resolved,
    elf: &[u8],
    image: flash::image::Image<'_>,
) -> Result<()> {
    let Resolved {
        binding: path,
        hardware,
        test,
        ..
    } = resolved;
    let mut progress = Progress::new();
    progress.log(format_args!(
        "ESP32-P4 app: {} bytes at {FACTORY:#x}, {} MiB flash{}, minimum revision {}.{}",
        image.app.size(),
        hardware.flash_mib,
        if path.is_none() {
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

    // Reject missing test definitions, bad bundles and undecodable ELFs before reset.
    let session = match (request.action, request.provision) {
        (Action::Test, None) => Some(Session::test(test)?),
        (Action::Probe, Some(job)) => Some(Session::prepare(
            job,
            request
                .duration
                .ok_or_else(|| miette::miette!("missing diagnostic duration"))?,
        )?),
        (_, None) => None,
        (_, Some(_)) => {
            miette::bail!("diagnostics require a read-only probe");
        }
    };
    let duration = session.as_ref().map(Session::duration).or(request.duration);
    let capture = duration
        .map(|time| {
            let parser = EspDefmt::new(Some(elf), Some("[{L}] {s}".into()))?;
            Ok::<_, miette::Report>((parser, time))
        })
        .transpose()?;
    let binding = devices::Binding::load(path.as_deref())?;
    let (port, adapter) = devices::select(port, binding.as_ref(), hardware.console)?;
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
    let transport = flash::transport(&port, baud, use_stub)?;

    progress.log(format_args!(
        "connecting to {port} via {loader}, baud {baud}"
    ));
    let mut device = esp::connect(&transport.connect, &Default::default(), false, false)?;
    progress.log("connected; checking chip and security");
    let mac = flash::preflight(&mut device, &image, &progress, binding.as_ref())?;
    progress.log("factory partition table verified");
    let verified = if let Some(session) = session {
        let proof = flash::verify_installed(&mut device, &image.app)?;
        progress.log("application matches local ELF");
        Some((session, proof))
    } else {
        None
    };
    if request.action != Action::Test
        && let Some(file) = path
    {
        devices::remember(&file, binding.as_ref(), mac, adapter.as_ref())?;
    }
    if request.action.updates() {
        progress.log("checking existing application");
        flash::write_app(device.connection(), image.app, use_stub, &mut progress)
            .wrap_err("application update failed; not requesting a boot")?;
    }
    progress.log("resetting to normal boot at 115200 baud");
    let mut connection = device.into_connection();
    connection.set_baud(115200)?;
    connection.reset()?;
    progress.log("reset complete");
    if let Some((mut parser, duration)) = capture {
        let mut serial = connection.into_serial();
        if let Some((session, proof)) = verified {
            return session.run(proof, &mut serial, parser);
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
            vec![elf],
            pid,
            transport.monitor,
            false,
        )?;
    }
    Ok(())
}
