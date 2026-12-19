//! ESP32-P4 foreground loop. The application owns board setup and memory policy.
mod foreground;
mod metrics;

use crate::{RenderCache, Scene, Ui};
use board_core::Button;
use core::{fmt::Debug, time::Duration};
use display::p4::{Error, Graphics, Panel, Ppa};
use embassy_futures::select::{Either, select};
use esp_hal::{Async, time::Instant, timer::OneShotTimer};
use metrics::{Raster, Timings};
use slint::{ComponentHandle, PhysicalSize, platform};
use touch::Controller;

/// PPA scratch and raster caches, excluding the optional RGB565 canvas.
pub const RASTER_BYTES: usize = Ppa::SCRATCH_BYTES + RenderCache::BYTES;

pub struct Resources<'a> {
    pub panel: Panel,
    pub graphics: Graphics,
    pub timer: OneShotTimer<'a, Async>,
    /// Reserve `RASTER_BYTES` plus two bytes per pixel via `Panel::take_workspace`.
    /// Shorter storage disables the canvas first, then the caches and BLEND.
    pub workspace: &'a mut [u8],
    /// Current usage and capacity in bytes, sampled without owning the allocator.
    pub heap_usage: fn() -> (usize, usize),
}

pub struct Stats {
    pub psram_mib: i32,
    pub heap_limit_kib: i32,
    pub heap_kib: i32,
    pub draw_us: i32,
    pub faulty_samples: i32,
}

struct Screen<'a, C> {
    view: Ui<C>,
    stats: Stats,
    raster: Raster<'a>,
    cache: RenderCache<'a>,
    scene: Scene<'a>,
    heap_usage: fn() -> (usize, usize),
}

/// Run one window on the boot hart after installing the application's allocator.
/// `init_touch` runs only after panel startup, so a shared reset stays released.
/// `tick` receives monotonic milliseconds and requests the next update in ms;
/// zero requests continuous scanout-paced rendering. Input and timers wake it sooner.
pub fn run<C: ComponentHandle, T: Controller, E: Debug>(
    resources: Resources<'_>,
    boot: &mut impl Button,
    init_touch: impl FnOnce() -> Result<T, E>,
    create: fn() -> Result<C, slint::PlatformError>,
    on_boot: fn(&C),
    mut tick: impl FnMut(&C, u64, &Stats) -> u32,
) -> Result<(), Error> {
    let Resources {
        mut panel,
        graphics,
        timer,
        workspace,
        heap_usage,
    } = resources;
    let (width, height) = panel.size();
    let view = Ui::new(
        PhysicalSize::new(width as u32, height as u32),
        || Duration::from_micros(Instant::now().duration_since_epoch().as_micros()),
        create,
    );
    let (storage, canvas) = workspace.split_at_mut(workspace.len().min(RASTER_BYTES));
    let (scratch, cache) = storage.split_at_mut(storage.len().min(Ppa::SCRATCH_BYTES));
    let mut cache = RenderCache::new(cache);
    let mut raster = Raster::new(Ppa::new(graphics, &mut panel, scratch));
    let canvas = canvas.get_mut(..width * height * 2).unwrap_or_default();
    let mut scene = Scene::new(bytemuck::try_cast_slice_mut(canvas).unwrap_or_default());
    let (used, capacity) = heap_usage();
    let mut stats = Stats {
        psram_mib: (panel.psram_bytes() / (1024 * 1024)) as i32,
        heap_limit_kib: (capacity / 1024) as i32,
        heap_kib: used.div_ceil(1024) as i32,
        draw_us: 0,
        faulty_samples: 0,
    };
    tick(
        &view.component,
        Instant::now().duration_since_epoch().as_millis(),
        &stats,
    );
    let start = Instant::now();
    assert!(
        scene
            .draw_first(&view, panel.frames_mut(), &mut cache, &mut raster)
            .is_some()
    );
    stats.draw_us = start.elapsed().as_micros() as i32;
    raster.log_first();
    cache.clear_counts();
    let screen = Screen {
        view,
        stats,
        raster,
        cache,
        scene,
        heap_usage,
    };
    foreground::run(event_loop(
        panel, init_touch, boot, timer, screen, on_boot, tick,
    ))
}

