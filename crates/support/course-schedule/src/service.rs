//! One account's iClass session and scheduler. Keep this value alive across
//! wireless reconnects. The caller owns the endpoint-authenticated transport,
//! credentials, shared scratch memory and time source.
use crate::{
    Action, Attendance, Course, DAY, Error, Poll, RETRY, Response, Scheduler, Status, Time,
};
use wire::{Message, Session};
use zeroize::Zeroize;

mod display;
#[cfg(test)]
mod tests;
mod wire;

pub const HOST: &str = "iclass.ucas.edu.cn";
pub const PORT: u16 = 8181;
/// A local storage bound, independent of the server's token format. Even at
/// this limit the longest authenticated request fits in the Mini's 2 KiB.
pub const SESSION_ID_MAX: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionIdError {
    Empty,
    TooLong,
    InvalidCharacter,
}

/// Shared by the firmware parser and the host's redacted diagnostics.
pub fn validate_session_id(token: &str) -> Result<(), SessionIdError> {
    if token.is_empty() {
        return Err(SessionIdError::Empty);
    }
    if token.len() > SESSION_ID_MAX {
        return Err(SessionIdError::TooLong);
    }
    // An opaque header value may include base64 padding or a route suffix.
    // Reject whitespace, controls, JSON escapes and header separators.
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err(SessionIdError::InvalidCharacter);
    }
    Ok(())
}

const DENIED_RETRY: u64 = 900;
const TIME_OFFSET_MS: u64 = 3_000;
const MAX_SKEW_S: u64 = 120;

pub struct Credentials<'a> {
    pub username: &'a str,
    pub password: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Unauthorized,
    Dns,
    Connect,
    Handshake,
    Network,
    Timeout,
    Tls,
    Http,
    HttpStatus(u16),
    Capacity,
}

/// One authenticated HTTPS exchange with [HOST] and [PORT], only accepting a
/// complete HTTP success body. No redirects, caching, replay or implicit retry.
/// The transport must enforce its own deadline and erase its plaintext buffers.
#[allow(async_fn_in_trait)]
pub trait Transport {
    async fn exchange(
        &mut self,
        request: &[u8],
        response: &mut [u8],
    ) -> Result<usize, TransportError>;

    /// For a submission, also bound the entire exchange by the remaining
    /// window. Override when the transport negotiates TLS on demand.
    async fn exchange_before(
        &mut self,
        request: &[u8],
        response: &mut [u8],
        _timeout_s: u32,
    ) -> Result<usize, TransportError> {
        self.exchange(request, response).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Login,
    Schedule,
    Timestamp,
    Submit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transport(TransportError),
    Response(Error),
    Clock,
    Window,
    Credentials,
}

/// Safe to log. All variants except Wait can be followed immediately by
/// another step. A wait is interruptible by reconnection or a time correction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait(u32),
    LoggedIn,
    Refreshed { total: usize, confirmed: usize },
    Confirmed,
    Failed(Stage, Failure),
}

struct Buffers<'a> {
    request: &'a mut [u8],
    response: &'a mut [u8],
}

impl Drop for Buffers<'_> {
    fn drop(&mut self) {
        self.request.zeroize();
        self.response.zeroize();
    }
}

impl Buffers<'_> {
    async fn authenticate(
        &mut self,
        transport: &mut impl Transport,
        credentials: Credentials<'_>,
    ) -> Result<Session, Failure> {
        if credentials.username.is_empty() || credentials.password.is_empty() {
            return Err(Failure::Credentials);
        }
        let body = self
            .send(transport, Message::Login(credentials), None)
            .await?;
        wire::login(body).map_err(Failure::Response)
    }

    async fn send(
        &mut self,
        transport: &mut impl Transport,
        message: Message<'_>,
        deadline: Option<u32>,
    ) -> Result<&[u8], Failure> {
        let n = wire::encode(self.request, message)?;
        let request = &self.request[..n];
        let len = match deadline {
            Some(s) => transport.exchange_before(request, self.response, s).await,
            None => transport.exchange(request, self.response).await,
        }
        .map_err(Failure::Transport)?;
        self.response
            .get(..len)
            .ok_or(Failure::Transport(TransportError::Capacity))
    }
}

/// Perform one diagnostic exchange without starting the scheduler. With no
/// credentials only the server time is queried. Never retain a login session.
pub async fn check(
    transport: &mut impl Transport,
    credentials: Option<Credentials<'_>>,
    request: &mut [u8],
    response: &mut [u8],
) -> Result<(), Failure> {
    let mut io = Buffers { request, response };
    if let Some(credentials) = credentials {
        io.authenticate(transport, credentials).await?;
    } else {
        let body = io.send(transport, Message::Timestamp(0), None).await?;
        wire::timestamp(body).map_err(Failure::Response)?;
    }
    Ok(())
}

