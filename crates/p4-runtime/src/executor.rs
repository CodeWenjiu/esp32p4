//! Single-core Embassy backend: only the software interrupt polls tasks.

use core::{
    ptr,
    sync::atomic::{AtomicPtr, Ordering},
};
use embassy_executor::{SendSpawner, raw};
use esp_hal::{interrupt::software::SoftwareInterrupt, peripherals::FROM_CPU_INTR2};
use static_cell::StaticCell;

struct Dispatcher {
    irq: SoftwareInterrupt<'static, 2>,
    executor: raw::Executor,
}

static DISPATCHER: AtomicPtr<Dispatcher> = AtomicPtr::new(ptr::null_mut());

pub(super) fn start(source: FROM_CPU_INTR2<'static>) -> SendSpawner {
    static STORAGE: StaticCell<Dispatcher> = StaticCell::new();
    let mut irq = SoftwareInterrupt::new(source);
    irq.reset();
    irq.set_interrupt_handler(dispatch);

    let dispatcher: &'static Dispatcher = STORAGE.init(Dispatcher {
        irq,
        executor: raw::Executor::new(ptr::null_mut()),
    });
    let spawner = dispatcher.executor.spawner().make_send();
    DISPATCHER.store(ptr::from_ref(dispatcher).cast_mut(), Ordering::Release);
    spawner
}

fn dispatcher() -> Option<&'static Dispatcher> {
    // SAFETY: start publishes one immutable static allocation, never replaced.
    // Only dispatch accesses the raw executor after publication.
    unsafe { DISPATCHER.load(Ordering::Acquire).as_ref() }
}

// SAFETY: this binary has one raw executor and no other Embassy platform backend.
#[unsafe(export_name = "__pender")]
fn pend(_: *mut ()) {
    if let Some(dispatcher) = dispatcher() {
        dispatcher.irq.raise();
    }
}

#[esp_hal::handler]
fn dispatch() {
    if let Some(dispatcher) = dispatcher() {
        // A wake during poll must be able to pend the next interrupt.
        dispatcher.irq.reset();
        // SAFETY: this is the sole poll site. The same interrupt cannot preempt
        // itself, and the pender only raises the interrupt, never polls inline.
        unsafe { dispatcher.executor.poll() };
    }
}
