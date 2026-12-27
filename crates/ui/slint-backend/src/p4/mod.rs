//! One foreground UI future. The application supplies scheduling and events.
mod metrics;

use crate::{RenderCache, Scene, Slide, Strip, Ui, scene::Prepared};
use core::time::Duration;
use display::p4::{Error, Graphics, Panel, Ppa};
use embassy_futures::{select::select, yield_now};
use embedded_hal_async::delay::DelayNs;
use esp_hal::time::Instant;
use metrics::{Raster, Timings};
use slint::{ComponentHandle, PhysicalSize, platform};

/// PPA scratch and raster caches, excluding the optional RGB565 canvas.
pub const RASTER_BYTES: usize = Ppa::SCRATCH_BYTES + RenderCache::BYTES;

pub struct Resources<D> {
    pub panel: Panel,
    pub graphics: Graphics,
    pub timer: D,
    /// Supply 128-byte aligned storage for `RASTER_BYTES` plus two bytes per pixel.
    /// Additional storage backs the optional same-stride scrolling strip.
    /// Shorter storage disables the canvas first, then the caches and BLEND.
    pub workspace: &'static mut [u8],
}

pub use crate::{Stats, Update};

/// Run on one foreground task. `on_ready` can start drivers sharing panel reset.
/// `wait_for_event` must be cancellation-safe and leave events for `tick` to drain.
/// After `on_ready`, `render_permit` guards synchronous frame preparation and
/// rasterization, not the wait for a back buffer or DMA. Use `|| ready(())`
/// when there is no latency-sensitive work to finish before drawing.
/// `lock_bus` keeps clocks stable across panel startup and DMA copies, not
/// continuous scanout. Use `|| ()` when clocks are fixed.
/// Only `tick` receives the window; producers never need to share Slint handles.
pub async fn run<C: ComponentHandle, F: Future<Output = ()>, G: Future, L>(
    resources: Resources<impl DelayNs>,
    create: fn() -> Result<C, slint::PlatformError>,
    on_ready: impl FnOnce(),
    wait_for_event: impl Fn() -> F,
    render_permit: impl Fn() -> G,
    lock_bus: impl Fn() -> L,
    mut tick: impl FnMut(&Ui<C>, u64, &Stats, &mut Strip) -> Update,
) -> Result<(), Error> {
    let Resources {
        mut panel,
        graphics,
        mut timer,
        workspace,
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
    let (canvas, extra) = canvas.split_at_mut(canvas.len().min(width * height * 2));
    let mut strip = Strip::new(extra, (width, height));
    let mut scene = Scene::new(bytemuck::try_cast_slice_mut(canvas).unwrap_or_default());
    let mut stats = Stats {
        draw_us: 0,
        faulty_samples: 0,
    };
    let initial = tick(
        &view,
        Instant::now().duration_since_epoch().as_millis(),
        &stats,
        &mut strip,
    );
    let start = Instant::now();
    assert!(
        scene
            .draw_first(&view, panel.frames_mut(), &mut cache, &mut raster)
            .is_some()
    );
    if strip.take_changed() {
        for frame in panel.frames_mut() {
            strip.copy_cpu(frame);
        }
    }
    stats.draw_us = start.elapsed().as_micros() as i32;
    raster.log_first();
    cache.clear_counts();
    let mut display = {
        let _bus = lock_bus();
        panel.start(&mut timer, initial.brightness).await?
    };
    defmt::info!("UI: Slint ready, first draw {=i32} us", stats.draw_us);
    on_ready();
    let mut last_second = Instant::now().duration_since_epoch().as_millis() / 1000;
    let mut timings = Timings::new();
    let mut motion: Option<(Slide, Instant)> = None;
    loop {
        let permit = render_permit().await;
        platform::update_timers_and_animations();
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        let seconds = now_ms / 1000;
        if seconds != last_second {
            last_second = seconds;
            if let Some(err) = display.take_errors() {
                stats.faulty_samples = stats.faulty_samples.saturating_add(1);
                defmt::error!("UI: scan fault: {}", defmt::Debug2Format(&err));
            }
        }
        let draw = Instant::now();
        let outgoing = strip.visible.clone();
        let update = tick(&view, now_ms, &stats, &mut strip);
        display.set_brightness(update.brightness);
        let was_sliding = motion.is_some();
        let start_slide = update.slide.filter(|_| {
            !was_sliding && strip.snapshot(scene.pixels, outgoing.as_ref(), &mut raster)
        });
        // A new navigation request or an active overlay takes priority over a
        // running transition. Never use a repopulated strip as a page snapshot.
        if strip.visible.is_some() || update.slide.is_some() {
            motion = None;
        }
        let redraw = strip.take_changed() || was_sliding || start_slide.is_some();
        let plan = scene.prepare(&view, &mut cache, &mut raster, redraw);
        drop(permit);
        let wait = Instant::now();
        let mut frame = display.next_frame(&mut timer).await?;
        let ready = Instant::now();
        if let Some(direction) = start_slide {
            motion = Some((direction, ready));
        }
        let slices = motion.and_then(|(direction, start)| {
            crate::slide::compositor::slices(direction, width, height, (ready - start).as_millis())
        });
        if slices.is_none() {
            motion = None;
        }
        view.set_sliding(motion.is_some());
        let submitted = match plan {
            Prepared::Direct => {
                let _permit = render_permit().await;
                crate::scene::render_into(
                    &view,
                    frame.pixels(),
                    &mut cache,
                    &mut raster,
                    platform::software_renderer::RepaintBufferType::SwappedBuffers,
                )
                .is_some()
            }
            Prepared::Idle => false,
            Prepared::Copy(windows) => {
                let _bus = lock_bus();
                if let Some([old, new]) = slices {
                    frame = raster
                        .present_region(frame, &mut strip.pixels, &old, width, &mut timer)
                        .await;
                    frame = raster
                        .present_region(frame, &mut scene.pixels, &new, width, &mut timer)
                        .await;
                    scene.invalidate_scanout();
                } else {
                    frame = raster
                        .present(frame, &mut scene.pixels, &windows, &mut timer)
                        .await;
                    if let Some(v) = &strip.visible {
                        frame = raster
                            .present_region(frame, &mut strip.pixels, v, width, &mut timer)
                            .await;
                    }
                }
                true
            }
        };
        if submitted {
            let submit = Instant::now();
            stats.draw_us = ((wait - draw).as_micros() + (submit - ready).as_micros()) as i32;
            display = frame.commit();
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
            display = frame.skip();
            timings.log_next();
        }

        if submitted && (update.delay_ms == 0 || view.is_animating() || was_sliding) {
            // A late frame can find the flip already complete. Even then, give
            // other runnable tasks a turn without a full millisecond delay.
            yield_now().await;
            continue;
        }
        let delay = if update.delay_ms == 0 {
            16
        } else {
            update.delay_ms
        };
        let now = Instant::now().duration_since_epoch().as_millis();
        let wait_ms = view.wait_ms((now_ms + u64::from(delay)).saturating_sub(now));
        select(wait_for_event(), timer.delay_ms(wait_ms)).await;
    }
}
