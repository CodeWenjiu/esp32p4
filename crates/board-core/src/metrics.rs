//! Telemetry types shared by firmware producers and UI consumers.

/// System-wide memory values supplied by the firmware that owns allocation.
#[derive(Clone, Copy)]
pub struct SystemMemory {
    /// Linker-visible SRAM, excluding cache and ROM reservations.
    pub sram_capacity_bytes: usize,
    /// Sampled stack usage and reservation, in bytes. The stack grows down.
    pub stack_usage: fn() -> (usize, usize),
    /// Current usage of the global application heap, including all its clients.
    pub heap_used_bytes: fn() -> usize,
    pub heap_capacity_bytes: usize,
    /// Physical capacity, including space the HAL has already claimed.
    pub psram_capacity_bytes: usize,
    /// Final boot reservations across all clients, not a dynamic allocation count.
    pub psram_reserved_bytes: usize,
}

/// Poll time per thousand wall-clock units, in caller-defined task order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskLoad<const N: usize>(pub [u16; N]);

impl<const N: usize> TaskLoad<N> {
    pub fn between(previous: [u32; N], current: [u32; N], elapsed_us: u64) -> Option<Self> {
        if elapsed_us == 0 || elapsed_us > u64::from(u32::MAX) {
            return None;
        }
        Some(Self(core::array::from_fn(|i| {
            let us = u64::from(current[i].wrapping_sub(previous[i])).min(elapsed_us);
            ((us * 1000 + elapsed_us / 2) / elapsed_us) as u16
        })))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample<const N: usize> {
    pub at_ms: u64,
    pub mhz: u32,
    pub cpu_percent: Option<u8>,
    pub tasks: Option<TaskLoad<N>>,
    pub celsius: Option<f32>,
}

#[cfg(test)]
mod tests {
    use super::TaskLoad;

    #[test]
    fn between_handles_wrapping_counters_and_invalid_intervals() {
        assert_eq!(TaskLoad::<6>::between([0; 6], [0; 6], 0), None);
        assert_eq!(TaskLoad::<6>::between([0; 6], [0; 6], 1 << 32), None);
        assert_eq!(
            TaskLoad::<6>::between([u32::MAX - 19; 6], [80, 0, 1, 980, 2000, 357], 1000),
            Some(TaskLoad([100, 20, 21, 1000, 1000, 377]))
        );
    }

    #[test]
    fn between_handles_zero_tasks() {
        assert_eq!(TaskLoad::<0>::between([], [], 0), None);
        assert_eq!(TaskLoad::<0>::between([], [], 1 << 32), None);
        assert_eq!(TaskLoad::<0>::between([], [], 1000), Some(TaskLoad([])));
    }

    #[test]
    fn between_handles_two_tasks() {
        assert_eq!(
            TaskLoad::<2>::between([0, 0], [500, 1000], 1000),
            Some(TaskLoad([500, 1000]))
        );
        assert_eq!(
            TaskLoad::<2>::between([0, 0], [2000, 1000], 1000),
            Some(TaskLoad([1000, 1000]))
        );
        assert_eq!(
            TaskLoad::<2>::between([u32::MAX - 19, u32::MAX], [80, 0], 1000),
            Some(TaskLoad([100, 1]))
        );
    }
}
