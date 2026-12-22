//! Slint backend for one RGB565 display and offscreen tiles. The application supplies
//! the allocator, clock, storage and I/O. Only the P4 adapter needs the HAL.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod cache;
mod input;
#[cfg(target_os = "none")]
pub mod p4;
mod platform;
mod scene;
mod slide;
mod strip;
mod surface;

pub use cache::RenderCache;
pub use platform::{Offscreen, Ui};
pub use scene::Scene;
pub use slide::Slide;
pub use strip::Strip;

/// Application policy for the next frame, including the first visible one.
pub struct Update {
    /// Zero requests continuous scanout-paced rendering. Input and timers wake it sooner.
    pub delay_ms: u32,
    /// Backlight duty in percent.
    pub brightness: u8,
    /// One-shot page movement, in screen coordinates. Ignored without a canvas
    /// and at least one frame of inactive strip storage.
    pub slide: Option<Slide>,
}

pub struct Stats {
    pub draw_us: i32,
    pub faulty_samples: i32,
}

#[cfg(test)]
mod tests;
