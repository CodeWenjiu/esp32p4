//! Addressable LED wire formats, independent of GPIO and pulse hardware.
#![no_std]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Rgb {
    pub const OFF: Self = Self::new(0, 0, 0);

    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

pub mod ws2812b {
    use super::Rgb;

    /// One pixel, GRB most significant bit first. Each pair is (high, low) in
    /// nanoseconds. Extend the last low for the reset/latch of newer variants.
    pub fn frame(color: Rgb) -> [(u32, u32); 24] {
        let bytes = [color.green, color.red, color.blue];
        let mut pulses = core::array::from_fn(|i| {
            if bytes[i / 8] & (0x80 >> (i % 8)) == 0 {
                (350, 900)
            } else {
                (850, 400)
            }
        });
        pulses[23].1 += 300_000;
        pulses
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sends_grb_msb_first_and_latches_even_when_dark() {
            let data = frame(Rgb::new(1, 128, 129));
            for (i, (high, low)) in data.into_iter().enumerate() {
                assert_eq!(
                    high,
                    if matches!(i, 0 | 15 | 16 | 23) {
                        850
                    } else {
                        350
                    }
                );
                assert_eq!(high + low, if i == 23 { 301_250 } else { 1250 });
            }
            let off = frame(Rgb::OFF);
            assert_eq!(off[..23], [(350, 900); 23]);
            assert_eq!(off[23], (350, 300_900));
        }
    }
}
