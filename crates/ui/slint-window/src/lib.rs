//! HAL-independent Slint window, RGB565 software rendering and input.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
mod input;
mod platform;

use core::ops::Range;
pub use platform::{Offscreen, Ui};

/// Direction the outgoing page moves on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slide {
    Left,
    Right,
}

/// Application policy for the next frame, including the first visible one.
pub struct Update {
    /// Zero requests continuous scanout-paced rendering.
    pub delay_ms: u32,
    /// Backlight duty in percent.
    pub brightness: u8,
    /// Optional transition for backends with snapshot storage.
    pub slide: Option<Slide>,
}

/// Optional scrolling RGB565 overlay supplied by a compositor.
pub trait Overlay {
    fn fits(&self, stride: usize, rows: usize) -> bool;
    fn hide(&mut self);
    fn show(
        &mut self,
        x: Range<usize>,
        y: Range<usize>,
        source_top: usize,
        paint: &mut dyn FnMut(&mut [u16], usize) -> bool,
    ) -> bool;
}
