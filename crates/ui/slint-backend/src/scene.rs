//! Retain one Slint scene, independently of the two buffers owned by scanout.
use crate::{RenderCache, Ui};
use display::Accelerator;
use ram_hot::ram_hot;
use slint::{
    ComponentHandle,
    platform::software_renderer::{PhysicalRegion, RepaintBufferType},
};

pub(crate) fn render_into<C: ComponentHandle>(
    view: &Ui<C>,
    pixels: &mut [u16],
    cache: &mut RenderCache<'_>,
    accelerator: &mut impl Accelerator,
    mode: RepaintBufferType,
) -> Option<PhysicalRegion> {
    let mut damage = None;
    view.window().draw_if_needed(|renderer| {
        renderer.set_repaint_buffer_type(mode);
        damage = Some(renderer.render_into_buffer(&mut crate::surface::Surface {
            pixels: bytemuck::cast_slice_mut(pixels),
            stride: view.window().size().width as usize,
            accelerator,
            cache,
        }));
    });
    damage
}

pub struct Scene<'a> {
    pub(crate) pixels: &'a mut [u16],
    previous: PhysicalRegion,
    restore: u8,
}

impl<'a> Scene<'a> {
    /// Supply one full RGB565 canvas per window, or an empty slice to render
    /// directly into alternating buffers when the extra storage is unavailable.
    pub fn new(pixels: &'a mut [u16]) -> Self {
        Self {
            pixels,
            previous: PhysicalRegion::default(),
            restore: 0,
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
            let size = view.window().size();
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
    #[ram_hot]
    pub fn draw<C: ComponentHandle>(
        &mut self,
        view: &Ui<C>,
        back: &mut [u16],
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
    ) -> Option<PhysicalRegion> {
        match self.prepare(view, cache, accelerator, false) {
            Prepared::Direct => render_into(
                view,
                back,
                cache,
                accelerator,
                RepaintBufferType::SwappedBuffers,
            ),
            Prepared::Idle => None,
            Prepared::Copy(windows) => {
                for &window in windows.as_slice() {
                    window.copy(back, self.pixels, windows.stride, accelerator);
                }
                Some(self.previous.clone())
            }
        }
    }

    /// Both alternating buffers may contain a mix of the two pages. Repair
    /// them on their next actual presents, even if Slint only dirties a label.
    #[cfg(any(target_os = "none", test))]
    pub(crate) fn invalidate_scanout(&mut self) {
        self.restore = 2;
    }

    /// Rasterize before the flip barrier. Execute the plan once on the idle
    /// buffer, or abandon the session: damage history advances with this call.
    #[ram_hot]
    pub(crate) fn prepare<C: ComponentHandle>(
        &mut self,
        view: &Ui<C>,
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
        overlay_changed: bool,
    ) -> Prepared {
        let size = view.window().size();
        let stride = size.width as usize;
        if self.pixels.len() != stride * size.height as usize {
            return Prepared::Direct;
        }
        let damage = render_into(
            view,
            self.pixels,
            cache,
            accelerator,
            RepaintBufferType::ReusedBuffer,
        )
        .unwrap_or_default();
        self.plan(damage, stride, size.height as usize, overlay_changed)
    }

    fn plan(
        &mut self,
        damage: PhysicalRegion,
        stride: usize,
        height: usize,
        overlay_changed: bool,
    ) -> Prepared {
        // A strip-only flip also advances the age of the back buffer. It must
        // replay the previous Slint damage even when this frame has none.
        if !overlay_changed && damage.bounding_box_size().width == 0 {
            return Prepared::Idle;
        }
        if self.restore != 0 {
            self.restore -= 1;
            self.previous = damage;
            let mut pending = [Window::default(); 6];
            pending[0] = Window {
                right: stride,
                bottom: height,
                ..Window::default()
            };
            return Prepared::Copy(Windows {
                pending,
                count: 1,
                stride,
            });
        }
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
                // A plan is bounded even when overlapping regions split into
                // many strips. A larger copy is safe; dropping a strip is not.
                next = next.union(pending[count]);
            }
            pending[count] = next;
            count += 1;
        }
        self.previous = damage;
        Prepared::Copy(Windows {
            pending,
            count,
            stride,
        })
    }
}

// Keep the six-window plan inline (104 bytes on P4), not a heap allocation per frame.
#[cfg_attr(target_pointer_width = "64", allow(clippy::large_enum_variant))]
pub(crate) enum Prepared {
    Direct,
    Idle,
    Copy(Windows),
}

pub(crate) struct Windows {
    pending: [Window; 6],
    count: usize,
    pub stride: usize,
}

impl Windows {
    pub fn as_slice(&self) -> &[Window] {
        &self.pending[..self.count]
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Window {
    pub left: usize,
    pub right: usize,
    pub top: usize,
    pub bottom: usize,
}

impl Window {
    pub fn area(self) -> usize {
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

    #[ram_hot]
    pub fn copy(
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
        self.copy_cpu(back, scene, stride);
    }

    #[ram_hot]
    pub fn copy_cpu(self, back: &mut [u16], scene: &[u16], stride: usize) {
        for row in self.top..self.bottom {
            let span = row * stride + self.left..row * stride + self.right;
            back[span.clone()].copy_from_slice(&scene[span]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    use core::ops::Range;
    use display::Mask;

    const SENTINEL: u16 = 0xdead;

    struct CopyFailure {
        calls: usize,
    }

    impl Accelerator for CopyFailure {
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
            frame: &mut [u16],
            _: &[u16],
            x: Range<usize>,
            y: Range<usize>,
        ) -> Result<(), Self::Error> {
            self.calls += 1;
            for row in y {
                frame[row * 160 + x.start..row * 160 + x.end].fill(SENTINEL);
            }
            Err(core::fmt::Error)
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
    fn slide_repairs_both_scanout_buffers_even_across_idle_ticks() {
        let mut scene = Scene::new(&mut []);
        scene.invalidate_scanout();
        for _ in 0..2 {
            assert!(matches!(
                scene.plan(PhysicalRegion::default(), 480, 854, false),
                Prepared::Idle
            ));
            let Prepared::Copy(windows) = scene.plan(PhysicalRegion::default(), 480, 854, true)
            else {
                panic!()
            };
            assert_eq!(windows.as_slice()[0].area(), 480 * 854);
        }
        let Prepared::Copy(windows) = scene.plan(PhysicalRegion::default(), 480, 854, true) else {
            panic!()
        };
        assert!(windows.as_slice().is_empty());
    }

    #[test]
    fn failed_copy_falls_back_to_cpu_without_touching_other_pixels() {
        const STRIDE: usize = 160;
        let window = Window {
            left: 2,
            right: 130,
            top: 1,
            bottom: 20,
        };
        let scene: Vec<u16> = (0..STRIDE * 32)
            .map(|index| 0x1000 + index as u16)
            .collect();
        let mut back = vec![0x5555; scene.len()];
        let mut accelerator = CopyFailure { calls: 0 };

        window.copy(&mut back, &scene, STRIDE, &mut accelerator);

        assert_eq!(accelerator.calls, 1);
        for row in 0..32 {
            for col in 0..STRIDE {
                let index = row * STRIDE + col;
                let inside = (window.left..window.right).contains(&col)
                    && (window.top..window.bottom).contains(&row);
                assert_eq!(back[index], if inside { scene[index] } else { 0x5555 });
            }
        }
    }
}
