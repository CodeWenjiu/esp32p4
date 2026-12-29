//! Heap-free TLS 1.2 over an asynchronous stream, with SNI and X.509 checks.
//! No implicit retries. Discard the connection on any error or cancellation.
#![no_std]

use core::{
    ffi::{c_char, c_int, c_uint},
    marker::PhantomData,
    ptr::NonNull,
    slice,
};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use zeroize::Zeroize;

const ENGINE: usize = 49152;
pub const STORAGE: usize = ENGINE + 15;
const CLOSED: u32 = 1;
const SEND_REC: u32 = 2;
const RECV_REC: u32 = 4;
const SEND_APP: u32 = 8;
const RECV_APP: u32 = 16;

unsafe extern "C" {
    fn p4_tls_begin(
        storage: *mut u8,
        host: *const c_char,
        seconds: u64,
        seed: *const u8,
        ca: *const u8,
        len: usize,
    ) -> *mut u8;
    fn p4_tls_error(engine: *const u8) -> c_int;
    fn br_ssl_engine_current_state(engine: *const u8) -> c_uint;
    fn br_ssl_engine_flush(engine: *mut u8, force: c_int);
    fn br_ssl_engine_sendrec_buf(engine: *mut u8, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_sendrec_ack(engine: *mut u8, n: usize);
    fn br_ssl_engine_recvrec_buf(engine: *mut u8, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_recvrec_ack(engine: *mut u8, n: usize);
    fn br_ssl_engine_sendapp_buf(engine: *mut u8, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_sendapp_ack(engine: *mut u8, n: usize);
    fn br_ssl_engine_recvapp_buf(engine: *mut u8, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_recvapp_ack(engine: *mut u8, n: usize);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Configuration,
    Protocol(i32),
    Io,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl core::error::Error for Error {}

impl embedded_io_async::Error for Error {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

pub struct Connection<'a, S> {
    storage: NonNull<u8>,
    engine: NonNull<u8>,
    _borrow: PhantomData<&'a mut [u8]>,
    stream: S,
}

impl<S> Drop for Connection<'_, S> {
    fn drop(&mut self) {
        // SAFETY: no background execution retains our exclusive reservation.
        unsafe { slice::from_raw_parts_mut(self.storage.as_ptr(), ENGINE) }.zeroize();
    }
}

impl<'a, S: Read + Write> Connection<'a, S> {
    /// Authenticate a DNS host before returning. Supply fresh, unpredictable
    /// key material per handshake and apply an external session deadline.
    pub async fn connect(
        stream: S,
        storage: &'a mut [u8],
        host: &str,
        seconds: u64,
        seed: &[u8; 32],
    ) -> Result<Self, Error> {
        Self::open(stream, storage, host, seconds, seed, &[]).await
    }

    async fn open(
        stream: S,
        storage: &'a mut [u8],
        host: &str,
        seconds: u64,
        seed: &[u8; 32],
        test_ca: &[u8],
    ) -> Result<Self, Error> {
        if host.is_empty()
            || host.len() > 253
            || host.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || part.starts_with('-')
                    || part.ends_with('-')
                    || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
            || !(1_577_836_800..4_102_444_800).contains(&seconds)
            || *seed == [0; 32]
        {
            return Err(Error::Configuration);
        }
        let mut name = [0u8; 254];
        name[..host.len()].copy_from_slice(host.as_bytes());
        let pad = storage.as_ptr().align_offset(16);
        let bytes = storage
            .get_mut(pad..)
            .and_then(|s| s.get_mut(..ENGINE))
            .ok_or(Error::Configuration)?;
        let storage = NonNull::from(&mut *bytes).cast();
        // SAFETY: engine.c asserts size and alignment. It copies the name,
        // seed and optional host test anchor during the call. Only the stable
        // reservation is retained. The exclusive borrow lasts to Drop.
        let engine = unsafe {
            p4_tls_begin(
                storage.as_ptr(),
                name.as_ptr().cast(),
                seconds,
                seed.as_ptr(),
                test_ca.as_ptr(),
                test_ca.len(),
            )
        };
        let Some(engine) = NonNull::new(engine) else {
            bytes.zeroize();
            return Err(Error::Configuration);
        };
        let mut conn = Self {
            engine,
            storage,
            _borrow: PhantomData,
            stream,
        };
        conn.drive(SEND_APP).await?;
        Ok(conn)
    }

    fn state(&self) -> Result<u32, Error> {
        // SAFETY: the initialized engine is live until drop.
        unsafe {
            let state = br_ssl_engine_current_state(self.engine.as_ptr());
            if state == 0 || state & CLOSED != 0 {
                return Err(Error::Protocol(p4_tls_error(self.engine.as_ptr())));
            }
            Ok(state)
        }
    }

    // Drain pending records before waiting for a response. Only the
    // underlying stream is polled while a record slice is outstanding.
    async fn drive(&mut self, target: u32) -> Result<(), Error> {
        loop {
            let state = self.state()?;
            let engine = self.engine.as_ptr();
            let mut len = 0;
            if state & SEND_REC != 0 {
                // SAFETY: SENDREC exposes an initialized record until ack.
                let bytes = unsafe {
                    let ptr = br_ssl_engine_sendrec_buf(engine, &mut len);
                    if ptr.is_null() || len == 0 {
                        return Err(Error::Io);
                    }
                    slice::from_raw_parts(ptr, len)
                };
                self.stream.write_all(bytes).await.map_err(|_| Error::Io)?;
                // SAFETY: the entire, unchanged record was accepted.
                unsafe { br_ssl_engine_sendrec_ack(engine, len) };
            } else if target == 0 || state & target != 0 {
                return Ok(());
            } else if state & RECV_REC != 0 {
                // SAFETY: RECVREC reserves an exclusive input span until ack.
                let bytes = unsafe {
                    let ptr = br_ssl_engine_recvrec_buf(engine, &mut len);
                    if ptr.is_null() || len == 0 {
                        return Err(Error::Io);
                    }
                    slice::from_raw_parts_mut(ptr, len)
                };
                let n = self.stream.read(bytes).await.map_err(|_| Error::Io)?;
                if n == 0 || n > len {
                    return Err(Error::Io);
                }
                // SAFETY: only acknowledge the prefix just read.
                unsafe { br_ssl_engine_recvrec_ack(engine, n) };
            } else {
                return Err(Error::Io);
            }
        }
    }
}

impl<S> ErrorType for Connection<'_, S> {
    type Error = Error;
}

impl<S: Read + Write> Read for Connection<'_, S> {
    async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        if out.is_empty() {
            return Ok(0);
        }
        self.drive(RECV_APP).await?;
        let engine = self.engine.as_ptr();
        let mut len = 0;
        // SAFETY: RECVAPP provides initialized authenticated plaintext until
        // the matching ack. The caller's output cannot alias the reservation.
        unsafe {
            let ptr = br_ssl_engine_recvapp_buf(engine, &mut len);
            let n = out.len().min(len);
            if n == 0 || ptr.is_null() {
                return Err(Error::Io);
            }
            out[..n].copy_from_slice(slice::from_raw_parts(ptr, n));
            br_ssl_engine_recvapp_ack(engine, n);
            Ok(n)
        }
    }
}

impl<S: Read + Write> Write for Connection<'_, S> {
    async fn write(&mut self, input: &[u8]) -> Result<usize, Error> {
        if input.is_empty() {
            return Ok(0);
        }
        self.drive(SEND_APP).await?;
        let engine = self.engine.as_ptr();
        let mut len = 0;
        // SAFETY: SENDAPP provides exclusive writable space, and we
        // acknowledge only the bytes copied into it.
        unsafe {
            let ptr = br_ssl_engine_sendapp_buf(engine, &mut len);
            let n = input.len().min(len);
            if n == 0 || ptr.is_null() {
                return Err(Error::Io);
            }
            slice::from_raw_parts_mut(ptr, n).copy_from_slice(&input[..n]);
            br_ssl_engine_sendapp_ack(engine, n);
            Ok(n)
        }
    }
    async fn flush(&mut self) -> Result<(), Error> {
        // SAFETY: no outstanding buffer, exclusive access to the engine.
        unsafe { br_ssl_engine_flush(self.engine.as_ptr(), 0) };
        self.drive(0).await?;
        self.stream.flush().await.map_err(|_| Error::Io)
    }
}

#[cfg(test)]
mod tests;
