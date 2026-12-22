//! Boot-time PSRAM reservations shared by all firmware clients, not a heap.
use core::{
    mem::MaybeUninit,
    pin::Pin,
    task::{Context, Poll},
};

/// A single-use reservation for a future which may borrow other task state.
/// The executor's task header and the peripheral driver can stay in SRAM.
pub struct FutureSlot<const N: usize>(&'static mut MaybeUninit<[u8; N]>);

impl<const N: usize> FutureSlot<N> {
    pub fn store<'a, F: Future + 'a>(self, future: F) -> impl Future<Output = F::Output> + 'a {
        const { assert!(size_of::<F>() <= N && align_of::<F>() <= 128) };
        // SAFETY: reserve_future consumes an exclusive, permanently mapped,
        // 128-byte aligned slot. Its original handle never escapes this method.
        let slot = unsafe { &mut *self.0.as_mut_ptr().cast::<MaybeUninit<F>>() };
        slot.write(future);
        Resident(slot)
    }
}

struct Resident<'a, F>(&'a mut MaybeUninit<F>);

impl<F: Future> Future for Resident<'_, F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: only the handle moves. The initialized F is never extracted,
        // reused or accessed after Drop; even forgetting the handle leaks the slot.
        unsafe { Pin::new_unchecked(self.get_mut().0.assume_init_mut()) }.poll(cx)
    }
}

impl<F> Drop for Resident<'_, F> {
    fn drop(&mut self) {
        // SAFETY: store initialized exactly once. Drop in place even on cancellation.
        unsafe { self.0.assume_init_drop() };
    }
}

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

    pub fn reserve_future<const N: usize>(&mut self) -> Option<FutureSlot<N>> {
        self.reserve_slot().map(FutureSlot)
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
