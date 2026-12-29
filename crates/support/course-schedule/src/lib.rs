//! Heap-free scheduler for one account and one local day.
//!
//! The caller supplies trusted time, authoritative course windows and the I/O.
//! Keep the scheduler outside the network session. Call [`Scheduler::disconnect`]
//! if the session is lost, and resume polling once the link and clock are ready.
//! The first action after boot, a date change or reconnection reads server state.
#![no_std]
#![forbid(unsafe_code)]

mod fields;
mod response;
pub mod service;
pub use fields::{format_day, parse_day};

const DAY: u32 = 86_400;
const REFRESH: u64 = 3_600;
const RETRY: u64 = 60;
const TIMEOUT: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidId,
    InvalidDate,
    WrongDay,
    InvalidTime,
    InvalidWindow(u32),
    DuplicateId(u32),
    Capacity,
    StaleRequest,
    WrongResponse,
    InvalidResponse,
    ServiceStatus,
}

/// Time in the timetable's time zone. Only intervals use the monotonic clock.
#[derive(Clone, Copy, Debug)]
pub struct Time {
    day: u32,
    second: u32,
    uptime_s: u64,
}

impl Time {
    /// Local days since 1970-01-01 (UTC+8).
    pub const fn day(self) -> u32 {
        self.day
    }

    /// Seconds since local midnight.
    pub const fn second(self) -> u32 {
        self.second
    }

