//! One Embassy executor, polled only in thread mode on the boot hart.
use core::{
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};
use embassy_executor::{Spawner, raw};
use esp_hal::{interrupt, time::Instant};
use static_cell::StaticCell;

static READY: AtomicBool = AtomicBool::new(false);
static IDLE_US: AtomicU32 = AtomicU32::new(0);

/// Cumulative boot-hart WFI time. Use wrapping subtraction between samples
/// less than 2^32 microseconds apart. Interrupt handlers are not idle time.
pub fn idle_micros() -> u32 {
    IDLE_US.load(Ordering::Relaxed)
}

// SAFETY: this is the binary's sole Embassy platform. An interrupt can enqueue
// work but must never poll the executor or touch thread-local UI state.
#[unsafe(export_name = "__pender")]
fn pend(_: *mut ()) {
    READY.store(true, Ordering::Release);
}

/// Foreground boundaries outside the executor poll and the masked WFI section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    PollComplete,
    IdleReturn,
}

pub(super) fn run(init: impl FnOnce(Spawner), mut on_step: impl FnMut(Step)) -> ! {
    static EXECUTOR: StaticCell<raw::Executor> = StaticCell::new();
    let executor = EXECUTOR.init(raw::Executor::new(ptr::null_mut()));
    init(executor.spawner());
    loop {
        // Clear before polling so a self-wake schedules the next pass.
        if READY.swap(false, Ordering::Acquire) {
            // SAFETY: the only poll site is this non-reentrant foreground loop
            // on the same hart that created the static executor.
            unsafe { executor.poll() };
            // A runnable task may keep requeueing itself without ever entering WFI.
            on_step(Step::PollComplete);
            continue;
        }
        // Mask MIE only: a pending enabled interrupt still wakes WFI. A P4
        // critical section may raise the interrupt threshold and prevent wakeup.
        let slept = riscv::interrupt::machine::free(|| {
            if READY.load(Ordering::Acquire) {
                return false;
            }
            let start = Instant::now();
            interrupt::wait_for_interrupt();
            IDLE_US.fetch_add(start.elapsed().as_micros() as u32, Ordering::Relaxed);
            true
        });
        if slept {
            on_step(Step::IdleReturn);
        }
    }
}
