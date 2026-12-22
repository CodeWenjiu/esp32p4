//! Packet descriptors use the control mailbox; bytes travel on a separate,
//! exact-length transfer. No partial packet is visible to either consumer.
use crate::{
    CAP_PACKETS, Client, Error, Frame, Link, RESPONSE, SessionError, crc, decode, encode, field,
};

pub const MTU: usize = 1536;
pub const DEPTH: u8 = 2;
pub const SURVEY_PORT: u8 = 0xff;
pub const SURVEY_REQUEST: &[u8] = b"scan-v1";
const OFFER: u8 = 5;
const PULL: u8 = 6;
const WINDOW: u8 = 7;
const PUBLISHED: u8 = 0x41;

/// Transfers complete exactly the negotiated byte count. An error or
/// cancellation invalidates both channels, including any outstanding DMA.
pub trait BulkLink: Link {
    fn send_data(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), Self::Error>>;
    fn receive_data(&mut self, out: &mut [u8]) -> impl Future<Output = Result<(), Self::Error>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// Free device ingress slots, not a promise to accept without an offer.
    pub credits: u8,
    /// Complete packets ready to pull from device egress.
    pub queued: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub port: u8,
    length: u16,
    checksum: u32,
}

impl Descriptor {
    pub fn new(port: u8, bytes: &[u8]) -> Result<Self, Error> {
        if !(1..=MTU).contains(&bytes.len()) {
            return Err(Error::Length);
        }
        Ok(Self {
            port,
            length: bytes.len() as u16,
            checksum: crc(bytes),
        })
    }

    pub fn size(self) -> usize {
        usize::from(self.length)
    }

    pub fn verify(self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != self.size() {
            return Err(Error::Length);
        }
        if crc(bytes) != self.checksum {
            return Err(Error::Integrity);
        }
        Ok(())
    }

    fn bytes(self) -> [u8; 7] {
        let [lo, hi] = self.length.to_le_bytes();
        let [a, b, c, d] = self.checksum.to_le_bytes();
        [self.port, lo, hi, a, b, c, d]
    }

