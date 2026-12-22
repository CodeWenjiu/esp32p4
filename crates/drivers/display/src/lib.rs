//! Heap-free RGB565 panels and raster operations. No board or executor dependency.
#![no_std]

use core::ops::Range;

#[cfg(target_os = "none")]
pub mod p4;
pub mod st7102;

/// Command, parameter bytes and post-command delay in milliseconds.
pub type Command = (u8, &'static [u8], u32);

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub sync: u16,
    pub back_porch: u16,
    pub front_porch: u16,
}

/// MIPI DSI panel data, independent of the host controller and wiring.
pub struct Profile {
    pub width: usize,
    pub height: usize,
    pub lanes: u8,
    pub lane_mbps: u16,
    pub pixel_clock_mhz: u16,
    pub horizontal: Timing,
    pub vertical: Timing,
    pub low_power_vact: bool,
    /// Request a bus turnaround for acknowledgement of DCS initialization writes.
    pub command_ack: bool,
    /// Before, during, and after the active-low reset pulse.
    pub reset_ms: [u32; 3],
    pub init: &'static [Command],
}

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

// Compile the pure layout and staging code on the host as well as the target.
#[cfg(any(target_os = "none", test))]
mod layout;
