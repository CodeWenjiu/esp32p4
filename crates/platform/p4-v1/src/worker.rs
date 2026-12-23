//! ECO1 APP CPU launch through the pre-ECO5 ROM mailbox. Both harts execute
//! from low SRAM; the worker never initializes shared RAM or touches USB.
use crate::{interrupt, time};
use core::{
    arch::asm,
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};
use critical_section::Mutex;
use embassy_executor::SendSpawner;
use esp32p4::{HP_SYS, HP_SYS_CLKRST, INTERRUPT_CORE1, PMU};
use p4_runtime::Hart;

unsafe extern "C" {
    fn ets_set_appcpu_boot_addr(addr: u32);
    fn __p4_v1_start_worker() -> !;
}

static RELEASED: AtomicBool = AtomicBool::new(false);
static SPAWNER: Mutex<Cell<Option<SendSpawner>>> = Mutex::new(Cell::new(None));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    AlreadyStarted,
    Timeout,
}

pub(crate) fn start(hp: &HP_SYS_CLKRST, pmu: &PMU) -> Result<SendSpawner, StartError> {
    if RELEASED.swap(true, Ordering::AcqRel) {
        return Err(StartError::AlreadyStarted);
    }
    // SAFETY: Startup::init owns both FROM_CPU registers and the parked hart.
    // Follow cpu_utility_ll.h: release the PMU stall, enable the CPU clock,
    // release global reset, then publish the entry to the waiting ROM.
    unsafe {
        let sys = &*HP_SYS::PTR;
        for i in 0..2 {
            sys.cpu_intr_from_cpu(i).reset();
        }
        pmu.cpu_sw_stall()
            .modify(|_, w| w.hpcore1_sw_stall_code().bits(0xff));
        time::wait_until(|| {
            !sys.cpu_corestalled_st()
                .read()
                .reg_core1_corestalled_st()
                .bit()
        })
        .ok_or(StartError::Timeout)?;
        hp.soc_clk_ctrl0()
            .modify(|_, w| w.core1_cpu_clk_en().set_bit());
        hp.hp_rst_en0()
            .modify(|_, w| w.rst_en_core1_global().clear_bit());
        asm!("fence iorw, iorw", options(nostack));
        ets_set_appcpu_boot_addr(__p4_v1_start_worker as *const () as u32);
    }
    let start = time::micros();
    loop {
        if let Some(spawner) = critical_section::with(|cs| SPAWNER.borrow(cs).take()) {
            return Ok(spawner);
        }
        if time::micros() - start >= 100_000 {
            // SAFETY: do not leave an executable entry for a later ROM boot.
            unsafe { ets_set_appcpu_boot_addr(0) };
            return Err(StartError::Timeout);
        }
    }
}

// SAFETY: only the APP CPU ROM entry can call this, once, on its private stack.
#[unsafe(export_name = "__p4_v1_worker")]
extern "C" fn worker() -> ! {
    if interrupt::current_hart() != Hart::Worker || !RELEASED.load(Ordering::Acquire) {
        loop {
            riscv::asm::wfi();
        }
    }
    // SAFETY: clear the ROM mailbox before any reset. Hart 0 never takes the
    // worker interrupt matrix and has completed shared initialization.
    unsafe {
        ets_set_appcpu_boot_addr(0);
        interrupt::init_worker(INTERRUPT_CORE1::steal());
    }
    p4_runtime::run_on(
        Hart::Worker,
        |spawner| critical_section::with(|cs| SPAWNER.borrow(cs).set(Some(spawner.make_send()))),
        || {},
        riscv::asm::wfi,
        |_| {},
    )
}
