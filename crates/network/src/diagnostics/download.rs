//! One bounded, non-retrying HTTP transfer. The payload is counted, not stored.
use super::http_status;
use crate::{IoError, Network};
use core::net::Ipv4Addr;

const MAX_BYTES: u32 = 16 * 1024 * 1024;
const DEADLINE_MS: u64 = 90_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Download {
    pub bytes: u32,
    /// From the start of TCP connect through the last body byte, excluding DNS.
    pub elapsed_ms: u64,
    /// TCP establishment, including any local ARP and scheduling delays.
    pub connect_ms: u64,
}

impl Download {
    /// Decimal kilobits per second, at millisecond clock resolution.
    pub fn kbps(self) -> u64 {
        u64::from(self.bytes) * 8 / self.elapsed_ms.max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadError {
    InvalidTarget,
    Dns(IoError),
    Connect(IoError),
    Send(IoError),
    Receive(IoError),
    HeadersTooLong,
    InvalidHeader,
    Status(u16),
    UnsupportedEncoding,
    InvalidLength,
    UnexpectedEof {
        received: u32,
        expected: Option<u32>,
    },
}

/// HTTP/1.x GET on an online stack. DNS, connect and all I/O share one 90 s
/// deadline. Only a 200 response with a single length (1 byte to 16 MiB) counts.
pub async fn download(
    net: &Network<'_>,
    host: &str,
    port: u16,
    path: &str,
) -> Result<Download, DownloadError> {
    use DownloadError::*;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || port == 0
        || !path.starts_with('/')
        || !path
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
    {
        return Err(InvalidTarget);
    }
    let start = net.progress().now;
    let remaining = || DEADLINE_MS.saturating_sub((net.progress().now - start).total_millis());
    let ip = match host.parse::<Ipv4Addr>() {
        Ok(ip) => ip,
        Err(_) => net
            .timeout(remaining(), net.resolve(host))
            .await
            .map_err(Dns)?,
    };
    let connect_start = net.progress().now;
    let mut stream = net
        .timeout(remaining(), net.tcp_connect(ip, port))
        .await
        .map_err(Connect)?;
    let connect_ms = (net.progress().now - connect_start).total_millis();
    net.timeout(remaining(), async {
        for part in ["GET ", path, " HTTP/1.1\r\nHost: ", host] {
            stream.write_all(part.as_bytes()).await?;
        }
        if port != 80 {
            let mut digits = [0; 6];
            let mut index = digits.len();
            let mut n = port;
            while n > 0 {
                index -= 1;
                digits[index] = b'0' + (n % 10) as u8;
                n /= 10;
            }
            digits[index - 1] = b':';
            stream.write_all(&digits[index - 1..]).await?;
        }
        stream
            .write_all(b"\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n")
            .await
    })
    .await
    .map_err(Send)?;

    // Reuse the header buffer for the entire body. Search only new bytes plus
    // the overlap where the delimiter can straddle two reads.
    let mut buf = [0; 4096];
    let mut used = 0usize;
    let (expected, mut received) = loop {
        if used == buf.len() {
            return Err(HeadersTooLong);
        }
        let n = net
            .timeout(remaining(), stream.read(&mut buf[used..]))
            .await
            .map_err(Receive)?;
        if n == 0 {
            return Err(UnexpectedEof {
                received: 0,
                expected: None,
            });
        }
        let from = used.saturating_sub(3);
        used += n;
        if let Some(offset) = buf[from..used].windows(4).position(|w| w == b"\r\n\r\n") {
            let end = from + offset;
            break (body_length(&buf[..end])?, (used - end - 4) as u32);
        }
    };
    while received < expected {
        let n = net
            .timeout(remaining(), stream.read(&mut buf))
            .await
            .map_err(Receive)?;
        if n == 0 {
            return Err(UnexpectedEof {
                received,
                expected: Some(expected),
            });
        }
        received += n as u32;
    }
    if received != expected {
        return Err(InvalidLength);
    }
    Ok(Download {
        bytes: received,
        elapsed_ms: (net.progress().now - connect_start).total_millis(),
        connect_ms,
    })
}

fn body_length(header: &[u8]) -> Result<u32, DownloadError> {
    use DownloadError::*;
    let mut lines = core::str::from_utf8(header)
        .map_err(|_| InvalidHeader)?
        .split("\r\n");
    let first = lines.next().ok_or(InvalidHeader)?;
    if first.contains(['\r', '\n']) {
        return Err(InvalidHeader);
    }
    let status = http_status(first.as_bytes()).ok_or(InvalidHeader)?;
    if status != 200 {
        return Err(Status(status));
    }
    let mut length = None;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or(InvalidHeader)?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || value.contains(['\r', '\n', '\0'])
        {
            return Err(InvalidHeader);
        }
        let value = value.trim_matches([' ', '\t']);
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(InvalidLength);
            }
            length = Some(value.parse::<u32>().map_err(|_| InvalidLength)?);
        } else if key.eq_ignore_ascii_case("Transfer-Encoding")
            || (key.eq_ignore_ascii_case("Content-Encoding")
                && !value.eq_ignore_ascii_case("identity"))
        {
            return Err(UnsupportedEncoding);
        }
    }
    length
        .filter(|n| (1..=MAX_BYTES).contains(n))
        .ok_or(InvalidLength)
}

#[cfg(test)]
mod tests {
    use super::{DownloadError::*, *};

    #[test]
    fn only_unambiguous_unencoded_bodies_count() {
        assert_eq!(
            body_length(b"HTTP/1.0 200 OK\r\ncontent-length:\t16777216 "),
            Ok(MAX_BYTES)
        );
        assert_eq!(body_length(b"HTTP/1.1 302 Found"), Err(Status(302)));
        for header in [
            &b"HTTP/1.1 200 OK"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 0",
            b"HTTP/1.1 200 OK\r\nContent-Length: +1",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1",
            b"HTTP/1.1 200 OK\r\nContent-Length: 16777217",
            b"HTTP/1.1 200 OK\r\nContent-Length: 4294967296",
        ] {
            assert_eq!(body_length(header), Err(InvalidLength));
        }
        for header in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nTransfer-Encoding: chunked"[..],
            b"HTTP/1.1 200 OK\r\nContent-encoding: gzip\r\nContent-Length: 10",
        ] {
            assert_eq!(body_length(header), Err(UnsupportedEncoding));
        }
    }
}
