//! Select a pin map and its drivers once at the firmware entry point.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(any(target_os = "none", test))]
mod log_queue;
#[cfg(target_os = "none")]
pub mod smartarduino;

#[cfg(target_os = "none")]
pub use board_core::p4;
pub use board_core::{Button, Console, Header, Io, Led};

/// A static wiring description. An absent device can be `()`; only consumers
/// that need that capability require its trait. No feature flags or registry.
pub trait Model: Sized {
    type Peripherals;
    /// Pin-independent resources shared by boards built around the same SoC.
    type Soc;
    type Button: Button;
    type Indicator: Led;
    type Console: Console;
    type Io: Io;
    type Network;
    type Psram;
    type Display;
    type Touch;
    type Graphics;

    type Extras;

    fn map(peripherals: Self::Peripherals) -> Board<Self>;
}

/// Each resource is independently movable. Moving a display does not initialize
/// the touch bus, graphics accelerator or network transport.
pub struct Board<M: Model> {
    pub soc: M::Soc,
    pub boot: M::Button,
    pub led: Option<M::Indicator>,
    pub debug_rx: M::Console,
    pub io: M::Io,
    pub network: M::Network,
    pub psram: M::Psram,
    pub display: M::Display,
    pub touch: M::Touch,
    pub graphics: M::Graphics,

    pub extras: M::Extras,
}

impl<M: Model> Board<M> {
    pub fn new(peripherals: M::Peripherals) -> Self {
        M::map(peripherals)
    }
}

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
