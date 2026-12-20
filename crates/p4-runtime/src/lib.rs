//! Single-core ESP32-P4 runtime. This crate supplies the binary's only Embassy
//! pender. Do not enable another executor platform or start the second core.
#![no_std]

mod alarm;
mod executor;
mod metrics;

pub use alarm::start_time;
pub use embassy_time as time;
pub use metrics::{TaskTime, stack_usage};

use embassy_executor::Spawner;
use esp_hal::{
    Async,
    peripherals::TIMG1,
    timer::{
        OneShotTimer,
        timg::{Timer, TimerGroup},
    },
};

use board_core::p4::RuntimeParts;

pub use executor::{Step, idle_micros};

pub type OneShot = OneShotTimer<'static, Async>;

/// Exclusive TIMG0 channels. TIMG1 stays unconfigured for two-channel applications.
pub struct Timers {
    pub timer0: Timer<'static>,
    pub timer1: Timer<'static>,
    pub timg1: TIMG1<'static>,
}

impl Timers {
    pub fn into_four_one_shots(self) -> [OneShot; 4] {
        let extra = TimerGroup::new(self.timg1);
        [self.timer0, self.timer1, extra.timer0, extra.timer1]
            .map(|timer| OneShotTimer::new(timer).into_async())
    }

    pub fn into_one_shots(self) -> (OneShot, OneShot) {
        (
            OneShotTimer::new(self.timer0).into_async(),
            OneShotTimer::new(self.timer1).into_async(),
        )
    }
}

/// Spawn tasks once, then poll them cooperatively on the boot hart after
/// `init` returns. Complete blocking peripheral setup before entering the loop.
pub fn run(parts: RuntimeParts, init: impl FnOnce(Spawner, Timers)) -> ! {
    run_with_hook(parts, init, |_| {})
}

/// Like [`run`], with a diagnostic hook after each return from WFI. This is
/// not a task poll or a timer tick; multiple tasks can run per wakeup.
pub fn run_with_idle_hook(
    parts: RuntimeParts,
    init: impl FnOnce(Spawner, Timers),
    mut on_idle_return: impl FnMut(),
) -> ! {
    run_with_hook(parts, init, |step| {
        if step == Step::IdleReturn {
            on_idle_return();
        }
    })
}

/// Service short, synchronous foreground work after every executor poll and
/// after each WFI. The hook must not block, poll tasks or assume an idle bus.
pub fn run_with_hook(
    parts: RuntimeParts,
    init: impl FnOnce(Spawner, Timers),
    on_step: impl FnMut(Step),
) -> ! {
    let group = TimerGroup::new(parts.timg0);
    let timers = Timers {
        timer0: group.timer0,
        timer1: group.timer1,
        timg1: parts.timg1,
    };
    executor::run(|spawner| init(spawner, timers), on_step)
}
