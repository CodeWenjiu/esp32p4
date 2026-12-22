#![no_std]
#![no_main]

use board::{Board, smartarduino::P4DevKit};
use p4_wifi::sdio;

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let devices = Board::<P4DevKit>::new(peripherals).devices;
    defmt::info!("SDIO: probing slot 1 at 400 kHz, 1-bit");
    match sdio::blocking_probe(devices.network) {
        Ok(card) => {
            defmt::info!(
                "SDIO: OCR={=u32:#010x} RCA={=u16:#06x} functions={=u8}",
                card.ocr,
                card.rca,
                card.functions
            );
            if let Some(id) = card.id {
                defmt::info!(
                    "SDIO: manufacturer={=u16:#06x} product={=u16:#06x}",
                    id.manufacturer,
                    id.product
                );
            } else {
                defmt::warn!("SDIO: no MANFID in common CIS");
            }
        }
        Err(err) => defmt::error!("SDIO: {}", defmt::Debug2Format(&err)),
    }
    firmware_common::monitor_boot(devices.boot)
}
