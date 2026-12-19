use super::*;
use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};

// Keep all Slint calls on one test thread: the bare-metal platform is process-global.
#[test]
fn dashboard_swaps_rgb565_buffers_and_restores_the_memory_view() {
    static MILLIS: AtomicU32 = AtomicU32::new(0);
    let view = Ui::new(
        PhysicalSize::new(480, 854),
        || Duration::from_millis(MILLIS.load(Ordering::Relaxed).into()),
        Dashboard::new,
    );
    let tick = |ms| {
        MILLIS.store(ms, Ordering::Relaxed);
        platform::update_timers_and_animations();
    };
    let mut a = vec![0xaaaa; 480 * 854];
    let mut b = vec![0x5555; a.len()];
    let ui = &view.component;
    ui.set_heap_limit_kib(128);
    ui.set_heap_kib(22);
    ui.set_psram_mib(32);
    ui.set_draw_us(1590);
    ui.update_clock(86399);
    tick(1);
    assert!(view.draw(&mut a));
    assert!(!view.draw(&mut b));
    assert_eq!(ui.get_uptime().as_str(), "23:59:59");
    let memory = a.clone();

    let button = Report::Single {
        id: 2,
        x: 240,
        y: 790,
    };
    view.handle_touch(button);
    view.handle_touch(Report::Unchanged);
    view.handle_touch(button);
    assert!(!ui.get_show_display());
    view.handle_touch(Report::Released);
    view.handle_touch(Report::Released);
    assert!(ui.get_show_display());
    tick(2);
    assert!(view.draw(&mut b));
    assert!(b[..360 * 480] == memory[..360 * 480]);
    assert!(b[460 * 480..] != memory[460 * 480..]);
    assert!(view.wait_ms(1000) <= 16);
    tick(250);
    assert!(view.draw(&mut a));
    view.handle_touch(button);
    view.handle_touch(Report::Released);
    assert!(!ui.get_show_display());
    tick(251);
    assert!(view.draw(&mut b));
    tick(500);
    assert!(view.draw(&mut a));
    assert!(a == memory);

    ui.update_clock(86400);
    assert_eq!(ui.get_days(), 1);
    assert_eq!(ui.get_uptime().as_str(), "00:00:00");
    assert!(view.draw(&mut b));
    assert!(b[..360 * 480] != memory[..360 * 480]);
    assert!(b[360 * 480..] == memory[360 * 480..]);

    // A drag out, another finger, an invalid coordinate or a bus failure
    // must never turn the last known good position into a click.
    for interruption in [
        Some(Report::Single {
            id: 2,
            x: 240,
            y: 500,
        }),
        Some(Report::Single {
            id: 3,
            x: 240,
            y: 790,
        }),
        Some(Report::Single {
            id: 2,
            x: 480,
            y: 790,
        }),
        Some(Report::Multiple),
        None,
    ] {
        view.handle_touch(button);
        match interruption {
            Some(report) => view.handle_touch(report),
            None => view.cancel_touch(),
        }
        view.handle_touch(Report::Released);
        assert!(!ui.get_show_display(), "{interruption:?}");
    }
    view.handle_touch(Report::Multiple);
    view.handle_touch(button);
    view.handle_touch(Report::Released);
    assert!(!ui.get_show_display());
    view.handle_touch(button);
    view.handle_touch(Report::Released);
    assert!(ui.get_show_display());
}
