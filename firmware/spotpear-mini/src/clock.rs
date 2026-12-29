//! Estimate local time from a recent, unauthenticated NTP observation. Never
//! use this as an authenticated time source. Deadlines stay monotonic.
pub mod sync;

#[derive(Clone, Copy)]
pub struct Clock {
    unix_ms: u64,
    sampled_ms: u64,
}

impl Clock {
    pub fn new(unix_ms: u64, sampled_ms: u64) -> Option<Self> {
        // Reject boot/default dates, including NTP era ambiguities.
        (1_767_225_600_000..4_102_444_800_000)
            .contains(&unix_ms)
            .then_some(Self {
                unix_ms,
                sampled_ms,
            })
    }

    pub fn unix_ms(self, now_ms: u64) -> Option<u64> {
        let age = now_ms.checked_sub(self.sampled_ms)?;
        (age < 6 * 3_600_000).then(|| self.unix_ms + age)
    }

    /// Only issue timetable timestamps while the last clock sample is usable.
    pub fn timetable(self, now_ms: u64) -> Option<course_schedule::Time> {
        let (day, second) = self.local(now_ms)?;
        course_schedule::Time::new(day, second, now_ms / 1_000).ok()
    }

    /// Local day since epoch and second of day for the UTC+8 timetable.
    pub fn local(self, now_ms: u64) -> Option<(u32, u32)> {
        let seconds = self.unix_ms(now_ms)? / 1000 + 8 * 3600;
        Some(((seconds / 86400) as u32, (seconds % 86400) as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_out_submission_is_read_back_after_reconnect_and_reboot() {
        use course_schedule::{Action, Poll, Scheduler, Status, format_day};
        let sample = 1_774_405_500_000; // 2026-03-25 10:25:00 UTC+8
        let clock = Clock::new(sample, 100).unwrap();
        let now = clock.timetable(100).unwrap();
        let mut scheduler = Scheduler::<4>::new();
        let Poll::Start(read) = scheduler.poll(now) else {
            panic!()
        };
        assert_eq!(read.action, Action::Refresh);
        assert_eq!(format_day(read.day).unwrap(), *b"20260325");
        let row = br#"{"STATUS":"0","result":[{"id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"0"}]}"#;
        scheduler.finish_json(now, read, row).unwrap();
        let Poll::Start(write) = scheduler.poll(now) else {
            panic!()
        };
        assert_eq!(write.action, Action::Submit(7));
        scheduler.disconnect(clock.timetable(1_100).unwrap());

        let reboot = Clock::new(sample + 10_000, 0).unwrap();
        let signed = br#"{"STATUS":"0","result":[{"id":"7","classBeginTime":"2026-03-25 10:25:00","classEndTime":"2026-03-25 11:10:00","signStatus":"1"}]}"#;
        for (mut state, now) in [
            (scheduler, clock.timetable(10_100)),
            (Scheduler::new(), reboot.timetable(0)),
        ] {
            let now = now.unwrap();
            let Poll::Start(read) = state.poll(now) else {
                panic!()
            };
            assert_eq!(read.action, Action::Refresh);
            state.finish_json(now, read, signed).unwrap();
            assert_eq!(state.status(now, 7), Some(Status::Confirmed));
            assert!(matches!(state.poll(now), Poll::WaitSeconds(_)));
        }
        assert!(clock.timetable(100 + 6 * 3_600_000).is_none());
    }

    #[test]
    fn local_midnight_and_stale_samples() {
        let now = u64::from(u32::MAX) - 10;
        let clock = Clock::new(1_767_225_600_000 + 16 * 3_600_000 - 1, now).unwrap();
        let (day, sec) = clock.local(now).unwrap();
        assert_eq!(sec, 86399);
        assert_eq!(clock.local(now + 1), Some((day + 1, 0)));
        assert!(clock.local(now - 1).is_none());
        assert!(clock.local(now + 6 * 3_600_000).is_none());
        assert!(Clock::new(0, now).is_none());
    }
}
