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

#[cfg(test)]
mod tests;
