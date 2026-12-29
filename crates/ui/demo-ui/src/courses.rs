//! Presentation of a single local day's classes. Only this foreground adapter
//! allocates Slint strings. The network task owns scheduling and submission.
use crate::{CoursePhase, CourseRow, Courses, Demo, course_font};
use alloc::vec::Vec;
use slint::{ComponentHandle, Model, SharedString, VecModel};

pub fn bind(ui: &Demo, setup: impl Fn() + 'static) {
    course_font::register(ui);
    let app = ui.global::<Courses>();
    app.set_enabled(true);
    app.set_status("正在查询课表".into());
    let weak = ui.as_weak();
    app.on_setup(move || {
        if let Some(ui) = weak.upgrade() {
            let app = ui.global::<Courses>();
            if app.get_opened() && app.get_online() && app.get_can_setup() {
                setup();
            }
        }
    });
}

pub fn set_connection(ui: &Demo, online: bool, can_setup: bool, second: Option<u32>) {
    let app = ui.global::<Courses>();
    let second = second.map_or(-1, |s| s as i32);
    if second != app.get_second() {
        app.set_second(second);
    }
    if online != app.get_online() {
        app.set_online(online);
    }
    if can_setup != app.get_can_setup() {
        app.set_can_setup(can_setup);
    }
}

pub fn set_status(ui: &Demo, text: &str, failed: bool) {
    let app = ui.global::<Courses>();
    app.set_status(text.into());
    app.set_failed(failed);
}

pub fn row(title: &str, teacher: &str, start: u32, end: u32, phase: CoursePhase) -> CourseRow {
    CourseRow {
        title: course_font::text(title),
        teacher: course_font::text(teacher),
        start: start as i32,
        end: end as i32,
        phase,
    }
}

/// None means we have no successful query for this day, unlike a query
/// returning an empty list. Never leave yesterday's detail on screen.
pub fn set_schedule(
    ui: &Demo,
    date: SharedString,
    last_sync: Option<u32>,
    entries: impl Iterator<Item = CourseRow>,
) {
    let app = ui.global::<Courses>();
    let rows: Vec<_> = if last_sync.is_some() {
        entries.collect()
    } else {
        Vec::new()
    };
    let old = app.get_rows();
    if date != app.get_date()
        || rows.len() != old.row_count()
        || rows.iter().zip(old.iter()).any(|(new, old)| {
            new.start != old.start
                || new.end != old.end
                || new.title != old.title
                || new.teacher != old.teacher
        })
    {
        app.set_selected(-1);
        app.set_scroll_y(0.);
    }
    app.set_date(date);
    app.set_last_sync(last_sync.map_or(-1, |s| s as i32));
    app.set_confirmed(
        rows.iter()
            .filter(|r| r.phase == CoursePhase::Confirmed)
            .count() as i32,
    );
    app.set_rows(slint::ModelRc::new(VecModel::from(rows)));
}

#[cfg(test)]
pub(crate) mod tests;
