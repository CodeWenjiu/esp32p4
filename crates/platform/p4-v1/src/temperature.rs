//! ECO1 die temperature, in tenths of a degree Celsius.
pub struct Temperature {
    pub tenths: i32,
    pub calibrated: bool,
}

impl Temperature {
    // ECO1 uses sign-magnitude, not two's complement or the ECO3 10-bit field.
    pub fn trim(word: u32) -> Option<i32> {
        let magnitude = (word & 0xff) as i32;
        match word & 0x1ff {
            0 => None, // cannot distinguish blank from a genuine zero correction
            1..=255 => Some(magnitude),
            _ => Some(-magnitude),
        }
    }

    pub fn from_raw(raw: u8, trim: Option<i32>) -> Option<Self> {
        // ESP-IDF temperature_sensor_ll.h: 0.4386 * raw - 20.52 - trim/10 °C.
        let value = i32::from(raw) * 4386 - 205_200 - trim.unwrap_or(0) * 1000;
        if matches!(raw, 0 | 255) || !(-100_000..=800_000).contains(&value) {
            return None;
        }
        Some(Self {
            tenths: (value + value.signum() * 500) / 1000,
            calibrated: trim.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eco1_calibration_and_range() {
        assert_eq!(Temperature::trim(0x200), None);
        assert_eq!(Temperature::trim(0x30c), Some(-12));
        assert_eq!(Temperature::trim(0x20c), Some(12));
        assert!(Temperature::from_raw(0, Some(-255)).is_none());
        assert!(Temperature::from_raw(255, Some(255)).is_none());
        for (raw, valid) in [(23, false), (24, true), (229, true), (230, false)] {
            assert_eq!(Temperature::from_raw(raw, None).is_some(), valid);
        }
    }
}
