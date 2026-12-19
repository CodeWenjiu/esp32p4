//! Pulse / 08: a visual sequencer, not an audio driver.
#![cfg_attr(target_os = "none", no_std, no_main)]

use firmware_espp4_a_ui::Beat;
use slint::{Model, VecModel};

// One byte per track, left to right from the most significant bit.
const BANKS: [[u8; 4]; 3] = [
    [0b10101010, 0b00100010, 0b01010101, 0b10010100],
    [0b10011010, 0b00100011, 0b11101110, 0b01001001],
    [0b10010010, 0b00001001, 0b10110101, 0b01001100],
];

fn preset(index: usize) -> bool {
    BANKS[index / 32][index / 8 % 4] & (0x80 >> (index % 8)) != 0
}

fn create() -> Result<Beat, slint::PlatformError> {
    let ui = Beat::new()?;
    let pads = VecModel::from_slice(&core::array::from_fn::<_, 96, _>(preset));
    ui.set_pads(pads.clone());
    ui.set_muted([false; 4].into());
    let drawing = pads.clone();
    ui.on_paint(move |start, end, value| {
        // Interpolate skipped cells when the finger moves faster than polling.
        for index in start.min(end)..=start.max(end) {
            drawing.set_row_data(index as usize, value);
        }
    });
    ui.on_reset_bank(move |bank, restore| {
        let start = bank as usize * 32;
        for index in start..start + 32 {
            pads.set_row_data(index, restore && preset(index));
        }
    });
    Ok(ui)
}

#[derive(Default)]
struct Clock {
    last_ms: Option<u64>,
    rate: u64,
    phase: u64,
}

impl Clock {
    // An eighth note takes 30,000 / BPM milliseconds. Preserve the fractional
    // phase and charge elapsed time at the old rate, including across pauses.
    fn advance(&mut self, now_ms: u64, bpm: i32, playing: bool) {
        if let Some(last) = self.last_ms.replace(now_ms) {
            self.phase = (self.phase + (now_ms - last) * self.rate) % (8 * 30_000);
        }
        self.rate = if playing { bpm as u64 } else { 0 };
    }

    fn tick(&mut self, ui: &Beat, now_ms: u64) -> u32 {
        self.advance(now_ms, ui.get_bpm(), ui.get_playing());
        ui.set_step((self.phase / 30_000) as i32);
        ui.set_phase((self.phase % 30_000) as f32 / 30_000.0);
        if ui.get_playing() { 33 } else { 1000 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use firmware_espp4_a_ui::Ui;
    use slint::PhysicalSize;
    use std::time::Duration;
    use touch::Report;

    #[test]
    fn clock_preserves_fractional_steps_and_skips_missed_frames() {
        let mut clock = Clock::default();
        clock.advance(100, 120, true);
        clock.advance(225, 60, true);
        assert_eq!(clock.phase, 15_000);
        clock.advance(475, 60, false);
        assert_eq!(clock.phase, 30_000);
        clock.advance(5475, 180, true);
        assert_eq!(clock.phase, 30_000);
        clock.advance(6975, 180, true);
        assert_eq!(clock.phase, 60_000);
    }

    #[test]
    fn edit_patterns_and_transport_by_touch() {
        let view = Ui::new(PhysicalSize::new(480, 854), || Duration::ZERO, create);
        let ui = &view.component;
        let mut clock = Clock::default();
        let mut front = vec![0u16; 480 * 854];
        let mut back = vec![0u16; front.len()];
        clock.tick(ui, 0);
        assert!(view.draw(&mut front));
        clock.tick(ui, 250);
        assert!(view.draw(&mut back));
        assert_eq!(ui.get_step(), 1);
        assert!(front != back);
        let down = |x, y| view.handle_touch(Report::Single { id: 0, x, y });
        let up = || view.handle_touch(Report::Released);
        let tap = |x, y| {
            down(x, y);
            up();
        };
        tap(118, 785);
        assert!(!ui.get_playing());
        down(118, 274);
        down(388, 274);
        up();
        assert_eq!(ui.get_bpm(), 180);
        tap(47, 274);
        assert_eq!(ui.get_bpm(), 179);
        tap(48, 460);
        assert_eq!(ui.get_muted().row_data(0), Some(true));
        let pads = ui.get_pads();
        tap(282, 785);
        assert!((0..32).all(|i| pads.row_data(i) == Some(false)));
        down(440, 460);
        down(115, 461);
        up();
        assert!((0..8).all(|i| pads.row_data(i) == Some(true)));
        tap(115, 460);
        assert_eq!(pads.row_data(0), Some(false));
        tap(240, 347);
        assert_eq!(ui.get_bank(), 1);
        assert!((32..64).all(|i| pads.row_data(i) == Some(preset(i))));
        tap(80, 347);
        assert_eq!(pads.row_data(0), Some(false));
        tap(401, 785);
        assert!((0..32).all(|i| pads.row_data(i) == Some(preset(i))));
        assert_eq!(ui.get_muted().row_data(0), Some(true));
        tap(118, 785);
        assert!(ui.get_playing());
        assert!(view.draw(&mut front));
    }
}

#[cfg(target_os = "none")]
#[esp_hal::main]
fn main() -> ! {
    let mut clock = Clock::default();
    firmware_espp4_a_ui::device::run(
        create,
        |ui| ui.set_playing(!ui.get_playing()),
        move |ui, now_ms, _| clock.tick(ui, now_ms),
    )
}
