//! Portable logic for the Spotpear Mini v1.3 firmware.
#![no_std]

pub mod pins {
    pub const BOOT_BUTTON: usize = 35;
    pub const RGB_DATA: usize = 10;
}

pub mod clock;
pub mod course;
pub mod glow;
pub mod panel;
pub mod profile;
pub mod reconnect;
pub mod telemetry;
pub mod ticks;
