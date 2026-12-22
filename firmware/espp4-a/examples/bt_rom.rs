//! Unattended ROM regression after a host-only reset, not a cold-start test.
#![no_std]
#![no_main]

use board::{Board, smartarduino::P4DevKit};
use p4_runtime as runtime;
use p4_wifi::sdio::WirelessHost;

#[esp_hal::main]
fn main() -> ! {
    let Board { soc, devices } = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(devices.network) {
        Ok(host) => host,
        Err(err) => {
            defmt::error!("BT ROM: SDHOST setup: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(devices.boot)
        }
    };
    runtime::run(soc.runtime, |spawner, timers| {
        spawner.spawn(recheck(host, timers).expect("recheck already spawned"));
    })
}

#[embassy_executor::task]
async fn recheck(mut host: WirelessHost, timers: runtime::Timers) {
    defmt::info!("BT ROM: selected-card recheck, not a cold start");
    let (delay, timeout) = timers.into_one_shots();
    match host.recheck_combo(delay, timeout).await {
        Ok(raw) => defmt::info!(
            "BT ROM: PASS U02C [0x00010170]={=u32:#010x} (raw only)",
            raw
        ),
        Err(err) => defmt::error!("BT ROM: stopped: {}", defmt::Debug2Format(&err)),
    }
}
