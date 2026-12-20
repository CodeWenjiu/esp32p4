//! Load policy for the foreground hart. No extra timer or wakeup is required.
#[cfg(target_os = "none")]
pub mod p4;

#[cfg(any(target_os = "none", test))]
mod plan;

/// One of 32 operating points, in units of 10 MHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Speed(u8);

impl Speed {
    pub const MIN: Self = Self(9);
    pub const BOOT: Self = Self(20);
    pub const MAX: Self = Self(40);

    pub fn from_mhz(mhz: u32) -> Option<Self> {
        (mhz.is_multiple_of(10) && (Self::MIN.mhz()..=Self::MAX.mhz()).contains(&mhz))
            .then_some(Self((mhz / 10) as u8))
    }

    pub const fn mhz(self) -> u32 {
        self.0 as u32 * 10
    }

    // Estimate the clock needed for 60% occupancy, rounding up for headroom.
    // A quiet screen should not have to wait 31 downshift windows to reach MIN.
    fn for_load(self, percent: u8) -> Self {
        let units = (u16::from(self.0) * u16::from(percent)).div_ceil(60);
        Self(units as u8).clamp(Self::MIN, Self::MAX)
    }
}

/// Non-WFI share of a window shorter than the 32-bit idle counter period.
pub fn busy_percent(elapsed_us: u64, idle_us: u32) -> u8 {
    let busy = elapsed_us.saturating_sub(u64::from(idle_us));
    ((busy * 100 + elapsed_us / 2) / elapsed_us.max(1)) as u8
}

#[derive(Clone, Copy)]
struct Sample {
    ms: u64,
    idle_us: u32,
}

impl Sample {
    fn load(&mut self, now: Self, window_ms: u64) -> Option<u8> {
        let elapsed = now.ms.saturating_sub(self.ms);
        if elapsed < window_ms {
            return None;
        }
        let idle = now.idle_us.wrapping_sub(self.idle_us);
        *self = now;
        Some(busy_percent(elapsed * 1000, idle))
    }
}

pub struct Governor {
    speed: Speed,
    fast: Sample,
    sustained: Sample,
}

impl Governor {
    pub fn new(now_ms: u64, idle_us: u32) -> Self {
        let now = Sample {
            ms: now_ms,
            idle_us,
        };
        Self {
            speed: Speed::BOOT,
            fast: now,
            sustained: now,
        }
    }

    /// Poll at a frame boundary. React to input immediately; a slow frame must
    /// not have to finish a whole measurement window before a drag gets CPU.
    pub fn update(
        &mut self,
        now_ms: u64,
        idle_us: u32,
        interacting: bool,
        continuous: bool,
    ) -> Option<Speed> {
        let now = Sample {
            ms: now_ms,
            idle_us,
        };
        let floor = if continuous { Speed::BOOT } else { Speed::MIN };
        let target = if interacting {
            Speed::MAX
        } else if self.speed < floor {
            floor
        } else if let Some(load) = self.fast.load(now, 100)
            && load >= 80
            && self.speed < Speed::MAX
        {
            self.speed.for_load(load)
        } else {
            // Average across multiple beats rather than reacting to one light frame.
            let load = self.sustained.load(now, 750)?;
            if (55..=65).contains(&load) {
                return None;
            }
            self.speed.for_load(load).max(floor)
        };
        // Never mix samples taken at different speeds or during a drag.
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
