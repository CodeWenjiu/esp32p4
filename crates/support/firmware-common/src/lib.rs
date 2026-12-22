//! Shared image layout, boot diagnostics and memory reservations.
//! Board entry points provide the console and select which services to start.
#![no_std]

#[cfg(target_os = "none")]
use core::hint::spin_loop;

pub mod flash_layout;
#[cfg(target_os = "none")]
pub mod monitor;
pub mod psram;

#[cfg(target_os = "none")]
esp_bootloader_esp_idf::esp_app_desc!();

#[cfg(target_os = "none")]
pub fn monitor_boot(boot: impl board_core::Button) -> ! {
    use esp_hal::time::{Duration, Instant};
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

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    board_core::p4::set_buffered_logging(false);
    defmt::error!("{}", defmt::Display2Format(info));
    defmt::flush();
    loop {
        spin_loop();
    }
}
