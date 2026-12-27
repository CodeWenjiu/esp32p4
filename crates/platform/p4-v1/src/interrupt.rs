//! ECO1 per-hart CLIC. Only hart 0 handles peripherals; both receive IPIs.
use core::{
    arch::{asm, global_asm},
    sync::atomic::{AtomicU32, Ordering},
};
use esp32p4::{HP_SYS, INTERRUPT_CORE0, INTERRUPT_CORE1, Interrupt};
use p4_runtime::Hart;

pub const LINE: usize = 17;
const DMA_LINE: usize = LINE + 1;
const IPI_LINE: usize = LINE + 2;
const VDMA_LINE: usize = LINE + 3;
const CFG: *mut u32 = 0x2080_0000 as _;
const THRESHOLD: *mut u32 = 0x2080_0008 as _;
const CTRL: *mut u32 = 0x2080_1000 as _;

static IPIS: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
static IRQS: AtomicU32 = AtomicU32::new(0);
pub(crate) static DMA_IRQS: AtomicU32 = AtomicU32::new(0);

pub fn timer_interrupts() -> u32 {
    IRQS.load(Ordering::Acquire)
}

pub fn current_hart() -> Hart {
    match riscv::register::mhartid::read() {
        0 => Hart::Boot,
        _ => Hart::Worker,
    }
}

pub fn ipi_interrupts(hart: Hart) -> u32 {
    IPIS[hart as usize].load(Ordering::Acquire)
}

// SAFETY: the only ECO1 Embassy platform. Never poll a remote executor here.
#[unsafe(export_name = "__pender")]
fn pend(context: *mut ()) {
    let target = p4_runtime::pend(context);
    if target != current_hart() {
        notify(target);
    }
}

pub(crate) fn notify(target: Hart) {
    // SAFETY: FROM_CPU[0..2] are dedicated to the two executor loops. Order
    // publication of ready flags / timer queue changes before the MMIO write.
    unsafe {
        asm!("fence iorw, iorw", options(nostack));
        (*HP_SYS::PTR)
            .cpu_intr_from_cpu(target as usize)
            .write(|w| w.cpu_intr().set_bit());
    }
}

// The startup vector table must route LINE and its next two entries here.
global_asm!(
    r#"
.pushsection .text.p4_v1_timer,"ax",@progbits
.option push
.option norelax
.option norvc
.balign 4
/* Don't call Rust, re-enable MIE, or clobber
 * mcause (CLIC mret needs the interrupted priority stored in it). */
.global __p4_v1_timer
__p4_v1_timer:
    addi sp, sp, -16
    sw t0, 0(sp)
    sw t1, 4(sp)
    li t0, 0x500e2000
    sw zero, 0x64(t0)  /* SYSTIMER_INT_ENA */
    li t1, 1
    sw t1, 0x6c(t0)    /* SYSTIMER_INT_CLR: TARGET0 */
    fence iorw, iorw
    la t0, {irqs}
    j 1f
.balign 4
.global __p4_v1_dma
__p4_v1_dma:
    addi sp, sp, -16
    sw t0, 0(sp)
    sw t1, 4(sp)
    li t0, 0x5008a000
    sw zero, 0x008(t0)  /* AXI_DMA_IN_INT_ENA_CH0 */
    sw zero, 0x140(t0)  /* AXI_DMA_OUT_INT_ENA_CH0; preserve RAW */
    fence iorw, iorw
    la t0, {dma_irqs}
    li t1, 1
    j 1f
.balign 4
.global __p4_v1_ipi
__p4_v1_ipi:
    addi sp, sp, -16
    sw t0, 0(sp)
    sw t1, 4(sp)
    csrr t1, mhartid
    slli t1, t1, 2
    li t0, 0x500e5010  /* HP_SYSTEM_CPU_INT_FROM_CPU_0 + 4 * hart */
    add t0, t0, t1
    sw zero, 0(t0)
    fence iorw, iorw
    la t0, {ipis}
    add t0, t0, t1
    li t1, 1
1:
    amoadd.w.rl zero, t1, (t0)
    lw t1, 4(sp)
    lw t0, 0(sp)
    addi sp, sp, 16
    mret
.balign 4
.global __p4_v1_vdma
__p4_v1_vdma:
    addi sp, sp, -64
    sw ra, 0(sp)
    sw t0, 4(sp)
    sw t1, 8(sp)
    sw t2, 12(sp)
    sw a0, 16(sp)
    sw a1, 20(sp)
    sw a2, 24(sp)
    sw a3, 28(sp)
    sw a4, 32(sp)
    sw a5, 36(sp)
    sw a6, 40(sp)
    sw a7, 44(sp)
    sw t3, 48(sp)
    sw t4, 52(sp)
    sw t5, 56(sp)
    sw t6, 60(sp)
    call p4_v1_vdma_isr
    lw ra, 0(sp)
    lw t0, 4(sp)
    lw t1, 8(sp)
    lw t2, 12(sp)
    lw a0, 16(sp)
    lw a1, 20(sp)
    lw a2, 24(sp)
    lw a3, 28(sp)
    lw a4, 32(sp)
    lw a5, 36(sp)
    lw a6, 40(sp)
    lw a7, 44(sp)
    lw t3, 48(sp)
    lw t4, 52(sp)
    lw t5, 56(sp)
    lw t6, 60(sp)
    addi sp, sp, 64
    mret
.option pop
.popsection
"#,
    ipis = sym IPIS,
    irqs = sym IRQS,
    dma_irqs = sym DMA_IRQS,
);

