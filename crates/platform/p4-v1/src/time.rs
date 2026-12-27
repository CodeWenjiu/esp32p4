//! A single integrated Embassy queue and one 16 MHz SYSTIMER comparator.
use core::{cell::RefCell, task::Waker};
use critical_section::Mutex;
use embassy_time_driver::Driver;
use embassy_time_queue_utils::queue_integrated::Queue;
use esp32p4::{HP_SYS_CLKRST, SYSTIMER, systimer::RegisterBlock};

struct Clock(Mutex<RefCell<Queue>>);
embassy_time_driver::time_driver_impl!(static CLOCK: Clock = Clock(Mutex::new(RefCell::new(Queue::new()))));

fn timer() -> &'static RegisterBlock {
    // SAFETY: hart 0 owns the comparator. Both harts serialize UNIT0 latches
    // with the cross-hart critical section. No ISR touches the latch.
    unsafe { &*SYSTIMER::PTR }
}

pub fn init(_timer: SYSTIMER, clocks: &HP_SYS_CLKRST) {
    clocks
        .soc_clk_ctrl2()
        .modify(|_, w| w.systimer_apb_clk_en().set_bit());
    clocks.peri_clk_ctrl21().modify(|_, w| {
        w.systimer_clk_src_sel()
            .clear_bit()
            .systimer_clk_en()
            .set_bit()
    });
    clocks
        .hp_rst_en1()
        .modify(|_, w| w.rst_en_stimer().clear_bit());
    let t = timer();
    t.int_ena().reset();
    t.conf().write(|w| {
        w.timer_unit0_work_en()
            .clear_bit()
            .target0_work_en()
            .clear_bit()
    });
    t.unit0load().hi().write(|w| w.load_hi().set(0));
    t.unit0load().lo().write(|w| w.load_lo().set(0));
    t.unit_load(0).write(|w| w.load().set_bit());
    t.target0_conf().reset(); // one shot, unit 0
    t.int_clr().write(|w| w.target(0).clear_bit_by_one());
    t.conf().modify(|_, w| {
        w.timer_unit0_core0_stall_en()
            .clear_bit()
            .timer_unit0_core1_stall_en()
            .clear_bit()
            .timer_unit0_work_en()
            .set_bit()
    });
}

pub fn micros() -> u64 {
    critical_section::with(|_| {
        // RISC-V lock atomics order memory, not necessarily the I/O domain.
        // SAFETY: finish the previous latch before another hart may reuse it.
        unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
        let now = read_latch();
        unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
        now
    })
}

fn read_latch() -> u64 {
    let t = timer();
    t.unit0_op().write(|w| w.update().set_bit());
    while !t.unit0_op().read().value_valid().bit() {}
    let value = t.unit0_value();
    let hi = value.hi().read().bits();
    let lo = value.lo().read().bits();
    // 40 MHz XTAL / 2.5, independent of the bootloader's CPU clock.
    ((u64::from(hi) << 32) | u64::from(lo)) >> 4
}

/// Bounded startup polling, independent of DFS and ROM delay calibration.
pub fn wait_until(mut ready: impl FnMut() -> bool) -> Option<()> {
    let start = micros();
    while !ready() {
        if micros() - start >= 1_000 {
            return None;
        }
    }
    Some(())
}

impl Driver for Clock {
    fn now(&self) -> u64 {
        micros()
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        let changed =
            critical_section::with(|cs| self.0.borrow_ref_mut(cs).schedule_wake(at, waker));
        // Hart 0 may already be asleep with a later deadline, or none at all.
        if changed && crate::current_hart() == p4_runtime::Hart::Worker {
            crate::interrupt::notify(p4_runtime::Hart::Boot);
        }
    }
}

/// Called on hart 0 with MIE masked. Expiration wakes tasks via __pender.
pub fn prepare_sleep() {
    let t = timer();
    t.int_ena().reset();
    t.conf().modify(|_, w| w.target0_work_en().clear_bit());
    t.int_clr().write(|w| w.target(0).clear_bit_by_one());
    loop {
        crate::dsi::next_deadline();
        let now = micros();
        let at = critical_section::with(|cs| CLOCK.0.borrow_ref_mut(cs).next_expiration(now))
            .min(crate::dma::next_deadline(now));
        if at == u64::MAX {
            return;
        }
        let ticks = at << 4;
        t.trgt(0).hi().write(|w| w.hi().set((ticks >> 32) as u32));
        t.trgt(0).lo().write(|w| w.lo().set(ticks as u32));
        t.comp_load(0).write(|w| w.load().set_bit());
        t.conf().modify(|_, w| w.target0_work_en().set_bit());
        if at > micros() {
            t.int_ena().write(|w| w.target(0).set_bit());
            return;
        }
        // The deadline elapsed while programming the comparator.
        t.conf().modify(|_, w| w.target0_work_en().clear_bit());
        t.int_clr().write(|w| w.target(0).clear_bit_by_one());
    }
}
