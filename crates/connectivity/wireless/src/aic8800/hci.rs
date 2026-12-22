//! AIC SDIO Bluetooth mailbox (CONFIG_SDIO_BT, non-TL4 LMAC ABI).
//! The mailbox requires a confirmed combo boot, never the Wi-Fi-only loader.
//! See docs/wireless.md for sources and hardware limits.
use super::{
    control::Response,
    data::Packet,
    fullmac::{self, Poll, Radio, Transport},
};

// TDLS_SDIO_BT_* start at LMAC_FIRST_MSG(TASK_TDLS) + 16.
pub(super) const SEND_REQ: u16 = 0x0c10;
pub(super) const SEND_CFM: u16 = 0x0c11;
pub(super) const RECV_IND: u16 = 0x0c12;
const H4_MAX: usize = 1024;
pub const PARAM_BYTES: usize = 4 + H4_MAX;

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    MailboxLength,
    PacketType(u8),
    PacketLength,
}

pub(crate) fn validate(h4: &[u8], tx: bool) -> Result<(), FrameError> {
    let (expected, payload) = match h4 {
        [1, _, _, n, payload @ ..] if tx => (usize::from(*n), payload),
        [4, _, n, payload @ ..] if !tx => (usize::from(*n), payload),
        [2, _, _, lo, hi, payload @ ..] => (usize::from(u16::from_le_bytes([*lo, *hi])), payload),
        [] | [2, ..] => return Err(FrameError::PacketLength),
        [1, ..] if tx => return Err(FrameError::PacketLength),
        [4, ..] if !tx => return Err(FrameError::PacketLength),
        [kind, ..] => return Err(FrameError::PacketType(*kind)),
    };
    if payload.len() != expected || h4.len() > H4_MAX {
        return Err(FrameError::PacketLength);
    }
    Ok(())
}

/// Encode one host H4 Command or ACL packet as a fixed-size mm_bt_send_req.
pub fn encode(out: &mut [u8; PARAM_BYTES], h4: &[u8]) -> Result<(), FrameError> {
    validate(h4, true)?;
    out[..4].copy_from_slice(&(h4.len() as u32).to_le_bytes());
    out[4..4 + h4.len()].copy_from_slice(h4);
    out[4 + h4.len()..].fill(0);
    Ok(())
}

