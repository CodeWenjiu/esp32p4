//! Boot-time PSRAM reservations shared by all firmware clients, not a heap.
use core::mem::MaybeUninit;

/// Disjoint reservations last until reset. Only the unclaimed suffix is retained.
pub struct Psram {
    capacity: usize,
    free: &'static mut [MaybeUninit<u8>],
}

impl Psram {
    /// The timing must match the MPLL configured at boot.
    #[cfg(target_os = "none")]
    pub fn new(
        peripheral: esp_hal::peripherals::PSRAM<'static>,
        timing: esp_hal::psram::PsramTimingParams,
    ) -> Self {
        use core::mem::ManuallyDrop;
        use esp_hal::psram::{Psram as HalPsram, PsramConfig};

        // The singleton and its mapping must outlive escaped slices, even if the
        // firmware drops the reservation cursor after handing out the buffers.
        let memory = ManuallyDrop::new(HalPsram::new(
            peripheral,
            PsramConfig {
                timing,
                ..Default::default()
            },
        ));
        let capacity = memory.size();
        let (base, usable) = memory.raw_parts();
        let free = if base.is_null() || usable > capacity || usable > isize::MAX as usize {
            &mut [][..]
        } else {
            // SAFETY: the consumed PSRAM token owns this mapping for the rest of
            // the boot. raw_parts excludes HAL statics; no bytes are read here.
            unsafe { core::slice::from_raw_parts_mut(base.cast(), usable) }
        };
        Self { capacity, free }
    }

    pub fn capacity_bytes(&self) -> usize {
        self.capacity
    }

    /// Includes space withheld by the HAL and cache-line padding.
    pub fn reserved_bytes(&self) -> usize {
        self.capacity - self.free.len()
    }

    /// Reserve a typed slot for a long-lived buffer. Initialize it with `write`
    /// before use; an all-zero bit pattern is not valid for arbitrary `T`.
    pub fn reserve_slot<T>(&mut self) -> Option<&'static mut MaybeUninit<T>> {
        if align_of::<T>() > 128 {
            return None;
        }
        let bytes = self.reserve(size_of::<T>())?;
        // SAFETY: reserve returns an exclusive, 128-byte aligned allocation of
        // exactly this size. MaybeUninit does not require a valid T yet.
        Some(unsafe { &mut *bytes.as_mut_ptr().cast::<MaybeUninit<T>>() })
    }

    /// Zero just the requested bytes. Never share a P4 cache line between DMA
    /// clients. On failure the whole suffix remains available for a smaller retry.
    pub fn reserve(&mut self, bytes: usize) -> Option<&'static mut [u8]> {
        const LINE: usize = 128;
        if bytes == 0 {
            return None;
        }
        let padding = self.free.as_ptr().align_offset(LINE);
        let end = padding.checked_add(bytes.checked_next_multiple_of(LINE)?)?;
        let block = self.free.split_off_mut(..end)?;
        let data = &mut block[padding..padding + bytes];
        data.fill(MaybeUninit::new(0));
        // SAFETY: the entire returned range is initialized above and permanently
        // split from `free`. Neither padding nor future reservations can overlap it.
        Some(unsafe { data.assume_init_mut() })
    }
}

#[cfg(test)]
mod tests;