    /// `day` counts local days since 1970-01-01 (UTC+8), as returned by
    /// [`parse_day`]. `second` counts from local midnight.
    pub fn new(day: u32, second: u32, uptime_s: u64) -> Result<Self, Error> {
        if day >= fields::DAY_LIMIT {
            return Err(Error::InvalidDate);
        }
        if second >= DAY {
            return Err(Error::InvalidTime);
        }
        Ok(Self {
            day,
            second,
            uptime_s,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attendance {
    Confirmed,
    /// Only an explicit negative from the server permits submission.
    Unsigned,
    Unknown,
}

/// Course instance ID and its authorized half-open window, in local seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Course {
    pub id: u32,
    pub opens_at: u32,
    pub closes_at: u32,
    pub attendance: Attendance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    InFlight,
    AwaitingConfirmation,
    RetryScheduled,
    Confirmed,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Refresh,
    Submit(u32),
}

/// Return this token with the response. Late and duplicate completions are ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub day: u32,
    pub action: Action,
    sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Start(Request),
    /// Poll earlier on completion, link changes or clock corrections.
    WaitSeconds(u32),
}

#[derive(Clone, Copy, Debug)]
pub enum Response<'a> {
    /// A complete, validated response for the requested day. An API or decode
    /// error must be reported as a failure, never as an empty snapshot.
    Schedule(&'a [Course]),
    Confirmed,
    /// A failed read or a submission known to have had no effect.
    Retry,
    /// The request may have reached the server. Verify before retrying.
    Unknown,
}

#[derive(Clone, Copy)]
struct Entry {
    course: Course,
    retry_at: u64,
}

pub struct Scheduler<const N: usize> {
    day: Option<u32>,
    entries: [Option<Entry>; N],
    active: Option<(Request, u64)>,
    sequence: u64,
    refresh_at: u64,
    require_refresh: bool,
}

impl<const N: usize> Default for Scheduler<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Scheduler<N> {
    pub const fn new() -> Self {
        Self {
            day: None,
            entries: [None; N],
            active: None,
            sequence: 0,
            refresh_at: 0,
            require_refresh: true,
        }
    }

    fn entry(&self, id: u32) -> Option<&Entry> {
        self.entries.iter().flatten().find(|e| e.course.id == id)
    }

    fn entry_mut(&mut self, id: u32) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .flatten()
            .find(|e| e.course.id == id)
    }

    pub fn status(&self, now: Time, id: u32) -> Option<Status> {
        if self.day != Some(now.day) {
            return None;
        }
        Some(self.entry_status(now, self.entry(id)?))
    }

    fn entry_status(&self, now: Time, entry: &Entry) -> Status {
        if entry.course.attendance == Attendance::Confirmed {
            Status::Confirmed
        } else if self
            .active
            .is_some_and(|(r, _)| r.action == Action::Submit(entry.course.id))
        {
            Status::InFlight
        } else if now.second >= entry.course.closes_at {
            Status::Expired
        } else if self.require_refresh || entry.course.attendance == Attendance::Unknown {
            Status::AwaitingConfirmation
        } else if entry.retry_at > now.uptime_s {
            Status::RetryScheduled
        } else {
            Status::Pending
        }
    }

    // Replace the entire snapshot atomically. A reordered or lagging response
    // must not reset the retry budget or undo a confirmed result.
    fn merge(&mut self, now: Time, courses: &[Course]) -> Result<(), Error> {
        self.refresh_at = now.uptime_s.saturating_add(RETRY);
        if courses.len() > N {
            return Err(Error::Capacity);
        }
        let mut next = [None; N];
        for (i, mut course) in courses.iter().copied().enumerate() {
            if course.opens_at >= course.closes_at || course.closes_at > DAY {
                return Err(Error::InvalidWindow(course.id));
            }
            if courses[..i].iter().any(|c| c.id == course.id) {
                return Err(Error::DuplicateId(course.id));
            }
            let mut retry_at = 0;
            if let Some(previous) = self.entry(course.id) {
                retry_at = previous.retry_at;
                if previous.course.attendance == Attendance::Confirmed {
                    course.attendance = Attendance::Confirmed;
                }
            }
            next[i] = Some(Entry { course, retry_at });
        }
        self.entries = next;
        self.require_refresh = false;
        if !self
            .entries
            .iter()
            .flatten()
            .any(|e| e.course.attendance == Attendance::Unknown && e.course.closes_at > now.second)
        {
            self.refresh_at = now.uptime_s.saturating_add(REFRESH);
        }
        Ok(())
    }

    fn submitted(&mut self, now: Time, id: u32, status: Attendance) {
        if let Some(entry) = self.entry_mut(id) {
            entry.course.attendance = status;
            entry.retry_at = now.uptime_s.saturating_add(RETRY);
            if status == Attendance::Unknown {
                self.refresh_at = now.uptime_s;
            }
        }
    }

    fn cancel_active(&mut self, now: Time) {
        if let Some((request, _)) = self.active.take() {
            match request.action {
                Action::Refresh => self.refresh_at = now.uptime_s.saturating_add(RETRY),
                Action::Submit(id) => self.submitted(now, id, Attendance::Unknown),
            }
        }
    }

    fn advance(&mut self, now: Time) {
        if self.day != Some(now.day) {
            self.day = Some(now.day);
            self.entries.fill(None);
            self.active = None;
            self.refresh_at = 0;
            self.require_refresh = true;
        } else if self
            .active
            .is_some_and(|(_, deadline)| deadline <= now.uptime_s)
        {
            self.cancel_active(now);
        }
    }

    /// Cancel I/O before dropping the link. This also invalidates its request token.
    pub fn disconnect(&mut self, now: Time) {
        self.advance(now);
        self.cancel_active(now);
        if !self.require_refresh {
            self.refresh_at = now.uptime_s;
        }
        self.require_refresh = true;
    }

    /// Reserve at most one request. Use the earliest closing eligible window first.
    pub fn poll(&mut self, now: Time) -> Poll {
        self.advance(now);
        let midnight = u64::from(DAY - now.second);
        if let Some((_, deadline)) = self.active {
            return Poll::WaitSeconds(midnight.min(deadline - now.uptime_s) as u32);
        }
        let mut wait = midnight.min(self.refresh_at.saturating_sub(now.uptime_s));
        let mut due: Option<&Course> = None;
        if !self.require_refresh {
            for entry in self.entries.iter().flatten() {
                let course = &entry.course;
                if course.attendance != Attendance::Unsigned || now.second >= course.closes_at {
                    continue;
                }
                let delay = u64::from(course.opens_at.saturating_sub(now.second))
                    .max(entry.retry_at.saturating_sub(now.uptime_s));
                if delay == 0 && due.is_none_or(|c| course.closes_at < c.closes_at) {
                    due = Some(course);
                }
                wait = wait
                    .min(delay)
                    .min(u64::from(course.closes_at - now.second));
            }
        }
        if wait > 0 {
            return Poll::WaitSeconds(wait as u32);
        }
        let action = due.map_or(Action::Refresh, |c| Action::Submit(c.id));
        self.sequence = self.sequence.wrapping_add(1);
        let request = Request {
            day: now.day,
            action,
            sequence: self.sequence,
        };
        self.active = Some((request, now.uptime_s.saturating_add(TIMEOUT)));
        Poll::Start(request)
    }

    /// Record a response exactly once. An invalid snapshot keeps the previous
    /// timetable intact and schedules a later refresh.
    pub fn finish(
        &mut self,
        now: Time,
        request: Request,
        response: Response<'_>,
    ) -> Result<(), Error> {
        if self.active.map(|(r, _)| r) != Some(request) {
            return Err(Error::StaleRequest);
        }
        // A delayed callback with a stale time sample must never roll the
        // scheduler back to yesterday or expire its replacement request.
        self.advance(now);
        if self.active.is_none() {
            return Err(Error::StaleRequest);
        }
        match (request.action, response) {
            (Action::Refresh, Response::Schedule(courses)) => {
                self.active = None;
                return self.merge(now, courses);
            }
            (Action::Submit(id), Response::Confirmed) => {
                self.submitted(now, id, Attendance::Confirmed);
            }
            (Action::Submit(id), Response::Retry) => {
                self.submitted(now, id, Attendance::Unsigned);
            }
            (Action::Refresh, Response::Retry) | (_, Response::Unknown) => self.cancel_active(now),
            _ => return Err(Error::WrongResponse),
        }
        self.active = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
