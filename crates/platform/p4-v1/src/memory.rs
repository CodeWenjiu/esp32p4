//! The linked low-SRAM window, not the aggregate SRAM advertised by the SoC.
use crate::time;
use esp32p4::SPI1;

unsafe extern "C" {
    static _sram_start: u8;
    static _bss_end: u8;
    static _stack_end_cpu0: u32;
    static _stack_start_cpu0: u32;
}

pub fn sram() -> (usize, usize) {
    let start = (&raw const _sram_start) as usize;
    (
        (&raw const _bss_end) as usize - start,
        (&raw const _stack_start_cpu0) as usize - start,
    )
}

/// Deepest overwritten boot stack word since reset. Only sample on hart 0:
/// masking the worker's interrupts cannot stabilize the boot stack.
pub fn stack_peak() -> usize {
    assert_eq!(crate::current_hart(), p4_runtime::Hart::Boot);
    let mut addr = (&raw const _stack_end_cpu0) as usize;
    let top = (&raw const _stack_start_cpu0) as usize;
    let (used, _) = p4_runtime::stack_usage();
    // SAFETY: start.S initialized the reserved stack. Scan only the unused
    // prefix with interrupts masked; neither hart 1 nor DMA uses this region.
    riscv::interrupt::machine::free(|| {
        while addr < top - used && unsafe { (addr as *const u32).read_volatile() } == 0xa55a_c33c {
            addr += 4;
        }
    });
    top - addr
}

/// SPI1's dedicated JEDEC RDID command is read-only. Run from low SRAM
/// before unmasking interrupts, never while another Flash transaction runs.
pub(crate) fn flash_id(spi: SPI1) -> Option<u32> {
    if spi.cmd().read().bits() != 0 {
        return None;
    }
    spi.cmd().write(|w| w.flash_rdid().set_bit());
    time::wait_until(|| !spi.cmd().read().flash_rdid().bit())?;
    let [vendor, kind, density, _] = spi.w(0).read().bits().to_le_bytes();
    if matches!(vendor, 0 | 255) || !(20..=30).contains(&density) {
        return None;
    }
    Some(u32::from_be_bytes([0, vendor, kind, density]))
}
