//! Boot-time PSRAM reservations shared by all firmware clients, not a heap.
use core::ops::{Deref, DerefMut};

pub use p4_runtime::psram::FutureSlot;

/// Board-owned PSRAM reservation cursor. Allocation lives in `p4-runtime`.
pub struct Psram(p4_runtime::psram::Psram);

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
        Self(p4_runtime::psram::Psram::from_region(capacity, free))
    }
}

impl Deref for Psram {
    type Target = p4_runtime::psram::Psram;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Psram {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
