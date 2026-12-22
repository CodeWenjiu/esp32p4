//! Bounded, content-checked raster caches. Storage is separate from the global application heap.
use core::ops::Range;
use display::{Accelerator, Mask};
use i_slint_renderer_software::{Rgb565Pixel, TargetPixel};
use ram_hot::ram_hot;
use slint::Color;

pub(super) const MAX_RADIUS: usize = 24;
const CORNER_BYTES: usize = MAX_RADIUS * MAX_RADIUS * MAX_RADIUS;
const GLYPHS: usize = 32;
const GLYPH_PIXELS: usize = 2048;
const SLOT_BYTES: usize = GLYPH_PIXELS * 3;
// Keep small labels off the three-channel DMA path. Tune against the device's
// BLEND timings, not the host replay. A cache hit needs no blend at all.
const BLEND_MIN: usize = 512;

#[derive(Clone, Copy, PartialEq)]
struct GlyphKey {
    rgb: [u8; 3],
    background: Rgb565Pixel,
    width: u16,
    height: u16,
}

pub struct RenderCache<'a> {
    corners: &'a mut [u8],
    ready: u32,
    glyphs: &'a mut [u8],
    keys: [Option<GlyphKey>; GLYPHS],
    pub corner_hits: u32,
    pub corner_lookups: u32,
    pub glyph_hits: u32,
    pub glyph_lookups: u32,
}

impl<'a> RenderCache<'a> {
    pub const BYTES: usize = CORNER_BYTES + GLYPHS * SLOT_BYTES;

    /// Short storage disables the corresponding cache, not rendering.
    pub fn new(storage: &'a mut [u8]) -> Self {
        let (corners, glyphs) = storage.split_at_mut(storage.len().min(CORNER_BYTES));
        Self {
            corners,
            glyphs,
            ready: 0,
            keys: [None; GLYPHS],
            corner_hits: 0,
            corner_lookups: 0,
            glyph_hits: 0,
            glyph_lookups: 0,
        }
    }

    /// Start a new measurement window without evicting cached pixels.
    pub fn clear_counts(&mut self) {
        self.corner_hits = 0;
        self.corner_lookups = 0;
        self.glyph_hits = 0;
        self.glyph_lookups = 0;
    }

    /// One coverage quadrant serves every position, size, colour and backdrop.
    #[ram_hot]
    pub(super) fn corner(&mut self, radius: usize) -> Option<&[u8]> {
        if !(1..=MAX_RADIUS).contains(&radius) {
            return None;
        }
        let offset = (radius - 1) * MAX_RADIUS * MAX_RADIUS;
        let mask = self.corners.get_mut(offset..offset + radius * radius)?;
        self.corner_lookups = self.corner_lookups.saturating_add(1);
        let flag = 1 << radius;
        if self.ready & flag == 0 {
            make_corner(mask, radius);
            self.ready |= flag;
        } else {
            self.corner_hits = self.corner_hits.saturating_add(1);
        }
        Some(mask)
    }

    #[ram_hot]
    pub(super) fn glyph(
        &mut self,
        frame: &mut [Rgb565Pixel],
        stride: usize,
        x: Range<usize>,
        y: Range<usize>,
        mask: Mask<'_>,
        accelerator: &mut impl Accelerator,
    ) -> bool {
        let (w, h) = (x.len(), y.len());
        let area = w * h;
        let background = frame[y.start * stride + x.start];
        let key = GlyphKey {
            width: w as u16,
            height: h as u16,
            background,
            rgb: mask.rgb,
        };
        // The pointer selects a slot only. Address reuse or collisions cannot
        // validate a hit: compare the visible mask bytes, ignoring row padding.
        let hash = (mask.data.as_ptr().addr() as u32).wrapping_mul(0x9e37_79b9);
        let index = (hash >> (u32::BITS - GLYPHS.ilog2())) as usize;
        let slot = index * SLOT_BYTES;
        let cacheable = area <= GLYPH_PIXELS
            && self.glyphs.len() >= slot + SLOT_BYTES
            && y.clone().all(|row| {
                frame[row * stride + x.start..row * stride + x.end]
                    .iter()
                    .all(|&p| p == background)
            });
        if cacheable {
            self.glyph_lookups = self.glyph_lookups.saturating_add(1);
        }
        if cacheable && self.keys[index] == Some(key) {
            let stored = &self.glyphs[slot..slot + SLOT_BYTES];
            if (0..h).all(|i| {
                stored[i * w..i * w + w] == mask.data[i * mask.stride..i * mask.stride + w]
            }) {
                let rgb = &stored[GLYPH_PIXELS..];
                for (i, row) in y.enumerate() {
                    let dst = &mut frame[row * stride + x.start..row * stride + x.end];
                    bytemuck::cast_slice_mut(dst).copy_from_slice(&rgb[2 * i * w..2 * (i + 1) * w]);
                }
                self.glyph_hits = self.glyph_hits.saturating_add(1);
                return true;
            }
        }
        let blended = area >= BLEND_MIN
            && accelerator
                .blend(bytemuck::cast_slice_mut(frame), x.clone(), y.clone(), mask)
                .is_ok();
        if !cacheable {
            return blended;
        }
        let (stored, rgb) = self.glyphs[slot..slot + SLOT_BYTES].split_at_mut(GLYPH_PIXELS);
        for (i, row) in y.enumerate() {
            let dst = &mut frame[row * stride + x.start..row * stride + x.end];
            let coverage = &mask.data[i * mask.stride..i * mask.stride + w];
            if !blended {
                for (pixel, &a) in dst.iter_mut().zip(coverage) {
                    cover(pixel, mask.rgb, a);
                }
            }
            stored[i * w..i * w + w].copy_from_slice(coverage);
            rgb[2 * i * w..2 * (i + 1) * w].copy_from_slice(bytemuck::cast_slice(dst));
        }
        self.keys[index] = Some(key);
        true
    }
}

// Both callers are SRAM hot paths. Inline the blend rather than calling it per pixel.
#[inline]
pub(super) fn cover(pixel: &mut Rgb565Pixel, [r, g, b]: [u8; 3], alpha: u8) {
    match alpha {
        0 => (),
        255 => *pixel = Rgb565Pixel::from_rgb(r, g, b),
        _ => pixel.blend(Color::from_argb_u8(alpha, r, g, b).into()),
    }
}

// Match Slint 1.19's tangent at the centre of each scanline (1/16 px
// position, Q13 normal). Do the square root once per radius/row, not per pad.
#[ram_hot]
fn make_corner(mask: &mut [u8], radius: usize) {
    let r = radius as u32 * 16;
    for y in 0..radius {
        let dy = r - (y as u32 * 16 + 8);
        let square = r * r - dy * dy;
        let floor = square.isqrt();
        let dx = floor + u32::from(square - floor * floor > floor);
        let normal = (dx * 8192 / r) as i32;
        // The renderer quantizes the ramp extent separately from its slope.
        // Endpoints are fully transparent/opaque even if the slope rounds down.
        let half = (8 * r / dx) as i32;
        for x in 0..radius {
            let distance = x as i32 * 16 + 8 - (r - dx) as i32;
            mask[y * radius + x] = if distance <= -half {
                0
            } else if distance >= half {
                255
            } else {
                (128 + ((distance * normal) >> 9)).clamp(0, 255) as u8
            };
        }
    }
}
