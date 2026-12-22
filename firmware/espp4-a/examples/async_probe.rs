//! Check shared deadlines against an independent TIMG0 channel, plus BOOT wakeups.
#![no_std]
#![no_main]

use board::{
    Board, Button,
    smartarduino::{Boot, P4DevKit},
};
use core::sync::atomic::{AtomicU32, Ordering};
use embassy_futures::select::{Either, select};
use esp_hal::timer::{OneShotTimer, timg::Timer};
use firmware_common as _;
use p4_system::runtime::{run_with_idle_hook, start_time};
use p4_system::time;

static IDLE_RETURNS: AtomicU32 = AtomicU32::new(0);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let Board { soc, devices } = Board::<P4DevKit>::new(peripherals);
    run_with_idle_hook(
        soc.runtime,
        |spawner, timers| {
            start_time(spawner, timers.timer0);
            spawner.spawn(heartbeat(timers.timer1).expect("heartbeat already spawned"));
            spawner.spawn(monitor_boot(devices.boot).expect("BOOT monitor already spawned"));
        },
        || {
            IDLE_RETURNS.fetch_add(1, Ordering::Relaxed);
        },
    )
}

#[embassy_executor::task]
async fn heartbeat(timer: Timer<'static>) {
    let mut reference = OneShotTimer::new(timer).into_async();
    let start = time::Instant::now();
    let later = start + time::Duration::from_millis(100);
    // Arm the longer deadline first. After an independent IRQ, insert an
    // earlier one in the same task. Then reuse the queue entry after cancellation.
    let earlier = async {
        reference.delay_millis_async(5).await;
        time::Timer::after_millis(10).await;
    };
    let result = select(time::Timer::at(later), earlier).await;
    let first = start.elapsed().as_micros();
    assert!(matches!(result, Either::Second(())) && (15_000..100_000).contains(&first));
    let end = later + time::Duration::from_millis(20);
    time::Timer::at(end).await;
    assert!(time::Instant::now() >= end);
    defmt::info!(
        "ASYNC: shared deadlines passed, earlier {} us, final {} us",
        first,
        start.elapsed().as_micros()
    );
    let mut timer = time::Ticker::every(time::Duration::from_secs(1));
    defmt::info!("ASYNC: ready (foreground + WFI). Press BOOT to test GPIO wakeups.");
    let mut count = 0u32;
    loop {
        timer.next().await;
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
async fn monitor_boot(mut boot: Boot) {
    let mut pressed = boot.is_pressed();
    loop {
        if pressed {
            boot.wait_for_release().await;
        } else {
            boot.wait_for_press().await;
        }
        time::Timer::after_millis(30).await;
        let current = boot.is_pressed();
        if current != pressed {
            pressed = current;
            defmt::info!("BOOT: {=str}", if pressed { "pressed" } else { "released" });
        }
    }
}
