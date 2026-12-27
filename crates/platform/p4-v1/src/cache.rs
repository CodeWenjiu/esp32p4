//! Early ROM data-cache operations shared by the PSRAM probe, AXI DMA, and DSI VDMA.
const L1_DATA: u32 = 1 << 4;
const DATA: u32 = (1 << 4) | (1 << 5);
const CHUNK: u32 = 16 * 1024;

unsafe extern "C" {
    fn Cache_Invalidate_Addr(map: u32, addr: u32, size: u32) -> i32;
    fn Cache_WriteBack_Addr(map: u32, addr: u32, size: u32) -> i32;
}

/// Caller owns all affected cache lines and has stopped any DMA writes.
pub unsafe fn invalidate(mut addr: u32, mut size: u32) -> bool {
    while size > 0 {
        let step = size.min(CHUNK);
        let ok =
            critical_section::with(|_| unsafe { Cache_Invalidate_Addr(DATA, addr, step) == 0 });
        if !ok {
            return false;
        }
        addr = addr.wrapping_add(step);
        size -= step;
    }
    true
}

/// Caller owns all affected cache lines; no DMA master may be writing them.
pub unsafe fn writeback(mut addr: u32, mut size: u32) -> bool {
    while size > 0 {
        let step = size.min(CHUNK);
        let ok = critical_section::with(|_| unsafe { Cache_WriteBack_Addr(DATA, addr, step) == 0 });
        if !ok {
            return false;
        }
        addr = addr.wrapping_add(step);
        size -= step;
    }
    true
}

/// ISR-safe L1 data cache writeback for small SRAM descriptors.
///
/// # Safety
/// Must only be called on hart 0 with interrupts masked (inside an ISR or
/// critical section) on internal HP SRAM addresses not backed by L2 cache.
#[unsafe(link_section = ".text.p4_v1_vdma")]
pub unsafe fn writeback_l1_unprotected(addr: u32, size: u32) -> bool {
    unsafe { Cache_WriteBack_Addr(L1_DATA, addr, size) == 0 }
}
