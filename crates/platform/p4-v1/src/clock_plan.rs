//! ECO1 360 MHz CPLL. Dividers are encoded as divisor minus one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Cpu(u8),
    Mem(u8),
    Apb(u8),
}

pub fn dividers(mhz: u32) -> Option<(u8, u8, u8)> {
    match mhz {
        90 => Some((3, 0, 0)),
        180 => Some((1, 0, 1)),
        360 => Some((0, 1, 1)),
        _ => None,
    }
}

/// Ascend or descend the same four latch points. Skipping the intermediate
/// CPU /2 would briefly leave MEM at 45 MHz with an 80 MHz PSRAM FIFO.
pub fn transition(from: u32, to: u32, mut latch: impl FnMut(Change)) {
    use Change::*;
    if from < to {
        if from == 90 {
            latch(Apb(1));
            latch(Cpu(1));
        }
        if to == 360 {
            latch(Mem(1));
            latch(Cpu(0));
        }
    } else if from > to {
        if from == 360 {
            latch(Cpu(1));
            latch(Mem(0));
        }
        if to == 90 {
            latch(Cpu(3));
            latch(Apb(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::FAST_MHZ;

    #[test]
    fn every_latch_keeps_axi_above_psram_and_within_bus_limits() {
        for from in [90, 180, 360] {
            for to in [90, 180, 360] {
                let mut state = dividers(from).unwrap();
                transition(from, to, |change| {
                    match change {
                        Change::Cpu(n) => state.0 = n,
                        Change::Mem(n) => state.1 = n,
                        Change::Apb(n) => state.2 = n,
                    }
                    let mem = 360 / (1 + u32::from(state.0)) / (1 + u32::from(state.1));
                    assert!((FAST_MHZ..=200).contains(&mem));
                    assert!(mem / (1 + u32::from(state.2)) <= 100);
                });
                assert_eq!(Some(state), dividers(to));
            }
        }
    }
}
