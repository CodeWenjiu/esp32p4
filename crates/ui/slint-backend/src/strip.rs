//! A single opaque RGB565 overlay, with the same stride as the main window.
//! The application owns invalidation of its tiles and of the Slint backing
//! rectangle when the overlay moves or disappears.
use core::ops::Range;

pub struct Strip {
    pub(crate) pixels: &'static mut [u16],
    width: usize,
    height: usize,
    pub(crate) visible: Option<Viewport>,
    changed: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Viewport {
    pub x: Range<usize>,
    pub y: Range<usize>,
    pub source_left: usize,
    pub source_top: usize,
}

impl Strip {
    pub fn new(storage: &'static mut [u8], (width, height): (usize, usize)) -> Self {
        Self {
            pixels: bytemuck::try_cast_slice_mut(storage).unwrap_or_default(),
            width,
            height,
            visible: None,
            changed: false,
        }
    }

    pub fn fits(&self, stride: usize, rows: usize) -> bool {
        stride != 0 && stride == self.width && self.pixels.len() / stride >= rows
    }

    /// The callback runs only if the complete viewport fits both images. Return
    /// true if it changed visible pixels without changing the scroll position.
    pub fn show(
        &mut self,
        x: Range<usize>,
        y: Range<usize>,
        source_top: usize,
        paint: impl FnOnce(&mut [u16], usize) -> bool,
    ) -> bool {
        if x.is_empty()
            || y.is_empty()
            || x.end > self.width
            || y.end > self.height
            || source_top.saturating_add(y.len()) > self.pixels.len() / self.width
        {
            self.hide();
            return false;
        }
        let viewport = Viewport {
            source_left: x.start,
            x,
            y,
            source_top,
        };
        self.changed |= paint(self.pixels, self.width) || self.visible.as_ref() != Some(&viewport);
        self.visible = Some(viewport);
        true
    }

    /// Release the strip for reuse by page transitions. Rebuild all visible
    /// tiles before showing the strip again.
    pub fn hide(&mut self) {
        self.changed |= self.visible.take().is_some();
    }

    /// Capture the outgoing page before Slint paints the destination. If a
    /// scrolling overlay just closed, its pixels are still here, not in the
    /// retained scene. Move those rows first, then fill in the four margins.
    #[cfg(any(target_os = "none", test))]
    pub(crate) fn snapshot(
        &mut self,
        scene: &[u16],
        outgoing: Option<&Viewport>,
        accelerator: &mut impl display::Accelerator,
    ) -> bool {
        use crate::scene::Window;
        let (width, height) = (self.width, self.height);
        if self.visible.is_some()
            || width < 4
            || !width.is_multiple_of(2)
            || !self.fits(width, height)
            || scene.len() != width * height
        {
            return false;
        }
        let full = Window {
            left: 0,
            right: width,
            top: 0,
            bottom: height,
        };
        if let Some(v) = outgoing {
            let start = v.source_top * width;
            self.pixels
                .copy_within(start..start + v.y.len() * width, v.y.start * width);
            let band = Window {
                top: v.y.start,
                bottom: v.y.end,
                ..full
            };
            for window in [
                Window {
                    bottom: band.top,
                    ..full
                },
                Window {
                    top: band.bottom,
                    ..full
                },
                Window {
                    right: v.x.start,
                    ..band
                },
                Window {
                    left: v.x.end,
                    ..band
                },
            ] {
                if window.area() > 0 {
                    window.copy(&mut self.pixels[..scene.len()], scene, width, accelerator);
                }
            }
        } else {
            full.copy(&mut self.pixels[..scene.len()], scene, width, accelerator);
        }
        true
    }

    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    pub fn copy_cpu(&self, frame: &mut [u16]) {
        if let Some(v) = &self.visible {
            v.copy_cpu(self.pixels, frame, self.width);
        }
    }
}

impl Viewport {
    pub(crate) fn copy_cpu(&self, source: &[u16], frame: &mut [u16], stride: usize) {
        for (i, row) in self.y.clone().enumerate() {
            let src = (self.source_top + i) * stride + self.source_left;
            let dst = row * stride + self.x.start;
            frame[dst..dst + self.x.len()].copy_from_slice(&source[src..src + self.x.len()]);
        }
    }
}

impl slint_window::Overlay for Strip {
    fn fits(&self, stride: usize, rows: usize) -> bool {
        self.fits(stride, rows)
    }
    fn hide(&mut self) {
        self.hide()
    }
    fn show(
        &mut self,
        x: Range<usize>,
        y: Range<usize>,
        source_top: usize,
        paint: &mut dyn FnMut(&mut [u16], usize) -> bool,
    ) -> bool {
        self.show(x, y, source_top, paint)
    }
}
