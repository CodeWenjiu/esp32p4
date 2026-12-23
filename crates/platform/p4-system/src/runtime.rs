//! HAL timers and debugger-aware sleep for ESP32-P4 v3.x.
mod alarm;

pub use alarm::start_time;
pub use p4_runtime::{Step, TaskTime, idle_micros, stack_usage};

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

// SAFETY: the v3 platform runs only the boot executor; no remote IPI needed.
#[unsafe(export_name = "__pender")]
fn pend(context: *mut ()) {
    p4_runtime::pend(context);
}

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
    p4_runtime::run_on(
        p4_runtime::Hart::Boot,
        |spawner| init(spawner, timers),
        || {},
        esp_hal::interrupt::wait_for_interrupt,
        on_step,
    )
}
