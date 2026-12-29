//! Read-only iClass checks using the Mini's TLS, HTTP and wire format.
//! The only thread that can outlive the deadline resolves a fixed public name.
use std::{
    io::{Read as _, Write as _},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    pin::pin,
    sync::mpsc,
    task::{Context, Poll, Waker},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use course_schedule::service::{
    self, Credentials, Failure, HOST, PORT, SessionIdError, Stage, Transport, TransportError,
};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use miette::{Result, miette};
use network::http;
use serde::Deserialize;
use serde_json::value::RawValue;
use zeroize::Zeroizing;

mod rejection;
use rejection::Rejection;

const TIMEOUT: Duration = Duration::from_secs(12);

fn remaining(until: Instant) -> Result<Duration, TransportError> {
    until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(TransportError::Timeout)
}

fn resolve(until: Instant) -> Result<SocketAddr, TransportError> {
    // getaddrinfo has no portable deadline. Never give this worker account data.
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let ip = (HOST, PORT)
                .to_socket_addrs()
                .ok()
                .and_then(|mut ips| ips.find(SocketAddr::is_ipv4));
            let _ = tx.send(ip);
        })
        .map_err(|_| TransportError::Dns)?;
    rx.recv_timeout(remaining(until)?)
        .map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => TransportError::Timeout,
            mpsc::RecvTimeoutError::Disconnected => TransportError::Dns,
        })?
        .ok_or(TransportError::Dns)
}

// Use blocking host sockets behind embedded-io-async. Each call gets only the
// unspent part of the original deadline, including on fragmented responses.
struct Socket {
    stream: TcpStream,
    until: Instant,
}

impl ErrorType for Socket {
    type Error = ErrorKind;
}

impl Read for Socket {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, ErrorKind> {
        let left = remaining(self.until).map_err(|_| ErrorKind::TimedOut)?;
        self.stream
            .set_read_timeout(Some(left))
            .and_then(|()| self.stream.read(out))
            .map_err(|_| ErrorKind::Other)
    }
}

impl Write for Socket {
    async fn write(&mut self, input: &[u8]) -> Result<usize, ErrorKind> {
        let left = remaining(self.until).map_err(|_| ErrorKind::TimedOut)?;
        self.stream
            .set_write_timeout(Some(left))
            .and_then(|()| self.stream.write(input))
            .map_err(|_| ErrorKind::Other)
    }

    async fn flush(&mut self) -> Result<(), ErrorKind> {
        self.stream.flush().map_err(|_| ErrorKind::Other)
    }
}

#[derive(Default)]
struct Https {
    stage: &'static str,
    login_issue: Option<&'static str>,
    rejection: Rejection,
}

// Inspect just the shape of the authenticated reply before the shared
// scratch space is wiped. Never keep values, JSON snippets or parser errors.
fn login_issue(body: &[u8]) -> &'static str {
    #[derive(Deserialize)]
    struct Reply<'a> {
        #[serde(borrow, rename = "STATUS")]
        status: Option<&'a RawValue>,
        #[serde(borrow)]
        result: Option<&'a RawValue>,
    }
    #[derive(Deserialize)]
    struct User<'a> {
        #[serde(borrow)]
        id: Option<&'a RawValue>,
        #[serde(borrow, rename = "sessionId")]
        session: Option<&'a RawValue>,
    }
    if body.is_empty() {
        return "empty body";
    }
    if body.starts_with(b"\xef\xbb\xbf") {
        return "UTF-8 BOM";
    }
    let text = body.trim_ascii();
    if text.starts_with(b"<") {
        return "HTML/XML instead of JSON";
    }
    if !text.starts_with(b"{") {
        return "expected JSON object";
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(text) else {
        return "malformed JSON or duplicate fields";
    };
    match reply.status.map(RawValue::get) {
        None => return "STATUS missing or null",
        Some("\"0\"") => (),
        Some("0") => return "STATUS is numeric zero",
        Some(s) if s.starts_with('"') => return "STATUS is not success",
        Some(_) => return "STATUS has unexpected type",
    }
    let Some(result) = reply.result else {
        return "result missing or null";
    };
    if !result.get().starts_with('{') {
        return "result is not an object";
    }
    let Ok(user) = serde_json::from_str::<User>(result.get()) else {
        return "duplicate or malformed result fields";
    };
    let Some(id) = user.id.map(RawValue::get) else {
        return "result.id missing or null";
    };
    if id.bytes().all(|b| b.is_ascii_digit()) {
        return "result.id is numeric";
    }
    let Ok(id) = serde_json::from_str::<&str>(id) else {
        return "result.id is escaped or not a string";
    };
    if !(1..=64).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return "result.id length or characters";
    }
    let Some(session) = user.session else {
        return "result.sessionId missing or null";
    };
    let Ok(token) = serde_json::from_str::<&str>(session.get()) else {
        return "result.sessionId is escaped or not a string";
    };
    match service::validate_session_id(token) {
        Err(SessionIdError::Empty) => "result.sessionId is empty",
        Err(SessionIdError::TooLong) => "result.sessionId exceeds the Mini's storage limit",
        Err(SessionIdError::InvalidCharacter) => "result.sessionId contains unsupported characters",
        Ok(()) => "expected login fields present; check nesting or JSON decoder",
    }
}

