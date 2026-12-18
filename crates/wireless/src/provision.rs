//! One volatile WPA2 profile or explicit SDIO reset on a trusted UART. The checksum detects
//! UART corruption only: the PMK grants network access just like a passphrase.
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

const WIFI: &[u8; 4] = b"P4W\x01";
const NET: &[u8; 4] = b"P4N\x01";
const SELF: &[u8; 4] = b"P4S\x01";
const RESET: &[u8; 4] = b"P4R\x01";
const TARGETS: &[u8; 4] = b"P4T\x01";
const SSID_START: usize = 5; // Four-byte tag followed by the SSID length.
const MAX_SSID: usize = 32;
const PMK_START: usize = SSID_START + MAX_SSID;
const CHECK_START: usize = PMK_START + 32;
const HOST_START: usize = SSID_START;
const NTP_START: usize = PMK_START;
const MAX_HOST: usize = 32;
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

fn is_valid_profile(bytes: &Frame, tag: &[u8; 4]) -> bool {
    let len = usize::from(bytes[4]);
    let ssid_end = SSID_START + len;
    bytes.starts_with(tag)
        && (1..=MAX_SSID).contains(&len)
        && bytes[ssid_end..PMK_START].iter().all(|&b| b == 0)
        && checksum(&bytes[..CHECK_START]) == bytes[CHECK_START..]
}

/// Turn a valid ordinary Wi-Fi profile into the explicit network-check variant.
pub fn enable_net_check(frame: &mut Frame) -> bool {
    if !is_valid_profile(frame, WIFI) {
        return false;
    }
    frame[..4].copy_from_slice(NET);
    seal(frame);
    true
}

pub fn is_net_check(frame: &Frame) -> bool {
    is_valid_profile(frame, NET)
}

/// Turn a valid ordinary Wi-Fi profile into the board-side self-check variant.
pub fn enable_self_check(frame: &mut Frame) -> bool {
    if !is_valid_profile(frame, WIFI) {
        return false;
    }
    frame[..4].copy_from_slice(SELF);
    seal(frame);
    true
}

pub fn is_self_check(frame: &Frame) -> bool {
    is_valid_profile(frame, SELF)
}

pub fn decode(bytes: &Frame) -> Option<(&[u8], &[u8; 32])> {
    if !is_valid_profile(bytes, WIFI)
        && !is_valid_profile(bytes, NET)
        && !is_valid_profile(bytes, SELF)
    {
        return None;
    }
    let len = usize::from(bytes[4]);
    let ssid_end = SSID_START + len;
    Some((
        &bytes[SSID_START..ssid_end],
        bytes[PMK_START..CHECK_START].try_into().ok()?,
    ))
}

fn valid_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    if !(1..=MAX_HOST).contains(&bytes.len())
        || !bytes.contains(&b'.')
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        || bytes.iter().all(|&b| b.is_ascii_digit() || b == b'.')
    {
        return false;
    }
    host.split('.')
        .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
}

fn parse_host(slot: &[u8]) -> Option<&str> {
    let len = slot.iter().position(|&b| b == 0).unwrap_or(slot.len());
    if len == 0 || len > MAX_HOST || slot[len..].iter().any(|&b| b != 0) {
        return None;
    }
    let host = core::str::from_utf8(&slot[..len]).ok()?;
    valid_host(host).then_some(host)
}

/// Encode two DNS host targets in the independent second frame format.
pub fn targets(http: &str, ntp: &str) -> Option<Frame> {
    if !valid_host(http) || !valid_host(ntp) {
        return None;
    }
    let mut frame = Frame::new([0; SIZE]);
    frame[..4].copy_from_slice(TARGETS);
    frame[HOST_START..HOST_START + http.len()].copy_from_slice(http.as_bytes());
    frame[NTP_START..NTP_START + ntp.len()].copy_from_slice(ntp.as_bytes());
    seal(&mut frame);
    Some(frame)
}