async fn event_loop<C: ComponentHandle, T: Controller, E: Debug>(
    panel: Panel,
    init_touch: impl FnOnce() -> Result<T, E>,
    boot: &mut impl Button,
    mut timer: OneShotTimer<'_, Async>,
    Screen {
        view,
        mut stats,
        mut raster,
        mut cache,
        mut scene,
        heap_usage,
    }: Screen<'_, C>,
    on_boot: fn(&C),
    mut tick: impl FnMut(&C, u64, &Stats) -> u32,
) -> Result<(), Error> {
    let ui = &view.component;
    let mut display = panel.start(&mut timer).await?;
    let (used, capacity) = heap_usage();
    defmt::info!(
        "UI: Slint ready, first draw {=i32} us, heap {=usize}/{=usize} bytes, CPU {=u32} MHz",
        stats.draw_us,
        used,
        capacity,
        esp_hal::clock::cpu_clock().as_mhz()
    );

    let mut touch = match init_touch() {
        Ok(controller) => Some(controller),
        Err(err) => {
            defmt::error!(
                "UI: touch setup failed, use BOOT: {}",
                defmt::Debug2Format(&err)
            );
            None
        }
    };
    let mut next_touch_ms = 0;
    let mut touch_online = None;
    let mut pressed = boot.is_pressed();
    let mut last_second = None;
    let mut timings = Timings::new();

    loop {
        platform::update_timers_and_animations();
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        if let Some(controller) = &mut touch
            && now_ms >= next_touch_ms
        {
            // Bound the entire report, not each register transaction separately.
            let online = match select(controller.read(), timer.delay_millis_async(25)).await {
                Either::First(Ok(report)) => {
                    if touch_online != Some(true) {
                        defmt::info!("UI: touch online");
                    }
                    view.handle_touch(report);
                    true
                }
                Either::First(Err(err)) => {
                    if touch_online != Some(false) {
                        defmt::warn!(
                            "UI: touch read failed, retrying: {}",
                            defmt::Debug2Format(&err)
                        );
                    }
                    false
                }
                Either::Second(()) => {
                    if touch_online != Some(false) {
                        defmt::warn!("UI: touch read timed out, retrying");
                    }
                    false
                }
            };
            if !online {
                view.cancel_touch();
            }
            touch_online = Some(online);
            // A full 16 ms gate can skip every other poll when two flips land
            // slightly closer together. Use half a frame during a gesture.
            let interval = if !online {
                1000
            } else if view.is_touch_active() {
                8
            } else {
                16
            };
            next_touch_ms = now_ms + interval;
        }
        let seconds = now_ms / 1000;
        let delay = tick(ui, now_ms, &stats);
        let draw = Instant::now();
        let present = scene.prepare(&view, &mut cache, &mut raster);
        let wait = Instant::now();
        let mut frame = display.next_frame(&mut timer).await?;
        let ready = Instant::now();
        let submitted = present(frame.pixels()).is_some();
        if submitted {
            let submit = Instant::now();
            stats.draw_us = ((wait - draw).as_micros() + (submit - ready).as_micros()) as i32;
            frame.commit();
            let submit_us = submit.elapsed().as_micros();
            timings.log_next();
            timings.record(
                (ready - wait).as_micros(),
                ready,
                stats.draw_us as u64,
                submit_us,
                &mut raster,
                &mut cache,
            );
        } else {
            timings.log_next();
        }

        if last_second != Some(seconds) {
            last_second = Some(seconds);
            if let Some(err) = display.take_errors() {
                stats.faulty_samples = stats.faulty_samples.saturating_add(1);
                defmt::error!("UI: scan fault: {}", defmt::Debug2Format(&err));
            }
            stats.heap_kib = heap_usage().0.div_ceil(1024) as i32;
        }
        // A flip already paces continuous rendering. Do not pay the idle
        // timer's one-millisecond minimum on every frame, but still check BOOT.
        if submitted && delay == 0 && pressed == boot.is_pressed() {
            continue;
        }
        // An idle animation has no pending flip. Avoid spinning on unchanged properties.
        let next_tick = now_ms + u64::from(if delay == 0 && !submitted { 16 } else { delay });
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        let mut deadline = next_tick.min((seconds + 1) * 1000);
        if touch.is_some() {
            deadline = deadline.min(next_touch_ms);
        }
        let wait_ms = view.wait_ms(deadline.saturating_sub(now_ms));
        let changed = async {
            if pressed {
                boot.wait_for_release().await;
            } else {
                boot.wait_for_press().await;
            }
        };
        if let Either::First(()) = select(changed, timer.delay_millis_async(wait_ms)).await {
            timer.delay_millis_async(25).await;
            let current = boot.is_pressed();
            if current && !pressed {
                view.cancel_touch();
                on_boot(ui);
            }
            pressed = current;
        }
    }
}
