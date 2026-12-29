//! One HTTP/1.1 exchange on a caller-provided stream. No redirects or retries.
use embedded_io_async::{Read, ReadExactError, Write};
use zeroize::Zeroizing;

const MAX_LINE: usize = 1024;
const MAX_HEADERS: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Write,
    Read,
    UnexpectedEof,
    Status(u16),
    InvalidHeader,
    HeadersTooLong,
    UnsupportedEncoding,
    InvalidFraming,
    BodyTooLong,
}

/// Send an already formatted GET or POST and return the decoded body length
/// in `buffer`. The caller supplies an authenticated stream for HTTPS, sets a
/// deadline for the entire operation and discards the stream on every outcome.
/// A write, transport error or cancellation may leave the request in effect.
///
/// Accepts a single complete 2xx response with Content-Length or chunked
/// framing, or a bodyless 204/205. No close-delimited bodies, partial content,
/// chunk extensions, trailers or compression. Lines include their CRLF and
/// are limited to 1024 bytes. Headers in total are limited to 16 KiB.
pub async fn exchange<S: Read + Write>(
    stream: &mut S,
    mut request: &[u8],
    buffer: &mut [u8],
) -> Result<usize, Error> {
    while !request.is_empty() {
        let n = stream.write(request).await.map_err(|_| Error::Write)?;
        if n == 0 {
            return Err(Error::Write);
        }
        request = &request[n..];
    }
    stream.flush().await.map_err(|_| Error::Write)?;
    let mut reader = Reader {
        stream,
        bytes: Zeroizing::new([0; MAX_LINE]),
        start: 0,
        end: 0,
    };
    let len = match reader.headers().await? {
        Framing::Length(len) => {
            let body = buffer.get_mut(..len).ok_or(Error::BodyTooLong)?;
            reader.body(body).await?;
            len
        }
        Framing::Chunked => {
            let mut used = 0usize;
            loop {
                let size = reader.line().await?;
                if size.is_empty() || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error::InvalidFraming);
                }
                let len = usize::from_str_radix(size, 16).map_err(|_| Error::BodyTooLong)?;
                let chunk = buffer[used..].get_mut(..len).ok_or(Error::BodyTooLong)?;
                reader.body(chunk).await?;
                used += len;
                if !reader.line().await?.is_empty() {
                    return Err(Error::InvalidFraming);
                }
                if len == 0 {
                    break used;
                }
            }
        }
    };
    if reader.start != reader.end {
        return Err(Error::InvalidFraming);
    }
    Ok(len)
}

enum Framing {
    Length(usize),
    Chunked,
}

struct Reader<'a, S> {
    stream: &'a mut S,
    // Headers and the start of a login response can share a read. Clear on
    // both normal return and cancellation, including failed parses.
    bytes: Zeroizing<[u8; MAX_LINE]>,
    start: usize,
    end: usize,
}

