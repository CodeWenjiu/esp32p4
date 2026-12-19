#![no_std]
#![no_main]

use board::{Board, smartarduino::P4DevKit};

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let parts = Board::<P4DevKit>::new(peripherals);
    firmware_common::monitor_boot(parts.boot)
}
