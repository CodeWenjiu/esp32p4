//! Warm probe only: the module must already run a compatible SDIO combo image.
#![no_std]
#![no_main]

#[path = "common/radio_probe.rs"]
mod radio_probe;
use board::{Button, smartarduino::Boot};
use p4_system::runtime::Timers;
use p4_wifi::sdio::{RxBuffer, WirelessHost, link::Speed};
use static_cell::ConstStaticCell;

static RX: ConstStaticCell<RxBuffer> = ConstStaticCell::new(RxBuffer::empty());

#[esp_hal::main]
fn main() -> ! {
    radio_probe::run("HCI", probe)
}

#[embassy_executor::task]
async fn probe(mut host: WirelessHost, timers: Timers, mut button: Boot) {
    defmt::info!(
        "HCI: press BOOT only with an idle SDIO BT combo image already running; no firmware upload"
    );
    button.wait_for_release().await;
    button.wait_for_press().await;
    let (mut delay, timeout) = timers.into_one_shots();
    let device = match host
        .init_aic8800(&mut delay, timeout, Speed::Standard, |_| {})
        .await
    {
        Ok(device) => device,
        Err(err) => {
            defmt::error!("HCI: link: {}", defmt::Debug2Format(&err));
            return;
        }
    };
    match device.probe_hci(delay, RX.take()).await {
        Ok(info) => {
            defmt::info!(
                "HCI: version={} revision={} LMP={} subversion={} manufacturer={} LE={} features={=[u8]:02x} CFM={=[u8]:02x}",
                info.hci_version,
                info.hci_revision,
                info.lmp_version,
                info.lmp_subversion,
                info.manufacturer,
                info.is_le_supported(),
                info.features,
                info.confirmations
            );
            if let Some(le) = info.le {
                defmt::info!(
                    "HCI: LE legacy scan commands={} create connection command={} features={} buffers={} CFM={}",
                    le.supports_legacy_scan(),
                    le.supports_legacy_create_connection(),
                    defmt::Debug2Format(&le.features),
                    defmt::Debug2Format(&le.buffers),
                    defmt::Debug2Format(&le.confirmations)
                );
            }
        }
        Err(err) => defmt::error!("HCI: probe failed: {}", defmt::Debug2Format(&err)),
    }
}
