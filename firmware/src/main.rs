#![no_std]
#![no_main]

use core::{hint::spin_loop, panic::PanicInfo};
use esp_hal::time::{Duration, Instant};

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::main]
fn main() -> ! {
    let board = espp4_a::init();
    defmt::info!("ESPP4-A ready. Press BOOT to test the button.");

    let mut pressed = board.boot.is_pressed();
    loop {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(30) {
            spin_loop();
        }
        let current = board.boot.is_pressed();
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
