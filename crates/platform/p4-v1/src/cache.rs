//! Early ROM data-cache operations shared by the PSRAM probe and AXI DMA.
const DATA: u32 = (1 << 4) | (1 << 5);

unsafe extern "C" {
    fn Cache_Invalidate_Addr(map: u32, addr: u32, size: u32) -> i32;
    fn Cache_WriteBack_Addr(map: u32, addr: u32, size: u32) -> i32;
}

/// Caller owns all affected cache lines and has stopped any DMA writes.
pub unsafe fn invalidate(addr: u32, size: u32) -> bool {
    unsafe { Cache_Invalidate_Addr(DATA, addr, size) == 0 }
}

/// Caller owns all affected cache lines; no DMA master may be writing them.
pub unsafe fn writeback(addr: u32, size: u32) -> bool {
    unsafe { Cache_WriteBack_Addr(DATA, addr, size) == 0 }
}
