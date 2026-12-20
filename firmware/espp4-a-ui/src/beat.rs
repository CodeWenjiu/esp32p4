//! Pulse / 08: a visual sequencer, not an audio driver.
#![cfg_attr(target_os = "none", no_std, no_main)]

extern crate alloc;

#[cfg(target_os = "none")]
mod device;

use slint::{Model, VecModel};

slint::include_modules!();

// One byte per track, left to right from the most significant bit.
const BANKS: [[u8; 4]; 3] = [
    [0b10101010, 0b00100010, 0b01010101, 0b10010100],
    [0b10011010, 0b00100011, 0b11101110, 0b01001001],
    [0b10010010, 0b00001001, 0b10110101, 0b01001100],
];

fn preset(index: usize) -> bool {
    BANKS[index / 32][index / 8 % 4] & (0x80 >> (index % 8)) != 0
}

fn create() -> Result<Beat, slint::PlatformError> {
    let ui = Beat::new()?;
    let pads = VecModel::from_slice(&core::array::from_fn::<_, 96, _>(preset));
    ui.set_pads(pads.clone());
    ui.set_muted([false; 4].into());
    ui.set_current_columns(VecModel::from_slice(&core::array::from_fn::<_, 8, _>(
        |i| i == 0,
    )));
    let drawing = pads.clone();
    ui.on_paint(move |start, end, value| {
        // Interpolate skipped cells when the finger moves faster than polling.
        for index in start.min(end)..=start.max(end) {
            drawing.set_row_data(index as usize, value);
        }
    });
    ui.on_reset_bank(move |bank, restore| {
        let start = bank as usize * 32;
        for index in start..start + 32 {
            pads.set_row_data(index, restore && preset(index));
        }
    });
    Ok(ui)
}

#[derive(Default)]
struct Clock {
    last_ms: Option<u64>,
    rate: u64,
    phase: u64,
}

impl Clock {
    // An eighth note takes 30,000 / BPM milliseconds. Preserve the fractional
    // phase and charge elapsed time at the old rate, including across pauses.
    fn advance(&mut self, now_ms: u64, bpm: i32, playing: bool) {
        if let Some(last) = self.last_ms.replace(now_ms) {
            self.phase = (self.phase + (now_ms - last) * self.rate) % (8 * 30_000);
        }
        self.rate = if playing { bpm as u64 } else { 0 };
    }

    fn tick(&mut self, ui: &Beat, now_ms: u64) -> u32 {
        self.advance(now_ms, ui.get_bpm(), ui.get_playing());
        let step = (self.phase / 30_000) as i32;
        let previous = ui.get_step();
        if step != previous {
            // Only dirty the two affected columns, not all 32 pads and eight labels.
            let columns = ui.get_current_columns();
            columns.set_row_data(previous as usize, false);
            columns.set_row_data(step as usize, true);
            ui.set_step(step);
        }
        ui.set_phase((self.phase % 30_000) as f32 / 30_000.0);
        // Pace playback by VDMA rather than the touch polling interval.
        if ui.get_playing() { 0 } else { 1000 }
    }
}

#[cfg(test)]
mod tests {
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
            mock.copies,
            mock.fills,
            mock.offloaded,
            mock.blends,
            cache.corner_hits,
            cache.glyph_hits
        );

        let down = |x, y| view.handle_touch(Report::Single { id: 0, x, y });
        let up = || view.handle_touch(Report::Released);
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
            None,
        ] {
            down(118, 785);
            view.handle_touch(Report::Unchanged);
            assert!(view.is_touch_active());
            match interruption {
                Some(report) => view.handle_touch(report),
                None => view.cancel_touch(),
            }
            up();
            assert!(ui.get_playing(), "{interruption:?}");
        }
        view.handle_touch(Report::Multiple);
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
        bpm_drag(&view);
    }

    fn bpm_drag(view: &Ui<Beat>) {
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
}

#[cfg(target_os = "none")]
#[esp_hal::main]
fn main() -> ! {
    let mut clock = Clock::default();
    device::run(
        create,
        |ui| ui.set_playing(!ui.get_playing()),
        move |ui, now_ms, _| clock.tick(ui, now_ms),
    )
}
