//! Check single-core Embassy wakeups from both TIMG0 and the BOOT GPIO.
#![no_std]
#![no_main]

use board::{Board, Button, Model, smartarduino::P4DevKit};
use core::sync::atomic::{AtomicU32, Ordering};
use esp_hal::{
    time::Duration,
    timer::{OneShotTimer, PeriodicTimer, timg::Timer},
};
use firmware_common::runtime;

static IDLE_RETURNS: AtomicU32 = AtomicU32::new(0);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let parts = Board::<P4DevKit>::new(peripherals);
    runtime::run_with_idle_hook(
        parts.runtime,
        |spawner, timers| {
            spawner.spawn(heartbeat(timers.timer0).expect("heartbeat already spawned"));
            spawner.spawn(
                monitor_boot(parts.boot, timers.timer1).expect("BOOT monitor already spawned"),
            );
        },
        || {
            IDLE_RETURNS.fetch_add(1, Ordering::Relaxed);
        },
    )
}

#[embassy_executor::task]
async fn heartbeat(timer: Timer<'static>) {
    let mut timer = PeriodicTimer::new(timer).into_async();
    timer
        .start(Duration::from_secs(1))
        .expect("invalid heartbeat period");
    defmt::info!("ASYNC: ready (foreground + WFI). Press BOOT to test GPIO wakeups.");
    let mut count = 0u32;
    loop {
        timer.wait_async().await;
        count = count.wrapping_add(1);
        let returns = IDLE_RETURNS.swap(0, Ordering::Relaxed);
        defmt::info!(
            "ASYNC: heartbeat {=u32}, idle_returns={=u32}",
            count,
            returns
        );
    }
}

#[embassy_executor::task]
async fn monitor_boot(mut boot: <P4DevKit as Model>::Button, timer: Timer<'static>) {
    let mut debounce = OneShotTimer::new(timer).into_async();
    let mut pressed = boot.is_pressed();
    loop {
        if pressed {
            boot.wait_for_release().await;
        } else {
            boot.wait_for_press().await;
        }
        debounce.delay_millis_async(30).await;
        let current = boot.is_pressed();
        if current != pressed {
            pressed = current;
            defmt::info!("BOOT: {=str}", if pressed { "pressed" } else { "released" });
        }
    }
}
