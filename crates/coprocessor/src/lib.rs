//! Fixed control messages for our own coprocessor firmware. Not an AIC ROM or HCI protocol.
#![no_std]
#![forbid(unsafe_code)]

pub mod packet;

pub type Frame = [u8; 64];
const HEADER: usize = 8;
const CHECKSUM_OFFSET: usize = 60;
pub const MAX_PAYLOAD: usize = CHECKSUM_OFFSET - HEADER;
const VERSION: u8 = 1;
const INFO: u8 = 1;
const CHECKSUM: u8 = 2;
const OPEN: u8 = 3;
const STATUS: u8 = 4;
const READY: u8 = 0x40;
const RESPONSE: u8 = 0x80;

/// Service revisions are negotiated inside the stable v1 envelope.
pub const REVISION: u8 = 1;
pub const CAP_CHECKSUM: u32 = 1;
pub const CAP_STATUS: u32 = 1 << 1;
pub const CAP_PACKETS: u32 = 1 << 2;
pub const CAP_SURVEY: u32 = 1 << 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    /// Firmware semver core, independent of the protocol revision.
    pub firmware: [u16; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub uptime_ms: u64,
    /// Completed requests before this snapshot, including valid denials.
    pub requests: u32,
    pub checksum_bytes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Denial {
    Revision = 1,
    Capabilities = 2,
    AlreadyOpen = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Magic,
    Version(u8),
    Integrity,
    Length,
    Padding,
    Opcode(u8),
    Sequence,
    Negotiation,
    NotOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    Info,
    Checksum(&'a [u8]),
    Open { min: u8, max: u8, required: u32 },
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Info { max_payload: u16 },
    Checksum(u32),
    Opened { revision: u8, capabilities: u32 },
    Denied(Denial),
    Status(Status),
}

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    crc.update(bytes);
    crc.finalize()
}

// Only Checksum has a variable payload; validate its length at the public boundary.
fn encode(sequence: u16, opcode: u8, payload: &[u8]) -> Frame {
    let mut frame = [0; 64];
    frame[..4].copy_from_slice(&[b'C', b'P', VERSION, opcode]);
    frame[4..6].copy_from_slice(&sequence.to_le_bytes());
    frame[6..8].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    frame[HEADER..HEADER + payload.len()].copy_from_slice(payload);
    let check = crc(&frame[..CHECKSUM_OFFSET]);
    frame[CHECKSUM_OFFSET..].copy_from_slice(&check.to_le_bytes());
    frame
}

fn field<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Error> {
    bytes.try_into().map_err(|_| Error::Length)
}

fn decode(frame: &Frame) -> Result<(u16, u8, &[u8]), Error> {
    if frame[..2] != *b"CP" {
        return Err(Error::Magic);
    }
    if crc(&frame[..CHECKSUM_OFFSET]).to_le_bytes() != frame[CHECKSUM_OFFSET..] {
        return Err(Error::Integrity);
    }
    if frame[2] != VERSION {
        return Err(Error::Version(frame[2]));
    }
    let sequence = u16::from_le_bytes([frame[4], frame[5]]);
    let len = u16::from_le_bytes([frame[6], frame[7]]);
    let (payload, padding) = frame[HEADER..CHECKSUM_OFFSET]
        .split_at_checked(usize::from(len))
        .ok_or(Error::Length)?;
    if padding.iter().any(|&b| b != 0) {
        return Err(Error::Padding);
    }
    Ok((sequence, frame[3], payload))
}

impl Ready {
    pub fn encode(self) -> Frame {
        let parts = self.firmware.map(u16::to_le_bytes);
        encode(0, READY, parts.as_flattened())
    }

    pub fn decode(frame: &Frame) -> Result<Self, Error> {
        let (sequence, opcode, data) = decode(frame)?;
        if opcode != READY {
            return Err(Error::Opcode(opcode));
        }
        if sequence != 0 {
            return Err(Error::Sequence);
        }
        let [a, b, c, d, e, f] = field(data)?;
        Ok(Self {
            firmware: [[a, b], [c, d], [e, f]].map(u16::from_le_bytes),
        })
    }
}

impl<'a> Request<'a> {
    pub fn encode(self, sequence: u16) -> Result<Frame, Error> {
        Ok(match self {
            Self::Info => encode(sequence, INFO, &[]),
            Self::Checksum(bytes) if bytes.len() > MAX_PAYLOAD => return Err(Error::Length),
            Self::Checksum(bytes) => encode(sequence, CHECKSUM, bytes),
            Self::Open { min, max, required } => {
                let [a, b, c, d] = required.to_le_bytes();
                encode(sequence, OPEN, &[min, max, a, b, c, d])
            }
            Self::Status => encode(sequence, STATUS, &[]),
        })
    }

    pub fn decode(frame: &'a Frame) -> Result<(u16, Self), Error> {
        let (sequence, opcode, data) = decode(frame)?;
        let request = match opcode {
            INFO if data.is_empty() => Self::Info,
            STATUS if data.is_empty() => Self::Status,
            INFO | STATUS => return Err(Error::Length),
            CHECKSUM => Self::Checksum(data),
            OPEN => {
                let [min, max, a, b, c, d] = field(data)?;
                Self::Open {
                    min,
                    max,
                    required: u32::from_le_bytes([a, b, c, d]),
                }
            }
            _ => return Err(Error::Opcode(opcode)),
        };
        Ok((sequence, request))
    }

    /// Validate the direction, operation and sequence before consuming a result.
    pub fn reply(self, sequence: u16, frame: &Frame) -> Result<Reply, Error> {
        let (received, opcode, data) = decode(frame)?;
        if received != sequence {
            return Err(Error::Sequence);
        }
        match (self, opcode ^ RESPONSE) {
            (Self::Info, INFO) => Ok(Reply::Info {
                max_payload: u16::from_le_bytes(field(data)?),
            }),
            (Self::Checksum(_), CHECKSUM) => Ok(Reply::Checksum(u32::from_le_bytes(field(data)?))),
            (Self::Open { min, max, required }, OPEN) => {
                let [reason, revision, a, b, c, d] = field(data)?;
                let capabilities = u32::from_le_bytes([a, b, c, d]);
                if reason != 0 {
                    if revision != 0 || capabilities != 0 {
                        return Err(Error::Negotiation);
                    }
                    return Ok(Reply::Denied(match reason {
                        1 => Denial::Revision,
                        2 => Denial::Capabilities,
                        3 => Denial::AlreadyOpen,
                        _ => return Err(Error::Negotiation),
                    }));
                }
                if revision == 0
                    || !(min..=max).contains(&revision)
                    || capabilities & required != required
                {
                    return Err(Error::Negotiation);
                }
                Ok(Reply::Opened {
                    revision,
                    capabilities,
                })
            }
            (Self::Status, STATUS) => {
                let bytes: [u8; 16] = field(data)?;
                Ok(Reply::Status(Status {
                    uptime_ms: u64::from_le_bytes(field(&bytes[..8])?),
                    requests: u32::from_le_bytes(field(&bytes[8..12])?),
                    checksum_bytes: u32::from_le_bytes(field(&bytes[12..])?),
                }))
            }
            _ => Err(Error::Opcode(opcode)),
        }
    }
}

impl Reply {
    pub fn encode(self, sequence: u16) -> Frame {
        match self {
            Self::Info { max_payload } => {
                encode(sequence, RESPONSE | INFO, &max_payload.to_le_bytes())
            }
            Self::Checksum(value) => encode(sequence, RESPONSE | CHECKSUM, &value.to_le_bytes()),
            Self::Opened {
                revision,
                capabilities,
            } => {
                let [a, b, c, d] = capabilities.to_le_bytes();
                encode(sequence, RESPONSE | OPEN, &[0, revision, a, b, c, d])
            }
            Self::Denied(reason) => {
                encode(sequence, RESPONSE | OPEN, &[reason as u8, 0, 0, 0, 0, 0])
            }
            Self::Status(status) => {
                let mut bytes = [0; 16];
                bytes[..8].copy_from_slice(&status.uptime_ms.to_le_bytes());
                bytes[8..12].copy_from_slice(&status.requests.to_le_bytes());
                bytes[12..].copy_from_slice(&status.checksum_bytes.to_le_bytes());
                encode(sequence, RESPONSE | STATUS, &bytes)
            }
        }
    }
}

/// The adapter owns framing, deadlines and bus recovery. A call completes one
/// whole frame, or reports an error. No DMA may outlive its borrowed buffer.
pub trait Link {
    type Error;
    fn send(&mut self, frame: &Frame) -> impl Future<Output = Result<(), Self::Error>>;
    fn receive(&mut self) -> impl Future<Output = Result<Frame, Self::Error>>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionError<E> {
    Link(E),
    Protocol(Error),
    Closed,
}

/// A single outstanding transaction on a fresh, drained link. Recreate the
/// session after a failed/cancelled transfer or sequence exhaustion.
pub struct Client<L> {
    link: L,
    next: Option<u16>,
    capabilities: Option<u32>,
}

impl<L: Link> Client<L> {
    /// Consume exactly one startup event on a fresh link, before sending any request.
    pub async fn connect(mut link: L) -> Result<(Self, Ready), SessionError<L::Error>> {
        let frame = link.receive().await.map_err(SessionError::Link)?;
        let ready = Ready::decode(&frame).map_err(SessionError::Protocol)?;
        Ok((Self::new(link), ready))
    }

    /// For transports that have already consumed the startup event.
    pub fn new(link: L) -> Self {
        Self {
            link,
            next: Some(0),
            capabilities: None,
        }
    }

    pub async fn call(&mut self, request: Request<'_>) -> Result<Reply, SessionError<L::Error>> {
        let sequence = self.next.ok_or(SessionError::Closed)?;
        if request == Request::Status && self.capabilities.unwrap_or(0) & CAP_STATUS == 0 {
            return Err(SessionError::Protocol(Error::NotOpen));
        }
        let frame = request.encode(sequence).map_err(SessionError::Protocol)?;
        self.next = None;
        self.link.send(&frame).await.map_err(SessionError::Link)?;
        let response = self.link.receive().await.map_err(SessionError::Link)?;
        let reply = request
            .reply(sequence, &response)
            .map_err(SessionError::Protocol)?;
        if let (Request::Open { required, .. }, Reply::Opened { capabilities, .. }) =
            (request, reply)
        {
            // A device advertising a survey must not implicitly enable radio I/O.
            self.capabilities = Some(capabilities & (!CAP_SURVEY | required));
        }
        self.next = sequence.checked_add(1);
        Ok(reply)
    }
}
