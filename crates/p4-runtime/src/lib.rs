//! Single-core ESP32-P4 runtime. This crate supplies the binary's only Embassy
//! pender. Do not enable another executor platform or start the second core.
#![no_std]

mod executor;

use embassy_executor::SendSpawner;
use esp_hal::{
    Async, interrupt,
    timer::{
        OneShotTimer,
        timg::{Timer, TimerGroup},
    },
};

use espp4_board::p4::RuntimeParts;

pub type OneShot = OneShotTimer<'static, Async>;

/// Exclusive TIMG0 channels. Split them across tasks or use both in one task.
pub struct Timers {
    pub timer0: Timer<'static>,
    pub timer1: Timer<'static>,
}

impl Timers {
    pub fn into_one_shots(self) -> (OneShot, OneShot) {
        (
            OneShotTimer::new(self.timer0).into_async(),
            OneShotTimer::new(self.timer1).into_async(),
        )
    }
}

/// Spawn application tasks once, then idle. Tasks run in SWI2 and may start
/// before `init` returns. Do blocking setup before calling this function.
pub fn run(parts: RuntimeParts, init: impl FnOnce(SendSpawner, Timers)) -> ! {
    run_with_idle_hook(parts, init, || {})
}

/// Like [`run`], with a diagnostic hook after each return from WFI. This is
/// not a task poll or a timer tick; multiple tasks can run per wakeup.
pub fn run_with_idle_hook(
    parts: RuntimeParts,
    init: impl FnOnce(SendSpawner, Timers),
    mut on_idle_return: impl FnMut(),
) -> ! {
    let group = TimerGroup::new(parts.timg0);
    let timers = Timers {
        timer0: group.timer0,
        timer1: group.timer1,
    };
    init(executor::start(parts.from_cpu_intr2), timers);
    // Dispatch runs independently even when an interrupt arrives just before WFI.
    loop {
        interrupt::wait_for_interrupt();
        on_idle_return();
    }
}
