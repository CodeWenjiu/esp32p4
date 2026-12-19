use crate::RenderCache;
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
