//! Heap-free clock management for a cooperative foreground executor.
//! Load is the whole hart's non-WFI time, not an individual task's runtime.
#![no_std]

mod manager;
pub mod plan;

pub use manager::{BusLock, CpuRequest, Driver, PowerManager, PowerPolicy};

/// One of 32 operating points, in units of 10 MHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Speed(u8);

impl Speed {
    pub const MIN: Self = Self(9);
    pub const BOOT: Self = Self(20);
    pub const MAX: Self = Self(40);

    pub const fn from_mhz(mhz: u32) -> Option<Self> {
        if mhz.is_multiple_of(10) && mhz >= Self::MIN.mhz() && mhz <= Self::MAX.mhz() {
            Some(Self((mhz / 10) as u8))
        } else {
            None
        }
    }

    pub const fn mhz(self) -> u32 {
        self.0 as u32 * 10
    }

    // Estimate the clock needed for 60% occupancy, rounding up for headroom.
    fn for_load(self, percent: u8) -> Self {
        let units = (u16::from(self.0) * u16::from(percent)).div_ceil(60);
        Self(units as u8).clamp(Self::MIN, Self::MAX)
    }
}

/// Monotonic wall time and the executor's wrapping, cumulative WFI counter.
#[derive(Clone, Copy)]
pub struct Activity {
    pub now_us: u64,
    pub idle_us: u32,
}

impl Activity {
    /// A whole idle counter period or more cannot be disambiguated after sleep.
    pub fn busy_since(self, previous: Self) -> Option<u8> {
        let elapsed = self.now_us.saturating_sub(previous.now_us);
        if elapsed == 0 || elapsed > u64::from(u32::MAX) {
            return None;
        }
        Some(busy_percent(
            elapsed,
            self.idle_us.wrapping_sub(previous.idle_us),
        ))
    }

    fn load(&mut self, now: Self, window_us: u64) -> Option<u8> {
        if now.now_us.saturating_sub(self.now_us) < window_us {
            return None;
        }
        let load = now.busy_since(*self);
        *self = now;
        load
    }
}

fn busy_percent(elapsed_us: u64, idle_us: u32) -> u8 {
    let busy = elapsed_us.saturating_sub(u64::from(idle_us));
    ((busy * 100 + elapsed_us / 2) / elapsed_us.max(1)) as u8
}

/// Load policy independent of the clock source and supported operating points.
struct Governor {
    speed: Speed,
    fast: Activity,
    sustained: Activity,
}

impl Governor {
    #[cfg(test)]
    fn new(now: Activity) -> Self {
        Self::at(now, Speed::BOOT)
    }

    fn at(now: Activity, speed: Speed) -> Self {
        Self {
            speed,
            fast: now,
            sustained: now,
        }
    }

    #[cfg(test)]
    fn update(&mut self, now: Activity, floor: Speed) -> Option<Speed> {
        self.update_for(now, floor, core::convert::identity)
    }

    /// `select` maps a request to an available rate. The next load estimate
    /// must start at the actual operating point, not the intermediate request.
    fn update_for(
        &mut self,
        now: Activity,
        floor: Speed,
        select: impl FnOnce(Speed) -> Speed,
    ) -> Option<Speed> {
        let target = if floor == Speed::MAX || self.speed < floor {
            floor
        } else if let Some(load) = self.fast.load(now, 100_000)
            && load >= 80
            && self.speed < Speed::MAX
        {
            self.speed.for_load(load)
        } else {
            let load = self.sustained.load(now, 750_000)?;
            if (55..=65).contains(&load) {
                return None;
            }
            self.speed.for_load(load).max(floor)
        };
        let target = select(target);
        // Never mix samples taken at different speeds or during a forced peak.
        self.fast = now;
        self.sustained = now;
        if target == self.speed {
            return None;
        }
        self.speed = target;
        Some(target)
    }
}

#[cfg(test)]
mod tests;
