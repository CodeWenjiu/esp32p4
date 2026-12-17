#![no_std]
#![no_main]

use espp4_a::Board;

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let board = Board::new(peripherals);
    firmware::monitor_boot(board.boot)
}
