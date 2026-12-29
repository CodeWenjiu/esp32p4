//! ESP-Hosted-MCU SDIO V1 framing. See espressif/esp-hosted-mcu v2.12.12,
//! common/esp_hosted_header.h and common/transport/esp_hosted_transport_init.h.
pub mod coexist;
pub mod rpc;
pub mod rx;
pub mod scan;
pub const STA: u8 = 1;
pub const SERIAL: u8 = 3;
pub const HCI: u8 = 4;
pub const PRIVATE: u8 = 5;
pub const HEADER: usize = 12;
pub const MAX: usize = 1536;
pub const END: u32 = 0x1f800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Length,
    Checksum,
    Init,
    Unsupported,
    Fragment,
    Rpc,
}

fn checksum(data: &[u8]) -> u16 {
    data[..6]
        .iter()
        .chain(&data[8..])
        .fold(0u16, |s, &b| s.wrapping_add(b as u16))
}

fn wire_len(header: &[u8]) -> Result<usize, Error> {
    let h = header.get(..HEADER).ok_or(Error::Length)?;
    let n = u16::from_le_bytes([h[2], h[3]]) as usize;
    if h[4..6] != [HEADER as u8, 0] || n == 0 || n > MAX - HEADER {
        return Err(Error::Length);
    }
    Ok(HEADER + n)
}

pub struct Frame<'a> {
    pub interface: u8,
    pub payload: &'a [u8],
}
impl<'a> Frame<'a> {
    pub fn parse(data: &'a [u8], checked: bool) -> Result<Self, Error> {
        let frame = data.get(..wire_len(data)?).ok_or(Error::Length)?;
        if checked && u16::from_le_bytes([frame[6], frame[7]]) != checksum(frame) {
            return Err(Error::Checksum);
        }
        if frame[1] & 1 != 0 {
            return Err(Error::Fragment);
        }
        Ok(Self {
            interface: frame[0],
            payload: &frame[HEADER..],
        })
    }
}

/// TX length excludes SDIO block padding. The HCI H4 type goes in the last header byte.
pub fn encode(
    data: &mut [u8; MAX],
    interface: u8,
    kind: u8,
    seq: u16,
    payload: &[u8],
    checked: bool,
) -> Result<usize, Error> {
    let n = payload.len();
    if n == 0 || n > MAX - HEADER {
        return Err(Error::Length);
    }
    data.fill(0);
    data[0] = interface;
    data[2..4].copy_from_slice(&(n as u16).to_le_bytes());
    data[4] = HEADER as u8;
    data[8..10].copy_from_slice(&seq.to_le_bytes());
    data[11] = kind;
    let end = HEADER + n;
    data[HEADER..end].copy_from_slice(payload);
    if checked {
        let sum = checksum(&data[..end]);
        data[6..8].copy_from_slice(&sum.to_le_bytes());
    }
    Ok(end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Init {
    pub caps: u8,
    pub extended: u32,
    pub version: u32,
    /// In stream mode one SDIO transfer may contain multiple Hosted frames.
    pub streaming: bool,
}
impl Init {
    pub fn parse(frame: Frame<'_>) -> Result<Self, Error> {
        let [0x22, len, mut_tail @ ..] = frame.payload else {
            return Err(Error::Init);
        };
        if frame.interface != PRIVATE || *len as usize != mut_tail.len() {
            return Err(Error::Init);
        }
        let mut tlv = mut_tail;
        let (mut chip, mut caps, mut extended, mut version) = (None, None, 0, 0);
        let mut streaming = None;
        while !tlv.is_empty() {
            let [tag, n, rest @ ..] = tlv else {
                return Err(Error::Length);
            };
            let (v, next) = rest.split_at_checked(*n as usize).ok_or(Error::Length)?;
            match (*tag, v) {
                (0x11, [c]) if caps.is_none() => caps = Some(*c),
                (0x12, [c]) if chip.is_none() => chip = Some(*c),
                (0x16, [a, b, c, d]) => extended = u32::from_le_bytes([*a, *b, *c, *d]),
                (0x17, [a, b, c, d]) => version = u32::from_le_bytes([*a, *b, *c, *d]),
                (0x18, [mode]) if streaming.is_none() && *mode <= 1 => streaming = Some(*mode == 1),
                (0x11 | 0x12 | 0x16..=0x18, _) => return Err(Error::Init),
                _ => (),
            }
            tlv = next;
        }
        if chip != Some(0x0d) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            caps: caps.ok_or(Error::Init)?,
            extended,
            version,
            streaming: streaming.unwrap_or(false),
        })
    }
    pub fn checked(self) -> bool {
        self.caps & 0x80 != 0
    }
    pub fn ble(self) -> bool {
        self.caps & 4 != 0
    }
    pub fn wifi(self) -> bool {
        self.caps & 1 != 0
    }
}
