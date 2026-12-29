//! ESP32-P4 ECO1 platform support. Do not link alongside the v3 HAL:
//! both provide the global critical-section and Embassy time implementations.
#![no_std]

mod temperature;
#[cfg(any(target_os = "none", test))]
mod tuning;
pub use temperature::Temperature;

#[cfg(target_os = "none")]
mod aes;
#[cfg(target_os = "none")]
mod analog;
#[cfg(target_os = "none")]
mod cache;
#[cfg(target_os = "none")]
mod clock;
#[cfg(any(target_os = "none", test))]
mod clock_plan;
#[cfg(target_os = "none")]
pub mod dma;
#[cfg(target_os = "none")]
pub mod dsi;
#[cfg(any(target_os = "none", test))]
mod dsi_plan;
#[cfg(target_os = "none")]
mod gpio;
#[cfg(target_os = "none")]
mod hmac;
#[cfg(target_os = "none")]
pub mod i2c;
#[cfg(target_os = "none")]
mod interrupt;
#[cfg(target_os = "none")]
pub mod memory;
#[cfg(target_os = "none")]
mod psram;
#[cfg(target_os = "none")]
mod random;
#[cfg(any(target_os = "none", test))]
pub mod rmt;
#[cfg(target_os = "none")]
pub mod sdhost;
#[cfg(target_os = "none")]
mod sensor;
#[cfg(target_os = "none")]
mod sha;
#[cfg(target_os = "none")]
mod system;
#[cfg(target_os = "none")]
mod time;
#[cfg(target_os = "none")]
mod usb;
#[cfg(target_os = "none")]
mod worker;

#[cfg(target_os = "none")]
pub use {
    clock::measure_mhz,
    gpio::Gpio,
    hmac::Hmac,
    interrupt::{LINE as TIMER_LINE, current_hart, ipi_interrupts, timer_interrupts},
    psram::Memory,
    sensor::Sensor,
    sha::Sha256,
    system::{Parts, Power, Startup, System, Watchdog},
    time::micros,
    usb::Usb,
    worker::StartError,
};
