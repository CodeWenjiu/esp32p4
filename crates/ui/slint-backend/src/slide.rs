//! Compose two horizontal slices instead of moving two live Slint trees.

#[cfg(any(target_os = "none", test))]
pub(crate) mod compositor {
    use crate::Slide;
    use crate::strip::Viewport;

    const DURATION_MS: u64 = 220;

    /// Outgoing and incoming slices. The P4 copies whole RGB565 pairs.
    /// Use elapsed time, not frame count, so a late flip skips ahead.
    pub(crate) fn slices(
        direction: Slide,
        width: usize,
        height: usize,
        elapsed_ms: u64,
    ) -> Option<[Viewport; 2]> {
        if elapsed_ms >= DURATION_MS || width < 4 || !width.is_multiple_of(2) {
            return None;
        }
        let t = elapsed_ms as f32 / DURATION_MS as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        let moved = ((width as f32 * eased + 1.0) as usize & !1).clamp(2, width - 2);
        let rest = width - moved;
        let slice = |x, source_left| Viewport {
            x,
            y: 0..height,
            source_left,
            source_top: 0,
        };
        Some(match direction {
            Slide::Left => [slice(0..rest, moved), slice(rest..width, 0)],
            Slide::Right => [slice(moved..width, 0), slice(0..moved, rest)],
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::Slide;
    use alloc::vec;

    #[test]
    fn translated_slices_cover_every_pixel_in_both_directions() {
        let old: alloc::vec::Vec<u16> = (0..48).collect();
        let new: alloc::vec::Vec<u16> = (100..148).collect();
        for direction in [Slide::Right, Slide::Left] {
            let mut previous = 0;
            for time in 0..220 {
                let [a, b] = super::compositor::slices(direction, 16, 3, time).unwrap();
                let moved = b.x.len();
                assert!(moved.is_multiple_of(2) && moved >= previous);
                previous = moved;
                let mut output = vec![u16::MAX; 48];
                a.copy_cpu(&old, &mut output, 16);
                b.copy_cpu(&new, &mut output, 16);
                for row in 0..3 {
                    let line = row * 16..(row + 1) * 16;
                    let mut pair = [&old[line.clone()], &new[line.clone()]].concat();
                    match direction {
                        Slide::Left => pair.rotate_left(moved),
                        Slide::Right => pair.rotate_right(moved),
                    }
                    assert_eq!(&output[line], &pair[..16]);
                }
            }
            assert!(super::compositor::slices(direction, 16, 3, 220).is_none());
            assert!(super::compositor::slices(direction, 15, 3, 100).is_none());
        }
    }
}
