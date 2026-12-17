//! Check single-core Embassy wakeups from both TIMG0 and the BOOT GPIO.
#![no_std]
#![no_main]

#[path = "async_probe/executor.rs"]
mod executor;

use core::sync::atomic::{AtomicU32, Ordering};
use esp_hal::{
    interrupt,
    time::Duration,
    timer::{
        OneShotTimer, PeriodicTimer,
        timg::{Timer, TimerGroup},
    },
};
use espp4_a::{Board, BootButton};
use firmware as _; // Link the app descriptor and panic handler.

static IDLE_RETURNS: AtomicU32 = AtomicU32::new(0);

#[esp_hal::main]
fn main() -> ! {
    let peripherals = esp_hal::init(Default::default());
    let board = Board::new(peripherals);
    let timers = TimerGroup::new(board.timg0);
    let spawner = executor::start(board.from_cpu_intr2);
    spawner.spawn(heartbeat(timers.timer0).expect("heartbeat already spawned"));
    spawner.spawn(monitor_boot(board.boot, timers.timer1).expect("BOOT monitor already spawned"));

    // Even if an IRQ arrives just before WFI, dispatch runs independently of this loop.
    loop {
        interrupt::wait_for_interrupt();
        IDLE_RETURNS.fetch_add(1, Ordering::Relaxed);
    }
}

#[embassy_executor::task]
async fn heartbeat(timer: Timer<'static>) {
    let mut timer = PeriodicTimer::new(timer).into_async();
    timer
        .start(Duration::from_secs(1))
        .expect("invalid heartbeat period");
    defmt::info!("ASYNC: ready (SWI2 + WFI). Press BOOT to test GPIO wakeups.");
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
async fn monitor_boot(mut boot: BootButton, timer: Timer<'static>) {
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
