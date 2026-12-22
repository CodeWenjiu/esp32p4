#![no_std]
#![no_main]

use board::{Board, spotpear::Mini};
use firmware_common::psram::Psram;
use p4_system::{PSRAM_TIMING, System};

#[esp_hal::main]
fn main() -> ! {
    let (system, p) = System::init(Default::default());
    let Board { soc, devices } = Board::<Mini>::new(p);
    let psram = Psram::new(devices.psram, PSRAM_TIMING);
    defmt::info!(
        "Mini: USB Serial/JTAG, PSRAM {} B, reserved {} B",
        psram.capacity_bytes(),
        psram.reserved_bytes()
    );
    if psram.capacity_bytes() != Mini::PSRAM_BYTES {
        defmt::warn!(
            "Unexpected PSRAM capacity; expected {} bytes",
            Mini::PSRAM_BYTES
        );
    }
    firmware_common::monitor::run(system, soc, board::dropped_log_frames)
}
