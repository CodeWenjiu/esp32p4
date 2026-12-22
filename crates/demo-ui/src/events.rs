//! Ordered mailbox between foreground tasks. Only the consumer calls Slint.
use embassy_sync::{blocking_mutex::raw::RawMutex, channel::Channel};
use slint::ComponentHandle;
use touch::Report;

pub type Mailbox<M> = Channel<M, Event, 16>;

/// Poll time per thousand wall-clock units, in UI, touch, alarm, button, monitor, Wi-Fi order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskLoad(pub(super) [u16; 6]);

impl TaskLoad {
    pub fn between(previous: [u32; 6], current: [u32; 6], elapsed_us: u64) -> Option<Self> {
        if elapsed_us == 0 || elapsed_us > u64::from(u32::MAX) {
            return None;
        }
        Some(Self(core::array::from_fn(|i| {
            let us = u64::from(current[i].wrapping_sub(previous[i])).min(elapsed_us);
            ((us * 1000 + elapsed_us / 2) / elapsed_us) as u16
        })))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub at_ms: u64,
    pub mhz: u32,
    pub cpu_percent: Option<u8>,
    pub tasks: Option<TaskLoad>,
    pub celsius: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Touch(Report),
    Motion(Report),
    Cancel,
    /// Open Pulse from Home, or toggle playback in Pulse.
    Button,
    Sample(Sample),
    Wifi(crate::wifi::Notice),
    Bluetooth(crate::bluetooth::Notice),
}

pub struct Contact {
    size: (usize, usize),
    last: Report,
}

impl Contact {
    pub fn new(size: (usize, usize)) -> Self {
        Self {
            size,
            last: Report::Released,
        }
    }

    pub fn active(&self) -> bool {
        matches!(self.last, Report::Single { .. } | Report::Contacts(_))
    }

    /// An I/O failure is not a release. Keep the next real release observable
    /// so a cancelled Slint gesture can leave its suppressed state.
    pub fn cancel(&mut self) -> Event {
        self.last = Report::Unchanged;
        Event::Cancel
    }

    pub fn update(&mut self, report: Report) -> Option<Event> {
        if report == Report::Unchanged || report == self.last {
            return None;
        }
        let previous = core::mem::replace(&mut self.last, report);
        // Out-of-bounds samples must reach Slint's cancellation path, even if
        // the same finger moves back onto the panel in the same batch.
        if let (Report::Single { id: old, .. }, Report::Single { id, x, y }) = (previous, report)
            && old == id
            && usize::from(x) < self.size.0
            && usize::from(y) < self.size.1
        {
            return Some(Event::Motion(report));
        }
        Some(Event::Touch(report))
    }
}

/// Drain on the sole consumer. Never discard the press or coalesce across an
/// intervening event, even on a quick press–drag–release between two frames.
fn drain<M: RawMutex>(mailbox: &Mailbox<M>, mut deliver: impl FnMut(Event)) {
    let mut motion = None;
    while let Ok(event) = mailbox.try_receive() {
        if let Event::Motion(_) = event {
            motion = Some(event);
        } else {
            if let Some(last) = motion.take() {
                deliver(last);
            }
            deliver(event);
        }
    }
    if let Some(last) = motion {
        deliver(last);
    }
}

pub(super) fn dispatch<M: RawMutex>(
    mailbox: &Mailbox<M>,
    view: &slint_backend::Ui<crate::Demo>,
    input: &mut crate::input::Input,
) -> Option<Sample> {
    let ui = &view.component;
    let mut latest = None;
    drain(mailbox, |event| match event {
        Event::Touch(report) | Event::Motion(report) => input.handle(view, report),
        Event::Cancel => input.cancel(view),
        Event::Button => {
            input.cancel(view);
            let wifi = ui.global::<crate::Wifi>();
            if wifi.get_opened() {
                wifi.invoke_action(crate::WifiAction::Back, 0, Default::default());
            } else if ui.global::<crate::Bluetooth>().get_opened() {
                ui.global::<crate::Bluetooth>()
                    .invoke_action(crate::BluetoothAction::Back, 0);
            } else if ui.get_pulse_open() {
                ui.set_playing(!ui.get_playing());
            } else if ui.get_apps_open() {
                ui.set_apps_open(false);
            } else {
                ui.set_pulse_open(true);
            }
        }
        Event::Sample(sample) => latest = Some(sample),
        Event::Wifi(notice) => crate::wifi::update(ui, notice),
        Event::Bluetooth(notice) => crate::bluetooth::update(ui, notice),
    });
    latest
}

#[cfg(test)]
mod tests;
