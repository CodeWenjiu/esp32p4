use core::{
    future::poll_fn,
    pin::pin,
    sync::atomic::{AtomicU32, Ordering},
};
use esp_hal::time::Instant;

/// Wall time spent inside a task's polls, including preempting interrupts.
/// Never wrap both a parent and its children in the same counter.
#[derive(Default)]
pub struct TaskTime(AtomicU32);

impl TaskTime {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub async fn measure<F: Future>(&self, task: F) -> F::Output {
        let mut task = pin!(task);
        poll_fn(|cx| {
            let start = Instant::now();
            let result = task.as_mut().poll(cx);
            self.0
                .fetch_add(start.elapsed().as_micros() as u32, Ordering::Relaxed);
            result
        })
        .await
    }

    /// Cumulative microseconds. Use wrapping subtraction between snapshots.
    pub fn micros(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Boot hart stack bytes in use at this call site and total stack reservation.
/// This is an instantaneous sample, not a stack high-water mark.
pub fn stack_usage() -> (usize, usize) {
    unsafe extern "C" {
        static _stack_end_cpu0: u8;
        static _stack_start_cpu0: u8;
    }
    let bottom = (&raw const _stack_end_cpu0) as usize;
    let top = (&raw const _stack_start_cpu0) as usize;
    let sp: usize;
    // SAFETY: read SP without dereferencing it or altering machine state.
    unsafe { core::arch::asm!("mv {}, sp", out(reg) sp, options(nostack, nomem)) };
    (top.saturating_sub(sp), top - bottom)
}
