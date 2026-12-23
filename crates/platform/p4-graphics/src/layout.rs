//! P4 DMA2D geometry. Units here are pixels except where explicitly named.
#[cfg(any(target_os = "none", test))]
use crate::Mask;
use core::ops::Range;

pub const ALIGN: usize = 128;
pub const TILE_PIXELS: usize = 4096;
pub const SCRATCH_BYTES: usize = TILE_PIXELS * 3;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub(crate) width: usize,
    pub(crate) height: usize,
}

impl Layout {
    pub fn new(width: usize, height: usize) -> Option<Self> {
        if !(1..1 << 14).contains(&width)
            || !(1..1 << 14).contains(&height)
            || !(width * height * 2).is_multiple_of(ALIGN)
        {
            return None;
        }
        Some(Self { width, height })
    }

    pub fn width(self) -> usize {
        self.width
    }

    pub fn height(self) -> usize {
        self.height
    }

    pub fn frame_bytes(self) -> usize {
        self.width * self.height * 2
    }

    pub fn contains(self, pixels: usize, x: &Range<usize>, y: &Range<usize>) -> bool {
        pixels == self.width * self.height
            && !x.is_empty()
            && !y.is_empty()
            && x.end <= self.width
            && y.end <= self.height
    }

    /// Return destination and source cache bands in rows. Both buffers must
    /// contain complete rows of this stride; their heights may differ.
    pub fn copy_bands(
        self,
        dst_len: usize,
        src_len: usize,
        x: &Range<usize>,
        (left, top): (usize, usize),
        y: &Range<usize>,
    ) -> Option<[Range<usize>; 2]> {
        if !self.contains(dst_len, x, y) || (left | x.start | x.end) & 1 != 0 {
            return None;
        }
        let src = Self::new(self.width, src_len / self.width)?;
        let sx = left..left.checked_add(x.len())?;
        let sy = top..top.checked_add(y.len())?;
        src.contains(src_len, &sx, &sy)
            .then(|| [self.band(y), src.band(&sy)])
    }

    /// Minimise the synchronized band without cutting a PSRAM cache line.
    pub fn band(self, y: &Range<usize>) -> Range<usize> {
        let line_pixels = ALIGN / 2;
        let rows = line_pixels
            >> self
                .width
                .trailing_zeros()
                .min(line_pixels.trailing_zeros());
        (y.start / rows * rows)..y.end.next_multiple_of(rows)
    }
}

/// Stage both inputs in ordinary DMA memory (embedded glyphs may live in flash).
/// The output aliases the staged background, never the original framebuffer.
#[cfg(any(target_os = "none", test))]
pub(crate) struct Tile<'a> {
    pub background: &'a mut [u16],
    pub alpha: &'a mut [u8],
    pub pitch: usize,
}

#[cfg(any(target_os = "none", test))]
impl<'a> Tile<'a> {
    pub fn stage(
        scratch: &'a mut [u8],
        frame: &[u16],
        layout: Layout,
        x: &Range<usize>,
        y: &Range<usize>,
        mask: Mask<'_>,
    ) -> Option<Self> {
        if scratch.len() < SCRATCH_BYTES
            || !layout.contains(frame.len(), x, y)
            || !mask.fits(x.len(), y.len())
        {
            return None;
        }
        let pitch = x.len().next_multiple_of(4);
        let n = pitch * y.len();
        if n > TILE_PIXELS {
            return None;
        }
        let (colors, alpha) = scratch.split_at_mut(2 * TILE_PIXELS);
        let background =
            bytemuck::try_cast_slice_mut::<_, u16>(&mut colors[..(2 * n).next_multiple_of(ALIGN)])
                .ok()?;
        let alpha = &mut alpha[..n.next_multiple_of(ALIGN)];
        for (i, row) in y.clone().enumerate() {
            let start = row * layout.width + x.start;
            let dst = i * pitch..i * pitch + x.len();
            background[dst.clone()].copy_from_slice(&frame[start..start + x.len()]);
            alpha[dst].copy_from_slice(&mask.data[i * mask.stride..i * mask.stride + x.len()]);
        }
        Some(Self {
            background,
            alpha,
            pitch,
        })
    }

    pub fn commit(self, frame: &mut [u16], stride: usize, x: Range<usize>, y: Range<usize>) {
        for (i, row) in y.enumerate() {
            let start = row * stride + x.start;
            frame[start..start + x.len()]
                .copy_from_slice(&self.background[i * self.pitch..i * self.pitch + x.len()]);
        }
    }
}

#[cfg(test)]
mod tests;
