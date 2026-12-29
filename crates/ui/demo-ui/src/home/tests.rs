use super::{Home, temperature};
use crate::{App, Clock, Config, Contact, Demo, Event, Mailbox, Sample, SystemMemory};

use core::sync::atomic::{AtomicUsize, Ordering};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use slint::{ComponentHandle, Model};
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
        brightness: 47,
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
    assert_eq!(update.brightness, 47);
    assert_eq!(ui.get_brightness(), 47);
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
    assert_eq!(update.brightness, 47);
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
        tasks: crate::TaskLoad::between([0; 6], [850_400, 45_600, 1_000, 10, 999, 2580], 1_000_000),
        celsius: Some(52.5),
    };
    mailbox.try_send(Event::Sample(next)).unwrap();
    let update = app.tick(&mailbox, view, 1_000);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, 47);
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
    wifi_flow(view);
    bluetooth_flow(view);
    crate::bluetooth::tests::guard_flow(view);
    crate::bluetooth::tests::blocks_flow(view);
    crate::bluetooth::tests::event_flow(view);
    assert!(ui.get_overview());
    swipe(view, &[(64, 380), (190, 390), (362, 392)]);
    assert!(ui.get_apps_open());
    mailbox.try_send(Event::Button).unwrap();
    app.tick(&mailbox, view, 1_000);
    assert!(ui.get_overview());

    // Page transitions surface their direction through App::tick, driven by
    // real Contact reports through the ordered mailbox.
    let mut nav = Contact::new((480, 854));
    let drag = |app: &mut App, nav: &mut Contact, points: &[(u16, u16)]| {
        for &(x, y) in points {
            if let Some(event) = nav.update(Report::Single { id: 0, x, y }) {
                mailbox.try_send(event).unwrap();
            }
        }
        if let Some(event) = nav.update(Report::Released) {
            mailbox.try_send(event).unwrap();
        }
        app.tick(&mailbox, view, 1_000).slide
    };
    assert_eq!(drag(&mut app, &mut nav, &[(100, 300), (140, 300)]), None);
    assert!(ui.get_overview());
    assert_eq!(
        drag(&mut app, &mut nav, &[(80, 300), (150, 300), (290, 305)]),
        Some(slint_backend::Slide::Right)
    );
    assert!(ui.get_apps_open() && !ui.get_overview());
    assert_eq!(
        drag(&mut app, &mut nav, &[(350, 250), (270, 250), (115, 250)]),
        Some(slint_backend::Slide::Left)
    );
    assert!(ui.get_overview() && !ui.get_apps_open());
    assert_eq!(
        drag(&mut app, &mut nav, &[(80, 300), (150, 300), (290, 305)]),
        Some(slint_backend::Slide::Right)
    );
    assert_eq!(
        drag(&mut app, &mut nav, &[(230, 135)]),
        Some(slint_backend::Slide::Left)
    );
    assert!(ui.get_pulse_open());
    assert_eq!(
        drag(&mut app, &mut nav, &[(396, 40)]),
        Some(slint_backend::Slide::Right)
    );
    assert!(!ui.get_pulse_open() && ui.get_apps_open());
    assert_eq!(
        drag(&mut app, &mut nav, &[(350, 250), (270, 250), (115, 250)]),
        Some(slint_backend::Slide::Left)
    );
    assert!(ui.get_overview());

    // The brightness track spans x=168..378 for 5..100; drags past either end clamp.
    swipe(view, &[(168, 776), (274, 776), (378, 776)]);
    assert!(ui.get_overview());
    assert_eq!(ui.get_brightness(), 100);
    view.handle_touch(Report::Single {
        id: 0,
        x: 273,
        y: 776,
    });
    assert_eq!(ui.get_brightness(), 53);
    for (x, expected) in [
        (378, 100),
        (430, 100),
        (168, 5),
        (120, 5),
        (294, BRIGHTNESS),
    ] {
        view.handle_touch(Report::Single { id: 0, x, y: 776 });
        assert_eq!(ui.get_brightness(), expected, "brightness at x={x}");
    }
    view.handle_touch(Report::Released);
    assert!(!view.is_touch_active());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    assert!(ui.get_overview());
    let update = app.tick(&mailbox, view, 1_000);
    assert_eq!(update.delay_ms, 1000);
    assert_eq!(update.brightness, BRIGHTNESS as u8);

    // A whole drag can arrive during a flip. The button must cancel that drag,
    // not turn its trailing release into a click on the newly visible page.
    let mut contact = Contact::new((480, 854));
    for x in [168, 378, 294] {
        let event = contact.update(Report::Single { id: 0, x, y: 776 }).unwrap();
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
    tap(view, 230, 835);
    assert!(ui.get_apps_open());
    tap(view, 230, 135);
    assert!(!view.is_touch_active());
    assert!(ui.get_pulse_open());
    assert_eq!(ui.get_brightness(), BRIGHTNESS);
    assert!(ui.get_playing());
    assert_eq!(ui.get_bpm(), 120);
}

