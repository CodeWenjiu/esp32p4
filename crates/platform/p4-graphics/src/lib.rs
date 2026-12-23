//! Panel-independent RGB565 operations and P4 DMA2D geometry.
#![no_std]

use core::ops::Range;

mod layout;
pub use layout::{ALIGN, Layout, SCRATCH_BYTES};

#[cfg(target_os = "none")]
mod ppa;
#[cfg(target_os = "none")]
pub use ppa::{Destination, Graphics, Ppa, PpaError, Probe};

/// A constant straight RGB colour and one alpha byte per pixel. The last
/// source row need only contain the visible pixels, not trailing padding.
#[derive(Clone, Copy)]
pub struct Mask<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub rgb: [u8; 3],
}

impl Mask<'_> {
    pub fn fits(&self, width: usize, height: usize) -> bool {
        width != 0
            && self.stride >= width
            && height
                .checked_sub(1)
                .and_then(|rows| rows.checked_mul(self.stride))
                .and_then(|offset| offset.checked_add(width))
                .is_some_and(|end| end <= self.data.len())
    }
}

/// Hardware implementations must finish all memory accesses before returning.
/// Failed fills and copies may be overwritten, but failed blends must preserve the input.
pub trait Accelerator {
    type Error: core::fmt::Debug;
    fn fill(
        &mut self,
        frame: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        color: u16,
    ) -> Result<(), Self::Error>;
    /// Copy a rectangular window at matching coordinates between disjoint,
    /// equally sized frames. Never change any pixels outside the window.
    fn copy(
        &mut self,
        frame: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        y: Range<usize>,
    ) -> Result<(), Self::Error>;
    fn blend(
        &mut self,
        frame: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        mask: Mask<'_>,
    ) -> Result<(), Self::Error>;
}
