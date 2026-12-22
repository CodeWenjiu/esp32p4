use crate::{Sample, TaskLoad};
use power_management::Activity;

/// One time window for both CPU and poll counters. An invalid interval still
/// establishes a new baseline so the following report can recover.
#[derive(Default)]
pub(super) struct Window<const N: usize>(Option<(Activity, [u32; N])>);

impl<const N: usize> Window<N> {
    pub fn record(
        &mut self,
        now: Activity,
        counters: [u32; N],
        mhz: u32,
        celsius: Option<f32>,
    ) -> Sample<N> {
        let previous = self.0.replace((now, counters));
        Sample {
            at_ms: now.now_us / 1000,
            mhz,
            celsius,
            cpu_percent: previous.and_then(|(last, _)| now.busy_since(last)),
            tasks: previous.and_then(|(last, old)| {
                TaskLoad::between(old, counters, now.now_us.saturating_sub(last.now_us))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sample_and_shared_wrapping_window() {
        let mut window = Window::default();
        let first = window.record(
            Activity {
                now_us: 1000,
                idle_us: u32::MAX - 9,
            },
            [u32::MAX - 9, 0],
            200,
            None,
        );
        assert_eq!(
            (first.cpu_percent, first.tasks, first.celsius),
            (None, None, None)
        );
        let next = window.record(
            Activity {
                now_us: 2000,
                idle_us: 240,
            },
            [490, 250],
            90,
            Some(39.0),
        );
        assert_eq!(
            next,
            Sample {
                at_ms: 2,
                mhz: 90,
                cpu_percent: Some(75),
                tasks: Some(TaskLoad([500, 250])),
                celsius: Some(39.0)
            }
        );
    }

    #[test]
    fn invalid_intervals_reset_the_baseline() {
        let mut window = Window::<0>::default();
        for now_us in [0, 0, 1 << 32] {
            let sample = window.record(Activity { now_us, idle_us: 0 }, [], 200, None);
            assert_eq!((sample.cpu_percent, sample.tasks), (None, None));
        }
        let sample = window.record(
            Activity {
                now_us: (1 << 32) + 100,
                idle_us: 80,
            },
            [],
            200,
            None,
        );
        assert_eq!(sample.cpu_percent, Some(20));
    }
}
