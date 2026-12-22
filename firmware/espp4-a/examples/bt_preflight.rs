//! One fresh enumeration attempt. Only an independent AIC power cycle proves a cold boot.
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
            defmt::error!("BT preflight: SDHOST setup: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(devices.boot)
        }
    };
    runtime::run(soc.runtime, |spawner, timers| {
        spawner.spawn(probe(host, timers).expect("probe already spawned"));
    })
}

#[embassy_executor::task]
async fn probe(mut host: WirelessHost, timers: runtime::Timers) {
    let (mut delay, mut timeout) = timers.into_one_shots();
    defmt::info!("BT preflight: fresh SDIO enumeration; power cycle not inferred");
    let result = host.preflight_combo(&mut delay, &mut timeout).await;
    // The serial monitor may reconnect late. Replay only the cached result.
    loop {
        match &result {
            Ok(raw) => defmt::info!(
                "BT preflight: U02C, no PATCH marker or CINIT flags; [0x00010170]={=u32:#010x} (raw only)",
                *raw
            ),
            Err(err) => defmt::error!("BT preflight: stopped: {}", defmt::Debug2Format(err)),
        }
        delay.delay_millis_async(3000).await;
    }
}
