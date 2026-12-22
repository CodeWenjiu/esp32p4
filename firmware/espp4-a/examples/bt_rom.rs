//! Unattended ROM regression after a host-only reset, not a cold-start test.
#![no_std]
#![no_main]

#[path = "common/radio_probe.rs"]
mod radio_probe;
use p4_system::runtime::Timers;
use p4_wifi::sdio::WirelessHost;

#[esp_hal::main]
fn main() -> ! {
    radio_probe::run("BT ROM", |host, timers, _| recheck(host, timers))
}

#[embassy_executor::task]
async fn recheck(mut host: WirelessHost, timers: Timers) {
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
