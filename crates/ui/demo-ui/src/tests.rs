use super::*;
use core::ops::Range;
use display::{Accelerator, Mask};
use slint::{
    ComponentHandle, PhysicalSize,
    platform::software_renderer::{Rgb565Pixel, TargetPixel},
};
use slint_backend::{RenderCache, Scene, Ui};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};
use touch::Report;

#[test]
fn clock_preserves_fractional_steps_and_skips_missed_frames() {
    let mut clock = Clock::default();
    clock.advance(100, 120, true);
    clock.advance(225, 60, true);
    assert_eq!(clock.phase, 15_000);
    clock.advance(475, 60, false);
    assert_eq!(clock.phase, 30_000);
    clock.advance(5475, 180, true);
    assert_eq!(clock.phase, 30_000);
    clock.advance(6975, 180, true);
    assert_eq!(clock.phase, 60_000);
}

#[derive(Default)]
struct Mock {
    fills: usize,
    offloaded: usize,
    blends: usize,
    copies: usize,
    copy_fail: bool,
    copy_failed: bool,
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
        assert_eq!((x.start | x.end) & 1, 0);
        assert!(x.end <= 480 && y.end <= 854);
        self.fills += 1;
        self.offloaded += x.len() * y.len();
        for row in y {
            pixels[row * 480 + x.start..row * 480 + x.end].fill(color);
        }
        Ok(())
    }
    fn copy(
        &mut self,
        frame: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        y: Range<usize>,
    ) -> Result<(), Self::Error> {
        assert_eq!(frame.len(), source.len());
        assert!(frame.len() >= y.end * 480);
        assert_eq!((x.start | x.end) & 1, 0);
        assert!(x.end <= 480 && y.end <= 854);
        self.copies += 1;
        if core::mem::take(&mut self.copy_fail) {
            self.copy_failed = true;
            // Simulate a failed DMA that only corrupted part of the window.
            for row in y.clone().take(360) {
                let dst = &mut frame[row * 480 + x.start..row * 480 + x.end];
                let src = &source[row * 480 + x.start..row * 480 + x.end];
                for (pixel, original) in dst.iter_mut().zip(src) {
                    *pixel = !*original;
                }
            }
            return Err(core::fmt::Error);
        }
        for row in y {
            frame[row * 480 + x.start..row * 480 + x.end]
                .copy_from_slice(&source[row * 480 + x.start..row * 480 + x.end]);
        }
        Ok(())
    }
    fn blend(
        &mut self,
        pixels: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        mask: Mask<'_>,
    ) -> Result<(), Self::Error> {
        self.blends += 1;
        let [r, g, b] = mask.rgb;
        for (i, row) in y.enumerate() {
            for (j, col) in x.clone().enumerate() {
                let alpha = mask.data[i * mask.stride + j];
                let dst = &mut pixels[row * 480 + col];
                let mut p = Rgb565Pixel(*dst);
                p.blend(slint::Color::from_argb_u8(alpha, r, g, b).into());
                *dst = p.0;
            }
        }
        Ok(())
    }
}

fn frame_hash(pixels: &[u16]) -> u64 {
    let mut hash = DefaultHasher::new();
    pixels.hash(&mut hash);
    hash.finish()
}

fn bpm_drag_frame(n: i32) -> (u16, i32) {
    let offset = 120 - (n % 240 - 120).abs();
    ((108 + (offset * 264 + 60) / 120) as u16, 60 + offset)
}

