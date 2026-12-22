//! Select a pin map and its drivers once at the firmware entry point.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(target_os = "none")]
mod console;
#[cfg(target_os = "none")]
pub use console::dropped_frames as dropped_log_frames;
#[cfg(any(target_os = "none", test))]
mod log_queue;
#[cfg(target_os = "none")]
pub mod smartarduino;
#[cfg(target_os = "none")]
pub mod spotpear;

#[cfg(target_os = "none")]
pub use board_core::p4;
pub use board_core::{Board, Button, Console, Header, Io, Led, Model};

/// Consume the panel wiring and request only the storage needed for scanout.
pub trait Display {
    type Panel;
    type Error: core::fmt::Debug;

    fn into_panel(
        self,
        reserve: impl FnOnce(usize) -> Option<&'static mut [u8]>,
    ) -> Result<Self::Panel, Self::Error>;
}

/// Keep initialization separate so integrated controllers can share panel reset.
pub trait Touch {
    type Error: core::fmt::Debug;

    fn into_controller(self) -> Result<impl touch::Controller, Self::Error>;
}
