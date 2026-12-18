//! SDIO fullmac hostdesc (non-ADMA, non-split) and 60-byte hw_rxhdr.
use super::control::{self, Error, Response};

pub(super) enum Packet<'a> {
    Message(Response<'a>),
    ScanResult(&'a [u8]),
    Data(&'a [u8]),
    Other,
}

/// Split one frame from an aggregate. Data lengths exclude the hardware
/// header; command lengths exclude just the four-byte transport header.
pub(super) fn split(bytes: &[u8]) -> Result<(Packet<'_>, usize), Error> {
    let &[lo, hi, kind, _] = bytes.first_chunk().ok_or(Error::Truncated)?;
    let len = usize::from(u16::from_le_bytes([lo, hi]));
    let header = if kind & 0x10 == 0 { 60 } else { 4 };
    let consumed = header + len.next_multiple_of(4);
    if len == 0 || consumed > bytes.len() {
        return Err(Error::InvalidLength(len));
    }
    let packet = match kind & 0x7f {
        0x11 => match control::decode(bytes)?.0 {
            // SCANU_RESULT_IND can also arrive during a join, after SCANU_START_CFM.
            Response { id: 0x1004, params } => Packet::ScanResult(params),
            reply => Packet::Message(reply),
        },
        0x12 | 0x13 => Packet::Other,
        _ if header == 60 => Packet::Data(&bytes[..header + len]),
        _ => return Err(Error::UnexpectedHeader([lo, hi, kind, bytes[3]])),
    };
    Ok((packet, consumed))
}

#[derive(Clone, Copy)]
pub(super) struct Link {
    pub vif: u8,
    pub peer: u8,
    pub qos: bool,
    pub bssid: [u8; 6],
    pub mac: [u8; 6],
}

/// Per-key, per-priority receive counters. A non-QoS MSDU uses priority 0.
pub(super) struct Ccmp {
    group_index: u8,
    last: [[u64; 16]; 2],
}

impl Ccmp {
    pub fn new(group_index: u8, rsc: u64) -> Self {
        Self {
            group_index,
            last: [[0; 16], [rsc; 16]],
        }
    }

    fn accept(&mut self, group: bool, tid: u8, iv: &[u8; 8]) -> Option<()> {
        let index = if group { self.group_index } else { 0 };
        if iv[2] != 0 || iv[3] != (index << 6 | 0x20) {
            return None;
        }
        let pn = u64::from_le_bytes([iv[0], iv[1], iv[4], iv[5], iv[6], iv[7], 0, 0]);
        let last = &mut self.last[usize::from(group)][usize::from(tid)];
        if pn <= *last {
            return None;
        }
        *last = pn;
        Some(())
    }
}

impl Link {
    pub fn encode(&self, eth: &[u8], out: &mut [u8; 1536]) -> Result<usize, Error> {
        if !(14..=1514).contains(&eth.len()) || eth[6..12] != self.mac {
            return Err(Error::InvalidLength(eth.len()));
        }
        let payload = &eth[14..];
        let len = 28 + payload.len();
        let wire = (4 + len).next_multiple_of(512);
        out[..wire].fill(0);
        out[..2].copy_from_slice(&(len as u16).to_le_bytes());
        out[2] = 1;
        out[3] = control::crc8(&out[..3]);
        out[4..6].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        // Ordinary Ethernet frames use hostid=0, no management confirmation.
        out[12..26].copy_from_slice(&eth[..14]);
        out[26..30].copy_from_slice(&[1, if self.qos { 0 } else { 0xff }, self.vif, self.peer]);
        out[32..32 + payload.len()].copy_from_slice(payload);
        Ok(wire)
    }

    pub fn ethernet(&self, frame: &[u8], out: &mut [u8; 1514]) -> Option<usize> {
        self.decode(frame, out, None)
    }

    /// The FullMAC authenticates and decrypts CCMP, leaving the IV in the MPDU.
    pub fn decode(
        &self,
        frame: &[u8],
        out: &mut [u8; 1514],
        ccmp: Option<&mut Ccmp>,
    ) -> Option<usize> {
        let mpdu = frame.get(60..)?;
        if frame[48] & 0xc7 != 0x40
            || frame[49] != self.vif
            || frame[50] != self.peer
            || frame[37] & 1 != 0
        {
            return None;
        }
        let hdr = mpdu.first_chunk::<24>()?;
        if !matches!(hdr[0], 0x08 | 0x88)
            || hdr[1] & 0x07 != 2
            || (hdr[1] & 0x40 != 0) != ccmp.is_some()
            || hdr[22] & 15 != 0
            || hdr[10..16] != self.bssid
            || (hdr[4] & 1 == 0 && hdr[4..10] != self.mac)
        {
            return None;
        }
        let mut offset = 24;
        let mut tid = 0;
        if hdr[0] == 0x88 {
            if mpdu.get(24)? & 0x80 != 0 {
                return None;
            }
            tid = mpdu[24] & 15;
            offset += 2;
        }
        if hdr[1] & 0x80 != 0 {
            offset += 4;
        }
        let decryption = (frame[36] >> 2) & 7;
        if let Some(keys) = ccmp {
            // Reject FIFO/PHY errors and require frm_successful_rx before advancing PN.
            if decryption != 3 || frame[36] & 0xe0 != 0 || frame[37] & 0x23 != 0x20 {
                return None;
            }
            keys.accept(hdr[4] & 1 != 0, tid, mpdu.get(offset..)?.first_chunk()?)?;
            offset += 8;
        } else if decryption != 0 {
            return None;
        }
        let msdu = mpdu
            .get(offset..)?
            .strip_prefix(&[0xaa, 0xaa, 3, 0, 0, 0])?;
        if !(2..=1502).contains(&msdu.len()) {
            return None;
        }
        out[..6].copy_from_slice(&hdr[4..10]);
        out[6..12].copy_from_slice(&hdr[16..22]);
        out[12..12 + msdu.len()].copy_from_slice(msdu);
        Some(12 + msdu.len())
    }
}

#[cfg(test)]
mod tests;
