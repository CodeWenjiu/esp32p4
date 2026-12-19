//! Application policy for one authorized association. Only LAN needs raw sockets.
use super::{adapter::SessionAdapter, check::Check};

use board::smartarduino::sdio::{Channel, RxMeter, TransferError};
use firmware_common::wifi::Wifi;
use network::{
    Network, State,
    diagnostics::{Download, DownloadError, Event, SelfCheck, download},
};
use wireless::{
    aic8800::{fullmac::Error, sta::Association},
    provision::{CheckPlan, DownloadPlan},
};

pub type Exit = network::Exit<Error<TransferError>>;

// One window for the example, independent of the total download size.
pub type Buffers = network::Resources<1, 1, 131072>;

pub enum Outcome {
    Ended(Exit, bool),
    Download(DownloadReport),
}

pub struct DownloadReport {
    result: Result<Download, DownloadError>,
    high_speed: bool,
}

impl DownloadReport {
    pub fn log(&self) {
        match self.result {
            Ok(data) => {
                defmt::info!(
                    "DOWNLOAD: bytes={} elapsed_ms={} kbit/s={} connect_ms={}",
                    data.bytes,
                    data.elapsed_ms,
                    data.kbps(),
                    data.connect_ms
                );
                if self.high_speed {
                    defmt::info!("DOWNLOAD: PASS SDIO40");
                } else {
                    defmt::info!("DOWNLOAD: PASS SDIO20");
                }
            }
            Err(error) => defmt::error!("DOWNLOAD: failed: {}", defmt::Debug2Format(&error)),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Normal,
    Lan { bench: bool },
    SelfCheck(CheckPlan<'a>),
    Download(DownloadPlan<'a>),
}

fn report_self_check(event: Event, meter: &RxMeter, high_speed: bool) {
    if matches!(
        event,
        Event::Finished(_) | Event::LeaseChanged | Event::InvalidLease | Event::EchoUnavailable
    ) {
        let stats = meter.snapshot();
        defmt::info!(
            "SELF: SDIO rx_blocks={} split_rx={} max_blocks={}",
            stats.blocks,
            stats.split,
            stats.largest
        );
    }
    match event {
        Event::Round(round, rounds) => defmt::info!("SELF: round {}/{}", round, rounds),
        Event::Finished(true) if high_speed => defmt::info!("SELF: PASS SDIO40"),
        Event::Finished(true) => defmt::info!("SELF: PASS"),
        Event::Finished(false) => defmt::error!("SELF: FAIL (see stage results)"),
        Event::InvalidLease => defmt::error!("SELF: missing or invalid gateway/DNS"),
        Event::EchoUnavailable => defmt::error!("SELF: cannot start ICMP echo"),
        Event::LeaseChanged => defmt::error!("SELF: DHCP configuration changed"),
        other => defmt::info!("SELF: {}", defmt::Debug2Format(&other)),
    }
}

async fn monitor(net: &Network<'_>, stable: &mut bool) -> ! {
    loop {
        let progress = net.progress();
        let state = net.state();
        if matches!(state, State::Online(_)) && progress.state_for_ms >= 60_000 {
            *stable = true;
        }
        defmt::info!(
            "IPv4: {} rx={} tx={} arp_rx={} arp_tx={}",
            defmt::Debug2Format(&state),
            progress.rx.frames,
            progress.tx.frames,
            progress.rx.arp,
            progress.tx.arp
        );
        net.wait_for_update(10_000).await;
    }
}

pub async fn run(
    link: Association<'_, Channel<'_>>,
    seed: u64,
    storage: &mut Buffers,
    mode: Mode<'_>,
    cookie: u64,
) -> Outcome {
    // Start after association, excluding boot, stale RX, scan and handshake.
    let meter = link.transport().rx_meter();
    meter.reset();
    let wifi = Wifi::new(SessionAdapter::new(link));
    defmt::info!("AIC: associated, requesting DHCPv4");
    if let Mode::Lan { bench } = mode {
        let mut check = Check::new(cookie, bench);
        let mac = wifi.mac();
        let exit = wifi
            .run_raw(seed, storage, |stack, progress| {
                check.serve(stack, progress, mac)
            })
            .await;
        return Outcome::Ended(exit, false);
    }
    let mut stable = false;
    let result = wifi
        .run(seed, storage, async |net| {
            let ip = net.wait_online().await;
            if !matches!(mode, Mode::Normal) {
                defmt::info!("IPv4: {}", defmt::Debug2Format(&State::Online(ip)));
            }
            if let Mode::Download(plan) = mode {
                meter.reset();
                meter.start_timing();
                let start = net.progress().now;
                let result = download(net, plan.host, plan.port, plan.path).await;
                if let Some(t) = meter.finish_timing() {
                    defmt::info!(
                        "DOWNLOAD: total_ms={} polls={} empty={} status_ms={} read_ms={} write_ms={} wait_ms={}",
                        (net.progress().now - start).total_millis(),
                        t.polls, t.empty, t.status_us / 1000, t.read_us / 1000, t.write_us / 1000, t.wait_us / 1000
                    );
                }
                return DownloadReport {
                    result,
                    high_speed: plan.high_speed,
                };
            }
            if let Mode::SelfCheck(plan) = mode {
                SelfCheck::new(plan.http, plan.ntp, cookie)
                    .run_rounds(net, plan.rounds, |event| {
                        report_self_check(event, meter, plan.high_speed)
                    })
                    .await;
            }
            monitor(net, &mut stable).await
        })
        .await;
    if matches!(mode, Mode::Download(_)) {
        let stats = meter.snapshot();
        defmt::info!(
            "DOWNLOAD: SDIO rx_blocks={} split_rx={} max_blocks={} rx_crc={}",
            stats.blocks,
            stats.split,
            stats.largest,
            stats.crc_errors
        );
    }
    match result {
        Err(exit) => Outcome::Ended(exit, stable),
        Ok(report) => Outcome::Download(report),
    }
}