impl Transport for Https {
    async fn exchange(
        &mut self,
        request: &[u8],
        response: &mut [u8],
    ) -> Result<usize, TransportError> {
        let until = Instant::now() + TIMEOUT;
        self.stage = "DNS";
        let addr = resolve(until)?;
        self.stage = "TCP";
        let result = TcpStream::connect_timeout(&addr, remaining(until)?);
        remaining(until)?;
        let stream = result.map_err(|_| TransportError::Connect)?;
        self.stage = "TLS";
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| TransportError::Tls)?;
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *seed).map_err(|_| TransportError::Tls)?;
        let mut storage = Zeroizing::new(vec![0; p4_tls::STORAGE]);
        let socket = Socket { stream, until };
        let result =
            p4_tls::Connection::connect(socket, &mut storage, HOST, now.as_secs(), &seed).await;
        drop(seed);
        remaining(until)?;
        let mut tls = result.map_err(|error| {
            eprintln!("TLS {error:?}");
            match error {
                p4_tls::Error::Io => TransportError::Handshake,
                _ => TransportError::Tls,
            }
        })?;
        self.stage = "HTTP";
        let result = http::exchange(&mut tls, request, response).await;
        remaining(until)?;
        let length = result.map_err(|error| match error {
            http::Error::Status(code) => TransportError::HttpStatus(code),
            http::Error::BodyTooLong => TransportError::Capacity,
            _ => {
                eprintln!("HTTP {error:?}");
                TransportError::Http
            }
        })?;
        self.stage = "response";
        self.rejection = Rejection::read(&response[..length]);
        if request.starts_with(b"POST /app/user/login.action ") {
            self.login_issue = Some(login_issue(&response[..length]));
        }
        Ok(length)
    }
}

fn diagnostic(transport: &Https, stage: Stage, failure: Failure) -> miette::Report {
    let operation = match stage {
        Stage::Login => "login",
        Stage::Schedule => "schedule",
        Stage::Timestamp => "timestamp",
        Stage::Submit => "submission",
    };
    match failure {
        Failure::Transport(error) => miette!(
            "iClass {operation} failed at {} ({error:?})",
            transport.stage
        ),
        Failure::Response(course_schedule::Error::ServiceStatus) => {
            miette!("iClass {operation} rejected ({})", transport.rejection)
        }
        Failure::Response(course_schedule::Error::InvalidResponse)
            if stage == Stage::Login
                && let Some(issue) = transport.login_issue =>
        {
            miette!("invalid iClass login response ({issue})")
        }
        // Never print response fields, even for unexpectedly typed errors.
        Failure::Response(_) => miette!("invalid iClass {operation} response format"),
        Failure::Credentials => miette!("invalid credential format"),
        Failure::Clock | Failure::Window => miette!("invalid time"),
    }
}

fn local_day(now: SystemTime) -> Result<u32> {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| miette!("invalid host time"))?
        .as_secs();
    let day = (secs + 8 * 3600) / 86400;
    let day = u32::try_from(day).map_err(|_| miette!("invalid host date"))?;
    course_schedule::format_day(day).map_err(|_| miette!("invalid host date"))?;
    Ok(day)
}

