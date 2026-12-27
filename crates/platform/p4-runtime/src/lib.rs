//! HAL-independent runtime services shared by both P4 revisions.
#![no_std]

pub mod dma;
pub mod psram;
pub mod telemetry;

#[cfg(target_os = "none")]
mod executor;
#[cfg(target_os = "none")]
mod metrics;
#[cfg(target_os = "none")]
pub use executor::{Hart, Step, idle_micros, pend, run_on};
#[cfg(target_os = "none")]
pub use metrics::{TaskTime, stack_usage};
