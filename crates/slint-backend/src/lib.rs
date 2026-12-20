//! Single-window Slint backend for RGB565 displays. The application supplies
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
mod surface;

pub use cache::RenderCache;
pub use platform::Ui;
pub use scene::Scene;

/// Application policy for the next frame, including the first visible one.
pub struct Update {
    /// Zero requests continuous scanout-paced rendering. Input and timers wake it sooner.
    pub delay_ms: u32,
    /// Backlight duty in percent.
    pub brightness: u8,
}

pub struct Stats {
    pub draw_us: i32,
    pub faulty_samples: i32,
}

#[cfg(test)]
mod tests;
