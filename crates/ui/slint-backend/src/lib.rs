//! Slint backend for one RGB565 display and offscreen tiles. The application supplies
//! the allocator, clock, storage and I/O. Only the P4 adapter needs the HAL.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod cache;
#[cfg(target_os = "none")]
pub mod p4;
mod scene;
mod slide;
mod strip;
mod surface;

pub use cache::RenderCache;
pub use scene::Scene;
pub use slint_window::{Offscreen, Slide, Ui, Update};
pub use strip::Strip;

pub struct Stats {
    pub draw_us: i32,
    pub faulty_samples: i32,
}

#[cfg(test)]
mod tests;