fn swipe(view: &Ui<Demo>, points: &[(u16, u16)]) {
    let mut input = crate::input::Input::default();
    for &(x, y) in points {
        input.handle(view, Report::Single { id: 0, x, y });
    }
    input.handle(view, Report::Released);
}

fn wifi_flow(view: &Ui<Demo>) {
    use crate::WifiPhase;
    use crate::wifi::{self, Network, Notice, Request, Security};
    use std::{cell::RefCell, net::Ipv4Addr, rc::Rc};
    let ui = &view.component;
    let sent = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = sent.clone();
    wifi::bind(ui, move |r| {
        log.borrow_mut().push(match r {
            Request::Scan => "scan".to_owned(),
            Request::Join { index, password } => {
                format!("join({index},{:?})", String::from_utf8_lossy(password))
            }
            Request::Disconnect => "disconnect".to_owned(),
            Request::Reconnect { index } => format!("reconnect({index})"),
            Request::Forget => "forget".to_owned(),
            Request::Export => panic!("USB configuration is Mini-only"),
        });
    });
    let wifi = ui.global::<crate::Wifi>();
    let mut frame = vec![0u16; 480 * 854];
    let mut draw = || view.draw(&mut frame);
    let net = |name: &str, security: Security| Network {
        ssid: core::array::from_fn(|i| name.as_bytes().get(i).copied().unwrap_or(0)),
        len: name.len() as u8,
        bssid: [0; 6],
        rssi: -55,
        security,
    };
    draw();
    swipe(view, &[(350, 250), (300, 250), (235, 250)]);
    swipe(view, &[(50, 250), (85, 250)]);
    swipe(view, &[(50, 250), (125, 450)]);
    assert!(ui.get_overview());
    swipe(view, &[(80, 300), (150, 300), (290, 305)]);
    draw();
    assert!(ui.get_apps_open() && !ui.get_overview());
    assert!(!wifi.get_opened() && !ui.get_pulse_open() && sent.borrow().is_empty());
    // Start on Wi-Fi: horizontal navigation must not launch or scan.
    swipe(view, &[(350, 253), (270, 253), (115, 250)]);
    draw();
    assert!(ui.get_overview() && sent.borrow().is_empty());
    swipe(view, &[(100, 835), (210, 835), (335, 835)]);
    draw();
    assert!(ui.get_apps_open());
    tap(view, 350, 255);
    assert_eq!((wifi.get_opened(), wifi.get_busy()), (true, true));
    assert_eq!(*sent.borrow(), vec!["scan".to_owned()]);
    wifi::update(ui, Notice::Found(net("Lab", Security::Wpa2)));
    wifi::update(ui, Notice::Found(net("Guest", Security::Open)));
    wifi::update(ui, Notice::Found(net("Legacy", Security::Unsupported)));
    wifi::update(ui, Notice::Complete);
    assert_eq!((wifi.get_busy(), wifi.get_rows().row_count()), (false, 3));
    draw();
    tap(view, 120, 429);
    assert_eq!(wifi.get_selected(), -1);
    tap(view, 120, 251);
    assert_eq!(wifi.get_selected(), 0);
    draw();
    tap(view, 33, 514);
    tap(view, 217, 579);
    assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (2, "●●"));
    tap(view, 417, 644);
    tap(view, 417, 644);
    assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (0, ""));
    for _ in 0..65 {
        tap(view, 33, 449);
    }
    assert_eq!(wifi.get_length(), 63);
    assert_eq!(wifi.get_mask().as_str().chars().count(), 22);
    tap(view, 400, 39);
    assert_eq!((wifi.get_selected(), wifi.get_length()), (-1, 0));
    assert_eq!((wifi.get_mask().as_str(), sent.borrow().len()), ("", 1));
    draw();
    tap(view, 120, 251);
    draw();
    tap(view, 33, 384);
    tap(view, 240, 780);
    assert_eq!(sent.borrow().len(), 1);
    for col in 1..8 {
        tap(view, 33 + 46 * col, 384);
    }
    draw();
    tap(view, 240, 780);
    assert_eq!(wifi.get_network().as_str(), "Lab");
    assert_eq!(wifi.get_selected(), -1);
    assert_eq!(sent.borrow().last().unwrap(), "join(0,\"12345678\")");
    wifi::update(ui, Notice::Dhcp);
    assert!(wifi.get_linked() && !wifi.get_busy() && wifi.get_address().is_empty());
    wifi::update(ui, Notice::Online(Ipv4Addr::new(192, 168, 4, 20)));
    assert_eq!(wifi.get_address().as_str(), "192.168.4.20");
    assert_eq!(wifi.get_status().as_str(), "已连接");
    wifi::update(ui, Notice::Exportable(true));
    assert!(!wifi.get_can_export());
    draw();
    tap(view, 400, 39);
    assert!(!wifi.get_opened() && wifi.get_linked());
    assert_eq!(sent.borrow().len(), 2);
    draw();
    assert!(ui.get_apps_open());
    tap(view, 350, 255);
    assert!(wifi.get_opened() && wifi.get_linked());
    assert_eq!(sent.borrow().len(), 2);
    draw();
    tap(view, 381, 141);
    assert!(wifi.get_busy());
    assert_eq!(sent.borrow().last().unwrap(), "disconnect");
    wifi::update(ui, Notice::Disconnected);
    assert!(!wifi.get_linked() && !wifi.get_busy() && wifi.get_address().is_empty());
    assert_eq!(wifi.get_status().as_str(), "已断开");
    draw();
    tap(view, 381, 141);
    assert!(wifi.get_busy());
    for i in 0..wifi::MAX_NETWORKS - 1 {
        let mut ap = net(&format!("Lab {i}"), Security::Wpa2);
        ap.rssi = -55 - i as i8;
        wifi::update(ui, Notice::Found(ap));
    }
    wifi::update(ui, Notice::Found(net("Guest", Security::Open)));
    wifi::update(ui, Notice::Complete);
    draw();
    let mut cache = wifi::ListCache::default();
    let mut strip = slint_backend::Strip::new(vec![0; wifi::STRIP_BYTES].leak(), (480, 854));
    let mut reference = vec![0u16; 480 * 854];
    for offset in [0, 13, 89, 354, 1501, 0] {
        wifi.set_scroll_y(-(offset as f32));
        wifi.set_cached(false);
        ui.window().request_redraw();
        view.draw(&mut reference);
        cache.update(view, &mut strip);
        assert!(wifi.get_cached());
        let mut actual = vec![0u16; 480 * 854];
        strip.copy_cpu(&mut actual);
        for y in 211..838 {
            let row = y * 480 + 18..y * 480 + 462;
            if let Some(x) = actual[row.clone()]
                .iter()
                .zip(&reference[row])
                .position(|(a, b)| a != b)
            {
                panic!(
                    "cached Wi-Fi mismatch at offset {offset}, x={}, y={y}: {} vs {}",
                    x + 18,
                    actual[y * 480 + 18 + x],
                    reference[y * 480 + 18 + x]
                );
            }
        }
        draw();
    }
    let mut actual = vec![0u16; 480 * 854];
    strip.take_changed();
    cache.update(view, &mut strip);
    assert!(!strip.take_changed());
    wifi.set_pressed(1);
    cache.update(view, &mut strip);
    assert!(strip.take_changed());
    strip.copy_cpu(&mut actual);
    assert_ne!(actual[305 * 480 + 90], reference[305 * 480 + 90]);
    assert_eq!(actual[216 * 480 + 90], reference[216 * 480 + 90]);
    wifi.set_pressed(-1);
    cache.update(view, &mut strip);
    strip.copy_cpu(&mut actual);
    assert_eq!(actual[305 * 480 + 90], reference[305 * 480 + 90]);
    for _ in 0..4 {
        swipe(view, &[(120, 790), (120, 720), (120, 260)]);
        cache.update(view, &mut strip);
        draw();
        assert_eq!(wifi.get_selected(), -1);
    }
    let bottom = wifi.get_scroll_y();
    assert!(bottom < -1400.0, "did not reach last network: {bottom}");
    tap(view, 120, 795);
    let last = wifi::MAX_NETWORKS - 1;
    assert_eq!((wifi.get_selected(), sent.borrow().len()), (last as i32, 4));
    cache.update(view, &mut strip);
    assert!(!wifi.get_cached());
    draw();
    tap(view, 400, 39);
    cache.update(view, &mut strip);
    assert!(wifi.get_cached());
    draw();
    assert_eq!(wifi.get_scroll_y(), bottom);
    tap(view, 120, 795);
    cache.update(view, &mut strip);
    draw();
    tap(view, 240, 780);
    assert_eq!(wifi.get_network().as_str(), "Guest");
    assert_eq!(sent.borrow().len(), 5);
    assert_eq!(sent.borrow().last().unwrap(), &format!("join({last},\"\")"));
    wifi::update(ui, Notice::Disconnected);
    tap(view, 381, 141);
    cache.update(view, &mut strip);
    for i in 0..8 {
        wifi::update(
            ui,
            Notice::Found(net(&format!("Other {i}"), Security::Open)),
        );
    }
    wifi::update(ui, Notice::Complete);
    cache.update(view, &mut strip);
    assert!(wifi.get_cached());
    assert_eq!(wifi.get_scroll_y(), 0.0);
    strip.copy_cpu(&mut actual);
    assert_ne!(
        &actual[221 * 480..251 * 480],
        &reference[221 * 480..251 * 480]
    );
    cache.update(view, &mut slint_backend::Strip::new(&mut [], (480, 854)));
    assert!(!wifi.get_cached());
    tap(view, 400, 39);
    assert!(!wifi.get_opened() && !wifi.get_linked());
    assert!(ui.get_apps_open());
    draw();
    tap(view, 235, 835);
    assert!(ui.get_overview());
    draw();

    // Remembered WPA2 interactions and background scan notifications.
    let count = sent.borrow().len();
    wifi::update(ui, Notice::AutoScanning);
    assert!(!wifi.get_opened());
    assert_eq!(
        (wifi.get_phase(), wifi.get_rows().row_count()),
        (WifiPhase::Scanning, 0)
    );
    assert_eq!(wifi.get_saved_index(), -1);
    // Opening during a background scan shows it without submitting another scan.
    swipe(view, &[(80, 300), (150, 300), (290, 305)]);
    draw();
    assert!(ui.get_apps_open());
    tap(view, 350, 255);
    assert!(wifi.get_opened());
    assert_eq!(wifi.get_phase(), WifiPhase::Scanning);
    assert_eq!(sent.borrow().len(), count);
    // Close; an empty background result may be rescanned when reopened.
    tap(view, 400, 39);
    assert!(!wifi.get_opened());
    wifi::update(ui, Notice::Complete);
    assert_eq!(wifi.get_phase(), WifiPhase::Empty);
    tap(view, 350, 255);
    assert!(wifi.get_opened());
    assert_eq!(wifi.get_phase(), WifiPhase::Scanning);
    assert_eq!(sent.borrow().len(), count + 1);
    assert_eq!(sent.borrow().last().unwrap(), "scan");
    // Remembered and SavedIndex arrive before Complete without changing phase.
    wifi::update(ui, Notice::Found(net("Lab", Security::Wpa2)));
    wifi::update(ui, Notice::Found(net("Guest", Security::Open)));
    wifi::update(ui, Notice::Remembered(true));
    wifi::update(ui, Notice::SavedIndex(0));
    assert_eq!(wifi.get_phase(), WifiPhase::Scanning);
    assert_eq!((wifi.get_remembered(), wifi.get_saved_index()), (true, 0));
    wifi::update(ui, Notice::Complete);
    assert_eq!(wifi.get_phase(), WifiPhase::Ready);
    draw();
    // Select the saved WPA2 entry and connect without typing a password.
    tap(view, 120, 251);
    assert_eq!(wifi.get_selected(), 0);
    assert_eq!(wifi.get_length(), 0);
    tap(view, 240, 780);
    assert_eq!(wifi.get_selected(), -1);
    assert_eq!(wifi.get_phase(), WifiPhase::Joining);
    assert_eq!(wifi.get_network().as_str(), "Lab");
    assert_eq!(wifi.get_rows().row_count(), 0);
    assert_eq!(sent.borrow().len(), count + 2);
    assert_eq!(sent.borrow().last().unwrap(), "reconnect(0)");
    // Reconnecting notice mirrors the joining state.
    wifi::update(ui, Notice::Reconnecting(net("Lab", Security::Wpa2)));
    assert_eq!(wifi.get_phase(), WifiPhase::Joining);
    assert_eq!(wifi.get_network().as_str(), "Lab");
    assert_eq!(wifi.get_rows().row_count(), 0);
    // Forget remains available while online and never disconnects.
    wifi::update(ui, Notice::Dhcp);
    wifi::update(ui, Notice::Online(Ipv4Addr::new(192, 168, 4, 21)));
    assert!(wifi.get_linked());
    draw();
    tap(view, 250, 39);
    assert_eq!((wifi.get_remembered(), wifi.get_saved_index()), (false, -1));
    assert_eq!(wifi.get_phase(), WifiPhase::Online);
    assert!(wifi.get_linked());
    assert_eq!(sent.borrow().len(), count + 3);
    assert_eq!(sent.borrow().last().unwrap(), "forget");
    draw();
    // Disconnect, then rescan and override the saved credential with input.
    tap(view, 381, 141);
    assert_eq!(wifi.get_phase(), WifiPhase::Leaving);
    assert_eq!(sent.borrow().last().unwrap(), "disconnect");
    wifi::update(ui, Notice::Disconnected);
    draw();
    tap(view, 381, 141);
    assert_eq!(wifi.get_phase(), WifiPhase::Scanning);
    wifi::update(ui, Notice::Found(net("Lab", Security::Wpa2)));
    wifi::update(ui, Notice::Remembered(true));
    wifi::update(ui, Notice::SavedIndex(0));
    wifi::update(ui, Notice::Complete);
    draw();
    tap(view, 120, 251);
    tap(view, 33, 384);
    let before = sent.borrow().len();
    tap(view, 240, 780);
    assert_eq!(sent.borrow().len(), before);
    assert_eq!(wifi.get_selected(), 0);
    for col in 1..8 {
        tap(view, 33 + 46 * col, 384);
    }
    draw();
    tap(view, 240, 780);
    assert_eq!(wifi.get_phase(), WifiPhase::Joining);
    assert_eq!(sent.borrow().last().unwrap(), "join(0,\"12345678\")");
    assert_eq!(sent.borrow().len(), before + 1);
    // Restore the closed overview state expected by the remaining tests.
    wifi::update(ui, Notice::JoinFailed);
    draw();
    tap(view, 400, 39);
    assert!(!wifi.get_opened());
    draw();
    tap(view, 235, 835);
    assert!(ui.get_overview());
    draw();
}

