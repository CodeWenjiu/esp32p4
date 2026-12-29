//! Trusted USB enrollment of a single Mini course account. Only a versioned
//! AES-KW envelope can be embedded in an image. The wrapping key must be
//! device-specific and domain-separated from the Wi-Fi wrapping key.
use aes_kw::KekAes256;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

pub const READY: &[u8] = b"P4C1:READY\r\n";
pub const USERNAME_MAX: usize = 64;
pub const PASSWORD_MAX: usize = 96;
const INPUT_MAGIC: &[u8; 2] = b"I1";
const RECORD_MAGIC: &[u8; 4] = b"P4C1";
const PASSWORD_START: usize = 4 + USERNAME_MAX;
const CHECKSUM_START: usize = PASSWORD_START + PASSWORD_MAX;
pub const INPUT_LEN: usize = CHECKSUM_START + 4;
pub const RECORD_LEN: usize = 4 + INPUT_LEN + 8;
pub const PARTS: usize = 5;
const PAYLOAD: usize = RECORD_LEN / PARTS;
pub const PART_LEN: usize = 7 + 4 * PAYLOAD / 3 + 2;
const _: () = assert!(RECORD_LEN == PARTS * PAYLOAD && PAYLOAD.is_multiple_of(3) && PART_LEN < 64);

/// Plaintext exists only for the lifetime of this value. Never log it or
/// retain a copy of the USB buffer after enrollment.
pub struct Credentials(Zeroizing<[u8; INPUT_LEN]>);

impl Credentials {
    pub fn new(username: &str, password: &str) -> Option<Self> {
        if !(1..=USERNAME_MAX).contains(&username.len())
            || !(1..=PASSWORD_MAX).contains(&password.len())
            || username
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || password.chars().any(char::is_control)
        {
            return None;
        }
        let mut input = Zeroizing::new([0; INPUT_LEN]);
        input[..2].copy_from_slice(INPUT_MAGIC);
        input[2] = username.len() as u8;
        input[3] = password.len() as u8;
        input[4..4 + username.len()].copy_from_slice(username.as_bytes());
        input[PASSWORD_START..PASSWORD_START + password.len()].copy_from_slice(password.as_bytes());
        // Detect damaged USB transfers before sealing. This CRC is not used
        // to authenticate the data. AES-KW does that when the profile opens.
        let crc = crc32fast::hash(&input[..CHECKSUM_START]);
        input[CHECKSUM_START..].copy_from_slice(&crc.to_le_bytes());
        Some(Self(input))
    }

    pub fn from_input(input: &[u8]) -> Option<Self> {
        let input: &[u8; INPUT_LEN] = input.try_into().ok()?;
        if &input[..2] != INPUT_MAGIC {
            return None;
        }
        let user = input[4..PASSWORD_START].get(..usize::from(input[2]))?;
        let password = input[PASSWORD_START..CHECKSUM_START].get(..usize::from(input[3]))?;
        let parsed = Self::new(
            core::str::from_utf8(user).ok()?,
            core::str::from_utf8(password).ok()?,
        )?;
        // This also verifies zero padding and the CRC of the canonical frame.
        (parsed.input() == input).then_some(parsed)
    }

    pub fn input(&self) -> &[u8; INPUT_LEN] {
        &self.0
    }

    pub fn username(&self) -> &str {
        core::str::from_utf8(&self.0[4..4 + usize::from(self.0[2])]).expect("validated username")
    }

    pub fn password(&self) -> &str {
        core::str::from_utf8(&self.0[PASSWORD_START..PASSWORD_START + usize::from(self.0[3])])
            .expect("validated password")
    }
}

/// An opaque device-bound envelope. Receiving a well-framed envelope does
/// not authenticate it. Only `open` on the original device can do that.
pub struct Profile([u8; RECORD_LEN]);

impl Profile {
    pub fn wrap(key: &[u8; 32], credentials: &Credentials) -> Option<Self> {
        let mut record = [0; RECORD_LEN];
        record[..4].copy_from_slice(RECORD_MAGIC);
        KekAes256::try_from(key.as_slice())
            .ok()?
            .wrap(credentials.input(), &mut record[4..])
            .ok()?;
        Some(Self(record))
    }

