//! Slint RGB565 raster hooks. Unsupported operations return false before any
//! destination write, leaving Slint's normal clipping and compositing intact.
use crate::{
    RenderCache,
    cache::{MAX_RADIUS, cover},
};
use core::ops::Range;
use display::{Accelerator, Mask};
use i_slint_renderer_software::{
    DrawRectangleArgs, DrawTextureArgs, PhysicalRegion, RenderingRotation, Rgb565Pixel,
    TargetPixel, TargetPixelBuffer, TexturePixelFormat,
};
use ram_hot::ram_hot;
use slint::Brush;

const MIN_WIDTH: usize = 32;
const MIN_AREA: usize = 1024;

pub(super) struct Surface<'a, 'storage, A> {
    pub pixels: &'a mut [Rgb565Pixel],
    pub stride: usize,
    pub accelerator: &'a mut A,
    pub cache: &'a mut RenderCache<'storage>,
}

impl<A: Accelerator> Surface<'_, '_, A> {
    #[ram_hot]
    fn solid(&mut self, x: Range<usize>, y: Range<usize>, pixel: Rgb565Pixel) {
        // DMA2D RX writes whole words. Never round a dirty edge outwards.
        let aligned = x.start.next_multiple_of(2)..(x.end & !1);
        if aligned.len() >= MIN_WIDTH
            && aligned.len() * y.len() >= MIN_AREA
            && self
                .accelerator
                .fill(
                    bytemuck::cast_slice_mut(self.pixels),
                    aligned.clone(),
                    y.clone(),
                    pixel.0,
                )
                .is_ok()
        {
            if aligned != x {
                for row in y {
                    let line = self.line_slice(row);
                    line[x.start..aligned.start].fill(pixel);
                    line[aligned.end..x.end].fill(pixel);
                }
            }
        } else if x.len() == self.stride {
            fill(
                &mut self.pixels[y.start * self.stride..y.end * self.stride],
                pixel,
            );
        } else {
            for row in y {
                fill(&mut self.line_slice(row)[x.clone()], pixel);
            }
        }
    }
}

impl<A: Accelerator> TargetPixelBuffer for Surface<'_, '_, A> {
    type TargetPixel = Rgb565Pixel;

    fn line_slice(&mut self, line: usize) -> &mut [Rgb565Pixel] {
        let start = line * self.stride;
        &mut self.pixels[start..start + self.stride]
    }

    fn num_lines(&self) -> usize {
        self.pixels.len() / self.stride
    }

    #[ram_hot]
    fn fill_background(&mut self, brush: &Brush, region: &PhysicalRegion) -> bool {
        let Brush::SolidColor(color) = brush else {
            return false;
        };
        if color.alpha() != 255 {
            return false;
        }
        let mut pixel = Rgb565Pixel::background();
        pixel.blend((*color).into());
        for (origin, size) in region.iter() {
            let (x, y) = (origin.x as usize, origin.y as usize);
            self.solid(
                x..x + size.width as usize,
                y..y + size.height as usize,
                pixel,
            );
        }
        true
    }

    #[ram_hot]
    fn draw_rectangle(&mut self, rect: &DrawRectangleArgs, clip: &PhysicalRegion) -> bool {
        let Brush::SolidColor(color) = &rect.background else {
            return false;
        };
        if rect.alpha != 255 || rect.border_width != 0.0 || color.alpha() != 255 {
            return false;
        }
        let radius = rect.top_left_radius;
        let right = rect.x + rect.width;
        let bottom = rect.y + rect.height;
        let edges = [rect.x, rect.y, right, bottom];
        if radius != radius as u16 as f32
            || radius > MAX_RADIUS as f32
            || rect.top_right_radius != radius
            || rect.bottom_left_radius != radius
            || rect.bottom_right_radius != radius
            || rect.width < radius * 2.0
            || rect.height < radius * 2.0
        {
            return false;
        }
        let r = radius as usize;
        if r == 0 && rect.width < MIN_WIDTH as f32 {
            return false;
        }
        // Slint 1.19 rounds both edges, not the width. For rounded shapes
        // it also computes clip offsets *before* rounding. Only reuse the
        // quadrant at fractional positions when the whole shape is visible.
        if edges.iter().any(|&v| v != v as u16 as f32)
            && !clip.iter().any(|(p, s)| {
                p.x as f32 <= rect.x
                    && p.y as f32 <= rect.y
                    && p.x as f32 + s.width as f32 >= right
                    && p.y as f32 + s.height as f32 >= bottom
            })
        {
            return false;
        }
        let [left, top, right, bottom] = edges.map(|v| (v + 0.5) as usize);
        let rgb = [color.red(), color.green(), color.blue()];
        let pixel = Rgb565Pixel::from_rgb(rgb[0], rgb[1], rgb[2]);
        // Draw the straight centre using FILL. Only the top and bottom r rows
        // use the cached quadrant; reflect it about both axes without resampling.
        for (p, s) in clip.iter() {
            let x = (p.x as usize).max(left)..(p.x as usize + s.width as usize).min(right);
            let y = (p.y as usize).max(top)..(p.y as usize + s.height as usize).min(bottom);
            if x.is_empty() || y.is_empty() {
                continue;
            }
            if r != 0 {
                let Some(mask) = self.cache.corner(r) else {
                    return false;
                };
                // A dirty strip between the left and right corners can be
                // filled in one pass, including the top and bottom caps.
                if x.start >= left + r && x.end <= right - r {
                    self.solid(x, y, pixel);
                    continue;
                }
                let cap_rows = (y.start..y.end.min(top + r)).chain(y.start.max(bottom - r)..y.end);
                for row in cap_rows {
                    let offset = (row - top).min(bottom - row - 1) * r;
                    let edge = &mask[offset..offset + r];
                    let line = &mut self.pixels[row * self.stride..(row + 1) * self.stride];
                    for col in x.start..x.end.min(left + r) {
                        cover(&mut line[col], rgb, edge[col - left]);
                    }
                    let a = x.start.max(left + r);
                    let b = x.end.min(right - r);
                    if a < b {
                        fill(&mut line[a..b], pixel);
                    }
                    for col in x.start.max(right - r)..x.end {
                        cover(&mut line[col], rgb, edge[right - col - 1]);
                    }
                }
            }
            let middle = y.start.max(top + r)..y.end.min(bottom - r);
            if !middle.is_empty() {
                self.solid(x, middle, pixel);
            }
        }
        true
    }

