//! P4 clock math and latch order, independent of the HAL and testable on the host.
use super::Speed;

const APB_LIMIT: Speed = Speed(10);
const MEM_LIMIT: Speed = Speed(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CpuDivider {
    /// ROOT_CLK_CTRL0 and CPU_CLK_STATUS0 both encode the integer part minus one.
    pub div_num: u8,
    pub numerator: u8,
    pub denominator: u8,
}

impl CpuDivider {
    pub fn new(speed: Speed) -> Self {
        // CPLL400 / (10 * n MHz) = 40 / n. All fields fit without approximation.
        let numerator = Speed::MAX.0 % speed.0;
        Self {
            div_num: Speed::MAX.0 / speed.0 - 1,
            numerator,
            denominator: if numerator == 0 { 0 } else { speed.0 },
        }
    }

    pub fn mhz(self) -> u32 {
        let den = u32::from(self.denominator.max(1));
        Speed::MAX.mhz() * den / ((u32::from(self.div_num) + 1) * den + u32::from(self.numerator))
    }
}

pub(super) enum Change {
    Cpu(Speed),
    Mem(u8),
    Apb(u8),
}

/// Change bus divisors only at their integer CPU boundaries. In particular,
/// MEM /2 must neither precede a rise to 200 MHz nor outlast a fall below it.
pub(super) fn transition(from: Speed, to: Speed, mut latch: impl FnMut(Change)) {
    let mut current = from;
    let mut cross = |limit: Speed, bus: fn(u8) -> Change| {
        if (from > limit) != (to > limit) {
            if current != limit {
                latch(Change::Cpu(limit));
                current = limit;
            }
            latch(bus(if to > limit { 2 } else { 1 }));
        }
    };
    if from < to {
        cross(APB_LIMIT, Change::Apb);
        cross(MEM_LIMIT, Change::Mem);
    } else {
        cross(MEM_LIMIT, Change::Mem);
        cross(APB_LIMIT, Change::Apb);
    }
    if current != to {
        latch(Change::Cpu(to));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_dividers_are_exact() {
        for mhz in (90..=400).step_by(10) {
            let div = CpuDivider::new(Speed::from_mhz(mhz).unwrap());
            assert_eq!(div.mhz(), mhz);
            assert_eq!(div.numerator == 0, div.denominator == 0);
            let den = u32::from(div.denominator.max(1));
            assert!(u32::from(div.numerator) < den);
            let cycles = (u32::from(div.div_num) + 1) * den + u32::from(div.numerator);
            assert_eq!(400 * den, mhz * cycles);
        }
    }

    #[test]
    fn every_latch_of_every_transition_respects_bus_limits() {
        let buses = |mhz| (if mhz > 200 { 2 } else { 1 }, if mhz > 100 { 2 } else { 1 });
        for from in (90..=400)
            .step_by(10)
            .map(|mhz| Speed::from_mhz(mhz).unwrap())
        {
            for to in (90..=400)
                .step_by(10)
                .map(|mhz| Speed::from_mhz(mhz).unwrap())
            {
                let mut cpu = from;
                let (mut mem, mut apb) = buses(cpu.mhz());
                transition(from, to, |change| {
                    match change {
                        Change::Cpu(speed) => cpu = speed,
                        Change::Mem(div) => {
                            assert_eq!(cpu.mhz(), 200);
                            mem = div;
                        }
                        Change::Apb(div) => {
                            assert_eq!(cpu.mhz(), 100);
                            apb = div;
                        }
                    }
                    // Bound both cycle lengths: the shortest for bus maxima,
                    // the longest to avoid outrunning AXI with 80 MHz MSPI.
                    let div = CpuDivider::new(cpu);
                    let short = u32::from(div.div_num) + 1;
                    let long = short + u32::from(div.numerator != 0);
                    let (mem, apb) = (u32::from(mem), u32::from(apb));
                    assert!(cpu.mhz() / mem >= 90);
                    assert!(400 >= 80 * long * mem);
                    assert!(400 <= 200 * short * mem);
                    assert!(400 <= 100 * short * mem * apb);
                });
                assert_eq!(cpu, to);
                assert_eq!((mem, apb), buses(to.mhz()));
            }
        }
    }
}
