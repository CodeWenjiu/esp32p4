//! Retain one Slint scene, independently of the two buffers owned by scanout.
use crate::{RenderCache, Ui};
use display::Accelerator;
use slint::{
    ComponentHandle,
    platform::software_renderer::{PhysicalRegion, RepaintBufferType},
};

pub struct Scene<'a> {
    pixels: &'a mut [u16],
    previous: PhysicalRegion,
}

impl<'a> Scene<'a> {
    /// Supply one full RGB565 canvas per window, or an empty slice to render
    /// directly into alternating buffers when the extra storage is unavailable.
    pub fn new(pixels: &'a mut [u16]) -> Self {
        Self {
            pixels,
            previous: PhysicalRegion::default(),
        }
    }

    /// Before starting scanout, initialize both idle buffers. Otherwise the
    /// first interactive frame must synchronize a whole screen of old damage.
    pub fn draw_first<C: ComponentHandle>(
        &mut self,
        view: &Ui<C>,
        [front, back]: [&mut [u16]; 2],
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
    ) -> Option<PhysicalRegion> {
        let damage = self.draw(view, front, cache, accelerator)?;
        if self.pixels.len() == back.len() && back.len() == front.len() {
            let size = view.window.size();
            Window {
                left: 0,
                right: size.width as usize,
                top: 0,
                bottom: size.height as usize,
            }
            .copy(back, self.pixels, size.width as usize, accelerator);
            self.previous = PhysicalRegion::default();
        }
        Some(damage)
    }

    /// Alternate scanout buffers only on Some. The returned region is Slint's
    /// new damage, not the (potentially larger) area copied to this back buffer.
    pub fn draw<C: ComponentHandle>(
        &mut self,
        view: &Ui<C>,
        back: &mut [u16],
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
    ) -> Option<PhysicalRegion> {
        self.prepare(view, cache, accelerator)(back)
    }

    /// Rasterize without waiting for an idle scanout buffer. Invoke the returned
    /// operation once after the flip barrier, or abandon the whole display session.
    pub(crate) fn prepare<C: ComponentHandle>(
        &mut self,
        view: &Ui<C>,
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
    ) -> impl FnOnce(&mut [u16]) -> Option<PhysicalRegion> {
        let size = view.window.size();
        let stride = size.width as usize;
        let retained = self.pixels.len() == stride * size.height as usize;
        let damage = if retained {
            view.render_into(
                self.pixels,
                cache,
                accelerator,
                RepaintBufferType::ReusedBuffer,
            )
            .filter(|d| d.bounding_box_size().width != 0)
        } else {
            None
        };
        move |back| {
            if !retained {
                return view.draw_accelerated(back, cache, accelerator);
            }
            let damage = damage?;
            self.present(back, stride, &damage, accelerator);
            Some(damage)
        }
    }

    fn present(
        &mut self,
        back: &mut [u16],
        stride: usize,
        damage: &PhysicalRegion,
        accelerator: &mut impl Accelerator,
    ) {
        // The idle buffer is two presents old. Copy both generations from the
        // latest scene; never read the scanned frame or union the generations
        // through Slint's three-rectangle damage limit. The first full damage
        // also seeds the second buffer at the first flip.
        let mut pending = [Window::default(); 6];
        let mut count = 0;
        for (p, s) in self.previous.iter().chain(damage.iter()) {
            let mut next = Window {
                left: p.x as usize & !1,
                right: (p.x as usize + s.width as usize)
                    .next_multiple_of(2)
                    .min(stride),
                top: p.y as usize,
                bottom: p.y as usize + s.height as usize,
            };
            // iter() splits overlapping rectangles into disjoint horizontal
            // strips. Recombine cheap neighbours, but not entire rows of static UI.
            let mut i = 0;
            while i < count {
                let union = pending[i].union(next);
                if union.area() <= pending[i].area() + next.area() + 512 {
                    next = union;
                    count -= 1;
                    pending[i] = pending[count];
                } else {
                    i += 1;
                }
            }
            if count == pending.len() {
                count -= 1;
                pending[count].copy(back, self.pixels, stride, accelerator);
            }
            pending[count] = next;
            count += 1;
        }
        for window in &pending[..count] {
            window.copy(back, self.pixels, stride, accelerator);
        }
        self.previous = damage.clone();
    }
}

#[derive(Default, Clone, Copy)]
struct Window {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

impl Window {
    fn area(self) -> usize {
        (self.right - self.left) * (self.bottom - self.top)
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn copy(
        self,
        back: &mut [u16],
        scene: &[u16],
        stride: usize,
        accelerator: &mut impl Accelerator,
    ) {
        if self.area() >= 1024
            && self.right.is_multiple_of(2)
            && accelerator
                .copy(back, scene, self.left..self.right, self.top..self.bottom)
                .is_ok()
        {
            return;
        }
        for row in self.top..self.bottom {
            let span = row * stride + self.left..row * stride + self.right;
            back[span.clone()].copy_from_slice(&scene[span]);
        }
    }
}