pub(crate) fn run(login: bool, schedule: bool) -> Result<()> {
    let account = if login || schedule {
        eprintln!("Use a trusted terminal. This sends one login to {HOST} over HTTPS.");
        if schedule {
            eprintln!(
                "Reads today's timetable once. No attendance submission or timetable output."
            );
        }
        Some(super::mini_course::prompt()?)
    } else {
        None
    };
    let credentials = account.as_ref().map(|account| Credentials {
        username: account.username(),
        password: account.password(),
    });
    let mut request = Zeroizing::new(vec![0; 2048]);
    let mut response = Zeroizing::new(vec![0; 32 * 1024]);
    let mut transport = Https {
        stage: "request",
        ..Https::default()
    };
    // The host adapter completes every operation synchronously. A pending
    // future would be a programming error, never a reason to replay login.
    let day = schedule.then(|| local_day(SystemTime::now())).transpose()?;
    let result = {
        let mut check = pin!(async {
            if let Some(day) = day {
                let credentials = credentials.ok_or((Stage::Login, Failure::Credentials))?;
                return service::check_schedule(
                    &mut transport,
                    credentials,
                    day,
                    &mut request,
                    &mut response,
                )
                .await;
            }
            service::check(&mut transport, credentials, &mut request, &mut response)
                .await
                .map_err(|error| {
                    (
                        if login {
                            Stage::Login
                        } else {
                            Stage::Timestamp
                        },
                        error,
                    )
                })
        });
        check.as_mut().poll(&mut Context::from_waker(Waker::noop()))
    };
    drop(account);
    match result {
        Poll::Ready(Ok(())) => {
            let operation = if schedule {
                "login + schedule"
            } else if login {
                "login"
            } else {
                "timestamp"
            };
            println!("iClass {operation} OK (host HTTPS)");
            Ok(())
        }
        Poll::Ready(Err((Stage::Schedule, failure))) => {
            Err(diagnostic(&transport, Stage::Schedule, failure)
                .wrap_err("iClass login OK, schedule check failed"))
        }
        Poll::Ready(Err((stage, failure))) => Err(diagnostic(&transport, stage, failure)),
        Poll::Pending => Err(miette!("unexpected suspension in host HTTPS check")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timetable_date_uses_utc_plus_eight_at_midnight() {
        let midnight = UNIX_EPOCH + Duration::from_secs(1774368000);
        assert_eq!(
            course_schedule::format_day(local_day(midnight).unwrap()).unwrap(),
            *b"20260325"
        );
        assert_eq!(
            course_schedule::format_day(local_day(midnight - Duration::from_secs(1)).unwrap())
                .unwrap(),
            *b"20260324"
        );
    }

    #[test]
    fn expired_budget_never_produces_an_unbounded_socket_timeout() {
        assert_eq!(remaining(Instant::now()), Err(TransportError::Timeout));
    }

    #[test]
    fn login_diagnostics_return_only_static_field_descriptions() {
        for (body, expected) in [
            ("", "empty body"),
            (
                " <html>private@example.com</html>",
                "HTML/XML instead of JSON",
            ),
            (r#"{"STATUS":0}"#, "STATUS is numeric zero"),
            (r#"{"STATUS":"0","result":null}"#, "result missing or null"),
            (
                r#"{"STATUS":"0","result":{"id":12345}}"#,
                "result.id is numeric",
            ),
            (
                r#"{"STATUS":"0","result":{"id":"private@example.com"}}"#,
                "result.id length or characters",
            ),
            (
                r#"{"STATUS":"0","result":{"id":"12345","sessionId":""}}"#,
                "result.sessionId is empty",
            ),
            (
                r#"{"STATUS":"0","result":{"id":"12345","sessionId":"0123456789ABCDEFghijklMNOPQRST:X"}}"#,
                "result.sessionId contains unsupported characters",
            ),
        ] {
            assert_eq!(login_issue(body.as_bytes()), expected);
        }
    }

    #[test]
    fn diagnostics_allow_status_codes_but_no_response_fields() {
        let transport = Https {
            stage: "HTTP",
            rejection: Rejection::read(
                br#"{"STATUS":"3","ERRCODE":"102","ERRMSG":"private@example.com"}"#,
            ),
            ..Https::default()
        };
        let error = diagnostic(
            &transport,
            Stage::Login,
            Failure::Transport(TransportError::HttpStatus(503)),
        );
        assert!(error.to_string().contains("503"));
        for (stage, operation) in [(Stage::Login, "login"), (Stage::Schedule, "schedule")] {
            let error = diagnostic(
                &transport,
                stage,
                Failure::Response(course_schedule::Error::ServiceStatus),
            );
            let text = error.to_string();
            assert!(
                text.contains(operation)
                    && text.contains("STATUS=3")
                    && text.contains("ERRCODE=102")
            );
            assert!(!text.contains("private"));
        }
        let error = diagnostic(
            &transport,
            Stage::Schedule,
            Failure::Response(course_schedule::Error::DuplicateId(234567)),
        );
        assert!(!error.to_string().contains("234567"));
    }
}
