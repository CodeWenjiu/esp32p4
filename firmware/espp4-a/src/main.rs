#![no_std]
#![no_main]

use espp4_a::Board;
use espp4_board::Board as _;

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let parts = Board::new(peripherals).into_parts();
    firmware_common::monitor_boot(parts.boot)
}
