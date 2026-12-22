use crate::{RenderCache, Strip};
use alloc::boxed::Box;
use alloc::vec;
use core::ops::Range;
use display::{Accelerator, Mask};
use i_slint_renderer_software::Rgb565Pixel;

#[derive(Default)]
struct Mock {
    blends: usize,
}

impl Accelerator for Mock {
    type Error = core::fmt::Error;

    fn fill(
        &mut self,
        _: &mut [u16],
        _: Range<usize>,
        _: Range<usize>,
        _: u16,
    ) -> Result<(), Self::Error> {
        panic!("unexpected fill")
    }

    fn copy(
        &mut self,
        _: &mut [u16],
        _: &[u16],
        _: Range<usize>,
        _: Range<usize>,
    ) -> Result<(), Self::Error> {
        panic!("unexpected copy")
    }

    fn blend(
        &mut self,
        _: &mut [u16],
        _: Range<usize>,
        _: Range<usize>,
        _: Mask<'_>,
    ) -> Result<(), Self::Error> {
        self.blends += 1;
        Err(core::fmt::Error)
    }
}

#[test]
fn glyph_cache_validates_mask_and_background_before_reuse() {
    let mut storage = vec![0; RenderCache::BYTES];
    let mut cache = RenderCache::new(&mut storage);
    let mut mock = Mock::default();
    let mut pixels = [Rgb565Pixel(0); 32 * 16];
    let mut alpha = [255; 34 * 15 + 32];
    let mut draw = |pixels: &mut [Rgb565Pixel], data: &[u8], rgb| {
        cache.glyph(
            pixels,
            32,
            0..32,
            0..16,
            Mask {
                data,
                stride: 34,
                rgb,
            },
            &mut mock,
        )
    };
    assert!(draw(&mut pixels, &alpha, [255, 0, 0]));
    assert!(pixels.iter().all(|p| p.0 == 0xf800));
    pixels.fill(Rgb565Pixel(0));
    alpha[32] = 0; // Padding is not part of the key.
    assert!(draw(&mut pixels, &alpha, [255, 0, 0]));
    assert_eq!(pixels[0].0, 0xf800);
    pixels.fill(Rgb565Pixel(0));
    alpha[0] = 0; // Same address, different content.
    assert!(draw(&mut pixels, &alpha, [255, 0, 0]));
    assert_eq!(pixels[0].0, 0);
    pixels.fill(Rgb565Pixel(31));
    assert!(draw(&mut pixels, &alpha, [255, 0, 0]));
    assert_eq!(pixels[0].0, 31);
    pixels.fill(Rgb565Pixel(31));
    assert!(draw(&mut pixels, &alpha, [0, 255, 0]));
    assert_eq!(pixels[1].0, 0x07e0);
    // Nonuniform background and failed BLEND: report unhandled with no writes.
    let before = pixels;
    assert!(!draw(&mut pixels, &alpha, [0, 255, 0]));
    assert!(pixels == before);
    assert_eq!((cache.glyph_hits, cache.glyph_lookups), (1, 5));
    assert_eq!(mock.blends, 5);
}

#[test]
fn measuring_a_new_window_preserves_warm_corners() {
    let mut storage = vec![0; RenderCache::BYTES];
    let mut cache = RenderCache::new(&mut storage);
    assert!(cache.corner(0).is_none());
    assert!(cache.corner(10).is_some());
    assert_eq!((cache.corner_hits, cache.corner_lookups), (0, 1));
    cache.clear_counts();
    assert!(cache.corner(10).is_some());
    assert_eq!((cache.corner_hits, cache.corner_lookups), (1, 1));
}

#[test]
fn empty_storage_disables_cache_without_writing_pixels() {
    let mut storage: [u8; 0] = [];
    let mut cache = RenderCache::new(&mut storage);
    let mut mock = Mock::default();
    assert!(cache.corner(0).is_none());
    assert!(cache.corner(10).is_none());
    let before = [Rgb565Pixel(0x1234); 24 * 24];
    let mut pixels = before;
    let alpha = [255; 24 * 24];
    assert!(!cache.glyph(
        &mut pixels,
        24,
        0..24,
        0..24,
        Mask {
            data: &alpha,
            stride: 24,
            rgb: [255, 0, 0],
        },
        &mut mock,
    ));
    assert!(pixels == before);
    assert_eq!(
        (
            cache.corner_hits,
            cache.corner_lookups,
            cache.glyph_hits,
            cache.glyph_lookups,
            mock.blends
        ),
        (0, 0, 0, 0, 1)
    );
}

fn new_strip(width: usize, height: usize, rows: usize) -> Strip {
    let storage: &'static mut [u16] = Box::leak(vec![0u16; width * rows].into_boxed_slice());
    let bytes: &'static mut [u8] = bytemuck::cast_slice_mut(storage);
    Strip::new(bytes, (width, height))
}