fn threshold(value: u32) {
    // SAFETY: v1.x has no mintthresh CSR. The readback must complete before
    // restoring MIE (ESP-IDF interrupt_clic.h, rv_utils_restore_intlevel_regval).
    unsafe {
        THRESHOLD.write_volatile(value);
        let _ = THRESHOLD.read_volatile();
    }
}

struct Harts;
critical_section::set_impl!(Harts);
static OWNER: AtomicU32 = AtomicU32::new(0);
const OUTER: u32 = 1;

// SAFETY: mask local interrupts before acquiring the shared lock. Neither
// foreground migrates, and none of the handlers enter a critical section.
// Only the outermost acquire on a hart may unlock it on release.
unsafe impl critical_section::Impl for Harts {
    unsafe fn acquire() -> u32 {
        let status: u32;
        let old: u32;
        unsafe {
            asm!("csrrci {}, mstatus, 8", out(reg) status, options(nostack));
            old = THRESHOLD.read_volatile();
        }
        threshold(0xff00_0000);
        let token = (old & 0xff00_0000) | (status & 8);
        let owner = current_hart() as u32 + 1;
        if OWNER.load(Ordering::Relaxed) == owner {
            return token;
        }
        while OWNER
            .compare_exchange_weak(0, owner, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        token | OUTER
    }

    unsafe fn release(token: u32) {
        if token & OUTER != 0 {
            OWNER.store(0, Ordering::Release);
        }
        threshold(token & 0xff00_0000);
        if token & 8 != 0 {
            unsafe { riscv::interrupt::machine::enable() };
        }
    }
}

fn init_local() {
    // SAFETY: startup installed mtvec/mtvt with MIE masked. These registers
    // are hart-local. Only the current hart can configure its CLIC.
    unsafe {
        for i in 0..48 {
            CTRL.add(i).cast::<u8>().add(1).write_volatile(0);
        }
        CFG.write_volatile(3 << 1); // legacy MNLBITS[4:1]
        threshold(0x1f00_0000); // level 0, three implemented bits
    }
}

pub fn init_worker(matrix: INTERRUPT_CORE1) {
    init_local();
    // SAFETY: worker handles only the dedicated FROM_CPU1 level interrupt.
    unsafe {
        matrix
            .core_1_intr_map(Interrupt::FROM_CPU_INTR1 as usize)
            .modify(|_, w| w.map().bits(IPI_LINE as u8));
        CTRL.add(IPI_LINE).write_volatile(0x3f01_0100);
        asm!("fence iorw, iorw", options(nostack));
        riscv::interrupt::machine::enable();
    }
}

pub fn init(matrix: INTERRUPT_CORE0, dma: bool, vdma: bool, dual: bool) {
    init_local();
    // SAFETY: only route sources with matching entries in the vector table.
    unsafe {
        if dual {
            matrix
                .core_0_intr_map(Interrupt::FROM_CPU_INTR0 as usize)
                .modify(|_, w| w.map().bits(IPI_LINE as u8));
            CTRL.add(IPI_LINE).write_volatile(0x3f01_0100);
        }
        matrix
            .core_0_intr_map(Interrupt::SYSTIMER_TARGET0 as usize)
            .modify(|_, w| w.map().bits(LINE as u8));
        // Level 1, positive level, hardware-vector entry, enabled.
        CTRL.add(LINE).write_volatile(0x3f01_0100);
        if dma {
            for source in [Interrupt::AXI_PDMA_IN_CH0, Interrupt::AXI_PDMA_OUT_CH0] {
                matrix
                    .core_0_intr_map(source as usize)
                    .modify(|_, w| w.map().bits(DMA_LINE as u8));
            }
            CTRL.add(DMA_LINE).write_volatile(0x3f01_0100);
        }
        if vdma {
            matrix
                .core_0_intr_map(Interrupt::DMA as usize)
                .modify(|_, w| w.map().bits(VDMA_LINE as u8));
            CTRL.add(VDMA_LINE).write_volatile(0x3f01_0100);
        }
        asm!("fence iorw, iorw", options(nostack));
        riscv::interrupt::machine::enable();
    }
}
