//! Portable device-side control service. The chip entry point supplies a link
//! and monotonic uptime. No startup code, radio registers or executor assumed.
#![no_std]
#![forbid(unsafe_code)]

use coprocessor::{
    CAP_CHECKSUM, CAP_STATUS, Denial, Error, MAX_PAYLOAD, REVISION, Ready, Reply, Request,
    SessionError, Status,
};
pub use coprocessor::{Frame, Link};
mod packets;
pub use packets::{Buffers, Echo, Processor, serve_packets};

const CAPABILITIES: u32 = CAP_CHECKSUM | CAP_STATUS;

const fn version_part(value: &str) -> u16 {
    match u16::from_str_radix(value, 10) {
        Ok(n) => n,
        Err(_) => panic!("firmware version component must fit in u16"),
    }
}

pub const READY: Ready = Ready {
    firmware: [
        version_part(env!("CARGO_PKG_VERSION_MAJOR")),
        version_part(env!("CARGO_PKG_VERSION_MINOR")),
        version_part(env!("CARGO_PKG_VERSION_PATCH")),
    ],
};

/// One boot session. Never reuse it after a transfer or protocol error.
#[derive(Default)]
pub struct Service {
    required: Option<u32>,
    requests: u32,
    checksum_bytes: u32,
}

impl Service {
    pub fn handle(&mut self, frame: &Frame, uptime_ms: u64) -> Result<Frame, Error> {
        self.control(frame, uptime_ms, CAPABILITIES)
    }

    fn check_sequence(&self, sequence: u16) -> Result<(), Error> {
        // A wider counter prevents accepting sequence zero after 65535.
        if u32::from(sequence) != self.requests {
            return Err(Error::Sequence);
        }
        Ok(())
    }

    fn control(
        &mut self,
        frame: &Frame,
        uptime_ms: u64,
        capabilities: u32,
    ) -> Result<Frame, Error> {
        let (sequence, request) = Request::decode(frame)?;
        self.check_sequence(sequence)?;
        let reply = match request {
            Request::Info => Reply::Info {
                max_payload: MAX_PAYLOAD as u16,
            },
            Request::Checksum(bytes) => {
                self.checksum_bytes += bytes.len() as u32;
                let mut crc = crc32fast::Hasher::new();
                crc.update(bytes);
                Reply::Checksum(crc.finalize())
            }
            Request::Open { min, max, required } => {
                if self.required.is_some() {
                    Reply::Denied(Denial::AlreadyOpen)
                } else if !(min..=max).contains(&REVISION) {
                    Reply::Denied(Denial::Revision)
                } else if required & !capabilities != 0 {
                    Reply::Denied(Denial::Capabilities)
                } else {
                    self.required = Some(required);
                    Reply::Opened {
                        revision: REVISION,
                        capabilities,
                    }
                }
            }
            Request::Status if self.required.is_some() => Reply::Status(Status {
                uptime_ms,
                requests: self.requests,
                checksum_bytes: self.checksum_bytes,
            }),
            Request::Status => return Err(Error::NotOpen),
        };
        self.requests += 1;
        Ok(reply.encode(sequence))
    }
}

/// Emit the boot event before accepting requests. A denied negotiation is a
/// valid reply; corrupt frames, out-of-order requests and link errors stop I/O.
pub async fn serve<L: Link>(
    mut link: L,
    mut uptime_ms: impl FnMut() -> u64,
) -> Result<(), SessionError<L::Error>> {
    let mut service = Service::default();
    link.send(&READY.encode())
        .await
        .map_err(SessionError::Link)?;
    loop {
        let frame = link.receive().await.map_err(SessionError::Link)?;
        let reply = service
            .handle(&frame, uptime_ms())
            .map_err(SessionError::Protocol)?;
        link.send(&reply).await.map_err(SessionError::Link)?;
    }
}
