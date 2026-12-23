//! A short inhale and longer exhale over an independent, slower colour cycle.
use led::Rgb;

pub const FPS: u32 = 40;
const BREATH: u32 = 4 * FPS;
const INHALE: u32 = BREATH * 2 / 5;
const STOP: u32 = 5 * FPS;
const COOL: [Rgb; 4] = [
    Rgb::new(1, 22, 14),
    Rgb::new(3, 15, 28),
    Rgb::new(20, 6, 28),
    Rgb::new(6, 10, 30),
];
const WARM: [Rgb; 4] = [
    Rgb::new(28, 10, 2),
    Rgb::new(28, 5, 7),
    Rgb::new(25, 3, 16),
    Rgb::new(28, 6, 5),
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
    fn breathes_without_blackouts_or_jumps_including_button_reversals() {
        let mut glow = Glow::default();
        let first = glow.next(false);
        let mut last = first;
        let mut warm = false;
        for frame in 1..=4 * STOP {
            let color = glow.next((60..68).contains(&frame) || (73..310).contains(&frame));
            warm |= color.red > 20 && color.blue < 10;
            assert_ne!(color, Rgb::OFF);
            assert!(color.red.abs_diff(last.red) <= 3);
            assert!(color.green.abs_diff(last.green) <= 3);
            assert!(color.blue.abs_diff(last.blue) <= 3);
            last = color;
        }
        assert!(warm);
        assert_eq!(first, last);
    }
}
