use super::*;
use crate::{Bluetooth, Event, Mailbox, Page, Wifi, events, input};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use slint_backend::Ui;
use std::{cell::Cell, rc::Rc};
use touch::Report;

pub(crate) fn compact_480x800(view: &Ui<Demo>) {
    let ui = &view.component;
    let wifi = ui.global::<Wifi>();
    wifi.set_opened(false);
    ui.global::<Bluetooth>().set_opened(false);
    ui.set_apps_open(true);
    let app = ui.global::<Courses>();
    assert!(!app.get_enabled());
    let count = Rc::new(Cell::new(0));
    let requests = count.clone();
    bind(ui, move || requests.set(requests.get() + 1));
    let tap = |x, y| {
        view.handle_touch(Report::Single { id: 0, x, y });
        view.handle_touch(Report::Released);
    };
    let button = || {
        let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();
        mailbox.try_send(Event::Button).unwrap();
        events::dispatch(&mailbox, view, &mut input::Input::default());
    };
    let mut frame = vec![0u16; 480 * 800];
    let draw = |frame: &mut [u16]| {
        ui.window().request_redraw();
        view.draw(frame);
    };
    draw(&mut frame);
    tap(232, 507);
    assert!(app.get_opened() && !wifi.get_opened());
    assert!(Page::current(ui) == Page::Application);
    assert!(!app.get_synced());
    assert_eq!(app.get_summary(), "等待 WPA2 网络");
    draw(&mut frame);
    app.invoke_setup();
    assert_eq!(count.get(), 0);

    let day = || "2026年03月25日  周三".into();
    set_connection(ui, true, false, Some(10 * 3600 + 25 * 60));
    set_status(ui, "课表已同步", false);
    let classes = || {
        [
            row(
                "量子力学（Ⅱ）",
                "陈晓宁",
                8 * 3600,
                9 * 3600 + 2400,
                CoursePhase::Confirmed,
            ),
            row(
                "计算机网络与分布式系统",
                "龚明远",
                10 * 3600,
                11 * 3600 + 2400,
                CoursePhase::Retry,
            ),
            row(
                "科学写作与学术交流",
                "林清",
                14 * 3600,
                15 * 3600 + 2400,
                CoursePhase::Pending,
            ),
            row(
                "人工智能基础与前沿专题研讨",
                "邵文",
                16 * 3600,
                17 * 3600 + 2400,
                CoursePhase::Pending,
            ),
        ]
    };
    set_schedule(ui, day(), Some(37400), classes().into_iter());
    assert_eq!(app.get_summary(), "今日 4 节  ·  已签到 1 节");
    assert_eq!(app.get_confirmed(), 1);
    assert_eq!(app.get_rows().row_data(1).unwrap().teacher, "龚明远");
    draw(&mut frame);
    // Rasterize two glyphs absent from the regular Slint literal subset.
    // The registered course font must produce distinct non-blank bitmaps.
    let glyph = |left: usize| {
        (294..312)
            .flat_map(|y| &frame[y * 480 + left..y * 480 + left + 19])
            .copied()
            .collect::<Vec<_>>()
    };
    let (first, second) = (glyph(34), glyph(54));
    assert_ne!(first, second);
    assert!(
        [first, second]
            .iter()
            .all(|pixels| pixels.iter().any(|&p| p != pixels[0]))
    );
    tap(120, 419);
    assert_eq!(app.get_selected(), 1);
    draw(&mut frame);
    let mut updated = classes();
    updated[1].phase = CoursePhase::Confirmed;
    set_schedule(ui, day(), Some(37500), updated.into_iter());
    assert_eq!((app.get_selected(), app.get_confirmed()), (1, 2));
    set_connection(ui, false, false, Some(38000));
    assert!(app.get_synced());
    assert_eq!(app.get_rows().row_count(), 4);
    button();
    assert_eq!(app.get_selected(), -1);
    set_connection(ui, true, true, Some(38000));
    draw(&mut frame);
    tap(385, 749);
    assert_eq!(count.get(), 1);
    set_schedule(
        ui,
        day(),
        Some(38100),
        (0..16).map(|i| row("", "", i * 3600, (i + 1) * 3600, CoursePhase::Pending)),
    );
    draw(&mut frame);
    for _ in 0..5 {
        for y in [690, 610, 285] {
            view.handle_touch(Report::Single { id: 0, x: 120, y });
        }
        view.handle_touch(Report::Released);
        draw(&mut frame);
        assert_eq!(app.get_selected(), -1);
    }
    tap(120, 670);
    assert_eq!(app.get_selected(), 15);
    draw(&mut frame);
    set_schedule(
        ui,
        "2026年03月26日  周四".into(),
        None,
        classes().into_iter(),
    );
    assert!(!app.get_synced());
    assert_eq!((app.get_rows().row_count(), app.get_selected()), (0, -1));
    assert_eq!(app.get_scroll_y(), 0.);
    set_schedule(
        ui,
        "2026年03月26日  周四".into(),
        Some(5),
        core::iter::empty(),
    );
    assert_eq!(app.get_summary(), "今日无课");
    draw(&mut frame);
    tap(402, 40);
    assert!(!app.get_opened() && ui.get_apps_open());
    app.invoke_setup();
    assert_eq!(count.get(), 1);
    draw(&mut frame);
    tap(240, 505);
    button();
    assert!(!app.get_opened() && ui.get_apps_open() && !wifi.get_opened());
}
