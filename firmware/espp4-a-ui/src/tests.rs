use super::Dashboard;
use alloc::vec;
use core::{
    ops::Range,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use display::Accelerator;
use slint::{PhysicalSize, platform};
use slint_backend::{RenderCache, Scene, Ui};
use touch::Report;

const WIDTH: usize = 480;
const HEIGHT: usize = 854;

fn check_fill(x: &Range<usize>, y: &Range<usize>) {
    assert!(x.start < x.end && x.end <= WIDTH && y.start < y.end && y.end <= HEIGHT);
    assert_eq!(
        (x.start | x.end) & 1,
        0,
        "fill callback x range must be even"
    );
}

fn fill_rect(pixels: &mut [u16], x: Range<usize>, y: Range<usize>, color: u16) {
    check_fill(&x, &y);
    for row in y {
        pixels[row * WIDTH + x.start..row * WIDTH + x.end].fill(color);
    }
}

#[derive(Default)]
struct Mock {
    fail: bool,
    failed: bool,
    full_frames: usize,
    blends: usize,
}

impl Accelerator for Mock {
    type Error = core::fmt::Error;

    fn fill(
        &mut self,
        pixels: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        color: u16,
    ) -> Result<(), Self::Error> {
        if x == (0..WIDTH) && y == (0..HEIGHT) {
            self.full_frames += 1;
        }
        if self.fail {
            check_fill(&x, &y);
            self.failed = true;
            // Simulate a failed DMA that only touched part of the requested rectangle.
            for row in y.into_iter().take(360) {
                pixels[row * WIDTH + x.start..row * WIDTH + x.end].fill(color ^ 0xffff);
            }
            return Err(core::fmt::Error);
        }
        fill_rect(pixels, x, y, color);
        Ok(())
    }

    fn copy(
        &mut self,
        _: &mut [u16],
        _: &[u16],
        _: Range<usize>,
        _: Range<usize>,
    ) -> Result<(), Self::Error> {
        panic!("unexpected copy")
    }

    fn blend(
        &mut self,
        _pixels: &mut [u16],
        _x: Range<usize>,
        _y: Range<usize>,
        _mask: display::Mask<'_>,
    ) -> Result<(), Self::Error> {
        self.blends += 1;
        Err(core::fmt::Error)
    }
}

fn draw_partial<C: slint::ComponentHandle>(
    view: &Ui<C>,
    frame: &mut [u16],
    cache: &mut RenderCache<'_>,
    mock: &mut Mock,
) {
    let full_frames = mock.full_frames;
    assert!(view.draw_accelerated(frame, cache, mock).is_some());
    assert_eq!(mock.full_frames, full_frames, "unexpected full frame fill");
}

// Keep all Slint window calls on one thread: the bare-metal platform is process-global.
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
    let mut storage = vec![0u8; RenderCache::BYTES];
    let mut cache = RenderCache::new(&mut storage);
    let mut mock = Mock::default();
    // Without the extra canvas the same presenter uses normal swapped damage.
    let mut scene = Scene::new(&mut []);
    assert!(
        scene
            .draw_first(&view, [&mut a, &mut b], &mut cache, &mut mock)
            .is_some()
    );
    assert!(b.iter().all(|&pixel| pixel == 0x5555));
    assert_eq!(mock.full_frames, 1);
    assert!(!mock.failed);
    assert!(
        mock.blends > 0,
        "first frame large font must try an accelerated blend"
    );
    assert!(!view.draw(&mut b));
    assert_eq!(ui.get_uptime().as_str(), "23:59:59");
    let memory = a.clone();

    let button = Report::Single {
        id: 2,
        x: 240,
        y: 790,
    };
    assert!(!view.is_touch_active());
    view.handle_touch(button);
    view.handle_touch(Report::Unchanged);
    view.handle_touch(button);
    assert!(view.is_touch_active());
    assert!(!ui.get_show_display());
    view.handle_touch(Report::Released);
    view.handle_touch(Report::Released);
    assert!(!view.is_touch_active());
    assert!(ui.get_show_display());
    tick(2);
    mock.fail = true;
    assert!(scene.draw(&view, &mut b, &mut cache, &mut mock).is_some());
    assert!(mock.failed);
    assert_eq!(mock.full_frames, 2);
    mock.fail = false;
    assert!(b[..360 * 480] == memory[..360 * 480]);
    assert!(b[460 * 480..] != memory[460 * 480..]);
    assert!(view.wait_ms(1000) <= 16);
    tick(250);
    draw_partial(&view, &mut a, &mut cache, &mut mock);
    view.handle_touch(button);
    view.handle_touch(Report::Released);
    assert!(!ui.get_show_display());
    tick(251);
    draw_partial(&view, &mut b, &mut cache, &mut mock);
    tick(500);
    draw_partial(&view, &mut a, &mut cache, &mut mock);
    assert!(a == memory);

    ui.update_clock(86400);
    assert_eq!(ui.get_days(), 1);
    assert_eq!(ui.get_uptime().as_str(), "00:00:00");
    draw_partial(&view, &mut b, &mut cache, &mut mock);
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
    assert!(!view.is_touch_active());
    view.handle_touch(Report::Released);
    assert!(!ui.get_show_display());
    view.handle_touch(button);
    view.handle_touch(Report::Released);
    assert!(ui.get_show_display());
}
