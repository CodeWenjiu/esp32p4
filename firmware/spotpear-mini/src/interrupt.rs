//! Legacy CLIC on the boot hart. No HAL, second hart, or nested handlers.
use core::arch::asm;
use esp32p4::{INTERRUPT_CORE0, Interrupt};

pub const LINE: usize = 17;
const CFG: *mut u32 = 0x2080_0000 as _;
const THRESHOLD: *mut u32 = 0x2080_0008 as _;
const CTRL: *mut u32 = 0x2080_1000 as _;

fn threshold(value: u32) {
    // SAFETY: v1.x has no mintthresh CSR. The readback must complete before
    // restoring MIE (ESP-IDF interrupt_clic.h, rv_utils_restore_intlevel_regval).
    unsafe {
        THRESHOLD.write_volatile(value);
        let _ = THRESHOLD.read_volatile();
    }
}

struct BootHart;
critical_section::set_impl!(BootHart);

// SAFETY: only hart 0 runs this image. A nested acquire preserves the outer
// threshold and MIE bit. The timer handler never enters a critical section.
unsafe impl critical_section::Impl for BootHart {
    unsafe fn acquire() -> u32 {
        let status: u32;
        let old: u32;
        unsafe {
            asm!("csrrci {}, mstatus, 8", out(reg) status, options(nostack));
            old = THRESHOLD.read_volatile();
        }
        threshold(0xff00_0000);
        (old & 0xff00_0000) | (status & 8)
    }

    unsafe fn release(token: u32) {
        threshold(token & 0xff00_0000);
        if token & 8 != 0 {
            unsafe { riscv::interrupt::machine::enable() };
        }
    }
}

pub fn init() {
    // SAFETY: startup installed mtvec/mtvt with MIE masked. The ROM has
    // relinquished core 0. Disable inherited lines before enabling just one.
    unsafe {
        for i in 0..48 {
            CTRL.add(i).cast::<u8>().add(1).write_volatile(0);
        }
        CFG.write_volatile(3 << 1); // legacy MNLBITS[4:1]
        threshold(0x1f00_0000); // level 0, three implemented bits
        let matrix = INTERRUPT_CORE0::steal();
        matrix
            .core_0_intr_map(Interrupt::SYSTIMER_TARGET0 as usize)
            .modify(|_, w| w.map().bits(LINE as u8));
        // Level 1, positive level, hardware-vector entry, enabled.
        CTRL.add(LINE).write_volatile(0x3f01_0100);
        asm!("fence iorw, iorw", options(nostack));
        riscv::interrupt::machine::enable();
    }
}
