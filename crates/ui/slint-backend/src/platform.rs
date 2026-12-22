//! One visible Slint window plus optional offscreen tiles, sharing a monotonic clock.
use crate::{RenderCache, input::Pointer, surface::Surface};
use alloc::{boxed::Box, rc::Rc};
use core::{cell::Cell, time::Duration};
use display::Accelerator;
use slint::{
    ComponentHandle, PhysicalSize,
    platform::{
        self, Platform, WindowAdapter,
        software_renderer::{
            MinimalSoftwareWindow, PhysicalRegion, RepaintBufferType, Rgb565Pixel,
        },
    },
};

struct PlatformAdapter {
    created: Rc<Cell<Option<Rc<MinimalSoftwareWindow>>>>,
    now: fn() -> Duration,
}

impl Platform for PlatformAdapter {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        self.created.set(Some(window.clone()));
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        (self.now)()
    }
}

pub struct Ui<C> {
    pub component: C,
    pub(super) window: Rc<MinimalSoftwareWindow>,
    pub(super) pointer: Cell<Pointer>,
    pub(super) sliding: Cell<bool>,
    created: Rc<Cell<Option<Rc<MinimalSoftwareWindow>>>>,
}

impl<C: ComponentHandle> Ui<C> {
    /// Install the application's only Slint platform on the foreground thread.
    pub fn new(
        size: PhysicalSize,
        now: fn() -> Duration,
        create: fn() -> Result<C, slint::PlatformError>,
    ) -> Self {
        let created = Rc::default();
        platform::set_platform(Box::new(PlatformAdapter {
            created: Rc::clone(&created),
            now,
        }))
        .expect("install UI platform");
        let component = create().expect("create screen");
        component.window().set_size(size);
        let window = created.take().expect("screen window");
        component.show().expect("show screen");
        window.request_redraw();
        Self {
            component,
            window,
            pointer: Cell::new(Pointer::Idle),
            sliding: Cell::new(false),
            created,
        }
    }

    /// Create a separate software window for rasterizing opaque, reusable tiles.
    /// The factory must construct one new component, not reuse the main window.
    pub fn offscreen<T: ComponentHandle>(
        &self,
        create: fn() -> Result<T, slint::PlatformError>,
    ) -> Option<Offscreen<T>> {
        self.created.take();
        let component = create().ok()?;
        let _ = component.window();
        Some(Offscreen {
            component,
            window: self.created.take()?,
        })
    }

    pub fn is_animating(&self) -> bool {
        self.sliding.get() || self.window.has_active_animations()
    }

    pub fn is_sliding(&self) -> bool {
        self.sliding.get()
    }

    /// Alternate buffers only after a successful draw. Slint includes the previous
    /// frame's damage to account for the two-frame age of the back buffer.
    pub fn draw(&self, pixels: &mut [u16]) -> bool {
        self.draw_region(pixels).is_some()
    }

    /// Returns the painted region, including any damage from the previous frame.
    pub fn draw_region(&self, pixels: &mut [u16]) -> Option<PhysicalRegion> {
        let mut damage = None;
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::SwappedBuffers);
            let stride = self.window.size().width as usize;
            damage =
                Some(renderer.render(bytemuck::cast_slice_mut::<_, Rgb565Pixel>(pixels), stride));
        });
        damage
    }

    /// Use caller-owned, bounded caches and synchronous raster operations.
    /// The same cache can be used with both buffers; it never borrows their pixels.
    pub fn draw_accelerated(
        &self,
        pixels: &mut [u16],
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
    ) -> Option<PhysicalRegion> {
        self.render_into(
            pixels,
            cache,
            accelerator,
            RepaintBufferType::SwappedBuffers,
        )
    }

    pub(super) fn render_into(
        &self,
        pixels: &mut [u16],
        cache: &mut RenderCache<'_>,
        accelerator: &mut impl Accelerator,
        mode: RepaintBufferType,
    ) -> Option<PhysicalRegion> {
        let mut damage = None;
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(mode);
            damage = Some(renderer.render_into_buffer(&mut Surface {
                pixels: bytemuck::cast_slice_mut(pixels),
                stride: self.window.size().width as usize,
                accelerator,
                cache,
            }));
        });
        damage
    }

    pub fn wait_ms(&self, until_tick: u64) -> u32 {
        let mut wait = until_tick;
        if self.window.has_active_animations() {
            wait = wait.min(16);
        }
        if let Some(delay) = platform::duration_until_next_timer_update() {
            wait = wait.min(delay.as_millis() as u64);
        }
        wait.clamp(1, 1000) as u32
    }
}

pub struct Offscreen<T> {
    pub component: T,
    window: Rc<MinimalSoftwareWindow>,
}

impl<T> Offscreen<T> {
    /// Each destination is independent, even when the component did not change.
    /// Supply a non-empty rectangle of whole scanlines.
    pub fn render(&self, pixels: &mut [u16], width: usize) {
        assert!(width != 0 && !pixels.is_empty() && pixels.len().is_multiple_of(width));
        let size = PhysicalSize::new(width as u32, (pixels.len() / width) as u32);
        if self.window.size() != size {
            self.window.set_size(size);
        }
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(bytemuck::cast_slice_mut::<_, Rgb565Pixel>(pixels), width);
        });
    }
}
