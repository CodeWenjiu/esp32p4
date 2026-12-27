//! ST7701 panel profile and adapter power-on sequence.
pub use panel_profiles::st7701::WAVESHARE_4_DSI_TOUCH_A as PANEL;

pub const PIXELS: usize = PANEL.width * PANEL.height;

pub const ADAPTER: u8 = 0x45;

pub fn backlight(percent: u8) -> [u8; 2] {
    [0x96, (u16::from(percent.clamp(5, 100)) * 255 / 100) as u8]
}
const POWER_ON: [(u8, u8); 4] = [(0x95, 0x11), (0x95, 0x17), (0x96, 0x00), (0x96, 0xff)];

/// Write the adapter's Spotpear power-on sequence, reporting the first failure.
pub fn power_on<E>(mut write: impl FnMut(u8, &[u8]) -> Result<(), E>) -> Result<(), (u8, u8, E)> {
    for (reg, value) in POWER_ON {
        write(ADAPTER, &[reg, value]).map_err(|error| (reg, value, error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn slider_maps_to_adapter_duty_without_blanking() {
        assert_eq!(backlight(0), [0x96, 12]);
        assert_eq!(backlight(60), [0x96, 153]);
        assert_eq!(backlight(100), [0x96, 255]);
    }

    #[test]
    fn mini_uses_four_inch_panel() {
        // The 4.3-inch variant has the same resolution but exits sleep last.
        assert_eq!(PANEL.init[4], (0x11, &[][..], 120));
        assert_eq!(PANEL.width, 480);
        assert_eq!(PANEL.height, 800);
        assert_eq!(PIXELS, 480 * 800);
    }

    #[test]
    fn power_on_writes_spotpear_sequence_to_adapter() {
        let mut writes = Vec::new();
        let result = power_on(|addr, data| -> Result<(), ()> {
            writes.push((addr, data.to_vec()));
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert_eq!(
            writes,
            vec![
                (0x45, vec![0x95, 0x11]),
                (0x45, vec![0x95, 0x17]),
                (0x45, vec![0x96, 0x00]),
                (0x45, vec![0x96, 0xff]),
            ]
        );
    }

    #[test]
    fn power_on_stops_and_reports_each_failing_write() {
        for (fail_at, &(reg, val)) in POWER_ON.iter().enumerate() {
            let mut writes = Vec::new();
            let result = power_on(|addr, data| -> Result<(), usize> {
                if writes.len() == fail_at {
                    return Err(fail_at);
                }
                writes.push((addr, data.to_vec()));
                Ok(())
            });
            assert_eq!(result, Err((reg, val, fail_at)));
            assert_eq!(writes.len(), fail_at);
            for (index, (addr, data)) in writes.iter().enumerate() {
                assert_eq!(*addr, 0x45);
                assert_eq!(data.as_slice(), &[POWER_ON[index].0, POWER_ON[index].1]);
            }
        }
    }
}
