//! ESPP4-A demo firmware.
#![no_std]
#![no_main]

mod device;

#[esp_hal::main]
fn main() -> ! {
    device::run()
}
