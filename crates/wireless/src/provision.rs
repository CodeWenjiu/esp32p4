//! One volatile WPA2 profile or explicit SDIO reset on a trusted UART. The checksum detects
//! UART corruption only: the PMK grants network access just like a passphrase.
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

const WIFI: &[u8; 4] = b"P4W\x01";
const RESET: &[u8; 4] = b"P4R\x01";
const SSID_START: usize = 5; // Four-byte tag followed by the SSID length.
const MAX_SSID: usize = 32;
const PMK_START: usize = SSID_START + MAX_SSID;
const CHECK_START: usize = PMK_START + 32;
pub const SIZE: usize = CHECK_START + 4;
pub type Frame = Zeroizing<[u8; SIZE]>;

fn checksum(data: &[u8]) -> [u8; 4] {
    let mut hash = Sha256::digest(data);
    let check = [hash[0], hash[1], hash[2], hash[3]];
    hash[..].zeroize();
    check
}

fn seal(frame: &mut Frame) {
    let (data, check) = frame.split_at_mut(CHECK_START);
    check.copy_from_slice(&checksum(data));
}

/// Separate command tag, no credential fields. Require the exact canonical
/// frame so a malformed or empty Wi-Fi profile can never request a reset.
pub fn sdio_reset() -> Frame {
    let mut frame = Frame::new([0; SIZE]);
    frame[..4].copy_from_slice(RESET);
    seal(&mut frame);
    frame
}

pub fn is_sdio_reset(frame: &Frame) -> bool {
    frame.starts_with(RESET) && frame[..] == sdio_reset()[..]
}

pub fn encode(ssid: &[u8], pmk: &[u8; 32]) -> Option<Frame> {
    if !(1..=MAX_SSID).contains(&ssid.len()) {
        return None;
    }
    let mut bytes = Frame::new([0; SIZE]);
    bytes[..4].copy_from_slice(WIFI);
    bytes[4] = ssid.len() as u8;
    bytes[SSID_START..SSID_START + ssid.len()].copy_from_slice(ssid);
    bytes[PMK_START..CHECK_START].copy_from_slice(pmk);
    seal(&mut bytes);
    Some(bytes)
}

pub fn decode(bytes: &Frame) -> Option<(&[u8], &[u8; 32])> {
    let len = usize::from(bytes[4]);
    let ssid_end = SSID_START + len;
    if !bytes.starts_with(WIFI)
        || !(1..=MAX_SSID).contains(&len)
        || bytes[ssid_end..PMK_START].iter().any(|&b| b != 0)
        || checksum(&bytes[..CHECK_START]) != bytes[CHECK_START..]
    {
        return None;
    }
    Some((
        &bytes[SSID_START..ssid_end],
        bytes[PMK_START..CHECK_START].try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_is_not_a_profile_or_a_fallback_for_bad_input() {
        let mut frame = sdio_reset();
        assert!(is_sdio_reset(&frame));
        assert!(decode(&frame).is_none());
        assert!(!is_sdio_reset(&Frame::new([0; SIZE])));
        assert!(!is_sdio_reset(&encode(b"Test", &[0; 32]).unwrap()));
        for i in 0..SIZE {
            frame[i] ^= 1;
            assert!(!is_sdio_reset(&frame));
            frame[i] ^= 1;
        }
    }

    #[test]
    fn bounded_binary_profile_checks_every_byte() {
        let key = [0xa5; 32];
        assert!(encode(&[], &key).is_none());
        assert!(encode(&[1; 33], &key).is_none());
        for n in 1..=32 {
            let ssid = &[0xff; 32][..n];
            let mut frame = encode(ssid, &key).unwrap();
            assert_eq!(decode(&frame), Some((ssid, &key)));
            for i in 0..SIZE {
                frame[i] ^= 1;
                assert!(decode(&frame).is_none());
                frame[i] ^= 1;
            }
        }
    }

    #[test]
    fn v1_wire_format_is_stable() {
        // Keep offsets and precomputed checksums independent of the codec.
        let key = core::array::from_fn(|i| i as u8);
        let mut wifi = Frame::new([0; 73]);
        wifi[..12].copy_from_slice(b"P4W\x01\x07TestNet");
        wifi[37..69].copy_from_slice(&key);
        wifi[69..].copy_from_slice(&[0xfc, 0x40, 0x35, 0x72]);
        assert_eq!(encode(b"TestNet", &key).unwrap(), wifi);
        assert_eq!(decode(&wifi), Some((&b"TestNet"[..], &key)));

        let mut reset = Frame::new([0; 73]);
        reset[..4].copy_from_slice(b"P4R\x01");
        reset[69..].copy_from_slice(&[0xa9, 0x52, 0xb3, 0x36]);
        assert_eq!(sdio_reset(), reset);
        assert!(is_sdio_reset(&reset));
    }
}
