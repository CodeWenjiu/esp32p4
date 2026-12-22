//! One diagnostic owns the SDHOST and both TIMG0 channels for the session.
use board::{
    Board,
    smartarduino::{Boot, P4DevKit},
};
use embassy_executor::{SpawnError, SpawnToken};
use p4_system::runtime::{self, Timers};
use p4_wifi::sdio::WirelessHost;

pub fn run<S>(
    name: &str,
    task: impl FnOnce(WirelessHost, Timers, Boot) -> Result<SpawnToken<S>, SpawnError>,
) -> ! {
    let Board { soc, devices } = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(devices.network) {
        Ok(host) => host,
        Err(err) => {
            defmt::error!("{=str}: SDHOST setup: {}", name, defmt::Debug2Format(&err));
            firmware_common::monitor_boot(devices.boot)
        }
    };
    runtime::run(soc.runtime, |spawner, timers| {
        spawner.spawn(task(host, timers, devices.boot).expect("probe already spawned"));
    })
}
