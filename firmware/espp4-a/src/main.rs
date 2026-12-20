//! ESPP4-A demo firmware.
#![no_std]
#![no_main]

mod credentials;
mod device;
mod persistence;
mod wifi;

#[esp_hal::main]
fn main() -> ! {
    device::run()
}
