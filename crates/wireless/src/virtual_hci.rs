//! Framing for the UART-only BLE test, never sent to an AIC device.
use super::checksum;
use crate::aic8800::hci;

pub const HEADER: usize = 6;
pub const MAX: usize = HEADER + 260 + 4;

#[derive(Clone, Copy)]
pub enum Direction {
    ToController,
    ToHost,
}

impl Direction {
    fn tag(self) -> [u8; 2] {
        match self {
            Self::ToController => *b"C1",
            Self::ToHost => *b"H1",
        }
    }

    pub fn size(self, header: &[u8], sequence: u16) -> Option<usize> {
        let [a, b, lo, hi, n, m] = *header.first_chunk::<HEADER>()?;
        let len = usize::from(u16::from_le_bytes([n, m]));
        ([a, b] == self.tag()
            && u16::from_le_bytes([lo, hi]) == sequence
            && (3..=260).contains(&len))
        .then_some(HEADER + len + 4)
    }

    pub fn encode<'a>(
        self,
        sequence: u16,
        packet: &[u8],
        buf: &'a mut [u8; MAX],
    ) -> Option<&'a [u8]> {
        hci::validate(packet, matches!(self, Self::ToController)).ok()?;
        let frame = buf.get_mut(..HEADER + packet.len() + 4)?;
        let (data, check) = frame.split_at_mut(HEADER + packet.len());
        data[..2].copy_from_slice(&self.tag());
        data[2..4].copy_from_slice(&sequence.to_le_bytes());
        data[4..HEADER].copy_from_slice(&(packet.len() as u16).to_le_bytes());
        data[HEADER..].copy_from_slice(packet);
        check.copy_from_slice(&checksum(data));
        Some(frame)
    }

    pub fn decode(self, sequence: u16, frame: &[u8]) -> Option<&[u8]> {
        if self.size(frame, sequence)? != frame.len() {
            return None;
        }
        let (data, check) = frame.split_at(frame.len() - 4);
        let packet = &data[HEADER..];
        hci::validate(packet, matches!(self, Self::ToController)).ok()?;
        (checksum(data) == check).then_some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, *};

    #[test]
    fn rejects_corruption_replay_truncation_and_reflection() {
        let mut buf = [0; MAX];
        let packet = [4, 14, 4, 1, 3, 12, 0];
        let frame = ToHost.encode(259, &packet, &mut buf).unwrap();
        assert_eq!(ToHost.decode(259, frame), Some(&packet[..]));
        assert_eq!(ToHost.decode(258, frame), None);
        assert_eq!(ToController.decode(259, frame), None);
        for n in 0..frame.len() {
            assert_eq!(ToHost.decode(259, &frame[..n]), None);
            let mut bad = [0; MAX];
            bad[..frame.len()].copy_from_slice(frame);
            bad[n] ^= 1;
            assert_eq!(ToHost.decode(259, &bad[..frame.len()]), None);
        }
        assert!(ToController.encode(0, &packet, &mut buf).is_none());
        assert!(ToHost.encode(0, &[4, 14, 1], &mut buf).is_none());
        let mut acl = [0; 261];
        acl[0] = 2;
        acl[4] = 1;
        assert!(ToHost.encode(0, &acl, &mut buf).is_none());
        acl[3..5].copy_from_slice(&255u16.to_le_bytes());
        let frame = ToController.encode(0, &acl[..260], &mut buf).unwrap();
        assert_eq!(ToController.decode(0, frame), Some(&acl[..260]));
    }
}
