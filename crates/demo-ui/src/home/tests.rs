use super::{Home, temperature};
use crate::{App, Clock, Config, Contact, Demo, Event, Mailbox, Sample, SystemMemory};

use core::sync::atomic::{AtomicUsize, Ordering};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use slint::Model;
use slint_backend::Ui;
use touch::Report;

const BRIGHTNESS: i32 = 62;
const CHIP: &str = "ESP32-P4 test";
const CORE_ID: u8 = 1;

static HEAP_USED_BYTES: AtomicUsize = AtomicUsize::new(0);

fn heap_used_bytes() -> usize {
    HEAP_USED_BYTES.load(Ordering::SeqCst)
}

fn tap(view: &Ui<Demo>, x: u16, y: u16) {
    let mut input = crate::input::Input::default();
    input.handle(view, Report::Single { id: 0, x, y });
    input.handle(view, Report::Released);
}

pub(crate) fn launch(view: &Ui<Demo>) {
    let ui = &view.component;
    assert!(ui.get_playing());
    assert!(!ui.get_pulse_open());
    assert_eq!(ui.get_bpm(), 120);
    assert_eq!(ui.get_brightness(), 60);

    HEAP_USED_BYTES.store(85 * 1024 + 1, Ordering::SeqCst);
    let config = Config {
        chip: CHIP,
        core_id: CORE_ID,
        memory: SystemMemory {
            sram_capacity_bytes: 440 * 1024,
            stack_usage: || (3073, 112 * 1024),
            heap_used_bytes,
            heap_capacity_bytes: 128 * 1024,
            psram_capacity_bytes: 32 * 1024 * 1024,
            psram_reserved_bytes: 2_682_240,
        },
    };
    let initial = Sample {
        at_ms: 0,
        mhz: 200,
        cpu_percent: Some(8),
        tasks: None,
        celsius: Some(46.2),
    };
    let mut app = App::new(config, initial);
    let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();

    let update = app.tick(&mailbox, view, 0);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, 60);
    assert_eq!(ui.get_chip().as_str(), CHIP);
    assert_eq!(ui.get_core_id(), i32::from(CORE_ID));
    assert_eq!(ui.get_mhz(), 200);
    assert_eq!(ui.get_heap_used_kib(), 86);
    assert_eq!(ui.get_heap_capacity_kib(), 128);
    assert_eq!(ui.get_sram_capacity_kib(), 440);
    assert_eq!(ui.get_sram_static_kib(), 328);
    assert_eq!(ui.get_stack_capacity_kib(), 112);
    assert_eq!(ui.get_stack_used_kib(), 4);
    assert_eq!(ui.get_task_load().row_data(0), Some(-1));
    assert_eq!(ui.get_load(), 8);
    assert_eq!(ui.get_uptime().as_str(), "00:00:00");
    assert_eq!(ui.get_temperature().as_str(), "46.2");
    assert_eq!(ui.get_psram_reserved_kib(), 2620);
    assert_eq!(ui.get_psram_capacity_mib(), 32);

    // A sample in the same second must not refresh or rotate history.
    HEAP_USED_BYTES.store(100 * 1024 + 1, Ordering::SeqCst);
    let duplicate = Sample {
        at_ms: 500,
        mhz: 100,
        cpu_percent: Some(75),
        tasks: None,
        celsius: Some(60.0),
    };
    mailbox.try_send(Event::Sample(duplicate)).unwrap();
    let update = app.tick(&mailbox, view, 500);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, 60);
    assert_eq!(ui.get_load(), 8);
    assert_eq!(ui.get_mhz(), 200);
    assert_eq!(ui.get_temperature().as_str(), "46.2");
    assert_eq!(ui.get_heap_used_kib(), 86);
    assert_eq!(ui.get_uptime().as_str(), "00:00:00");
    assert_eq!(ui.get_history().row_data(23), Some(8));

    let next = Sample {
        at_ms: 1_000,
        mhz: 100,
        cpu_percent: Some(96),
        tasks: crate::TaskLoad::between([0; 5], [850_400, 45_600, 1_000, 10, 999], 1_000_000),
        celsius: Some(52.5),
    };
    mailbox.try_send(Event::Sample(next)).unwrap();
    let update = app.tick(&mailbox, view, 1_000);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, 60);
    assert_eq!(ui.get_load(), 96);
    assert_eq!(ui.get_task_load().row_data(0), Some(850));
    assert_eq!(ui.get_task_load().row_data(1), Some(46));
    assert_eq!(ui.get_mhz(), 100);
    assert_eq!(ui.get_uptime().as_str(), "00:00:01");
    assert_eq!(ui.get_temperature().as_str(), "52.5");
    assert_eq!(ui.get_heap_used_kib(), 101);
    let history = ui.get_history();
    assert_eq!(history.row_data(21), Some(-1));
    assert_eq!(history.row_data(22), Some(8));
    assert_eq!(history.row_data(23), Some(96));

    let mut frame = vec![0u16; 480 * 854];
    assert!(view.draw(&mut frame));
    // The four 32px Han glyphs in the title must not collapse to blanks
    // or a repeated missing-glyph box in the embedded software font.
    let glyphs = core::array::from_fn::<_, 4, _>(|i| {
        let left = 72 + i * 32;
        frame
            .as_chunks::<480>()
            .0
            .iter()
            .skip(19)
            .take(40)
            .flat_map(|row| &row[left..left + 32])
            .copied()
            .collect::<Vec<_>>()
    });
    for (i, glyph) in glyphs.iter().enumerate() {
        assert!(glyph.iter().any(|p| *p != frame[0]));
        assert!(!glyphs[..i].contains(glyph), "missing Han glyph in title");
    }
    assert!(!view.draw(&mut frame));

    // The brightness track spans x=168..378 for 5..100; drags past either end clamp.
    view.handle_touch(Report::Single {
        id: 0,
        x: 273,
        y: 672,
    });
    assert_eq!(ui.get_brightness(), 53);
    for (x, expected) in [
        (378, 100),
        (430, 100),
        (168, 5),
        (120, 5),
        (294, BRIGHTNESS),
    ] {
        view.handle_touch(Report::Single { id: 0, x, y: 672 });
        assert_eq!(ui.get_brightness(), expected, "brightness at x={x}");
    }
    view.handle_touch(Report::Released);
    assert!(!view.is_touch_active());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    let update = app.tick(&mailbox, view, 1_000);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, BRIGHTNESS as u8);

    // A whole drag can arrive during a flip. The button must cancel that drag,
    // not turn its trailing release into a click on the newly visible page.
    let mut contact = Contact::new((480, 854));
    for x in [168, 378, 294] {
        let event = contact.update(Report::Single { id: 0, x, y: 672 }).unwrap();
        mailbox.try_send(event).unwrap();
    }
    mailbox.try_send(Event::Button).unwrap();
    mailbox
        .try_send(contact.update(Report::Released).unwrap())
        .unwrap();
    let update = app.tick(&mailbox, view, 1_000);
    assert_eq!(update.delay_ms, 0);
    assert_eq!(update.brightness, BRIGHTNESS as u8);
    assert!(ui.get_pulse_open());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    assert!(!view.is_touch_active());
    HEAP_USED_BYTES.store(110 * 1024, Ordering::SeqCst);
    for (now_ms, playing) in [(1_100, false), (1_200, true)] {
        mailbox.try_send(Event::Button).unwrap();
        let update = app.tick(&mailbox, view, now_ms);
        assert_eq!(ui.get_playing(), playing);
        assert_eq!(update.delay_ms, if playing { 0 } else { 1000 });
        assert_eq!(update.brightness, BRIGHTNESS as u8);
        assert_eq!(ui.get_heap_used_kib(), 101);
    }
    tap(view, 396, 40);
    assert!(!ui.get_pulse_open());
    // Returning to Home within the same second still refreshes its memory values.
    HEAP_USED_BYTES.store(120 * 1024 + 1, Ordering::SeqCst);
    let update = app.tick(&mailbox, view, 1_200);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, BRIGHTNESS as u8);
    assert_eq!(ui.get_heap_used_kib(), 121);
    tap(view, 230, 752);
    assert!(!view.is_touch_active());
    assert!(ui.get_pulse_open());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    assert!(ui.get_playing());
    assert_eq!(ui.get_bpm(), 120);
}

