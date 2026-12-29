//! Original iClass HTTP API. All paths and the authority are fixed. The
//! verification URL is a literal form value, never a URL the device follows.
use super::{
    Credentials, Failure, HOST, PORT, SESSION_ID_MAX, TransportError, validate_session_id,
};
use crate::{
    Error, format_day,
    response::{Envelope, decode},
};
use core::fmt::{self, Write};
use serde::Deserialize;
use zeroize::Zeroizing;

const LOGIN_AGENT: &str = "student_5.0.1.2_android_12_20__110000";
const API_AGENT: &str = "student_5.0.1.2_android_12_20_100000000000000_110000";
const VERIFICATION: &str = "http://iclass.ucas.edu.cn:88/ve/webservices/mobileCheck.shtml?method=mobileLogin&username=${0}&password=${1}&lx=${2}";

pub(super) struct Session {
    id: Zeroizing<[u8; 64]>,
    id_len: usize,
    token: Zeroizing<[u8; SESSION_ID_MAX]>,
    token_len: usize,
}

#[derive(Deserialize)]
struct Login<'a> {
    #[serde(rename = "STATUS")]
    status: &'a str,
    #[serde(borrow)]
    result: Option<User<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User<'a> {
    id: &'a str,
    session_id: &'a str,
}

#[derive(Deserialize)]
struct ServerTime<'a> {
    #[serde(rename = "STATUS")]
    status: &'a str,
    timestamp: Option<u64>,
}

pub(super) fn login(body: &[u8]) -> Result<Session, Error> {
    // A failed login may carry an empty string or error object instead
    // of a user. Only a successful reply must match the full user schema.
    let reply: Login<'_> = match decode(body) {
        Ok(reply) => reply,
        Err(error) => {
            return match decode::<Envelope<'_>>(body) {
                Ok(reply) if reply.status != "0" => Err(Error::ServiceStatus),
                _ => Err(error),
            };
        }
    };
    if reply.status != "0" {
        return Err(Error::ServiceStatus);
    }
    let user = reply.result.ok_or(Error::InvalidResponse)?;
    if !(1..=64).contains(&user.id.len())
        || !user
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || validate_session_id(user.session_id).is_err()
    {
        return Err(Error::InvalidResponse);
    }
    let mut session = Session {
        id: Zeroizing::new([0; 64]),
        id_len: user.id.len(),
        token: Zeroizing::new([0; SESSION_ID_MAX]),
        token_len: user.session_id.len(),
    };
    session.id[..session.id_len].copy_from_slice(user.id.as_bytes());
    session.token[..session.token_len].copy_from_slice(user.session_id.as_bytes());
    Ok(session)
}

pub(super) fn timestamp(body: &[u8]) -> Result<u64, Error> {
    let reply: ServerTime<'_> = decode(body)?;
    if reply.status != "0" {
        return Err(Error::ServiceStatus);
    }
    reply.timestamp.ok_or(Error::InvalidResponse)
}

pub(super) enum Message<'a> {
    Login(Credentials<'a>),
    Schedule(&'a Session, u32),
    Timestamp(u32),
    Submit(&'a Session, u32, u64),
}

// Encode straight into the caller's scratch region. Never duplicate a
// passphrase or a session ID in a formatted stack string.
struct Writer<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn append(&mut self, bytes: &[u8]) -> fmt::Result {
        let end = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        self.bytes
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }

    fn headers(&mut self, agent: &str) -> fmt::Result {
        write!(
            self,
            " HTTP/1.1\r\nHost: {HOST}:{PORT}\r\nUser-Agent: {agent}\r\nConnection: close\r\nAccept-Encoding: identity\r\nCache-Control: no-cache\r\n"
        )
    }

    fn authenticated(&mut self, session: &Session) -> fmt::Result {
        self.headers(API_AGENT)?;
        self.append(b"sessionId: ")?;
        self.append(&session.token[..session.token_len])?;
        self.append(b"\r\n\r\n")
    }

    fn form_value(&mut self, value: &str) -> fmt::Result {
        const HEX: &[u8] = b"0123456789ABCDEF";
        for b in value.bytes() {
            match b {
                b' ' => self.append(b"+")?,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                    self.append(&[b])?
                }
                _ => self.append(&[b'%', HEX[(b / 16) as usize], HEX[(b % 16) as usize]])?,
            }
        }
        Ok(())
    }

    fn form(&mut self, credentials: &Credentials<'_>) -> fmt::Result {
        self.append(b"phone=")?;
        self.form_value(credentials.username)?;
        self.append(b"&password=")?;
        self.form_value(credentials.password)?;
        self.append(b"&verificationType=1&verificationUrl=")?;
        self.form_value(VERIFICATION)?;
        self.append(b"&userLevel=1")
    }

    fn message(&mut self, message: Message<'_>) -> fmt::Result {
        match message {
            Message::Login(credentials) => {
                self.append(b"POST /app/user/login.action")?;
                self.headers(LOGIN_AGENT)?;
                self.append(
                    b"Content-Type: application/x-www-form-urlencoded\r\nContent-Length: ",
                )?;
                // Measure the encoded body in-place. Rewrite this suffix with
                // the byte count and body, accounting for UTF-8 expansion.
                let start = self.len;
                self.form(&credentials)?;
                let length = self.len - start;
                self.len = start;
                write!(self, "{length}\r\n\r\n")?;
                self.form(&credentials)
            }
            Message::Timestamp(nonce) => {
                write!(self, "POST /app/common/get_timestamp.do?id={nonce}")?;
                self.headers(API_AGENT)?;
                self.append(b"Content-Length: 0\r\n\r\n")
            }
            Message::Schedule(session, day) => {
                self.append(b"GET /app/course/get_stu_course_sched.action?id=")?;
                self.append(&session.id[..session.id_len])?;
                self.append(b"&dateStr=")?;
                self.append(&format_day(day).map_err(|_| fmt::Error)?)?;
                self.authenticated(session)
            }
            Message::Submit(session, id, timestamp) => {
                write!(
                    self,
                    "GET /app/course/stu_scan_sign.action?courseSchedId={id}&timestamp={timestamp}&id="
                )?;
                self.append(&session.id[..session.id_len])?;
                self.authenticated(session)
            }
        }
    }
}

impl Write for Writer<'_> {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        self.append(value.as_bytes())
    }
}

pub(super) fn encode(bytes: &mut [u8], message: Message<'_>) -> Result<usize, Failure> {
    let mut writer = Writer { bytes, len: 0 };
    writer
        .message(message)
        .map_err(|_| Failure::Transport(TransportError::Capacity))?;
    Ok(writer.len)
}