impl<S: Read> Reader<'_, S> {
    /// Never read a body byte twice. A single read can contain many lines.
    async fn line(&mut self) -> Result<&str, Error> {
        let mut searched = 0;
        loop {
            let rest = &self.bytes[self.start..self.end];
            if let Some(pos) = rest[searched..].iter().position(|&b| b == b'\n') {
                let len = searched + pos + 1;
                let start = self.start;
                self.start += len;
                let line = self.bytes[start..self.start]
                    .strip_suffix(b"\r\n")
                    .ok_or(Error::InvalidHeader)?;
                if line.iter().any(|&b| b != b'\t' && b.is_ascii_control()) {
                    return Err(Error::InvalidHeader);
                }
                return core::str::from_utf8(line).map_err(|_| Error::InvalidHeader);
            }
            searched = rest.len();
            if searched == MAX_LINE {
                return Err(Error::HeadersTooLong);
            }
            if self.start != 0 {
                self.bytes.copy_within(self.start..self.end, 0);
                self.start = 0;
                self.end = searched;
            }
            let n = self
                .stream
                .read(&mut self.bytes[self.end..])
                .await
                .map_err(|_| Error::Read)?;
            if n == 0 {
                return Err(Error::UnexpectedEof);
            }
            self.end += n;
        }
    }

    async fn body(&mut self, output: &mut [u8]) -> Result<(), Error> {
        let n = output.len().min(self.end - self.start);
        output[..n].copy_from_slice(&self.bytes[self.start..self.start + n]);
        self.start += n;
        self.stream
            .read_exact(&mut output[n..])
            .await
            .map_err(|e| match e {
                ReadExactError::UnexpectedEof => Error::UnexpectedEof,
                ReadExactError::Other(_) => Error::Read,
            })
    }

    async fn headers(&mut self) -> Result<Framing, Error> {
        let line = self.line().await?;
        let mut total = line.len() + 2;
        let (digits, _) = line
            .strip_prefix("HTTP/1.1 ")
            .and_then(|s| s.split_once(' '))
            .ok_or(Error::InvalidHeader)?;
        if digits.len() != 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::InvalidHeader);
        }
        let status: u16 = digits.parse().map_err(|_| Error::InvalidHeader)?;
        if !(200..300).contains(&status) || status == 206 {
            return Err(Error::Status(status));
        }
        let mut framing = None;
        let mut identity = false;
        loop {
            let line = self.line().await?;
            total += line.len() + 2;
            if total > MAX_HEADERS {
                return Err(Error::HeadersTooLong);
            }
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').ok_or(Error::InvalidHeader)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err(Error::InvalidHeader);
            }
            let value = value.trim_matches([' ', '\t']);
            if name.eq_ignore_ascii_case("Content-Length") {
                if framing.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(Error::InvalidFraming);
                }
                framing = Some(Framing::Length(
                    value.parse().map_err(|_| Error::BodyTooLong)?,
                ));
            } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
                if framing.is_some() || !value.eq_ignore_ascii_case("chunked") {
                    return Err(Error::InvalidFraming);
                }
                framing = Some(Framing::Chunked);
            } else if name.eq_ignore_ascii_case("Content-Encoding") {
                if identity || !value.eq_ignore_ascii_case("identity") {
                    return Err(Error::UnsupportedEncoding);
                }
                identity = true;
            } else if name.eq_ignore_ascii_case("Trailer")
                || name.eq_ignore_ascii_case("Content-Range")
            {
                return Err(Error::InvalidFraming);
            }
        }
        match (status, framing) {
            (204 | 205, None) | (205, Some(Framing::Length(0))) => Ok(Framing::Length(0)),
            (204 | 205, _) | (_, None) => Err(Error::InvalidFraming),
            (_, Some(framing)) => Ok(framing),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::{
        future::poll_fn,
        pin::pin,
        task::{Context, Poll, Waker},
    };
    use embedded_io_async::{ErrorKind, ErrorType};
    use std::{format, vec::Vec};

    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: test.invalid\r\nConnection: close\r\n\r\n";

    struct Mock<'a> {
        input: &'a [u8],
        fragment: usize,
        sent: Vec<u8>,
        flushed: bool,
    }

    async fn suspend() {
        let mut waiting = true;
        poll_fn(|cx| {
            if core::mem::take(&mut waiting) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await
    }

    impl ErrorType for Mock<'_> {
        type Error = ErrorKind;
    }

    impl Write for Mock<'_> {
        async fn write(&mut self, data: &[u8]) -> Result<usize, ErrorKind> {
            suspend().await;
            let n = data.len().min(7);
            self.sent.extend_from_slice(&data[..n]);
            Ok(n)
        }

        async fn flush(&mut self) -> Result<(), ErrorKind> {
            suspend().await;
            assert_eq!(self.sent, REQUEST);
            self.flushed = true;
            Ok(())
        }
    }

    impl Read for Mock<'_> {
        async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
            assert!(self.flushed);
            suspend().await;
            let n = self.fragment.min(buf.len()).min(self.input.len());
            buf[..n].copy_from_slice(&self.input[..n]);
            self.input = &self.input[n..];
            Ok(n)
        }
    }

    fn run(input: &[u8], fragment: usize, output: &mut [u8]) -> Result<usize, Error> {
        let mut stream = Mock {
            input,
            fragment,
            sent: Vec::new(),
            flushed: false,
        };
        let mut task = pin!(exchange(&mut stream, REQUEST, output));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        for _ in 0..input.len() + 32 {
            if let Poll::Ready(result) = task.as_mut().poll(&mut cx) {
                return result;
            }
        }
        panic!("exchange never finished")
    }

    #[test]
    fn fragmented_fixed_and_chunked_responses_fill_the_entire_output() {
        for input in [
            "HTTP/1.1 200 OK\r\ncOntent-LENGTH: 13\r\nContent-Encoding: Identity\r\n\r\n0123456789abc",
            "HTTP/1.1 201 OK\r\nTransfer-Encoding:\tChunked\r\n\r\nA\r\n0123456789\r\n3\r\nabc\r\n0\r\n\r\n",
        ] {
            for step in 1..=input.len() {
                let mut buf = [0; 13];
                assert_eq!(run(input.as_bytes(), step, &mut buf), Ok(13));
                assert_eq!(&buf, b"0123456789abc");
            }
            for n in 0..input.len() {
                assert!(run(&input.as_bytes()[..n], 7, &mut [0; 13]).is_err());
            }
            assert_eq!(
                run(input.as_bytes(), 1, &mut [0; 12]),
                Err(Error::BodyTooLong)
            );
        }
        assert_eq!(run(b"HTTP/1.1 204 No Content\r\n\r\n", 1, &mut []), Ok(0));
    }

    #[test]
    fn rejects_ambiguous_framing_compression_and_redirects() {
        for fields in [
            "Content-Length: 0\r\nContent-Length: 0",
            "Content-Length: 0, 0",
            "Content-Length: +0",
            "Content-Length : 0",
            " Content-Length: 0",
            "Content-Length: 0\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: chunked\r\nContent-Length: 0",
            "Content-Encoding: gzip\r\nContent-Length: 0",
            "Transfer-Encoding: gzip, chunked",
            "X: no length",
            "Foo: a\rb\r\nContent-Length: 0",
            "Content-Length: 18446744073709551616",
            "Content-Length: 0\r\nContent-Range: bytes 0-2/10",
        ] {
            let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n");
            assert!(
                run(input.as_bytes(), 512, &mut [0; 12]).is_err(),
                "{fields}"
            );
        }
        for status in [101, 206, 301, 307, 401, 403, 500] {
            let input = format!("HTTP/1.1 {status} Response\r\nContent-Length: 0\r\n\r\n");
            assert_eq!(
                run(input.as_bytes(), 1, &mut []),
                Err(Error::Status(status))
            );
        }
    }

    #[test]
    fn broken_chunks_never_return_a_prefix() {
        for body in [
            "0\n\n",
            "1\r\na!\r\n0\r\n\r\n",
            "1\r\na\r\n0\r\nX-Trailer: x\r\n\r\n",
            "0\r\n\r\nextra",
            "-1\r\n",
            "1;foo=bar\r\na\r\n0\r\n\r\n",
            "10000000000000000\r\n",
        ] {
            let input = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{body}");
            assert!(run(input.as_bytes(), 512, &mut [0; 8]).is_err(), "{body:?}");
        }
    }

    #[test]
    fn bounded_headers_and_large_body_do_not_require_a_second_body_buffer() {
        let text = "x".repeat(6000);
        let input = format!(
            "HTTP/1.1 200 OK\r\n{}Content-Length: 6000\r\n\r\n{text}",
            "X: abc\r\n".repeat(1000)
        );
        let mut output = [0; 6000];
        assert_eq!(run(input.as_bytes(), 513, &mut output), Ok(6000));
        assert_eq!(output, text.as_bytes());
        for fields in ["X: abc\r\n".repeat(3000), "X".repeat(MAX_LINE)] {
            let input = format!("HTTP/1.1 200 OK\r\n{fields}\r\n\r\n");
            assert_eq!(
                run(input.as_bytes(), 200, &mut []),
                Err(Error::HeadersTooLong)
            );
        }
    }
}