#[test]
fn edit_patterns_and_transport_by_touch() {
    let view = Ui::new(PhysicalSize::new(480, 854), || Duration::ZERO, create);
    let ui = &view.component;
    home::tests::launch(&view);
    let mut clock = Clock::default();
    let mut front = vec![0u16; 480 * 854];
    let mut back = vec![0u16; front.len()];
    clock.tick(ui, 0);
    assert!(view.draw(&mut front));
    clock.tick(ui, 250);
    assert!(view.draw(&mut back));
    assert_eq!(ui.get_step(), 1);
    assert!(front != back);

    // One full loop at eight samples per step, including the wrap to column 0.
    // A single shared step binding repainted 3,718,430 pixels in this trace.
    let initial = back.clone();
    let mut painted = 0;
    let mut reference = Vec::new();
    for n in 1..=64 {
        clock.tick(ui, 250 + n * 250 / 8);
        let region = view.draw_region(&mut front).unwrap();
        let area = region.iter().map(|(_, s)| s.width * s.height).sum::<u32>();
        painted += area;
        reference.push(frame_hash(&front));
        let columns = ui.get_current_columns();
        for i in 0..8 {
            assert_eq!(columns.row_data(i), Some(i == ui.get_step() as usize));
        }
        core::mem::swap(&mut front, &mut back);
    }
    assert!(painted < 2_500_000, "repainted {painted} pixels");
    assert!(back == initial);

    // Replay the same loop against the accelerated target. Compare the whole
    // frame, not just the new damage, to catch stale pixels after a swap.
    let mut storage = vec![0; RenderCache::BYTES];
    let mut cache = RenderCache::new(&mut storage);
    let mut mock = Mock::default();
    let mut direct = Scene::new(&mut []);
    for (index, &expected) in reference.iter().enumerate() {
        clock.tick(ui, 2250 + (index as u64 + 1) * 250 / 8);
        if index == 0 {
            direct
                .draw_first(&view, [&mut front, &mut back], &mut cache, &mut mock)
                .unwrap();
            assert!(back == initial);
        } else {
            direct
                .draw(&view, &mut front, &mut cache, &mut mock)
                .unwrap();
        }
        assert_eq!(frame_hash(&front), expected, "animation frame {index}");
        core::mem::swap(&mut front, &mut back);
    }
    println!(
        "64 frames: {painted} dirty pixels, {} fills ({} pixels), {} blends, {} corner and {} glyph hits",
        mock.fills, mock.offloaded, mock.blends, cache.corner_hits, cache.glyph_hits
    );
    assert!(mock.fills > 0 && mock.blends > 0);
    assert!(cache.corner_hits > 0 && cache.glyph_hits > 0);

    // Switch to a retained canvas. The first frame after the switch repaints
    // the whole screen, so warm one complete loop before measuring dirty pixels.

    let mut canvas = vec![0u16; 480 * 854];
    let mut scene = Scene::new(&mut canvas);
    let warm_base = 2250 + 64 * 250 / 8;
    mock.copy_fail = true;
    for (index, &expected) in reference.iter().enumerate() {
        clock.tick(ui, warm_base + (index as u64 + 1) * 250 / 8);
        let drawn = if index == 0 {
            let first = scene.draw_first(&view, [&mut front, &mut back], &mut cache, &mut mock);
            assert_eq!(frame_hash(&back), expected, "initial back buffer");
            first
        } else {
            scene.draw(&view, &mut front, &mut cache, &mut mock)
        };
        assert!(drawn.is_some(), "scene warmup frame {index} did not draw");
        assert_eq!(frame_hash(&front), expected, "scene warmup frame {index}");
        core::mem::swap(&mut front, &mut back);
    }
    assert!(mock.copy_failed, "copy failure fallback was not exercised");

    mock = Mock::default();
    cache.clear_counts();
    let measured_base = warm_base + 64 * 250 / 8;
    let mut scene_painted = 0u32;
    let mut scene_peak = 0u32;
    for (index, &expected) in reference.iter().enumerate() {
        clock.tick(ui, measured_base + (index as u64 + 1) * 250 / 8);
        let Some(region) = scene.draw(&view, &mut front, &mut cache, &mut mock) else {
            panic!("scene frame {index} did not draw");
        };
        let area = region.iter().map(|(_, s)| s.width * s.height).sum::<u32>();
        scene_painted += area;
        scene_peak = scene_peak.max(area);
        assert_eq!(frame_hash(&front), expected, "scene frame {index}");
        core::mem::swap(&mut front, &mut back);
    }
    assert!(scene_peak <= 55_000, "scene peak {scene_peak} dirty pixels");
    assert!(
        scene_painted < 800_000,
        "scene repainted {scene_painted} pixels"
    );
    println!(
        "scene 64 frames: {scene_painted} dirty pixels, peak {scene_peak}, {} copies, {} fills ({} pixels), {} blends, {} corner and {} glyph hits",
        mock.copies, mock.fills, mock.offloaded, mock.blends, cache.corner_hits, cache.glyph_hits
    );

    let input = core::cell::RefCell::new(input::Input::default());
    let down = |x, y| {
        input
            .borrow_mut()
            .handle(&view, Report::Single { id: 0, x, y })
    };
    let up = || input.borrow_mut().handle(&view, Report::Released);
    let tap = |x, y| {
        down(x, y);
        up();
    };
    let idle = frame_hash(&front);
    assert!(
        scene
            .draw(&view, &mut front, &mut cache, &mut mock)
            .is_none()
    );
    assert_eq!(frame_hash(&front), idle);
    let mut draw_scene = |cache: &mut RenderCache<'_>, mock: &mut Mock| {
        let drawn = scene.draw(&view, &mut front, cache, mock);
        if drawn.is_some() {
            core::mem::swap(&mut front, &mut back);
        }
        drawn
    };

    // Interrupting a press must not click Play at its last valid position.
    for interruption in [
        Some(Report::Single {
            id: 0,
            x: 118,
            y: 700,
        }),
        Some(Report::Single {
            id: 1,
            x: 118,
            y: 785,
        }),
        Some(Report::Single {
            id: 0,
            x: 480,
            y: 785,
        }),
        Some(Report::Multiple),
        Some(Report::Contacts(
            touch::Contacts::new(&[
                touch::Point::new(0, 118, 785),
                touch::Point::new(4, 150, 461),
            ])
            .unwrap(),
        )),
        None,
    ] {
        down(118, 785);
        view.handle_touch(Report::Unchanged);
        assert!(view.is_touch_active());
        match interruption {
            Some(report) => input.borrow_mut().handle(&view, report),
            None => input.borrow_mut().cancel(&view),
        }
        up();
        assert!(ui.get_playing(), "{interruption:?}");
    }
    input.borrow_mut().handle(&view, Report::Multiple);
    down(118, 785);
    assert!(!view.is_touch_active());
    up();
    assert!(ui.get_playing());
    tap(118, 785);
    assert!(!ui.get_playing());
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    down(118, 274);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    down(388, 274);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    up();
    assert_eq!(ui.get_bpm(), 180);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(47, 274);
    assert_eq!(ui.get_bpm(), 179);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(48, 460);
    assert_eq!(ui.get_muted().row_data(0), Some(true));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    let pads = ui.get_pads();
    tap(282, 785);
    assert!((0..32).all(|i| pads.row_data(i) == Some(false)));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    assert!(draw_scene(&mut cache, &mut mock).is_none());
    down(440, 460);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    down(115, 461);
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    up();
    assert!((0..8).all(|i| pads.row_data(i) == Some(true)));
    let _ = draw_scene(&mut cache, &mut mock);
    tap(115, 460);
    assert_eq!(pads.row_data(0), Some(false));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(240, 347);
    assert_eq!(ui.get_bank(), 1);
    assert!((32..64).all(|i| pads.row_data(i) == Some(preset(i))));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(80, 347);
    assert_eq!(pads.row_data(0), Some(false));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(401, 785);
    assert!((0..32).all(|i| pads.row_data(i) == Some(preset(i))));
    assert_eq!(ui.get_muted().row_data(0), Some(true));
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    tap(118, 785);
    assert!(ui.get_playing());
    assert!(draw_scene(&mut cache, &mut mock).is_some());
    multi_track(&view);
    bpm_drag(&view);
    home::tests::return_and_resume(&view);
    compact_480x800(&view);
}

