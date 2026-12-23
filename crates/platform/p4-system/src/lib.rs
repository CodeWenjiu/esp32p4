//! Board-independent services for the ESP32-P4 boot hart. No BSP, pins or heap.
#![no_std]

#[cfg(target_os = "none")]
pub mod clock;
#[cfg(target_os = "none")]
pub mod runtime;
#[cfg(target_os = "none")]
mod system;
#[cfg(target_os = "none")]
pub use system::*;

pub use board_core::metrics::{Sample, SystemMemory, TaskLoad};
pub use power_management::{PowerPolicy, Speed};

#[derive(Clone, Copy, Debug, Default)]
pub struct Config {
    pub power: PowerPolicy,
}

#[cfg(any(target_os = "none", test))]
mod sampling;
