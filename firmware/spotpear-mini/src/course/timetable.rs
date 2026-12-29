//! Heap-free handoff from the network task to the timetable view. Copy one
//! row out of the shared snapshot before formatting it or updating Slint.
use course_schedule::{Attendance, Course, Status, Time, service::Service};

const CAPACITY: usize = 16;

#[derive(Clone, Copy)]
struct Text<const N: usize> {
    bytes: [u8; N],
    len: u8,
}

impl<const N: usize> Text<N> {
    const EMPTY: Self = Self {
        bytes: [0; N],
        len: 0,
    };

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }

    fn update(&mut self, text: &str) -> bool {
        let bytes = &text.as_bytes()[..text.floor_char_boundary(N)];
        if self.bytes[..usize::from(self.len)] == *bytes {
            return false;
        }
        self.bytes[..bytes.len()].copy_from_slice(bytes);
        self.len = bytes.len() as u8;
        true
    }
}

#[derive(Clone, Copy)]
pub struct Row {
    pub course: Course,
    pub status: Status,
    title: Text<96>,
    teacher: Text<48>,
}

impl Row {
    const EMPTY: Self = Self {
        course: Course {
            id: 0,
            opens_at: 0,
            closes_at: 0,
            attendance: Attendance::Unknown,
        },
        status: Status::Pending,
        title: Text::EMPTY,
        teacher: Text::EMPTY,
    };

    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    pub fn teacher(&self) -> &str {
        self.teacher.as_str()
    }
}

pub struct Timetable {
    rows: [Row; CAPACITY],
    len: usize,
    last_refresh: Option<Time>,
}

impl Default for Timetable {
    fn default() -> Self {
        Self::new()
    }
}

impl Timetable {
    pub const fn new() -> Self {
        Self {
            rows: [Row::EMPTY; CAPACITY],
            len: 0,
            last_refresh: None,
        }
    }

    pub fn last_refresh(&self) -> Option<Time> {
        self.last_refresh
    }

    /// Last published rows. Check last_refresh().day() before showing them.
    pub fn rows(&self) -> &[Row] {
        &self.rows[..self.len]
    }

    /// Update only changed fields. A failed read preserves the last snapshot,
    /// while expiration and confirmation can change without another read.
    pub fn refresh(&mut self, service: &Service<CAPACITY>, now: Time) -> bool {
        let Some(at) = service.last_refresh().filter(|t| t.day() == now.day()) else {
            return false;
        };
        let mut changed = self
            .last_refresh
            .is_none_or(|last| (last.day(), last.second()) != (at.day(), at.second()));
        self.last_refresh = Some(at);

        // Sort borrowed views only (384 bytes on RV32), never a second table.
        let mut views = [(&Row::EMPTY.course, "", "", Status::Pending); CAPACITY];
        let mut len = 0;
        for view in service.courses(now) {
            views[len] = view;
            len += 1;
        }
        views[..len].sort_unstable_by_key(|(c, ..)| (c.opens_at, c.closes_at, c.id));
        changed |= self.len != len;
        self.len = len;
        for (row, &(course, title, teacher, status)) in self.rows.iter_mut().zip(&views[..len]) {
            if row.course != *course || row.status != status {
                row.course = *course;
                row.status = status;
                changed = true;
            }
            changed |= row.title.update(title);
            changed |= row.teacher.update(teacher);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::{
        pin::pin,
        task::{Context, Poll, Waker},
    };
    use course_schedule::service::{Credentials, Failure, Stage, Step, Transport, TransportError};

    const LOGIN: &str = r#"{"STATUS":"0","result":{"id":"1","sessionId":"fixture"}}"#;
    const ROWS: &str = r#"{"STATUS":"0","result":[
        {"id":"5","classBeginTime":"2026-03-25 10:30:00","classEndTime":"2026-03-25 12:00:00","signStatus":"1","courseName":"下午课"},
        {"id":"3","classBeginTime":"2026-03-25 10:00:00","classEndTime":"2026-03-25 11:15:00","signStatus":"0","courseName":"甲"},
        {"id":"2","classBeginTime":"2026-03-25 10:00:00","classEndTime":"2026-03-25 11:00:00","signStatus":"1","courseName":"乙","teacherName":"教师"},
        {"id":"1","classBeginTime":"2026-03-25 10:00:00","classEndTime":"2026-03-25 11:00:00","signStatus":"1"}
    ]}"#;