fn compact_480x800(view: &Ui<Demo>) {
    let ui = &view.component;
    ui.set_brightness(60);
    ui.set_pulse_open(false);
    ui.set_apps_open(false);
    ui.set_playing(true);
    view.component
        .window()
        .set_size(PhysicalSize::new(480, 800));
    let mut frame = vec![0u16; 480 * 800];
    ui.window().request_redraw();
    assert!(view.draw(&mut frame));

    view.handle_touch(Report::Single {
        id: 0,
        x: 378,
        y: 725,
    });
    assert_eq!(ui.get_brightness(), 100);
    view.handle_touch(Report::Released);
    view.handle_touch(Report::Single {
        id: 0,
        x: 240,
        y: 780,
    });
    view.handle_touch(Report::Released);
    assert!(ui.get_apps_open());

    ui.set_apps_open(false);
    ui.set_pulse_open(true);
    ui.window().request_redraw();
    assert!(view.draw(&mut frame));
    view.handle_touch(Report::Single {
        id: 0,
        x: 118,
        y: 730,
    });
    view.handle_touch(Report::Released);
    assert!(!ui.get_playing());

    let pads = ui.get_pads();
    ui.invoke_reset_bank(0, false);
    let mut input = input::Input::default();
    input.handle(
        view,
        Report::Single {
            id: 7,
            x: 115,
            y: 460,
        },
    );
    assert!(input.is_drawing());
    input.handle(
        view,
        Report::Single {
            id: 7,
            x: 161,
            y: 800,
        },
    );
    assert_eq!(pads.row_data(1), Some(false));
    assert!(!input.is_drawing());
    home::tests::wifi_compact_480x800(view);
    courses::tests::compact_480x800(view);
}

