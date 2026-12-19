//! Shared foreground event loop for single-window Slint applications.

use core::time::Duration;
use embassy_futures::select::{Either, select};
use embedded_alloc::LlffHeap;
use esp_hal::{
    time::Instant,
    timer::{OneShotTimer, timg::TimerGroup},
};
use espp4_a::{
    Board, BootButton,
    display::{Error, HEIGHT, Panel, WIDTH},
    onboard::Touch,
};
use espp4_board::{Board as _, Button};
use firmware_common::runtime::OneShot;
use slint::{ComponentHandle, PhysicalSize, platform};
use touch::Controller;

use crate::{Ui, foreground};

const HEAP_BYTES: usize = 128 * 1024;
#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();

pub struct Stats {
    pub psram_mib: i32,
    pub heap_limit_kib: i32,
    pub heap_kib: i32,
    pub draw_us: i32,
    pub faulty_samples: i32,
}

/// `tick` receives monotonic milliseconds after input and requests the next
/// update in milliseconds. Touch, BOOT and Slint timers can wake it sooner.
pub fn run<C: ComponentHandle>(
    create: fn() -> Result<C, slint::PlatformError>,
    on_boot: fn(&C),
    tick: impl FnMut(&C, u64, &Stats) -> u32,
) -> ! {
    let parts = Board::new(esp_hal::init(Default::default())).into_parts();
    // SAFETY: the macro reserves dedicated static SRAM. This is the only entry,
    // before the first allocation; neither PSRAM frame belongs to the heap.
    unsafe {
        embedded_alloc::init!(HEAP, HEAP_BYTES);
    }
    let mut boot = parts.boot;
    let timers = TimerGroup::new(parts.runtime.timg0);
    let timer = OneShotTimer::new(timers.timer0).into_async();
    let result = Panel::new(parts.onboard.display, parts.onboard.psram).and_then(|panel| {
        let view = Ui::new(
            PhysicalSize::new(WIDTH as u32, HEIGHT as u32),
            || Duration::from_micros(Instant::now().duration_since_epoch().as_micros()),
            create,
        );
        foreground::run(event_loop(
            panel,
            parts.onboard.touch,
            &mut boot,
            timer,
            view,
            on_boot,
            tick,
        ))
    });
    if let Err(err) = result {
        defmt::error!("UI: display failed: {}", defmt::Debug2Format(&err));
    }
    firmware_common::monitor_boot(boot)
}

async fn event_loop<C: ComponentHandle>(
    mut panel: Panel,
    touch: Touch,
    boot: &mut BootButton,
    mut timer: OneShot,
    view: Ui<C>,
    on_boot: fn(&C),
    mut tick: impl FnMut(&C, u64, &Stats) -> u32,
) -> Result<(), Error> {
    let ui = &view.component;
    let mut stats = Stats {
        psram_mib: (panel.psram_bytes() / (1024 * 1024)) as i32,
        heap_limit_kib: (HEAP_BYTES / 1024) as i32,
        heap_kib: HEAP.used().div_ceil(1024) as i32,
        draw_us: 0,
        faulty_samples: 0,
    };
    tick(
        ui,
        Instant::now().duration_since_epoch().as_millis(),
        &stats,
    );
    // Render the initial front buffer before the BSP turns on the backlight.
    let start = Instant::now();
    let [front, _] = panel.frames_mut();
    assert!(view.draw(front));
    stats.draw_us = start.elapsed().as_micros() as i32;
    let mut display = panel.start(&mut timer).await?;
    defmt::info!(
        "UI: Slint ready, first draw {=i32} us, heap {=usize}/{=usize} bytes",
        stats.draw_us,
        HEAP.used(),
        HEAP_BYTES
    );

    let mut touch = match touch.into_controller() {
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
            next_touch_ms = now_ms + if online { 16 } else { 1000 };
        }
        let seconds = now_ms / 1000;
        if last_second != Some(seconds) {
            last_second = Some(seconds);
            if let Some(err) = display.take_errors() {
                stats.faulty_samples = stats.faulty_samples.saturating_add(1);
                defmt::error!("UI: scan fault: {}", defmt::Debug2Format(&err));
            }
            stats.heap_kib = HEAP.used().div_ceil(1024) as i32;
        }
        let next_tick = now_ms + u64::from(tick(ui, now_ms, &stats));

        let mut frame = display.next_frame(&mut timer).await?;
        let start = Instant::now();
        if view.draw(frame.pixels()) {
            stats.draw_us = start.elapsed().as_micros() as i32;
            frame.commit();
        }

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