#[test]
fn outgoing_snapshot_preserves_scrolled_overlay_and_static_margins() {
    let mut strip = new_strip(8, 6, 10);
    let canvas = [7; 48];
    let mut expected = canvas;
    let mut raster = Mock::default();
    for top in [0, 3, 6] {
        assert!(strip.show(2..6, 1..5, top, |pixels, _| {
            for (i, p) in pixels.iter_mut().enumerate() {
                *p = i as u16;
            }
            true
        }));
        strip.copy_cpu(&mut expected);
        let previous = strip.visible.clone();
        assert!(!strip.snapshot(&canvas, None, &mut raster));
        strip.hide();
        assert!(strip.snapshot(&canvas, previous.as_ref(), &mut raster));
        assert_eq!(&strip.pixels[..48], &expected);
    }
    assert!(!new_strip(8, 6, 5).snapshot(&canvas, None, &mut raster));
}

#[test]
fn strip_new_and_fits_check_storage_rows() {
    let strip = new_strip(5, 4, 4);
    assert!(strip.fits(5, 4));
    assert!(strip.fits(5, 0));
    assert!(!strip.fits(5, 5));
    assert!(!strip.fits(4, 4));
    assert!(!strip.fits(0, 0));

    let storage: &'static mut [u8] = Box::leak(vec![0u8; 7].into_boxed_slice());
    let mut strip = Strip::new(storage, (5, 4));
    assert!(!strip.fits(5, 1));
    assert!(!strip.show(0..1, 0..1, 0, |_, _| panic!()));
}

#[test]
fn show_and_copy_cpu_use_nonzero_rows_and_odd_offsets() {
    let mut strip = new_strip(5, 4, 4);
    let mut painted = false;
    assert!(strip.show(1..4, 1..3, 2, |pixels, stride| {
        painted = true;
        assert_eq!(stride, 5);
        for (i, pixel) in pixels.iter_mut().enumerate() {
            *pixel = 0x100 + i as u16;
        }
        true
    }));
    assert!(painted);
    assert!(strip.take_changed());
    assert!(!strip.take_changed());

    let mut frame = [0xeeeeu16; 20];
    strip.copy_cpu(&mut frame);
    let mut expected = [0xeeeeu16; 20];
    expected[6..9].copy_from_slice(&[0x10bu16, 0x10c, 0x10d]);
    expected[11..14].copy_from_slice(&[0x110, 0x111, 0x112]);
    assert_eq!(frame, expected);
}

#[test]
fn repeat_show_repaints_only_when_paint_or_viewport_changes() {
    let mut strip = new_strip(5, 4, 4);
    assert!(strip.show(1..4, 1..3, 1, |_, _| false));
    assert!(strip.take_changed());
    assert!(!strip.take_changed());

    let mut called = false;
    assert!(strip.show(1..4, 1..3, 1, |_, _| {
        called = true;
        false
    }));
    assert!(called);
    assert!(!strip.take_changed());

    assert!(strip.show(1..4, 1..3, 1, |_, _| true));
    assert!(strip.take_changed());
    assert!(!strip.take_changed());

    assert!(strip.show(1..4, 1..3, 2, |_, _| false));
    assert!(strip.take_changed());
    assert!(!strip.take_changed());
}

#[test]
fn show_rejects_out_of_bounds_and_hide_reports_changes_once() {
    let mut strip = new_strip(5, 4, 4);
    assert!(strip.show(0..5, 0..4, 0, |_, _| false));
    assert!(strip.take_changed());
    assert!(!strip.take_changed());

    assert!(!strip.show(0..6, 0..4, 0, |_, _| panic!()));
    assert!(strip.take_changed());
    assert!(!strip.show(0..5, 0..5, 0, |_, _| panic!()));
    assert!(!strip.take_changed());
    assert!(!strip.show(0..0, 0..4, 0, |_, _| panic!()));
    assert!(!strip.show(0..5, 0..0, 0, |_, _| panic!()));
    assert!(!strip.show(0..5, 0..4, 1, |_, _| panic!()));
    assert!(!strip.show(0..5, 0..4, usize::MAX, |_, _| panic!()));
    assert!(!strip.take_changed());

    assert!(strip.show(1..4, 1..3, 1, |_, _| false));
    assert!(strip.take_changed());
    strip.hide();
    assert!(strip.take_changed());
    strip.hide();
    assert!(!strip.take_changed());

    let mut frame = [0xeeeeu16; 20];
    strip.copy_cpu(&mut frame);
    assert!(frame.iter().all(|&pixel| pixel == 0xeeee));
}
