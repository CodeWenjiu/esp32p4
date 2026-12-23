//! Heap-free RGB565 panels and raster operations. No board or executor dependency.
#![no_std]

pub use p4_graphics::{Accelerator, Mask};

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

#[cfg(test)]
mod tests {
    use crate::st7102::PORTRAIT_480X854;
    use p4_graphics::{ALIGN, Layout};

    #[test]
    fn st7102_frame_size_and_contains() {
        let layout = Layout::new(PORTRAIT_480X854.width, PORTRAIT_480X854.height).unwrap();
        assert_eq!(layout.width(), 480);
        assert_eq!(layout.height(), 854);
        assert_eq!(layout.frame_bytes(), 480 * 854 * 2);
        assert_eq!(layout.frame_bytes(), 819_840);
        assert_eq!(layout.frame_bytes() % ALIGN, 0);

        let pixels = layout.frame_bytes() / 2;
        assert!(layout.contains(pixels, &(0..480), &(0..854)));
        assert!(layout.contains(pixels, &(1..480), &(1..854)));
        assert!(!layout.contains(pixels, &(0..480), &(0..855)));
        assert!(!layout.contains(pixels, &(0..481), &(0..854)));
        assert!(!layout.contains(pixels, &(10..10), &(0..1)));
        assert!(!layout.contains(pixels, &(0..1), &(10..10)));
        assert!(!layout.contains(pixels - 1, &(0..1), &(0..1)));
        assert!(!layout.contains(pixels + 1, &(0..1), &(0..1)));
    }

    #[test]
    fn st7102_layout_bands_are_cache_line_aligned() {
        let st7102 = Layout::new(480, 854).unwrap();
        assert_eq!(st7102.band(&(0..1)), 0..2);
        assert_eq!(st7102.band(&(3..5)), 2..6);
        assert_eq!(st7102.band(&(4..6)), 4..6);
        assert_eq!(st7102.band(&(851..853)), 850..854);
        assert_eq!(st7102.band(&(853..854)), 852..854);
        assert_eq!(st7102.band(&(852..854)), 852..854);

        for y in [0..1, 1..2, 3..5, 28..29, 851..853, 852..854] {
            let band = st7102.band(&y);
            assert!(band.start <= y.start && y.end <= band.end);
            assert_eq!((band.start * st7102.width() * 2) % ALIGN, 0);
            assert_eq!((band.end * st7102.width() * 2) % ALIGN, 0);
        }
    }
}
