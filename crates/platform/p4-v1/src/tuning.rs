//! AP HEX DQS training, independent of the register access and timer.

pub const MPLL_MHZ: u32 = 320;
pub const FAST_MHZ: u32 = 80;
pub const PLL_CONFIG: u8 = (((MPLL_MHZ / 20 - 1) << 3) | 1) as u8;

pub const fn divider(mhz: u32) -> u32 {
    let div = MPLL_MHZ / mhz;
    assert!(div * mhz == MPLL_MHZ && div >= 2 && div <= 256 && div.is_multiple_of(2));
    ((div - 1) << 16) | ((div / 2 - 1) << 8) | (div - 1)
}

/// Follow the early P4 DQS sweep order: delay the strobe, then the data.
/// Choose the first phase in the widest run, then center the delay within
/// the widest stable interval. Never accept an isolated passing tap.
pub fn train(
    mut passes: impl FnMut(u8, u8, u8) -> Result<bool, &'static str>,
) -> Result<(u8, u8), &'static str> {
    let mut sweep = |count, phase: Option<u8>| {
        let (mut run, mut best, mut start) = (0, 0, 0);
        for index in 0..count {
            let ok = match phase {
                None => passes(index, 15, 1)?,
                Some(phase) => passes(phase, index, 100)?,
            };
            run = if ok { run + 1 } else { 0 };
            if run > best {
                best = run;
                start = index + 1 - run;
            }
        }
        Ok::<_, &'static str>((start, best))
    };
    let (phase, width) = sweep(4, None)?;
    if width == 0 {
        return Err("phase");
    }
    let (first, width) = sweep(31, Some(phase))?;
    if width < 2 {
        return Err("delay");
    }
    Ok((phase, first + (width - 1) / 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_mspi_clocks() {
        assert_eq!(PLL_CONFIG, 0x79);
        assert_eq!(divider(20), 0x0f070f);
        assert_eq!(divider(FAST_MHZ), 0x030103);
    }

    #[test]
    fn stable_window_can_end_at_last_tap() {
        let result = train(|phase, tap, repeats| {
            if repeats == 1 {
                assert_eq!(tap, 15);
                return Ok(phase != 1);
            }
            assert_eq!((phase, repeats), (2, 100));
            Ok(!(3..25).contains(&tap))
        });
        assert_eq!(result, Ok((2, 27)));
        assert_eq!(train(|_, _, _| Ok(true)), Ok((0, 15)));
    }

    #[test]
    fn bad_samples_are_not_silently_accepted() {
        assert_eq!(train(|_, _, _| Ok(false)), Err("phase"));
        assert_eq!(train(|_, tap, _| Ok(tap == 15)), Err("delay"));
        assert_eq!(train(|_, _, _| Err("mspi3")), Err("mspi3"));
    }
}
