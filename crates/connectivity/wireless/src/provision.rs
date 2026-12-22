//! One volatile WPA2 profile or explicit SDIO/BLE diagnostic on a trusted UART. The checksum detects
//! UART corruption only: the PMK grants network access just like a passphrase.
use crate::aic8800::boot::combo::{SDIO_REFERENCE, SdioConfig};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

#[path = "virtual_hci.rs"]
pub mod virtual_hci;

const WIFI: &[u8; 4] = b"P4W\x01";
const NET: &[u8; 4] = b"P4N\x01";
const BENCH: &[u8; 4] = b"P4B\x01";
pub const BENCH_SIZE: usize = 1024;
const SELF: &[u8; 4] = b"P4S\x01";
const RESET: &[u8; 4] = b"P4R\x01";
const BLE: &[u8; 4] = b"P4L\x01";
const COMBO: &[u8; 4] = b"P4C\x01";
const TIMING: &[u8; 4] = b"P4D\x01";
const TARGETS: &[u8; 4] = b"P4T\x01";
const STRESS: &[u8; 4] = b"P4T\x02";
const HIGH_SPEED: &[u8; 4] = b"P4T\x03";
const DOWNLOAD: &[u8; 4] = b"P4U\x01";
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

/// One BLE operation. Addresses use display order, not HCI little-endian order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleRequest {
    /// Read the running FullMAC profile without issuing any HCI command.
    Inspect,
    Scan,
    Connect {
        random: bool,
        address: [u8; 6],
    },
}

impl BleRequest {
    pub fn encode(self) -> Option<Frame> {
        let mut frame = Frame::new([0; SIZE]);
        frame[..4].copy_from_slice(BLE);
        if self == Self::Inspect {
            frame[4] = 3;
        } else if let Self::Connect { random, address } = self {
            if address == [0; 6] || address == [0xff; 6] || (random && address[0] >> 6 == 2) {
                return None;
            }
            frame[4] = if random { 2 } else { 1 };
            frame[5..11].copy_from_slice(&address);
        }
        seal(&mut frame);
        Some(frame)
    }

    /// Separate tag for a cold boot with the exact SDIO COANT reference profile.
    /// A valid frame still requires the independently verified firmware bundle.
    pub fn encode_combo(self, settings_base: u32) -> Option<Frame> {
        if self == Self::Inspect {
            return None;
        }
        SdioConfig::new(settings_base, SDIO_REFERENCE)?;
        let mut frame = self.encode()?;
        frame[..4].copy_from_slice(COMBO);
        frame[11..15].copy_from_slice(&settings_base.to_le_bytes());
        seal(&mut frame);
        Some(frame)
    }

    pub fn decode_combo(frame: &Frame) -> Option<(Self, SdioConfig)> {
        if !frame.starts_with(COMBO) {
            return None;
        }
        let base = u32::from_le_bytes(frame[11..15].try_into().ok()?);
        let request = Self::operation(frame)?;
        if request.encode_combo(base)?[..] != frame[..] {
            return None;
        }
        Some((request, SdioConfig::new(base, SDIO_REFERENCE)?))
    }

    pub fn decode(frame: &Frame) -> Option<Self> {
        if !frame.starts_with(BLE) {
            return None;
        }
        let request = Self::operation(frame)?;
        (request.encode()?[..] == frame[..]).then_some(request)
    }

    fn operation(frame: &Frame) -> Option<Self> {
        Some(match frame[4] {
            0 => Self::Scan,
            3 => Self::Inspect,
            kind @ (1 | 2) => Self::Connect {
                random: kind == 2,
                address: frame[5..11].try_into().ok()?,
            },
            _ => return None,
        })
    }
}

/// A passive scan plan without credentials. Below 25 MHz the HAL ignores phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdioTiming {
    pub mhz: u8,
    pub phase: u8,
    pub divider: u8,
}

impl SdioTiming {
    /// Shared by the passive diagnostic and opt-in network self-check.
    pub const HIGH_SPEED: Self = Self {
        mhz: 40,
        phase: 1,
        divider: 4,
    };