/// Borrow one controller H4 Event or ACL packet. Never expose unused slot bytes.
pub fn decode(params: &[u8]) -> Result<&[u8], FrameError> {
    let (len, slot) = params
        .split_first_chunk::<4>()
        .ok_or(FrameError::MailboxLength)?;
    let len = u32::from_le_bytes(*len) as usize;
    if len > H4_MAX || (slot.len() != len && slot.len() != H4_MAX) {
        return Err(FrameError::MailboxLength);
    }
    let h4 = &slot[..len];
    validate(h4, false)?;
    Ok(h4)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Info {
    pub hci_version: u8,
    pub hci_revision: u16,
    pub lmp_version: u8,
    pub manufacturer: u16,
    pub lmp_subversion: u16,
    pub features: [u8; 8],
    /// Raw vendor SEND_CFM bytes for version and features, not HCI status.
    pub confirmations: [u8; 2],
    pub le: Option<LeInfo>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LeInfo {
    /// Read Local Supported Commands, not the LE feature mask.
    pub commands: [u8; 64],
    pub features: Option<[u8; 8]>,
    pub buffers: Option<LeBuffers>,
    /// SEND_CFM for commands, LE features, LE buffers and shared buffers.
    pub confirmations: [Option<u8>; 4],
}

#[derive(Debug, PartialEq, Eq)]
pub enum LeBuffers {
    Dedicated {
        bytes: u16,
        packets: u8,
    },
    /// BR/EDR ACL pool (payload bytes per packet, packet count), if readable.
    Shared {
        capacity: Option<(u16, u16)>,
    },
}

impl LeInfo {
    // Bluetooth Core Vol 4, Part E, §6.27 Supported Commands.
    pub fn supports_legacy_scan(&self) -> bool {
        // Both LE Set Scan Parameters and LE Set Scan Enable.
        self.commands[26] & 0x0c == 0x0c
    }

    pub fn supports_legacy_create_connection(&self) -> bool {
        self.commands[26] & 0x10 != 0
    }
}

impl Info {
    pub fn is_le_supported(&self) -> bool {
        self.features[4] & 0x40 != 0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Radio(fullmac::Error<E>),
    UnsupportedSettings(super::boot::combo::Running),
    Frame(FrameError),
    UnexpectedMessage(u16),
    UnexpectedPacket,
    DataDuringProbe {
        opcode: u16,
    },
    UnexpectedH4 {
        opcode: u16,
        kind: u8,
        event: Option<u8>,
    },
    ReplyLength {
        opcode: u16,
        expected: usize,
        received: usize,
    },
    WrongOpcode {
        expected: u16,
        received: u16,
    },
    Controller {
        opcode: u16,
        status: u8,
    },
    NoCommandCredit,
    ReceiveOverflow,
    UnsentPacket,
    ConfirmationTimeout,
    Timeout {
        opcode: u16,
        confirmation: Option<u8>,
        completed: bool,
    },
}

const READ_VERSION: u16 = 0x1001;

const READ_COMMANDS: u16 = 0x1002;
const READ_FEATURES: u16 = 0x1003;
const READ_BUFFER_SIZE: u16 = 0x1005;
const LE_READ_BUFFER_SIZE: u16 = 0x2002;
const LE_READ_FEATURES: u16 = 0x2003;

/// Exclusively probe an idle, already booted combo controller. The previous
/// host must have stopped. Consume the transport even on timeout/cancellation:
/// neither the vendor confirmation nor a late HCI event carries a session ID.
pub async fn probe<T: Transport>(io: T) -> Result<Info, Error<T::Error>> {
    let (mut radio, _, _) = Radio::running(io).await.map_err(Error::Radio)?;
    let (info, _) = read_info(&mut radio).await?;
    Ok(info)
}

/// Exclusive owner of the FullMAC aggregate cursor. No Wi-Fi attach, reset or
/// ROM command is accessible once a session has been handed to a BLE host.
pub struct Mailbox<T> {
    radio: Radio<T>,
    info: Info,
}

impl<T: Transport> Mailbox<T> {
    pub async fn open(io: T) -> Result<Self, Error<T::Error>> {
        let (radio, _, _) = Radio::running(io).await.map_err(Error::Radio)?;
        Self::from_confirmed(radio).await
    }

    /// MM_VERSION already completed on this exclusive transport. In particular,
    /// a fresh boot must not drain unsolicited data or do another warm attach.
    pub(super) async fn from_confirmed(mut radio: Radio<T>) -> Result<Self, Error<T::Error>> {
        let (info, credits) = read_info(&mut radio).await?;
        if credits == 0 {
            return Err(Error::NoCommandCredit);
        }
        if radio.has_pending().map_err(Error::Radio)? {
            return Err(Error::Radio(fullmac::Error::RxNotIdle));
        }
        Ok(Self { radio, info })
    }

    // Only a newly opened mailbox can be consumed here: open verified that
    // its aggregate was exhausted, and run takes ownership permanently.
    pub(super) fn into_parts(self) -> (T, Info) {
        (self.radio.io, self.info)
    }

    pub(super) fn from_port(io: T, info: Info) -> Self {
        Self {
            radio: Radio::confirmed(io),
            info,
        }
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// At most one unconfirmed AIC send. HCI events and ACL packets are
    /// independent of SEND_CFM and may precede it in the same aggregate.
    /// Break stops at a transfer boundary after the final confirmation.
    pub async fn run<P: AsRef<[u8]>>(
        mut self,
        mut tx: impl FnMut() -> core::ops::ControlFlow<(), Option<P>>,
        mut rx: impl FnMut(&[u8]) -> bool,
    ) -> Result<(), Error<T::Error>> {
        let mut remaining = 0u16;
        loop {
            // An aggregate tail predating the next send cannot confirm it.
            if remaining == 0 && !self.radio.has_pending().map_err(Error::Radio)? {
                let core::ops::ControlFlow::Continue(out) = tx() else {
                    return Ok(());
                };
                if let Some(packet) = out {
                    let mut params = [0; PARAM_BYTES];
                    encode(&mut params, packet.as_ref()).map_err(Error::Frame)?;
                    self.radio
                        .send(SEND_REQ, &params)
                        .await
                        .map_err(Error::Radio)?;
                    remaining = 250;
                }
            }
            let packet = self
                .radio
                .next(&mut Poll::Active)
                .await
                .map_err(Error::Radio)?;
            match packet {
                Packet::Other => (),
                Packet::Message(Response {
                    id: SEND_CFM,
                    params: [_],
                }) if remaining != 0 => {
                    remaining = 0;
                }
                Packet::Message(Response {
                    id: RECV_IND,
                    params,
                }) => {
                    if !rx(decode(params).map_err(Error::Frame)?) {
                        return Err(Error::ReceiveOverflow);
                    }
                }
                Packet::Message(msg) => return Err(Error::UnexpectedMessage(msg.id)),
                Packet::Data(_) => return Err(Error::UnexpectedPacket),
            }
            if remaining != 0 {
                remaining -= 1;
                if remaining == 0 {
                    return Err(Error::ConfirmationTimeout);
                }
            }
        }
    }
}

async fn read_info<T: Transport>(radio: &mut Radio<T>) -> Result<(Info, u8), Error<T::Error>> {
    let mut credits = 1;
    let mut v = [0; 8];
    let first = read(radio, &mut credits, READ_VERSION, &mut v).await?;
    let mut features = [0; 8];
    let second = read(radio, &mut credits, READ_FEATURES, &mut features).await?;
    let mut info = Info {
        hci_version: v[0],
        hci_revision: u16::from_le_bytes([v[1], v[2]]),
        lmp_version: v[3],
        manufacturer: u16::from_le_bytes([v[4], v[5]]),
        lmp_subversion: u16::from_le_bytes([v[6], v[7]]),
        features,
        confirmations: [first, second],
        le: None,
    };
    if info.is_le_supported() {
        info.le = Some(read_le(radio, &mut credits).await?);
    }
    Ok((info, credits))
}

async fn read_le<T: Transport>(
    radio: &mut Radio<T>,
    credits: &mut u8,
) -> Result<LeInfo, Error<T::Error>> {
    let mut commands = [0; 64];
    let mut confirmations = [None; 4];
    confirmations[0] = Some(read(radio, credits, READ_COMMANDS, &mut commands).await?);
    let mut features = None;
    if commands[25] & 0x04 != 0 {
        let mut mask = [0; 8];
        confirmations[1] = Some(read(radio, credits, LE_READ_FEATURES, &mut mask).await?);
        features = Some(mask);
    }
    let mut buffers = None;
    if commands[25] & 0x02 != 0 {
        let mut le = [0; 3];
        confirmations[2] = Some(read(radio, credits, LE_READ_BUFFER_SIZE, &mut le).await?);
        let bytes = u16::from_le_bytes([le[0], le[1]]);
        let packets = le[2];
        buffers = Some(match (bytes, packets) {
            (0, 0) => {
                // No dedicated LE pool. Read the shared ACL capacity only if
                // advertised; the SCO length and count are unrelated.
                let mut capacity = None;
                if commands[14] & 0x80 != 0 {
                    let mut acl = [0; 7];
                    confirmations[3] =
                        Some(read(radio, credits, READ_BUFFER_SIZE, &mut acl).await?);
                    capacity = Some((
                        u16::from_le_bytes([acl[0], acl[1]]),
                        u16::from_le_bytes([acl[3], acl[4]]),
                    ));
                }
                LeBuffers::Shared { capacity }
            }
            (0, _) | (_, 0) => return Err(Error::UnexpectedPacket),
            _ => LeBuffers::Dedicated { bytes, packets },
        });
    }
    Ok(LeInfo {
        commands,
        features,
        buffers,
        confirmations,
    })
}

// One command at a time. AIC's SEND_CFM and the controller's Command
// Complete may arrive in either order. Only expose data on dual success.
async fn read<T: Transport>(
    radio: &mut Radio<T>,
    credits: &mut u8,
    opcode: u16,
    out: &mut [u8],
) -> Result<u8, Error<T::Error>> {
    if *credits == 0 {
        return Err(Error::NoCommandCredit);
    }
    // An aggregate tail predating this request cannot acknowledge it.
    if radio.has_pending().map_err(Error::Radio)? {
        return Err(Error::Radio(fullmac::Error::RxNotIdle));
    }
    let [lo, hi] = opcode.to_le_bytes();
    let mut params = [0; PARAM_BYTES];
    encode(&mut params, &[1, lo, hi, 0]).map_err(Error::Frame)?;
    radio.send(SEND_REQ, &params).await.map_err(Error::Radio)?;
    let mut confirmation = None;
    let mut complete = None;
    for _ in 0..250 {
        match radio.next(&mut Poll::Active).await.map_err(Error::Radio)? {
            Packet::Other => continue,
            Packet::Message(Response {
                id: SEND_CFM,
                params: [raw],
            }) if confirmation.is_none() => {
                confirmation = Some(*raw);
            }
            Packet::Message(Response {
                id: RECV_IND,
                params,
            }) if complete.is_none() => {
                let event = decode(params).map_err(Error::Frame)?;
                let [4, 0x0e, _, credits, lo, hi, status, data @ ..] = event else {
                    // Only record validated packet metadata, never ACL payloads.
                    return Err(Error::UnexpectedH4 {
                        opcode,
                        kind: event[0],
                        event: (event[0] == 4).then_some(event[1]),
                    });
                };
                let received = u16::from_le_bytes([*lo, *hi]);
                if received != opcode {
                    return Err(Error::WrongOpcode {
                        expected: opcode,
                        received,
                    });
                }
                if *status != 0 {
                    return Err(Error::Controller {
                        opcode,
                        status: *status,
                    });
                }
                if data.len() != out.len() {
                    return Err(Error::ReplyLength {
                        opcode,
                        expected: out.len(),
                        received: data.len(),
                    });
                }
                out.copy_from_slice(data);
                complete = Some(*credits);
            }
            Packet::Message(msg) => return Err(Error::UnexpectedMessage(msg.id)),
            Packet::Data(_) => return Err(Error::DataDuringProbe { opcode }),
        }
        if let (Some(raw), Some(remaining)) = (confirmation, complete) {
            *credits = remaining;
            return Ok(raw);
        }
    }
    Err(Error::Timeout {
        opcode,
        confirmation,
        completed: complete.is_some(),
    })
}
