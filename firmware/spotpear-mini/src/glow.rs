//! A short inhale and longer exhale over an independent, slower colour cycle.
use led::Rgb;

pub const FPS: u32 = 40;
const BREATH: u32 = 4 * FPS;
const INHALE: u32 = BREATH * 2 / 5;
const STOP: u32 = 5 * FPS;
const COOL: [Rgb; 4] = [
    Rgb::new(12, 255, 162),
    Rgb::new(27, 137, 255),
    Rgb::new(182, 55, 255),
    Rgb::new(51, 85, 255),
];
const WARM: [Rgb; 4] = [
    Rgb::new(255, 91, 18),
    Rgb::new(255, 46, 64),
    Rgb::new(255, 31, 163),
    Rgb::new(255, 55, 46),
];

// Cubic smoothstep in Q8: zero slope at both ends, without a float runtime.
fn ease(position: u32, length: u32) -> u32 {
    let t = position * 256 / length;
    (t * t * (768 - 2 * t) + 32768) >> 16
}

#[derive(Default)]
pub struct Glow {
    frame: u32,
    warmth: u32,
}

impl Glow {
    pub fn next(&mut self, pressed: bool) -> Rgb {
        let frame = self.frame;
        self.frame = (frame + 1) % (4 * STOP);
        self.warmth = if pressed {
            (self.warmth + 1).min(FPS / 2)
        } else {
            self.warmth.saturating_sub(1)
        };
        let mix = ease(self.warmth, FPS / 2);
        let phase = frame % BREATH;
        let rise = if phase < INHALE {
            ease(phase, INHALE)
        } else {
            ease(BREATH - phase, BREATH - INHALE)
        };
        let brightness = 24 + rise * 232 / 256;
        let i = (frame / STOP) as usize;
        let j = (i + 1) % COOL.len();
        let tint = ease(frame % STOP, STOP);
        // Round only after both blends and brightness to preserve dim hues.
        let channel = |get: fn(Rgb) -> u8| {
            let blend =
                |k: usize| u32::from(get(COOL[k])) * (256 - mix) + u32::from(get(WARM[k])) * mix;
            let value = blend(i) * (256 - tint) + blend(j) * tint;
            ((value * brightness + (1 << 23)) >> 24) as u8
        };
        Rgb::new(
            channel(|c| c.red),
            channel(|c| c.green),
            channel(|c| c.blue),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_palettes_reach_full_scale() {
        for pressed in [false, true] {
            let mut glow = Glow::default();
            let peak = (0..4 * STOP)
                .map(|_| {
                    let color = glow.next(pressed);
                    color.red.max(color.green).max(color.blue)
                })
                .max();
            assert_eq!(peak, Some(255));
        }
    }

    #[test]
    fn breathes_without_blackouts_or_jumps_including_button_reversals() {
        let mut glow = Glow::default();
        let first = glow.next(false);
        let mut last = first;
        let mut warm = false;
        for frame in 1..=4 * STOP {
            let previous_warmth = glow.warmth;
            let color = glow.next((60..68).contains(&frame) || (73..310).contains(&frame));
            warm |= color.red > 200 && color.blue < 90;
            assert_ne!(color, Rgb::OFF);
            // Allow up to 10% per frame during the half-second BOOT fade.
            let limit = if glow.warmth != previous_warmth {
                26
            } else {
                8
            };
            assert!(color.red.abs_diff(last.red) <= limit);
            assert!(color.green.abs_diff(last.green) <= limit);
            assert!(color.blue.abs_diff(last.blue) <= limit);
            last = color;
        }
        assert!(warm);
        assert_eq!(first, last);
    }
}