/// Verify a newly issued session with one read of the given UTC+8 day.
/// Never poll for work, submit attendance or retain the timetable.
pub async fn check_schedule(
    transport: &mut impl Transport,
    credentials: Credentials<'_>,
    day: u32,
    request: &mut [u8],
    response: &mut [u8],
) -> Result<(), (Stage, Failure)> {
    let session = Buffers { request, response }
        .authenticate(transport, credentials)
        .await
        .map_err(|error| (Stage::Login, error))?;
    let mut io = Buffers { request, response };
    let body = io
        .send(transport, Message::Schedule(&session, day), None)
        .await
        .map_err(|error| (Stage::Schedule, error))?;
    crate::response::schedule::<16>(body, day)
        // Apply the Mini's whole-snapshot checks (including duplicate IDs).
        // The temporary scheduler's refresh deadlines are discarded.
        .and_then(|rows| Scheduler::<16>::new().merge(Time::new(day, 0, 0)?, &rows))
        .map_err(|error| (Stage::Schedule, Failure::Response(error)))
}

enum Timing {
    Ready { timestamp: u64, timeout: u32 },
    Early(u32),
}

pub struct Service<const N: usize> {
    scheduler: Scheduler<N>,
    labels: [display::Labels; N],
    last_refresh: Option<Time>,
    session: Option<Session>,
    last: Option<Time>,
    login_at: u64,
    on_stage: Option<fn(Stage, &Self)>,
}

impl<const N: usize> Default for Service<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Service<N> {
    pub const fn new() -> Self {
        Self {
            scheduler: Scheduler::new(),
            labels: [const { display::Labels::new() }; N],
            last_refresh: None,
            session: None,
            last: None,
            login_at: 0,
            on_stage: None,
        }
    }

    /// Last successful timetable read, including an empty day. Compare its
    /// day with the current day before treating an empty iterator as no class.
    pub fn last_refresh(&self) -> Option<Time> {
        self.last_refresh
    }

    /// Today's rows in server order, with live scheduler status. Missing or
    /// unusable course and teacher names are represented by empty strings.
    pub fn courses(&self, now: Time) -> impl Iterator<Item = (&Course, &str, &str, Status)> {
        let entries = if self.scheduler.day == Some(now.day) {
            self.scheduler.entries.as_slice()
        } else {
            &[]
        };
        entries
            .iter()
            .flatten()
            .zip(&self.labels)
            .map(move |(entry, labels)| {
                (
                    &entry.course,
                    labels.course.trim(),
                    labels.teacher.trim(),
                    self.scheduler.entry_status(now, entry),
                )
            })
    }

    /// Observe the selected course's in-flight state before awaiting I/O.
    /// The callback must not block or initiate another exchange.
    pub fn on_stage(&mut self, notify: fn(Stage, &Self)) {
        self.on_stage = Some(notify);
    }

    fn report(&self, stage: Stage) {
        if let Some(notify) = self.on_stage {
            notify(stage, self);
        }
    }

    /// Cancel an in-flight action and force a read before any further write.
    /// Keep a healthy session through ordinary Wi-Fi and DHCP changes.
    pub fn disconnect(&mut self) {
        if let Some(now) = self.last.take() {
            self.scheduler.disconnect(now);
        }
    }

    async fn login(
        &mut self,
        now: Time,
        credentials: Credentials<'_>,
        transport: &mut impl Transport,
        mut io: Buffers<'_>,
    ) -> Step {
        // Reserve the next attempt before awaiting I/O, including cancellation.
        self.login_at = now.uptime_s.saturating_add(RETRY);
        self.report(Stage::Login);
        match io.authenticate(transport, credentials).await {
            Ok(session) => {
                self.session = Some(session);
                Step::LoggedIn
            }
            Err(failure) => {
                if matches!(
                    failure,
                    Failure::Transport(TransportError::Unauthorized)
                        | Failure::Response(_)
                        | Failure::Credentials
                ) {
                    self.login_at = now.uptime_s.saturating_add(DENIED_RETRY);
                }
                Step::Failed(Stage::Login, failure)
            }
        }
    }

    fn failure(&mut self, stage: Stage, failure: Failure) -> Step {
        // Preserve the session on transient I/O failures. The API also
        // signals an expired session in a successful HTTP timetable reply.
        if failure == Failure::Transport(TransportError::Unauthorized)
            || (stage == Stage::Schedule && failure == Failure::Response(Error::ServiceStatus))
        {
            self.session = None;
            self.disconnect();
        }
        Step::Failed(stage, failure)
    }

