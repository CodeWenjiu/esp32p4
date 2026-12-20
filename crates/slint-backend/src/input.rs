//! Translate controller reports in native panel coordinates into one Slint pointer.
use crate::Ui;
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{PointerEventButton, WindowAdapter, WindowEvent},
};
use touch::Report;

#[derive(Clone, Copy)]
pub(super) enum Pointer {
    Idle,
    Down { id: u8, position: LogicalPosition },
    // Don't promote another finger to a new press until all contacts lift.
    Suppressed,
}

impl<C: ComponentHandle> Ui<C> {
    pub fn is_touch_active(&self) -> bool {
        matches!(self.pointer.get(), Pointer::Down { .. })
    }

    /// Abort a gesture without synthesizing a click at the last known position.
    pub fn cancel_touch(&self) {
        if self.is_touch_active() {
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
            Report::Contacts(_) | Report::Multiple | Report::Single { .. } => {
                self.cancel_touch();
                self.pointer.set(Pointer::Suppressed);
            }
        }
    }
}