pub(crate) fn wifi_compact_480x800(view: &Ui<Demo>) {
    use crate::wifi::{self, Network, Notice, Request, Security};
    use crate::{WifiExport, WifiPhase};
    use std::{cell::RefCell, net::Ipv4Addr, rc::Rc};
    let ui = &view.component;
    ui.set_pulse_open(false);
    ui.set_apps_open(false);
    ui.window().set_size(slint::PhysicalSize::new(480, 800));
    let wifi = ui.global::<crate::Wifi>();
    wifi.set_opened(false);
    wifi.set_cached(false);
    wifi::update(ui, Notice::AutoScanning);
    wifi::update(ui, Notice::Remembered(false));
    let sent = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = sent.clone();
    wifi::bind_mini(ui, move |r| {
        log.borrow_mut().push(match r {
            Request::Scan => "scan".to_owned(),
            Request::Join { index, password } => {
                format!("join({index},{:?})", String::from_utf8_lossy(password))
            }
            Request::Disconnect => "disconnect".to_owned(),
            Request::Reconnect { index } => format!("reconnect({index})"),
            Request::Forget => "forget".to_owned(),
            Request::Export => "export".to_owned(),
        });
    });
    let net = |name: &str, security: Security| Network {
        ssid: core::array::from_fn(|i| name.as_bytes().get(i).copied().unwrap_or(0)),
        len: name.len() as u8,
        bssid: [0; 6],
        rssi: -55,
        security,
    };
    let mut frame = vec![0u16; 480 * 800];
    let mut draw = || {
        ui.window().request_redraw();
        let _ = view.draw(&mut frame);
    };
    draw();
    tap(view, 240, 780);
    assert!(ui.get_apps_open());
    draw();
    tap(view, 350, 255);
    assert!(wifi.get_opened() && wifi.get_busy());
    assert!(wifi::choosing(ui));
    wifi::update(ui, Notice::Found(net("Lab", Security::Wpa2)));
    wifi::update(ui, Notice::Found(net("Guest", Security::Open)));
    wifi::update(ui, Notice::Found(net("Legacy", Security::Unsupported)));
    wifi::update(ui, Notice::Complete);
    assert_eq!((wifi.get_busy(), wifi.get_rows().row_count()), (false, 3));
    draw();
    // The bottom of the list and its scrollbar fit above the 800px edge.
    assert!(wifi::choosing(ui));
    tap(view, 120, 429);
    assert_eq!(wifi.get_selected(), -1);
    tap(view, 120, 251);
    assert_eq!(wifi.get_selected(), 0);
    draw();
    tap(view, 400, 39);
    assert_eq!(wifi.get_selected(), -1);
    draw();
    tap(view, 120, 251);
    draw();
    tap(view, 33, 514);
    tap(view, 217, 579);
    assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (2, "●●"));
    assert!(wifi::choosing(ui));
    tap(view, 417, 644);
    tap(view, 417, 644);
    assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (0, ""));
    for col in 0..8 {
        tap(view, 33 + 46 * col, 384);
    }
    assert_eq!(wifi.get_length(), 8);
    tap(view, 240, 726);
    assert_eq!(wifi.get_selected(), -1);
    assert_eq!(wifi.get_phase(), WifiPhase::Joining);
    assert!(!wifi::choosing(ui));
    assert_eq!(wifi.get_network().as_str(), "Lab");
    assert_eq!(sent.borrow().last().unwrap(), "join(0,\"12345678\")");
    draw();
    wifi::update(ui, Notice::Dhcp);
    assert!(wifi.get_linked() && wifi.get_address().is_empty());
    wifi::update(ui, Notice::Online(Ipv4Addr::new(192, 168, 4, 20)));
    assert_eq!(wifi.get_address().as_str(), "192.168.4.20");
    assert_eq!(wifi.get_status().as_str(), "已连接");
    assert!(!wifi.get_can_export());
    let count = sent.borrow().len();
    draw();
    tap(view, 381, 375);
    assert_eq!(sent.borrow().len(), count);
    wifi::set_time(ui, Some(3_723));
    assert_eq!(wifi.get_local_time().as_str(), "01:02:03");
    wifi::update(ui, Notice::Remembered(true));
    wifi::update(ui, Notice::Exportable(true));
    assert!(wifi.get_can_export());
    draw();
    assert_eq!(sent.borrow().len(), count);
    tap(view, 381, 375);
    tap(view, 381, 375);
    assert_eq!(sent.borrow().len(), count + 1);
    assert_eq!(sent.borrow().last().unwrap(), "export");
    assert_eq!(wifi.get_export_state(), WifiExport::Sending);
    wifi::update(ui, Notice::Exported(false));
    assert_eq!(wifi.get_export_state(), WifiExport::Failed);
    draw();
    tap(view, 381, 375);
    wifi::update(ui, Notice::Exported(true));
    assert_eq!(wifi.get_export_state(), WifiExport::Sent);
    wifi::set_time(ui, None);
    assert!(wifi.get_local_time().is_empty());
    draw();
    tap(view, 250, 39);
    assert_eq!(sent.borrow().last().unwrap(), "forget");
    assert!(!wifi.get_can_export());
    assert_eq!(wifi.get_export_state(), WifiExport::Idle);
    assert_eq!(wifi.get_phase(), WifiPhase::Online);
    draw();
    tap(view, 381, 375);
    assert_eq!(sent.borrow().last().unwrap(), "forget");
    tap(view, 381, 141);
    assert_eq!(wifi.get_phase(), WifiPhase::Leaving);
    assert_eq!(sent.borrow().last().unwrap(), "disconnect");
    wifi::update(ui, Notice::Disconnected);
    assert_eq!(wifi.get_status().as_str(), "已断开");
    draw();
    tap(view, 400, 39);
    assert!(!wifi.get_opened() && ui.get_apps_open());
    draw();
    // Reopen, fill all rows, and reach the last card inside the shorter viewport.
    tap(view, 350, 255);
    assert_eq!(wifi.get_phase(), WifiPhase::Scanning);
    assert_eq!(sent.borrow().last().unwrap(), "scan");
    wifi::update(ui, Notice::Found(net("341", Security::Wpa2)));
    for i in 1..wifi::MAX_NETWORKS - 1 {
        let mut ap = net(&format!("Lab {i}"), Security::Wpa2);
        ap.rssi = -55 - i as i8;
        wifi::update(ui, Notice::Found(ap));
    }
    wifi::update(ui, Notice::Found(net("Guest", Security::Open)));
    wifi::update(ui, Notice::Complete);
    draw();
    // Keep the full scan model alive while switching from a pressed card
    // to the WPA2 keyboard. Reopening must start with an empty password.
    assert_eq!(wifi.get_rows().row_count(), wifi::MAX_NETWORKS);
    let before = sent.borrow().len();
    for _ in 0..2 {
        let mut input = crate::input::Input::default();
        input.handle(
            view,
            Report::Single {
                id: 0,
                x: 120,
                y: 251,
            },
        );
        draw();
        input.handle(view, Report::Released);
        draw();
        assert_eq!(wifi.get_selected(), 0);
        assert_eq!(wifi.get_rows().row_data(0).unwrap().name.as_str(), "341");
        assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (0, ""));
        tap(view, 33, 384);
        draw();
        assert_eq!((wifi.get_length(), wifi.get_mask().as_str()), (1, "●"));
        tap(view, 400, 39);
        draw();
        assert_eq!((wifi.get_selected(), wifi.get_length()), (-1, 0));
        assert_eq!(sent.borrow().len(), before);
    }
    for _ in 0..4 {
        swipe(view, &[(120, 760), (120, 700), (120, 240)]);
        draw();
        assert_eq!(wifi.get_selected(), -1);
    }
    let bottom = wifi.get_scroll_y();
    assert!(bottom < -1400.0, "did not reach last network: {bottom}");
    tap(view, 120, 750);
    let last = wifi::MAX_NETWORKS - 1;
    assert_eq!(wifi.get_selected(), last as i32);
    draw();
    tap(view, 240, 726);
    assert_eq!(wifi.get_network().as_str(), "Guest");
    assert_eq!(wifi.get_selected(), -1);
    assert_eq!(sent.borrow().last().unwrap(), &format!("join({last},\"\")"));
    wifi::update(ui, Notice::Online(Ipv4Addr::new(192, 168, 4, 21)));
    wifi::update(ui, Notice::Exportable(true));
    assert!(!wifi.get_can_export(), "open network has no WPA2 key");
    draw();
    tap(view, 381, 375);
    assert_eq!(sent.borrow().last().unwrap(), &format!("join({last},\"\")"));

    // A local installation never offers USB configuration, even if a stale
    // export notification arrives after an automatic WPA2 connection.
    wifi::set_local_setup(ui);
    wifi::update(ui, Notice::Reconnecting(net("341", Security::Wpa2)));
    wifi::update(ui, Notice::Remembered(true));
    wifi::update(ui, Notice::Online(Ipv4Addr::new(192, 168, 4, 22)));
    wifi::update(ui, Notice::Exportable(true));
    assert!(!wifi.get_can_export());
    assert_eq!(
        wifi.get_profile_hint().as_str(),
        "本机配置，更新时可保留网络"
    );
    draw();
    let before = sent.borrow().len();
    tap(view, 381, 375);
    wifi.invoke_action(crate::WifiAction::ExportConfig, 0, "".into());
    assert_eq!(sent.borrow().len(), before);
    wifi::bind_mini(ui, |_| {});
    assert!(!wifi.get_local_setup());
    assert_eq!(wifi.get_profile_hint().as_str(), "仅本次上电记住，无法导出");
    wifi::update(ui, Notice::Exportable(true));
    assert!(wifi.get_can_export());
}