    // The timestamp and submission services have different clocks. Apply the
    // same three-second offset as the original client, then check both the
    // corrected time and the freshly sampled local clock against the window.
    fn submission(&self, now: Time, id: u32, timestamp: u64) -> Result<Timing, Failure> {
        let Some((request, deadline)) = self.scheduler.active else {
            return Err(Failure::Window);
        };
        let timestamp = timestamp
            .checked_sub(TIME_OFFSET_MS)
            .ok_or(Failure::Clock)?;
        let server = timestamp / 1_000 + 8 * 3600;
        let local = u64::from(now.day) * u64::from(DAY) + u64::from(now.second);
        if request.day != now.day
            || server / u64::from(DAY) != u64::from(now.day)
            || server.abs_diff(local) > MAX_SKEW_S
        {
            return Err(Failure::Clock);
        }
        let course = self.scheduler.entry(id).ok_or(Failure::Window)?.course;
        let server_second = (server % u64::from(DAY)) as u32;
        let window = course.opens_at..course.closes_at;
        if now.uptime_s >= deadline || !window.contains(&now.second) {
            return Err(Failure::Window);
        }
        // The offset can put an otherwise fresh sample just ahead of the
        // opening. Recheck when it opens instead of missing the first minute.
        let early = course.opens_at.saturating_sub(server_second);
        if (1..=TIME_OFFSET_MS / 1000).contains(&u64::from(early)) {
            return Ok(Timing::Early(early));
        }
        if !window.contains(&server_second) {
            return Err(Failure::Window);
        }
        let remaining = course.closes_at - now.second.max(server_second);
        let timeout = u64::from(remaining).min(deadline - now.uptime_s);
        Ok(Timing::Ready {
            timestamp,
            timeout: timeout as u32,
        })
    }

    /// Run a login, one timetable read, or a server time check followed by a
    /// submission. Use a separate Service per account and always pass that
    /// account's credentials. Call disconnect when abandoning a network lease.
    /// Scratch slices are wiped on return or cancellation of an exchange.
    pub async fn step(
        &mut self,
        transport: &mut impl Transport,
        credentials: Credentials<'_>,
        request: &mut [u8],
        response: &mut [u8],
        mut clock: impl FnMut() -> Option<Time>,
    ) -> Step {
        // A previous step may have been dropped while the transport waited.
        if self.scheduler.active.is_some() {
            self.disconnect();
        }
        let Some(now) = clock() else {
            self.disconnect();
            return Step::Wait(1);
        };
        self.last = Some(now);
        let Some(session) = self.session.as_ref() else {
            if now.uptime_s < self.login_at {
                return Step::Wait((self.login_at - now.uptime_s).min(DENIED_RETRY) as u32);
            }
            return self
                .login(now, credentials, transport, Buffers { request, response })
                .await;
        };
        let work = match self.scheduler.poll(now) {
            Poll::WaitSeconds(seconds) => return Step::Wait(seconds),
            Poll::Start(work) => work,
        };
        let mut io = Buffers { request, response };
        let (stage, result) = match work.action {
            Action::Refresh => {
                self.report(Stage::Schedule);
                (
                    Stage::Schedule,
                    io.send(transport, Message::Schedule(session, work.day), None)
                        .await,
                )
            }
            Action::Submit(id) => {
                // Cache buster, not a secret. The monotonic sequence remains
                // distinct even when two courses have the same opening time.
                let nonce = ((work.sequence.wrapping_add(now.uptime_s)) % 1_000_000) as u32;
                self.report(Stage::Timestamp);
                let stamp = io
                    .send(transport, Message::Timestamp(nonce), None)
                    .await
                    .and_then(|body| wire::timestamp(body).map_err(Failure::Response));
                let Some(current) = clock() else {
                    self.disconnect();
                    return Step::Failed(Stage::Timestamp, Failure::Clock);
                };
                self.last = Some(current);
                let (timestamp, timeout) =
                    match stamp.and_then(|ms| self.submission(current, id, ms)) {
                        Ok(Timing::Ready { timestamp, timeout }) => (timestamp, timeout),
                        Ok(Timing::Early(delay)) => {
                            // No submission was made. Keep the other courses'
                            // timers intact and bound a premature re-poll too.
                            self.scheduler.active = None;
                            if let Some(entry) = self.scheduler.entry_mut(id) {
                                entry.retry_at = current.uptime_s.saturating_add(delay.into());
                            }
                            return Step::Wait(delay);
                        }
                        Err(failure) => {
                            // No write has been issued yet.
                            let _ = self.scheduler.finish(current, work, Response::Retry);
                            return self.failure(Stage::Timestamp, failure);
                        }
                    };
                self.report(Stage::Submit);
                (
                    Stage::Submit,
                    io.send(
                        transport,
                        Message::Submit(session, id, timestamp),
                        Some(timeout),
                    )
                    .await,
                )
            }
        };
        let Some(end) = clock() else {
            self.disconnect();
            return Step::Failed(stage, Failure::Clock);
        };
        self.last = Some(end);
        let body = match result {
            Ok(body) => body,
            Err(failure) => {
                let _ = self.scheduler.finish(end, work, Response::Unknown);
                return self.failure(stage, failure);
            }
        };
        if let Err(error) = self.scheduler.finish_json(end, work, body) {
            return self.failure(stage, Failure::Response(error));
        }
        match work.action {
            Action::Submit(_) => Step::Confirmed,
            Action::Refresh => {
                self.last_refresh = Some(end);
                display::replace(&mut self.labels, body);
                let rows = self.scheduler.entries.iter().flatten();
                let total = rows.clone().count();
                let confirmed = rows
                    .filter(|row| row.course.attendance == Attendance::Confirmed)
                    .count();
                Step::Refreshed { total, confirmed }
            }
        }
    }
}