    fn parse(data: &[u8]) -> Result<Self, Error> {
        let [port, lo, hi, a, b, c, d] = field(data)?;
        let length = u16::from_le_bytes([lo, hi]);
        if !(1..=MTU).contains(&usize::from(length)) {
            return Err(Error::Length);
        }
        Ok(Self {
            port,
            length,
            checksum: u32::from_le_bytes([a, b, c, d]),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Offer(Descriptor),
    Pull,
    Window,
}

impl Command {
    fn encode(self, sequence: u16) -> Frame {
        match self {
            Self::Offer(packet) => encode(sequence, OFFER, &packet.bytes()),
            Self::Pull => encode(sequence, PULL, &[]),
            Self::Window => encode(sequence, WINDOW, &[]),
        }
    }

    /// `None` routes the whole frame back to the ordinary control decoder.
    pub fn decode(frame: &Frame) -> Result<Option<(u16, Self)>, Error> {
        if !matches!(frame[3], OFFER | PULL | WINDOW) {
            return Ok(None);
        }
        let (sequence, opcode, data) = decode(frame)?;
        let cmd = match opcode {
            OFFER => Self::Offer(Descriptor::parse(data)?),
            PULL if data.is_empty() => Self::Pull,
            WINDOW if data.is_empty() => Self::Window,
            _ => return Err(Error::Length),
        };
        Ok(Some((sequence, cmd)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Grant(Window),
    Published(Window),
    Packet(Option<Descriptor>),
    Window(Window),
}

impl Response {
    pub fn encode(self, seq: u16) -> Frame {
        let (op, w) = match self {
            Self::Grant(w) => (OFFER | RESPONSE, w),
            Self::Published(w) => (PUBLISHED, w),
            Self::Window(w) => (WINDOW | RESPONSE, w),
            Self::Packet(None) => return encode(seq, PULL | RESPONSE, &[]),
            Self::Packet(Some(d)) => return encode(seq, PULL | RESPONSE, &d.bytes()),
        };
        encode(seq, op, &[w.credits, w.queued])
    }
}

fn response(frame: &Frame, seq: u16, expected: u8) -> Result<&[u8], Error> {
    let (received, op, bytes) = decode(frame)?;
    if received != seq {
        return Err(Error::Sequence);
    }
    if op != expected {
        return Err(Error::Opcode(op));
    }
    Ok(bytes)
}

impl<L: BulkLink> Client<L> {
    // Keep the client closed across every await, including the bulk transfer
    // and the publication event. Only an entire transaction advances it.
    async fn begin_packet(&mut self, command: Command) -> Result<u16, SessionError<L::Error>> {
        let seq = self.next.ok_or(SessionError::Closed)?;
        let capabilities = self.capabilities.unwrap_or(0);
        let survey = matches!(command, Command::Offer(packet) if packet.port == SURVEY_PORT);
        if capabilities & CAP_PACKETS == 0 || (survey && capabilities & crate::CAP_SURVEY == 0) {
            return Err(SessionError::Protocol(Error::NotOpen));
        }
        self.next = None;
        self.link
            .send(&command.encode(seq))
            .await
            .map_err(SessionError::Link)?;
        Ok(seq)
    }

    async fn read_window(&mut self, seq: u16, op: u8) -> Result<Window, SessionError<L::Error>> {
        let frame = self.link.receive().await.map_err(SessionError::Link)?;
        let [credits, queued] = response(&frame, seq, op)
            .and_then(field)
            .map_err(SessionError::Protocol)?;
        if credits > DEPTH || queued > DEPTH {
            return Err(SessionError::Protocol(Error::Length));
        }
        Ok(Window { credits, queued })
    }

    pub async fn window(&mut self) -> Result<Window, SessionError<L::Error>> {
        let seq = self.begin_packet(Command::Window).await?;
        let window = self.read_window(seq, WINDOW | RESPONSE).await?;
        self.next = seq.checked_add(1);
        Ok(window)
    }

    /// `false` means no data was transferred. Drain egress before retrying.
    pub async fn transmit(
        &mut self,
        port: u8,
        bytes: &[u8],
    ) -> Result<bool, SessionError<L::Error>> {
        let packet = Descriptor::new(port, bytes).map_err(SessionError::Protocol)?;
        let seq = self.begin_packet(Command::Offer(packet)).await?;
        let grant = self.read_window(seq, OFFER | RESPONSE).await?;
        if grant.credits != 0 {
            self.link
                .send_data(bytes)
                .await
                .map_err(SessionError::Link)?;
            self.read_window(seq, PUBLISHED).await?;
        }
        self.next = seq.checked_add(1);
        Ok(grant.credits != 0)
    }

    /// Only `Ok(Some(...))` publishes bytes to the caller. Discard the buffer
    /// on errors or cancellation, including failures after a partial DMA read.
    pub async fn receive_packet(
        &mut self,
        out: &mut [u8; MTU],
    ) -> Result<Option<(u8, usize)>, SessionError<L::Error>> {
        let seq = self.begin_packet(Command::Pull).await?;
        let frame = self.link.receive().await.map_err(SessionError::Link)?;
        let data = response(&frame, seq, PULL | RESPONSE).map_err(SessionError::Protocol)?;
        let packet = if data.is_empty() {
            None
        } else {
            let desc = Descriptor::parse(data).map_err(SessionError::Protocol)?;
            let bytes = &mut out[..desc.size()];
            self.link
                .receive_data(bytes)
                .await
                .map_err(SessionError::Link)?;
            desc.verify(bytes).map_err(SessionError::Protocol)?;
            Some((desc.port, desc.size()))
        };
        self.next = seq.checked_add(1);
        Ok(packet)
    }
}