    #[ram_hot]
    fn draw_texture(&mut self, args: &DrawTextureArgs, clip: &PhysicalRegion) -> bool {
        let Some(color) = args.colorize else {
            return false;
        };
        if args.alpha != 255
            || color.alpha() != 255
            || args.tiling.is_some()
            || args.rotation != RenderingRotation::NoRotation
            || args.dst_x < 0
            || args.dst_y < 0
        {
            return false;
        }
        let src = args.source();
        let (w, h) = (args.dst_width, args.dst_height);
        if src.pixel_format != TexturePixelFormat::AlphaMap
            || w != src.width as usize
            || h != src.height as usize
            || w > 4096
            || h > 4096
            || !(48..=4096).contains(&(w * h))
        {
            return false;
        }
        let x = args.dst_x as usize..args.dst_x as usize + w;
        let y = args.dst_y as usize..args.dst_y as usize + h;
        // A bounding box alone is not sufficient: holes between damage regions
        // must not be blended a second time. Let Slint handle split glyphs.
        if !clip.iter().any(|(p, s)| {
            p.x as usize <= x.start
                && p.y as usize <= y.start
                && p.x as usize + s.width as usize >= x.end
                && p.y as usize + s.height as usize >= y.end
        }) {
            return false;
        }
        let mask = Mask {
            data: src.data,
            stride: src.byte_stride,
            rgb: [color.red(), color.green(), color.blue()],
        };
        mask.fits(w, h)
            && self
                .cache
                .glyph(self.pixels, self.stride, x, y, mask, self.accelerator)
    }
}

// Use native 32-bit stores for pixel pairs without widening a dirty span.
#[ram_hot]
fn fill(row: &mut [Rgb565Pixel], pixel: Rgb565Pixel) {
    let (head, pairs, tail) = bytemuck::pod_align_to_mut::<_, u32>(row);
    head.fill(pixel);
    pairs.fill(u32::from(pixel.0) * 0x0001_0001);
    tail.fill(pixel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Probe {
        calls: usize,
        success: bool,
    }

    impl Accelerator for Probe {
        type Error = core::fmt::Error;
        fn fill(
            &mut self,
            pixels: &mut [u16],
            x: Range<usize>,
            y: Range<usize>,
            color: u16,
        ) -> Result<(), Self::Error> {
            self.calls += 1;
            assert_eq!(x, 6..154);
            assert_eq!(y, 3..69);
            for row in y {
                pixels[row * 160 + x.start..row * 160 + x.end].fill(if self.success {
                    color
                } else {
                    !color
                });
                if !self.success {
                    return Err(core::fmt::Error);
                }
            }
            Ok(())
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
            panic!("unexpected blend")
        }
    }

    #[test]
    fn odd_dirty_edges_and_partial_dma_failure_match_cpu_fill() {
        const STRIDE: usize = 160;
        let guard = Rgb565Pixel(0x1379);
        let pixel = Rgb565Pixel(0xabcd);
        let mut expected = alloc::vec![guard; STRIDE * 72];
        for row in &mut expected.as_chunks_mut::<STRIDE>().0[3..69] {
            row[5..155].fill(pixel);
        }
        for success in [true, false] {
            let mut accelerator = Probe { calls: 0, success };
            let mut pixels = alloc::vec![guard; expected.len()];
            Surface {
                pixels: &mut pixels,
                stride: STRIDE,
                accelerator: &mut accelerator,
                cache: &mut RenderCache::new(&mut []),
            }
            .solid(5..155, 3..69, pixel);
            assert_eq!(accelerator.calls, 1);
            assert!(pixels == expected);
        }
    }

    #[test]
    fn narrow_or_short_spans_stay_on_the_cpu() {
        let mut pixels = alloc::vec![Rgb565Pixel(0); 160 * 128];
        let mut surface = Surface {
            pixels: &mut pixels,
            stride: 160,
            accelerator: &mut Probe::default(),
            cache: &mut RenderCache::new(&mut []),
        };
        surface.solid(0..30, 0..128, Rgb565Pixel(1));
        surface.solid(0..160, 0..3, Rgb565Pixel(2));
        assert_eq!(pixels[2 * 160 + 159].0, 2);
        assert_eq!(pixels[3 * 160 + 29].0, 1);
        assert_eq!(pixels[3 * 160 + 30].0, 0);
    }

    #[test]
    fn packed_fill_stays_inside_unaligned_spans() {
        let pixel = Rgb565Pixel(0x29ab);
        for start in 0..4 {
            for end in start..=13 {
                let mut row = [Rgb565Pixel(0x5555); 13];
                let mut expected = row;
                expected[start..end].fill(pixel);
                fill(&mut row[start..end], pixel);
                assert_eq!(row, expected);
            }
        }
    }
}
