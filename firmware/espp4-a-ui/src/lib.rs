//! A single RGB565 software window with a shared touch adapter for both UIs.
#![no_std]

extern crate alloc;

#[cfg(target_os = "none")]
pub mod device;
#[cfg(target_os = "none")]
mod foreground;

use alloc::{boxed::Box, rc::Rc};
use core::{cell::Cell, fmt::Write, time::Duration};
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize, SharedString,
    platform::{
        self, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};
use touch::Report;

slint::include_modules!();

struct PlatformAdapter {
    window: Rc<MinimalSoftwareWindow>,
    now: fn() -> Duration,
}

impl Platform for PlatformAdapter {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        (self.now)()
    }
}

#[derive(Clone, Copy)]
enum Pointer {
    Idle,
    Down { id: u8, position: LogicalPosition },
    // Don't promote another finger to a new press until all contacts lift.
    Suppressed,
}

pub struct Ui<C> {
    pub component: C,
    window: Rc<MinimalSoftwareWindow>,
    pointer: Cell<Pointer>,
}

impl<C: ComponentHandle> Ui<C> {
    /// Install the application's only Slint platform on the foreground thread.
    pub fn new(
        size: PhysicalSize,
        now: fn() -> Duration,
        create: fn() -> Result<C, slint::PlatformError>,
    ) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::SwappedBuffers);
        platform::set_platform(Box::new(PlatformAdapter {
            window: window.clone(),
            now,
        }))
        .expect("install UI platform");
        let component = create().expect("create screen");
        window.set_size(size);
        component.show().expect("show screen");
        window.request_redraw();
        Self {
            component,
            window,
            pointer: Cell::new(Pointer::Idle),
        }
    }

    /// Alternate buffers only after a successful draw. Slint includes the previous
    /// frame's damage to account for the two-frame age of the back buffer.
    pub fn draw(&self, pixels: &mut [u16]) -> bool {
        self.window.draw_if_needed(|renderer| {
            let stride = self.window.size().width as usize;
            renderer.render(bytemuck::cast_slice_mut::<_, Rgb565Pixel>(pixels), stride);
        })
    }

    /// Abort a gesture without synthesizing a click at the last known position.
    pub fn cancel_touch(&self) {
        if matches!(self.pointer.get(), Pointer::Down { .. }) {
            self.window.dispatch_event(WindowEvent::PointerExited);
            self.pointer.set(Pointer::Suppressed);
        }
    }

    pub fn handle_touch(&self, report: Report) {
        let button = PointerEventButton::Left;
        match report {
            Report::Unchanged => {}
            Report::Released => {
                if let Pointer::Down { position, .. } = self.pointer.replace(Pointer::Idle) {
                    self.window
                        .dispatch_event(WindowEvent::PointerReleased { position, button });
                    self.window.dispatch_event(WindowEvent::PointerExited);
                }
            }
            Report::Single { id, x, y }
                if u32::from(x) < self.window.size().width
                    && u32::from(y) < self.window.size().height =>
            {
                let position = LogicalPosition::new(x.into(), y.into());
                let event = match self.pointer.get() {
                    Pointer::Idle => WindowEvent::PointerPressed { position, button },
                    Pointer::Down { id: previous, .. } if previous != id => {
                        return self.cancel_touch();
                    }
                    Pointer::Down { position: last, .. } if last != position => {
                        WindowEvent::PointerMoved { position }
                    }
                    _ => return,
                };
                self.pointer.set(Pointer::Down { id, position });
                self.window.dispatch_event(event);
            }
            Report::Multiple | Report::Single { .. } => {
                self.cancel_touch();
                self.pointer.set(Pointer::Suppressed);
            }
        }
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

impl Dashboard {
    pub fn update_clock(&self, seconds: u64) {
        let mut text = SharedString::new();
        write!(
            text,
            "{:02}:{:02}:{:02}",
            seconds / 3600 % 24,
            seconds / 60 % 60,
            seconds % 60
        )
        .unwrap();
        self.set_days((seconds / 86400) as i32);
        self.set_uptime(text);
        self.set_second((seconds % 60) as i32);
    }
}

#[cfg(test)]
mod tests;
