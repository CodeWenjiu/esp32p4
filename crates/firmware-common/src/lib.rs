//! Shared runtime and BOOT button monitor for the firmware and board examples.
#![no_std]

use core::{hint::spin_loop, panic::PanicInfo};
use esp_hal::time::{Duration, Instant};
use espp4_board::Button;

pub use p4_runtime as runtime;
pub mod wifi;

esp_bootloader_esp_idf::esp_app_desc!();

pub fn monitor_boot(boot: impl Button) -> ! {
    defmt::info!("ESP32-P4 ready. Press BOOT to test the button.");

    let mut pressed = boot.is_pressed();
    loop {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(30) {
            spin_loop();
        }
        let current = boot.is_pressed();
        if current != pressed {
            pressed = current;
            defmt::info!("BOOT: {=str}", if pressed { "pressed" } else { "released" });
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    defmt::error!("{}", defmt::Display2Format(info));
    defmt::flush();
    loop {
        spin_loop();
    }
}
