#![no_std]
#![no_main]

use board::{Board, smartarduino::P4DevKit};
use p4_system::System;

#[esp_hal::main]
fn main() -> ! {
    let (system, p) = System::init(Default::default());
    let board = Board::<P4DevKit>::new(p);
    firmware_common::monitor::run(system, board.soc, board::dropped_log_frames)
}