pub(crate) fn return_and_resume(view: &Ui<Demo>) {
    let ui = &view.component;
    assert!(ui.get_pulse_open());
    let bpm = ui.get_bpm();
    assert_eq!(bpm, 60);
    assert!(ui.get_playing());

    let pads = ui.get_pads();
    let original = pads.row_data(0);
    tap(view, 115, 460);
    let edited = pads.row_data(0);
    assert_ne!(edited, original);

    // Establish a non-zero phase while Pulse is visible.
    let mut clock = Clock::default();
    clock.tick(ui, 20_000);
    clock.tick(ui, 20_500);
    assert_eq!(clock.phase, 30_000);

    // Home is hidden behind Pulse, but new samples still enter its history.
    let mut home = Home::default();
    let hidden_load = ui.get_load();
    assert!(!home.update(ui, 21_000, Some(91)));
    assert!(!home.update(ui, 22_000, Some(12)));
    assert_eq!(ui.get_load(), hidden_load);

    tap(view, 396, 40);
    assert!(!ui.get_pulse_open());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    // A return within the same sampling window still refreshes Home immediately.
    assert!(home.update(ui, 22_500, Some(12)));
    assert_eq!(ui.get_load(), 12);
    assert!(home.update(ui, 23_000, Some(34)));
    assert_eq!(ui.get_load(), 34);
    let history = ui.get_history();
    assert_eq!(history.row_data(21), Some(91));
    assert_eq!(history.row_data(22), Some(12));
    assert_eq!(history.row_data(23), Some(34));
    assert_eq!(ui.get_uptime().as_str(), "00:00:23");

    // Time spent on Home must not advance the sequencer.
    assert_eq!(clock.tick(ui, 24_000), 1000);
    assert_eq!(clock.tick(ui, 25_000), 1000);
    assert_eq!(clock.phase, 30_000);

    tap(view, 230, 752);
    assert!(ui.get_pulse_open());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    assert_eq!(ui.get_bpm(), bpm);
    assert_eq!(ui.get_pads().row_data(0), edited);
    assert!(ui.get_playing());
    assert_eq!(clock.tick(ui, 27_000), 0);
    assert_eq!(clock.phase, 30_000);
    assert_eq!(clock.tick(ui, 27_500), 0);
    assert_eq!(clock.phase, 60_000);
    assert_eq!(ui.get_step(), 2);
}

#[test]
fn temperature_formats_finite_readings() {
    assert_eq!(temperature(Some(42.5)).as_str(), "42.5");
    assert_eq!(temperature(Some(-10.0)).as_str(), "-10.0");
    assert_eq!(temperature(Some(0.0)).as_str(), "0.0");
    assert_eq!(temperature(Some(80.0)).as_str(), "80.0");
    assert_eq!(temperature(Some(80.1)).as_str(), "80.1");
    assert_eq!(temperature(Some(125.0)).as_str(), "125.0");
    assert_eq!(temperature(None).as_str(), "--");
    assert_eq!(temperature(Some(f32::NAN)).as_str(), "--");
    assert_eq!(temperature(Some(f32::INFINITY)).as_str(), "--");
    assert_eq!(temperature(Some(f32::NEG_INFINITY)).as_str(), "--");
}
