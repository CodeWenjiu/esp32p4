//! ESPP4-A demo firmware.
#![no_std]
#![no_main]

mod ble;
mod ble_boot;
mod credentials;
mod device;
mod persistence;
mod radio;
mod wifi;

#[esp_hal::main]
fn main() -> ! {
    device::run()
}
