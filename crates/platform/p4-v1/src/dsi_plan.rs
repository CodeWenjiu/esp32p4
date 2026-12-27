//! ESP32-P4 pre-v3 PHY settings. See ESP-IDF v5.5.3 mipi_dsi_ll.h and ldo_ll.h.

/// ECO1 shares PLL_F20M between PHY configuration and PLL reference. The
/// independent XTAL selector/divider in the PAC only exists on v3 and later.
pub fn pll(mbps: u16) -> Option<(u16, u8)> {
    const REF: u16 = 20;
    if !(80..=1500).contains(&mbps) {
        return None;
    }
    // M must be even and REF/N >= 5 MHz. Do not silently change line timing.
    for n in 1..=REF / 5 {
        if (mbps * n).is_multiple_of(2 * REF) {
            return Some((mbps * n / REF, n as u8));
        }
    }
    None
}

/// VO3 is unit 2. BLK1 trim codes are sign/magnitude; zero means uncalibrated.
pub fn vo3(sys2: u32, sys3: u32) -> (u8, u8) {
    fn trim(code: i32, sign: i32, base: i32, default: i32) -> i32 {
        match code {
            0 => default,
            c if c & sign != 0 => base - (c & (sign - 1)),
            c => base + c,
        }
    }
    let word = if sys2 & 0x1f00 != 0 { sys3 as i32 } else { 0 };
    let k = trim((word >> 6) & 255, 128, 975, 1000);
    let offset = trim((word >> 14) & 63, 32, -3, 0);
    let c = trim((word >> 20) & 63, 32, 990, 1000);
    let mut best = (0, 0);
    let mut error = i32::MAX;
    for dref in 0..16 {
        let vref_20 = if dref < 9 {
            10 + dref
        } else {
            20 + 2 * (dref - 9)
        };
        for mul in 0..8 {
            // Fixed point, 80,000 units per mV. Keep the lower dref on ties.
            let voltage = (vref_20 * k + 20 * offset) * (4000 + mul * c);
            let delta = (2500 * 80_000 - voltage).abs();
            if delta < error {
                best = (dref as u8, mul as u8);
                error = delta;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eco1_lane_rate_uses_shared_reference() {
        assert_eq!(pll(500), Some((50, 2)));
        for rate in 80..=1500 {
            if let Some((m, n)) = pll(rate) {
                assert!(m.is_multiple_of(2));
                assert!((1..=4).contains(&n));
                assert_eq!(20 * m, rate * u16::from(n));
            }
        }
        for invalid in [0, 79, 501, 1501, u16::MAX] {
            assert_eq!(pll(invalid), None);
        }
    }

    #[test]
    fn vo3_trim_respects_block_version_and_sign() {
        assert_eq!(vo3(0, u32::MAX), (9, 6));
        assert_eq!(vo3(0x100, 0), (9, 6));
        // Independently check K=1.100, Vos=-0.010 V, C=1.000 in millivolts.
        let trim = (125 << 6) | (0x27 << 14) | (10 << 20);
        let (d, m) = vo3(0x100, trim);
        let mv = |d: u8, m: u8| {
            let v = if d < 9 {
                500 + 50 * i32::from(d)
            } else {
                100 + 100 * i32::from(d)
            };
            ((v * 11 - 100) * (4 + i32::from(m)) - 2500 * 40).abs()
        };
        assert_ne!((d, m), (9, 6));
        for i in 0..16 {
            for j in 0..8 {
                assert!(mv(d, m) <= mv(i, j));
            }
        }
    }
}