    pub fn encode(self) -> Option<Frame> {
        let Self {
            mhz,
            phase,
            divider,
        } = self;
        if !matches!((mhz, phase), (20, 0) | (40, 0..=3)) || !matches!(divider, 2 | 4) {
            return None;
        }
        let mut frame = Frame::new([0; SIZE]);
        frame[..4].copy_from_slice(TIMING);
        frame[4..7].copy_from_slice(&[mhz, phase, divider]);
        seal(&mut frame);
        Some(frame)
    }

    pub fn decode(frame: &Frame) -> Option<Self> {
        if !frame.starts_with(TIMING) {
            return None;
        }
        let plan = Self {
            mhz: frame[4],
            phase: frame[5],
            divider: frame[6],
        };
        (frame[..] == plan.encode()?[..]).then_some(plan)
    }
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

fn enable_check(frame: &mut Frame, tag: &[u8; 4]) -> bool {
    if !is_valid_profile(frame, WIFI) {
        return false;
    }
    frame[..4].copy_from_slice(tag);
    seal(frame);
    true
}

/// Turn a valid ordinary Wi-Fi profile into the LAN responder variant.
pub fn enable_net_check(frame: &mut Frame) -> bool {
    enable_check(frame, NET)
}

pub fn is_net_check(frame: &Frame) -> bool {
    is_valid_profile(frame, NET)
}

pub fn enable_bench(frame: &mut Frame) -> bool {
    enable_check(frame, BENCH)
}

pub fn is_bench(frame: &Frame) -> bool {
    is_valid_profile(frame, BENCH)
}

/// Turn a valid ordinary Wi-Fi profile into the board-side self-check variant.
pub fn enable_self_check(frame: &mut Frame) -> bool {
    enable_check(frame, SELF)
}

pub fn is_self_check(frame: &Frame) -> bool {
    is_valid_profile(frame, SELF)
}

pub fn decode(bytes: &Frame) -> Option<(&[u8], &[u8; 32])> {
    if !is_valid_profile(bytes, WIFI)
        && !is_valid_profile(bytes, NET)
        && !is_valid_profile(bytes, SELF)
        && !is_bench(bytes)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckPlan<'a> {
    pub http: &'a str,
    pub ntp: &'a str,
    pub rounds: u8,
    pub high_speed: bool,
}

fn encode_plan(tag: &[u8; 4], count: u8, http: &str, ntp: &str) -> Option<Frame> {
    if !valid_host(http) || !valid_host(ntp) {
        return None;
    }
    let mut frame = Frame::new([0; SIZE]);
    frame[..4].copy_from_slice(tag);
    frame[4] = count;
    frame[HOST_START..HOST_START + http.len()].copy_from_slice(http.as_bytes());
    frame[NTP_START..NTP_START + ntp.len()].copy_from_slice(ntp.as_bytes());
    seal(&mut frame);
    Some(frame)
}

pub fn targets(http: &str, ntp: &str) -> Option<Frame> {
    encode_plan(TARGETS, 0, http, ntp)
}

/// Distinct versions prevent older receivers silently dropping the count or speed.
pub fn stress_targets(http: &str, ntp: &str, rounds: u8) -> Option<Frame> {
    if !(2..=30).contains(&rounds) {
        return None;
    }
    encode_plan(STRESS, rounds, http, ntp)
}

pub fn high_speed_targets(http: &str, ntp: &str, rounds: u8) -> Option<Frame> {
    if !(1..=30).contains(&rounds) {
        return None;
    }
    encode_plan(HIGH_SPEED, rounds, http, ntp)
}

pub fn decode_targets(frame: &Frame) -> Option<(&str, &str)> {
    let plan = decode_plan(frame)?;
    (plan.rounds == 1 && !plan.high_speed).then_some((plan.http, plan.ntp))
}

pub fn decode_plan(frame: &Frame) -> Option<CheckPlan<'_>> {
    let (rounds, high_speed) = match (&frame[..4], frame[4]) {
        (tag, 0) if tag == TARGETS => (1, false),
        (tag, n @ 2..=30) if tag == STRESS => (n, false),
        (tag, n @ 1..=30) if tag == HIGH_SPEED => (n, true),
        _ => return None,
    };
    if checksum(&frame[..CHECK_START]) != frame[CHECK_START..] {
        return None;
    }
    Some(CheckPlan {
        http: parse_host(&frame[HOST_START..NTP_START])?,
        ntp: parse_host(&frame[NTP_START..CHECK_START])?,
        rounds,
        high_speed,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadPlan<'a> {
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
    pub high_speed: bool,
}

impl<'a> DownloadPlan<'a> {
    fn parse(url: &'a str, high_speed: bool) -> Option<Self> {
        let target = url.strip_prefix("http://")?;
        let (authority, path) = target.split_at(target.find('/')?);
        let (host, port) = match authority.split_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => {
                (name, port.parse().ok()?)
            }
            Some(_) => return None,
            None => (authority, 80),
        };
        if port == 0
            || (!valid_host(host) && host.parse::<core::net::Ipv4Addr>().is_err())
            || !path
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\'))
        {
            return None;
        }
        Some(Self {
            host,
            port,
            path,
            high_speed,
        })
    }
}

/// The second frame carries the original URL, not any Wi-Fi credentials.
pub fn download_targets(url: &str, high_speed: bool) -> Option<Frame> {
    if url.len() > CHECK_START - HOST_START {
        return None;
    }
    DownloadPlan::parse(url, high_speed)?;
    let mut frame = Frame::new([0; SIZE]);
    frame[..4].copy_from_slice(DOWNLOAD);
    frame[4] = u8::from(high_speed);
    frame[HOST_START..HOST_START + url.len()].copy_from_slice(url.as_bytes());
    seal(&mut frame);
    Some(frame)
}

pub fn decode_download(frame: &Frame) -> Option<DownloadPlan<'_>> {
    if !frame.starts_with(DOWNLOAD)
        || frame[4] > 1
        || checksum(&frame[..CHECK_START]) != frame[CHECK_START..]
    {
        return None;
    }
    let url = core::str::from_utf8(&frame[HOST_START..CHECK_START])
        .ok()?
        .trim_end_matches('\0');
    DownloadPlan::parse(url, frame[4] == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combo_request_is_distinct_from_warm_ble() {
        let request = BleRequest::Connect {
            random: true,
            address: [0xc1, 1, 2, 3, 4, 5],
        };
        assert!(BleRequest::decode_combo(&request.encode().unwrap()).is_none());
        assert!(request.encode_combo(0).is_none());
        let mut frame = request.encode_combo(0x8000_0000).unwrap();
        assert!(BleRequest::decode(&frame).is_none());
        assert_eq!(BleRequest::decode_combo(&frame).unwrap().0, request);
        frame[11] ^= 4;
        assert!(BleRequest::decode_combo(&frame).is_none());
        frame[15] = 1;
        seal(&mut frame);
        assert!(BleRequest::decode_combo(&frame).is_none());
    }

    #[test]
    fn ble_request_requires_exact_tag_checksum_and_reserved_bytes() {
        assert!(BleRequest::Inspect.encode_combo(0x0012_0000).is_none());
        let mut cold = BleRequest::Scan.encode_combo(0x0012_0000).unwrap();
        cold[4] = 3;
        seal(&mut cold);
        assert!(BleRequest::decode_combo(&cold).is_none());
        for request in [
            BleRequest::Inspect,
            BleRequest::Scan,
            BleRequest::Connect {
                random: true,
                address: [0xc1, 1, 2, 3, 4, 5],
            },
        ] {
            let mut frame = request.encode().unwrap();
            assert_eq!(BleRequest::decode(&frame), Some(request));
            assert!(decode(&frame).is_none() && !is_sdio_reset(&frame));
            frame[10] ^= 1;
            assert_eq!(BleRequest::decode(&frame), None);
            frame[11] = 1;
            seal(&mut frame);
            assert_eq!(BleRequest::decode(&frame), None);
        }
        assert_eq!(BleRequest::decode(&sdio_reset()), None);
    }

    #[test]
    fn download_is_a_distinct_checked_target() {
        for speed in [false, true] {
            let mut frame = download_targets("http://192.168.1.2:8080/data?size=5", speed).unwrap();
            assert_eq!(
                decode_download(&frame),
                Some(DownloadPlan {
                    host: "192.168.1.2",
                    port: 8080,
                    path: "/data?size=5",
                    high_speed: speed,
                })
            );
            assert!(decode(&frame).is_none() && decode_plan(&frame).is_none());
            frame[4] ^= 1;
            assert!(decode_download(&frame).is_none());
            frame[4] = 2;
            seal(&mut frame);
            assert!(decode_download(&frame).is_none());
            frame[4] = 0;
            frame[CHECK_START - 1] = b'x';
            seal(&mut frame);
            assert!(decode_download(&frame).is_none());
        }
        let default =
            download_targets("http://speed.cloudflare.com/__down?bytes=5242880", false).unwrap();
        assert_eq!(
            decode_download(&default),
            Some(DownloadPlan {
                host: "speed.cloudflare.com",
                port: 80,
                path: "/__down?bytes=5242880",
                high_speed: false,
            })
        );
        for url in [
            "http://1.2.3.999/file",
            "http://a.b:0/",
            "http://a.b:+1/",
            "http://a.b:65536/",
            "http://a.b/a\r\nX:x",
            "http://a.b/#fragment",
            "http://a.b/\0",
        ] {
            assert!(download_targets(url, false).is_none(), "{url}");
        }
    }

    #[test]
    fn timing_requires_exact_parameters_and_canonical_padding() {
        for divider in [2, 4] {
            for (mhz, phase) in [(20, 0), (40, 0), (40, 1), (40, 2), (40, 3)] {
                let plan = SdioTiming {
                    mhz,
                    phase,
                    divider,
                };
                let mut frame = plan.encode().unwrap();
                assert_eq!(SdioTiming::decode(&frame), Some(plan));
                assert!(decode(&frame).is_none());
                assert!(!is_sdio_reset(&frame));
                frame[6] ^= 6;
                assert_eq!(SdioTiming::decode(&frame), None);
                frame[7] = 1;
                seal(&mut frame);
                assert_eq!(SdioTiming::decode(&frame), None);
            }
        }
        for (mhz, phase, divider) in [(20, 1, 4), (10, 0, 4), (40, 4, 4), (40, 0, 3)] {
            assert!(
                SdioTiming {
                    mhz,
                    phase,
                    divider
                }
                .encode()
                .is_none()
            );
        }
        assert_eq!(SdioTiming::decode(&sdio_reset()), None);
        assert_eq!(SdioTiming::decode(&encode(b"AP", &[0; 32]).unwrap()), None);
    }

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
    fn bounded_diagnostic_modes_cannot_downgrade() {
        let mut profile = encode(b"Test", &[9; 32]).unwrap();
        assert!(enable_bench(&mut profile));
        assert!(is_bench(&profile));
        assert!(!is_net_check(&profile) && !is_self_check(&profile));
        assert_eq!(decode(&profile), Some((&b"Test"[..], &[9; 32])));
        for n in [0, 1, 2, 30, 31, 255] {
            let plan = stress_targets("a.test", "b.test", n);
            assert_eq!(plan.is_some(), matches!(n, 2 | 30));
            if let Some(mut plan) = plan {
                assert_eq!(
                    decode_plan(&plan),
                    Some(CheckPlan {
                        http: "a.test",
                        ntp: "b.test",
                        rounds: n,
                        high_speed: false
                    })
                );
                assert!(decode_targets(&plan).is_none());
                plan[4] ^= 1;
                assert!(decode_plan(&plan).is_none());
                plan[4] = 1;
                seal(&mut plan);
                assert!(decode_plan(&plan).is_none());
            }
        }
    }

    #[test]
    fn high_speed_plan_never_downgrades_or_accepts_an_invalid_count() {
        for rounds in [0, 1, 2, 30, 31, 255] {
            let encoded = high_speed_targets("a.test", "b.test", rounds);
            if !(1..=30).contains(&rounds) {
                assert!(encoded.is_none());
                let mut invalid = high_speed_targets("a.test", "b.test", 1).unwrap();
                invalid[4] = rounds;
                seal(&mut invalid);
                assert_eq!(decode_plan(&invalid), None);
                continue;
            }
            let mut frame = encoded.unwrap();
            assert_eq!(&frame[..4], b"P4T\x03");
            assert_eq!(
                decode_plan(&frame),
                Some(CheckPlan {
                    http: "a.test",
                    ntp: "b.test",
                    rounds,
                    high_speed: true
                })
            );
            assert!(decode_targets(&frame).is_none());
            assert!(decode(&frame).is_none());
            frame[3] = 2;
            assert_eq!(decode_plan(&frame), None);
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