pub fn decode_targets(frame: &Frame) -> Option<(&str, &str)> {
    if !frame.starts_with(TARGETS)
        || frame[4] != 0
        || checksum(&frame[..CHECK_START]) != frame[CHECK_START..]
    {
        return None;
    }
    Some((
        parse_host(&frame[HOST_START..NTP_START])?,
        parse_host(&frame[NTP_START..CHECK_START])?,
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
        assert!(!is_net_check(&frame));
        for i in 0..SIZE {
            frame[i] ^= 1;
            assert!(!is_sdio_reset(&frame));
            assert!(!is_net_check(&frame));
            frame[i] ^= 1;
        }
    }

    #[test]
    fn net_check_reseals_and_rejects_irregular_frames() {
        let key = [0x5a; 32];
        let mut frame = encode(b"TestNet", &key).unwrap();
        assert!(enable_net_check(&mut frame));
        assert!(is_net_check(&frame));
        assert!(!is_sdio_reset(&frame));
        assert_eq!(decode(&frame), Some((&b"TestNet"[..], &key)));
        assert_eq!(&frame[..4], NET);
        assert_eq!(&frame[CHECK_START..], &checksum(&frame[..CHECK_START])[..]);

        let unchanged = |candidate: &mut Frame| {
            let before = **candidate;
            assert!(!enable_net_check(candidate));
            assert_eq!(candidate[..], before[..]);
        };
        unchanged(&mut frame);
        for i in 0..SIZE {
            frame[i] ^= 1;
            assert!(!is_net_check(&frame));
            assert!(decode(&frame).is_none());
            frame[i] ^= 1;
        }

        let mut wifi = encode(b"TestNet", &key).unwrap();
        for i in 0..SIZE {
            wifi[i] ^= 1;
            unchanged(&mut wifi);
            wifi[i] ^= 1;
        }

        let mut reset = sdio_reset();
        unchanged(&mut reset);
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

    #[test]
    fn self_check_is_derived_only_from_valid_wifi() {
        let key = [0x3c; 32];
        let mut frame = encode(b"SelfCheck", &key).unwrap();
        assert!(enable_self_check(&mut frame));
        assert!(is_self_check(&frame));
        assert!(!is_net_check(&frame));
        assert!(!is_sdio_reset(&frame));
        assert_eq!(decode(&frame), Some((&b"SelfCheck"[..], &key)));
        assert!(decode_targets(&frame).is_none());
        assert_eq!(&frame[..4], SELF);
        assert_eq!(&frame[CHECK_START..], &checksum(&frame[..CHECK_START])[..]);
        assert!(!enable_self_check(&mut frame));
        assert!(!enable_net_check(&mut frame));

        let unchanged = |candidate: &mut Frame| {
            let before = **candidate;
            assert!(!enable_self_check(candidate));
            assert_eq!(candidate[..], before[..]);
        };
        let mut net = encode(b"NetCheck", &key).unwrap();
        assert!(enable_net_check(&mut net));
        unchanged(&mut net);
        unchanged(&mut sdio_reset());
        let mut target = targets("a.example", "b.example").unwrap();
        unchanged(&mut target);

        for i in 0..SIZE {
            frame[i] ^= 1;
            assert!(!is_self_check(&frame));
            assert!(decode(&frame).is_none());
            frame[i] ^= 1;
        }
    }

    #[test]
    fn targets_roundtrip_and_format_bounds() {
        let http = "api.example.com";
        let ntp = "pool.ntp.org";
        let frame = targets(http, ntp).unwrap();
        assert_eq!(&frame[..4], TARGETS);
        assert_eq!(frame[4], 0);
        assert_eq!(&frame[CHECK_START..], &checksum(&frame[..CHECK_START])[..]);
        assert_eq!(decode_targets(&frame), Some((http, ntp)));
        assert!(decode(&frame).is_none());
        assert!(!is_net_check(&frame));
        assert!(!is_self_check(&frame));
        assert!(!is_sdio_reset(&frame));

        let h32 = "aaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbb";
        let h33 = "aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbb";
        let n32 = "ccccccccccccccc.dddddddddddddddd";
        assert_eq!(h32.len(), 32);
        assert_eq!(n32.len(), 32);
        assert_eq!(h33.len(), 33);
        let max = targets(h32, n32).unwrap();
        assert_eq!(decode_targets(&max), Some((h32, n32)));
        assert!(targets(h33, n32).is_none());
        assert!(targets(n32, h33).is_none());
        assert!(targets("a.b", "c.d").is_some());

        for bad in [
            "",
            "a",
            ".a",
            "a.",
            "a..b",
            "-a.b",
            "a-.b",
            "a.-b",
            "a.b-",
            "a b.c",
            "a_b.c",
            "a.b\n",
            "a.b/c",
            "a.b:80",
            "a.b\0",
            "192.168.1.1",
            "1.2.3.4",
            "::1",
        ] {
            assert!(targets(bad, ntp).is_none());
            assert!(targets(http, bad).is_none());
        }
    }

    #[test]
    fn targets_reject_corruption_and_noncanonical_bytes() {
        let http = "a.example";
        let ntp = "b.example";
        for i in 0..SIZE {
            let mut corrupted = targets(http, ntp).unwrap();
            corrupted[i] ^= 1;
            assert!(decode_targets(&corrupted).is_none());
        }

        for offset in [HOST_START + http.len(), NTP_START + ntp.len()] {
            let mut bad = targets(http, ntp).unwrap();
            // Keep the first NUL: replacing it would simply extend the hostname.
            bad[offset + 1] = b'x';
            seal(&mut bad);
            assert!(decode_targets(&bad).is_none());
        }

        let mut bad_byte4 = targets(http, ntp).unwrap();
        bad_byte4[4] = 1;
        seal(&mut bad_byte4);
        assert!(decode_targets(&bad_byte4).is_none());

        let mut bad_tag = targets(http, ntp).unwrap();
        bad_tag[3] = 2;
        seal(&mut bad_tag);
        assert!(decode_targets(&bad_tag).is_none());

        let key = [0x44; 32];
        let profile = encode(b"a.example", &key).unwrap();
        assert!(decode_targets(&profile).is_none());
    }
}