    pub fn open(&self, key: &[u8; 32]) -> Option<Credentials> {
        let mut input = Zeroizing::new([0; INPUT_LEN]);
        KekAes256::try_from(key.as_slice())
            .ok()?
            .unwrap(&self.0[4..], &mut input[..])
            .ok()?;
        Credentials::from_input(&input[..])
    }

    pub fn from_record(record: &[u8]) -> Option<Self> {
        let record: &[u8; RECORD_LEN] = record.try_into().ok()?;
        record.starts_with(RECORD_MAGIC).then_some(Self(*record))
    }

    pub fn record(&self) -> &[u8; RECORD_LEN] {
        &self.0
    }

    /// One complete, independently framed native USB short packet.
    pub fn part(&self, index: usize) -> Option<[u8; PART_LEN]> {
        if index >= PARTS {
            return None;
        }
        let mut line = [0; PART_LEN];
        line[..7].copy_from_slice(b"P4C1:0:");
        line[5] += index as u8;
        let payload = &self.0[index * PAYLOAD..(index + 1) * PAYLOAD];
        URL_SAFE_NO_PAD
            .encode_slice(payload, &mut line[7..PART_LEN - 2])
            .ok()?;
        line[PART_LEN - 2..].copy_from_slice(b"\r\n");
        Some(line)
    }

    pub fn from_parts(parts: &[[u8; PART_LEN]; PARTS]) -> Option<Self> {
        let mut record = [0; RECORD_LEN];
        for (index, part) in parts.iter().enumerate() {
            if !part.starts_with(b"P4C1:")
                || part[5] != b'0' + index as u8
                || part[6] != b':'
                || !part.ends_with(b"\r\n")
            {
                return None;
            }
            let payload = &mut record[index * PAYLOAD..(index + 1) * PAYLOAD];
            if URL_SAFE_NO_PAD
                .decode_slice(&part[7..PART_LEN - 2], payload)
                .ok()?
                != PAYLOAD
            {
                return None;
            }
        }
        Self::from_record(&record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_bounded_canonical_and_detects_damaged_transfers() {
        let cred = Credentials::new("student", " 密码+%& ").unwrap();
        let decoded = Credentials::from_input(cred.input()).unwrap();
        assert_eq!(decoded.username(), "student");
        assert_eq!(decoded.password(), " 密码+%& ");
        assert!(Credentials::new("", "p").is_none());
        assert!(Credentials::new("a ", "p").is_none());
        assert!(Credentials::new("a", "").is_none());
        assert!(Credentials::new("a", "p\ns").is_none());
        let max_user = [b'a'; USERNAME_MAX + 1];
        let max_pass = [b'b'; PASSWORD_MAX + 1];
        let user = core::str::from_utf8(&max_user).unwrap();
        let pass = core::str::from_utf8(&max_pass).unwrap();
        assert!(Credentials::new(user, "x").is_none());
        assert!(Credentials::new("x", pass).is_none());
        assert!(Credentials::new(&user[1..], &pass[1..]).is_some());
        for i in 0..INPUT_LEN {
            assert!(Credentials::from_input(&cred.input()[..i]).is_none());
            let mut damaged = *cred.input();
            damaged[i] ^= 0xff;
            assert!(Credentials::from_input(&damaged).is_none());
        }
    }

    #[test]
    fn usb_export_and_cold_boot_require_the_original_key() {
        let key = [0x42; 32];
        let cred = Credentials::new("student", "example password").unwrap();
        let profile = Profile::wrap(&key, &cred).unwrap();
        assert!(Profile::from_record(cred.input()).is_none());
        assert!(profile.part(PARTS).is_none());
        let mut packets = core::array::from_fn(|index| profile.part(index).unwrap());
        let exported = Profile::from_parts(&packets).unwrap();
        let loaded = Profile::from_record(exported.record()).unwrap();
        assert!(loaded.open(&[0; 32]).is_none());
        assert_eq!(loaded.open(&key).unwrap().input(), cred.input());
        let mut bytes = *exported.record();
        bytes[33] ^= 1;
        assert!(Profile::from_record(&bytes).unwrap().open(&key).is_none());
        bytes[0] ^= 1;
        assert!(Profile::from_record(&bytes).is_none());
        packets.swap(1, 2);
        assert!(Profile::from_parts(&packets).is_none());
        packets.swap(1, 2);
        packets[0][7] = b'=';
        assert!(Profile::from_parts(&packets).is_none());
    }
}
