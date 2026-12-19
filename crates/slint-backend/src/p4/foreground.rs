//! Drive one non-Send UI future on the boot hart, never from an interrupt.
use alloc::{sync::Arc, task::Wake};
use core::{
    pin::pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, Waker},
};

struct Ready(AtomicBool);

impl Wake for Ready {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

pub fn run<T>(future: impl Future<Output = T>) -> T {
    let ready = Arc::new(Ready(AtomicBool::new(true)));
    let waker = Waker::from(ready.clone());
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        // Only mask MIE across the check and WFI: pending interrupts still wake
        // this hart, and a wake just before sleeping cannot be lost. A full P4
        // critical section may raise the interrupt threshold and prevent wakeup.
        riscv::interrupt::machine::free(|| {
            if !ready.0.load(Ordering::Acquire) {
                esp_hal::interrupt::wait_for_interrupt();
            }
        });
        if ready.0.swap(false, Ordering::Acquire)
            && let Poll::Ready(value) = future.as_mut().poll(&mut cx)
        {
            return value;
        }
    }
}
