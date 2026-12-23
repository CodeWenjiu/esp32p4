//! One foreground Embassy executor per active hart. The platform routes IPIs.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use embassy_executor::{Spawner, raw};
use embassy_time::Instant;
use static_cell::StaticCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Hart {
    Boot,
    Worker,
}

struct State {
    ready: AtomicBool,
    idle_us: AtomicU32,
    executor: StaticCell<raw::Executor>,
}

static STATES: [State; 2] = [const {
    State {
        ready: AtomicBool::new(false),
        idle_us: AtomicU32::new(0),
        executor: StaticCell::new(),
    }
}; 2];

impl Hart {
    pub fn idle_micros(self) -> u32 {
        STATES[self as usize].idle_us.load(Ordering::Relaxed)
    }
}

/// Called by the platform's `__pender`. Publish work before interrupting a
/// remote hart. The context is an index, never a pointer to dereference.
pub fn pend(context: *mut ()) -> Hart {
    let target = if context.is_null() {
        Hart::Boot
    } else {
        Hart::Worker
    };
    STATES[target as usize].ready.store(true, Ordering::Release);
    target
}

/// Cumulative boot-hart WFI time. Use wrapping subtraction between samples
/// less than 2^32 microseconds apart. Interrupt handlers are not idle time.
pub fn idle_micros() -> u32 {
    Hart::Boot.idle_micros()
}

/// Foreground boundaries outside the executor poll and the masked WFI section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    PollComplete,
    IdleReturn,
}

/// Run once per hart. `prepare_sleep` services deadlines with MIE
/// masked and may wake tasks. `wait` must not unmask interrupts. `on_step`
/// runs outside the masked region, including when a task keeps rescheduling.
pub fn run_on(
    hart: Hart,
    init: impl FnOnce(Spawner),
    mut prepare_sleep: impl FnMut(),
    mut wait: impl FnMut(),
    mut on_step: impl FnMut(Step),
) -> ! {
    let state = &STATES[hart as usize];
    let executor = state
        .executor
        .init(raw::Executor::new(core::ptr::without_provenance_mut(
            hart as usize,
        )));
    init(executor.spawner());
    loop {
        // Clear before polling so a self-wake schedules the next pass.
        if state.ready.swap(false, Ordering::Acquire) {
            // SAFETY: the only poll site is this non-reentrant foreground loop
            // on the same hart that created the static executor.
            unsafe { executor.poll() };
            // A runnable task may keep requeueing itself without ever entering WFI.
            on_step(Step::PollComplete);
        }
        // Mask MIE only: a pending enabled interrupt still wakes WFI. A P4
        // critical section may raise the interrupt threshold and prevent wakeup.
        let slept = riscv::interrupt::machine::free(|| {
            prepare_sleep();
            if state.ready.load(Ordering::Acquire) {
                return false;
            }
            let start = Instant::now().as_micros() as u32;
            wait();
            let end = Instant::now().as_micros() as u32;
            state
                .idle_us
                .fetch_add(end.wrapping_sub(start), Ordering::Relaxed);
            true
        });
        if slept {
            on_step(Step::IdleReturn);
        }
    }
}