fn multi_track(view: &Ui<Demo>) {
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use touch::{Contacts, Point};
    let ui = &view.component;
    let pads = ui.get_pads();
    let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();
    let mut contact = Contact::new((480, 854));
    let mut input = input::Input::default();
    let mut send = |report| mailbox.try_send(contact.update(report).unwrap()).unwrap();
    ui.invoke_reset_bank(0, false);
    // The first finger starts alone. Reorder slots, cross vertically, then
    // lift one finger and continue the surviving stroke without a second tap.
    send(Report::Single {
        id: 7,
        x: 110,
        y: 461,
    });
    send(Report::Contacts(
        Contacts::new(&[Point::new(7, 110, 461), Point::new(3, 440, 520)]).unwrap(),
    ));
    send(Report::Contacts(
        Contacts::new(&[Point::new(3, 210, 460), Point::new(7, 300, 520)]).unwrap(),
    ));
    send(Report::Single {
        id: 7,
        x: 440,
        y: 460,
    });
    events::dispatch(&mailbox, view, &mut input);
    assert!(input.is_drawing());
    assert!((0..8).all(|i| pads.row_data(i) == Some(true)));
    assert!((8..16).all(|i| pads.row_data(i) == Some(i >= 10)));
    assert!((16..32).all(|i| pads.row_data(i) == Some(false)));
    // Cancelling cannot transfer a remaining finger to a different control.
    mailbox.try_send(Event::Cancel).unwrap();
    send(Report::Single {
        id: 7,
        x: 118,
        y: 785,
    });
    send(Report::Released);
    events::dispatch(&mailbox, view, &mut input);
    assert!(ui.get_playing());
    assert!(!input.is_drawing());
    assert!(!view.is_touch_active());
}

fn bpm_drag(view: &Ui<Demo>) {
    let ui = &view.component;
    let pads = ui.get_pads();
    let muted = ui.get_muted();
    let columns = ui.get_current_columns();
    let reset = || {
        ui.set_bpm(120);
        ui.set_playing(true);
        ui.set_bank(0);
        ui.set_step(0);
        ui.set_phase(0.0);
        for i in 0..96 {
            pads.set_row_data(i, preset(i));
        }
        for i in 0..4 {
            muted.set_row_data(i, false);
        }
        for i in 0..8 {
            columns.set_row_data(i, i == 0);
        }
    };
    let touch = |x, y| view.handle_touch(Report::Single { id: 0, x, y });
    let frame = |clock: &mut Clock, n: i32| {
        let (x, bpm) = bpm_drag_frame(n);
        touch(x, 274);
        clock.tick(ui, n as u64 * 1000 / 60);
        assert_eq!(ui.get_bpm(), bpm, "frame {n}");
        assert!(ui.get_playing(), "frame {n}");
    };

    // Seed both native SwappedBuffers with the same initial screen.
    reset();
    let mut front = vec![0u16; 480 * 854];
    let mut back = vec![0u16; front.len()];
    let mut clock = Clock::default();
    clock.tick(ui, 0);
    assert!(view.draw_region(&mut front).is_some());
    ui.window().request_redraw();
    assert!(view.draw_region(&mut back).is_some());
    let initial = frame_hash(&front);
    assert_eq!(frame_hash(&back), initial);

    touch(108, 274);
    assert_eq!(ui.get_bpm(), 60);
    let mut reference = Vec::with_capacity(240);
    for n in 1..=240 {
        frame(&mut clock, n);
        assert!(view.draw_region(&mut front).is_some(), "native frame {n}");
        reference.push(frame_hash(&front));
        core::mem::swap(&mut front, &mut back);
    }
    view.handle_touch(Report::Released);
    assert_eq!(ui.get_bpm(), 60);

    // Replay through the retained Scene path after restoring the UI and clock.
    reset();
    let mut clock = Clock::default();
    let mut canvas = vec![0u16; 480 * 854];
    let mut scene = Scene::new(&mut canvas);
    let mut storage = vec![0; RenderCache::BYTES];
    let mut cache = RenderCache::new(&mut storage);
    let mut mock = Mock::default();
    clock.tick(ui, 0);
    assert!(
        scene
            .draw_first(view, [&mut front, &mut back], &mut cache, &mut mock)
            .is_some()
    );
    assert_eq!(frame_hash(&front), initial);
    assert_eq!(frame_hash(&back), initial);
    mock = Mock::default();
    cache.clear_counts();

    touch(108, 274);
    assert_eq!(ui.get_bpm(), 60);
    let mut peak = 0u32;
    for n in 1..=240 {
        frame(&mut clock, n);
        let region = scene
            .draw(view, &mut front, &mut cache, &mut mock)
            .unwrap_or_else(|| panic!("scene frame {n} did not draw"));
        let area = region.iter().map(|(_, s)| s.width * s.height).sum::<u32>();
        peak = peak.max(area);
        assert_eq!(
            frame_hash(&front),
            reference[(n - 1) as usize],
            "scene frame {n}"
        );
        core::mem::swap(&mut front, &mut back);
    }
    view.handle_touch(Report::Released);
    assert_eq!(ui.get_bpm(), 60);
    println!(
        "bpm drag 240 frames: peak {peak}; {} copies, {} fills ({} pixels), {} blends; {}/{} corner, {}/{} glyph hits",
        mock.copies,
        mock.fills,
        mock.offloaded,
        mock.blends,
        cache.corner_hits,
        cache.corner_lookups,
        cache.glyph_hits,
        cache.glyph_lookups
    );
}