fn bluetooth_flow(view: &Ui<Demo>) {
    use crate::BluetoothPhase;
    use crate::WifiPhase;
    use crate::bluetooth::{self, Device, Notice, Request};
    use crate::wifi::{self, Notice as WifiNotice};
    use std::net::Ipv4Addr;
    use std::{cell::RefCell, rc::Rc};
    let ui = &view.component;
    let sent = Rc::new(RefCell::new(Vec::<Request>::new()));
    let log = sent.clone();
    bluetooth::bind(ui, move |request| log.borrow_mut().push(request));
    let bt = ui.global::<crate::Bluetooth>();
    let wifi = ui.global::<crate::Wifi>();
    wifi::update(ui, WifiNotice::Dhcp);
    wifi::update(ui, WifiNotice::Online(Ipv4Addr::new(192, 168, 4, 22)));
    assert!(wifi.get_linked());
    assert_eq!(wifi.get_phase(), WifiPhase::Online);
    assert_eq!(wifi.get_network().as_str(), "Lab");
    assert_eq!(wifi.get_address().as_str(), "192.168.4.22");
    let wifi_phase = wifi.get_phase();
    let wifi_opened = wifi.get_opened();
    let wifi_network = wifi.get_network();
    let wifi_address = wifi.get_address();
    let wifi_status = wifi.get_status();
    let wifi_rows = wifi.get_rows().row_count();
    let wifi_selected = wifi.get_selected();
    let wifi_linked = wifi.get_linked();
    let wifi_busy = wifi.get_busy();
    let check_wifi = || {
        assert_eq!(wifi.get_phase(), wifi_phase);
        assert_eq!(wifi.get_opened(), wifi_opened);
        assert_eq!(wifi.get_network(), wifi_network);
        assert_eq!(wifi.get_address(), wifi_address);
        assert_eq!(wifi.get_status(), wifi_status);
        assert_eq!(wifi.get_rows().row_count(), wifi_rows);
        assert_eq!(wifi.get_selected(), wifi_selected);
        assert_eq!(wifi.get_linked(), wifi_linked);
        assert_eq!(wifi.get_busy(), wifi_busy);
    };
    let mut frame = vec![0u16; 480 * 854];
    let mut draw = || view.draw(&mut frame);
    assert!(!bt.get_opened());
    assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
    assert_eq!(bt.get_rows().row_count(), 0);
    assert!(sent.borrow().is_empty());

    assert!(ui.get_overview());
    swipe(view, &[(80, 300), (150, 300), (290, 305)]);
    draw();
    assert!(ui.get_apps_open());
    tap(view, 350, 380);
    draw();
    assert!(bt.get_opened());
    assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
    assert_eq!(*sent.borrow(), vec![Request::Scan]);

    let device = |name: &str, address: [u8; 6], random: bool, rssi: i8, connectable: bool| Device {
        name: core::array::from_fn(|i| name.as_bytes().get(i).copied().unwrap_or(0)),
        len: name.len() as u8,
        address,
        random,
        rssi,
        connectable,
    };
    let public = device(
        "Mesh",
        [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01],
        false,
        -42,
        true,
    );
    let random = Device {
        random: true,
        ..public
    };
    let locked = device(
        "Locked",
        [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
        false,
        -70,
        false,
    );
    let phone = device(
        "Phone",
        [0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
        true,
        -55,
        true,
    );
    bluetooth::update(ui, Notice::Found(public));
    bluetooth::update(ui, Notice::Found(random));
    bluetooth::update(ui, Notice::Found(locked));
    bluetooth::update(ui, Notice::Found(phone));
    assert_eq!(bt.get_rows().row_count(), 4);
    bluetooth::update(ui, Notice::Complete);
    assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
    draw();
    check_wifi();

    let row_y = |index: usize| (251 + index * 89) as u16;
    tap(view, 120, row_y(2));
    assert_eq!(*sent.borrow(), vec![Request::Scan]);
    assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
    tap(view, 120, row_y(3));
    assert_eq!(bt.get_phase(), BluetoothPhase::Connecting);
    assert_eq!(sent.borrow().last().unwrap(), &Request::Connect(3));
    bluetooth::update(ui, Notice::Connected);
    assert_eq!(bt.get_phase(), BluetoothPhase::Connected);
    assert_eq!(bt.get_peer().name.as_str(), "Phone");
    draw();
    check_wifi();

    // Closing and reopening the page keeps the live connection and rows.
    let requests = sent.borrow().len();
    tap(view, 400, 39);
    assert!(!bt.get_opened());
    draw();
    assert!(ui.get_apps_open());
    tap(view, 350, 380);
    draw();
    assert!(bt.get_opened());
    bluetooth::update(ui, Notice::Connected);
    assert_eq!(bt.get_phase(), BluetoothPhase::Connected);
    assert_eq!(bt.get_peer().name.as_str(), "Phone");
    assert_eq!(sent.borrow().len(), requests);
    check_wifi();

    tap(view, 380, 140);
    assert_eq!(bt.get_phase(), BluetoothPhase::Leaving);
    assert_eq!(sent.borrow().last().unwrap(), &Request::Disconnect);
    bluetooth::update(ui, Notice::Disconnected);
    assert_eq!(bt.get_phase(), BluetoothPhase::Offline);
    draw();
    check_wifi();

    // Unavailable radio refuses rescans until Ready resets to Idle.
    bluetooth::update(ui, Notice::Unavailable);
    assert_eq!(bt.get_phase(), BluetoothPhase::Unavailable);
    let requests = sent.borrow().len();
    tap(view, 380, 140);
    assert_eq!(sent.borrow().len(), requests);
    assert_eq!(bt.get_phase(), BluetoothPhase::Unavailable);
    bluetooth::update(ui, Notice::Ready);
    assert_eq!(bt.get_phase(), BluetoothPhase::Idle);

    tap(view, 380, 140);
    assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
    assert_eq!(sent.borrow().last().unwrap(), &Request::Scan);
    assert_eq!(sent.borrow().len(), requests + 1);
    check_wifi();

    // Switching to another BLE device leaves the connected Wi-Fi untouched.
    bluetooth::update(ui, Notice::Found(public));
    bluetooth::update(ui, Notice::Complete);
    assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
    draw();
    tap(view, 120, row_y(0));
    assert_eq!(bt.get_phase(), BluetoothPhase::Connecting);
    assert_eq!(sent.borrow().last().unwrap(), &Request::Connect(0));
    bluetooth::update(ui, Notice::Connected);
    assert_eq!(bt.get_phase(), BluetoothPhase::Connected);
    assert_eq!(bt.get_peer().name.as_str(), "Mesh");
    check_wifi();

    tap(view, 400, 39);
    assert!(!bt.get_opened());
    draw();
    assert!(ui.get_apps_open());
    tap(view, 235, 835);
    assert!(ui.get_overview());
    draw();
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
    assert!(ui.get_apps_open());
    assert!(!home.update(ui, 22_300, Some(12)));
    swipe(view, &[(395, 530), (268, 530), (55, 510)]);
    assert!(ui.get_overview());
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

    swipe(view, &[(100, 350), (245, 350)]);
    tap(view, 230, 135);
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
