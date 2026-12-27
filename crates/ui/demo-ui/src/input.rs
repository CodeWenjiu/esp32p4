//! The grid captures one stroke per track. Everything else is a single Slint
//! pointer: adding a finger to a button must never turn its release into a tap.
use super::{Demo, Grid};
use slint::{ComponentHandle, Model};
use slint_window::Ui;
use touch::{Point, Report};

#[derive(Default)]
pub(super) enum Input {
    #[default]
    Idle,
    Pointer,
    Drawing([Option<Stroke>; 4]),
    Suppressed,
}

#[derive(Clone, Copy)]
pub(super) struct Stroke {
    id: u8,
    last: i32,
    value: bool,
}

impl Input {
    pub fn is_drawing(&self) -> bool {
        matches!(self, Self::Drawing(_))
    }

    pub fn cancel(&mut self, view: &Ui<Demo>) {
        view.cancel_touch();
        if !matches!(self, Self::Idle) {
            *self = Self::Suppressed;
        }
    }

    pub fn handle(&mut self, view: &Ui<Demo>, report: Report) {
        let single;
        let points = match report {
            Report::Unchanged => return,
            Report::Released => {
                view.handle_touch(report);
                *self = Self::Idle;
                return;
            }
            Report::Multiple => {
                self.cancel(view);
                *self = Self::Suppressed;
                return;
            }
            Report::Single { id, x, y } => {
                single = [Point::new(id, x, y)];
                &single[..]
            }
            Report::Contacts(ref contacts) => contacts.as_slice(),
        };
        if matches!(self, Self::Suppressed) {
            return;
        }
        // Moving snapshots and the destination page have different hit targets.
        // Don't turn a press during the transition into a tap when it settles.
        if view.is_sliding() {
            view.cancel_touch();
            *self = Self::Suppressed;
            return;
        }
        let ui = &view.component;
        if matches!(self, Self::Idle) {
            *self = if ui.get_pulse_open() && points.iter().all(|p| track(ui, p).is_some()) {
                Self::Drawing([None; 4])
            } else {
                Self::Pointer
            };
        }
        let Self::Drawing(strokes) = self else {
            view.handle_touch(report);
            return;
        };
        let window = view.component.window().size();
        if !ui.get_pulse_open()
            || points
                .iter()
                .any(|p| u32::from(p.x) >= window.width || u32::from(p.y) >= window.height)
        {
            *self = Self::Suppressed;
            return;
        }
        // Keep capture by ID, not by array position. A stroke stays on its
        // initial row even if it crosses another finger vertically.
        for stroke in strokes.iter_mut() {
            if stroke.is_some_and(|s| !points.iter().any(|p| p.id == s.id)) {
                *stroke = None;
            }
        }
        let grid = ui.global::<Grid>();
        let pads = ui.get_pads();
        for point in points {
            let row = strokes
                .iter()
                .position(|s| s.is_some_and(|s| s.id == point.id))
                .or_else(|| track(ui, point).filter(|&i| strokes[i].is_none()));
            let Some(row) = row else { continue };
            let column = ((i32::from(point.x) - grid.get_left()) / grid.get_pitch_x()).clamp(0, 7);
            let next = ui.get_bank() * 32 + row as i32 * 8 + column;
            let slot = &mut strokes[row];
            if slot.is_some_and(|s| s.last == next) {
                continue;
            }
            let stroke = slot.get_or_insert_with(|| Stroke {
                id: point.id,
                last: next,
                value: !pads.row_data(next as usize).unwrap_or(false),
            });
            // Interpolate skipped columns when a finger moves faster than polling.
            for index in stroke.last.min(next)..=stroke.last.max(next) {
                pads.set_row_data(index as usize, stroke.value);
            }
            stroke.last = next;
        }
    }
}

fn track(ui: &Demo, point: &Point) -> Option<usize> {
    let grid = ui.global::<Grid>();
    let x = i32::from(point.x) - grid.get_left();
    let y = i32::from(point.y) - grid.get_top();
    if (0..8 * grid.get_pitch_x()).contains(&x) && (0..4 * grid.get_pitch_y()).contains(&y) {
        Some((y / grid.get_pitch_y()) as usize)
    } else {
        None
    }
}