    struct Reply(Result<&'static str, TransportError>);

    impl Transport for Reply {
        async fn exchange(
            &mut self,
            _: &[u8],
            response: &mut [u8],
        ) -> Result<usize, TransportError> {
            let body = self.0?;
            response[..body.len()].copy_from_slice(body.as_bytes());
            Ok(body.len())
        }
    }

    fn time(second: u32) -> Time {
        Time::new(20_537, second, second.into()).unwrap()
    }

    fn step(
        service: &mut Service<16>,
        now: Time,
        body: Result<&'static str, TransportError>,
    ) -> Step {
        let mut reply = Reply(body);
        let mut request = [0; 2048];
        let mut response = [0; 2048];
        let task = service.step(
            &mut reply,
            Credentials {
                username: "fixture",
                password: "fixture",
            },
            &mut request,
            &mut response,
            || Some(now),
        );
        let Poll::Ready(step) = pin!(task).poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("fixture transport always ready")
        };
        step
    }

    #[test]
    fn chronological_snapshot_changes_only_when_display_values_change() {
        let mut service = Service::new();
        let mut view = Timetable::new();
        let now = time(100);
        assert_eq!(step(&mut service, now, Ok(LOGIN)), Step::LoggedIn);
        assert!(!view.refresh(&service, now));
        assert!(view.last_refresh().is_none());
        assert!(matches!(
            step(&mut service, now, Ok(ROWS)),
            Step::Refreshed { .. }
        ));
        assert!(view.refresh(&service, now));
        assert!(!view.refresh(&service, time(101)));
        assert_eq!(view.rows().len(), 4);
        let ids = view.rows().iter().map(|r| r.course.id);
        assert!(ids.eq([1, 2, 3, 5]));
        let second = view.rows()[1];
        assert_eq!(
            (second.title(), second.teacher(), second.status),
            ("乙", "教师", Status::Confirmed)
        );
        assert_eq!(view.rows()[2].status, Status::Pending);
        assert!(view.refresh(&service, time(40500)));
        assert_eq!(view.rows()[2].status, Status::Expired);
        assert!(!view.refresh(&service, time(40501)));
        assert_eq!(view.last_refresh().unwrap().second(), 100);
    }

    #[test]
    fn failure_keeps_rows_and_sync_time_then_successful_empty_day_replaces_both() {
        let mut service = Service::new();
        let mut view = Timetable::default();
        assert_eq!(step(&mut service, time(1), Ok(LOGIN)), Step::LoggedIn);
        assert!(matches!(
            step(&mut service, time(2), Ok(ROWS)),
            Step::Refreshed { .. }
        ));
        assert!(view.refresh(&service, time(2)));
        service.disconnect();
        assert_eq!(
            step(&mut service, time(3), Err(TransportError::Dns)),
            Step::Failed(Stage::Schedule, Failure::Transport(TransportError::Dns))
        );
        assert!(view.refresh(&service, time(3)));
        assert_eq!(view.rows()[2].status, Status::AwaitingConfirmation);
        assert_eq!(view.rows()[2].title(), "甲");
        assert_eq!(view.last_refresh().unwrap().second(), 2);
        assert!(!view.refresh(&service, time(4)));
        let tomorrow = Time::new(20_538, 0, 86_400).unwrap();
        assert!(!view.refresh(&service, tomorrow));
        assert_eq!(view.rows().len(), 4);
        assert_ne!(view.last_refresh().unwrap().day(), tomorrow.day());
        assert_eq!(
            step(&mut service, tomorrow, Ok(r#"{"STATUS":"2"}"#)),
            Step::Refreshed {
                total: 0,
                confirmed: 0
            }
        );
        assert!(view.refresh(&service, tomorrow));
        assert_eq!(view.last_refresh().unwrap().day(), tomorrow.day());
        assert!(view.rows().is_empty());
        assert!(!view.refresh(&service, tomorrow));
    }
}
