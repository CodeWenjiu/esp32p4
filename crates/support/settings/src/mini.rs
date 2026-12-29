//! Explicit, self-contained installation for an unprovisioned Mini.
//! The installation secret is in the device image. These records do not
//! protect against a Flash reader and must never be exported as USB profiles.
use crate::{WifiProfile, course};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

const MAGIC: &[u8; 4] = b"P4L1";
const KEY: usize = 12; // magic, canonical MAC, two reserved zero bytes
const WIFI: usize = KEY + 32;
const ACCOUNT: usize = WIFI + 40;
const TAG: usize = ACCOUNT + course::RECORD_LEN;
pub const LEN: usize = TAG + 32;
pub const SECTION: &[u8] = b".mini.setup";
pub const EMPTY: [u8; LEN] = [0; LEN];

type Secret = Zeroizing<[u8; 32]>;
type Prf = Hmac<Sha256>;

/// All key uses have fixed, distinct labels and are bound to this installation.
fn prf(data: &[u8; LEN], label: &[u8], context: &[u8]) -> Prf {
    let mut h = Prf::new_from_slice(&data[KEY..WIFI]).expect("HMAC accepts a 32-byte key");
    h.update(b"Mini/local/v1/");
    h.update(label);
    h.update(&data[4..10]);
    h.update(context);
    h
}

fn derive(data: &[u8; LEN], label: &[u8], context: &[u8]) -> Secret {
    Zeroizing::new(prf(data, label, context).finalize().into_bytes().into())
}

/// Prepare a fresh installation in host memory. No legacy envelope is an input.
pub fn seal(
    mac: [u8; 6],
    master: &[u8; 32],
    ssid: &[u8],
    pmk: &[u8; 32],
    credentials: &course::Credentials,
) -> Option<Zeroizing<[u8; LEN]>> {
    if !(1..=32).contains(&ssid.len()) || ssid.contains(&0) || *master == [0; 32] {
        return None;
    }
    let mut data = Zeroizing::new(EMPTY);
    data[..4].copy_from_slice(MAGIC);
    data[4..10].copy_from_slice(&mac);
    data[KEY..WIFI].copy_from_slice(master);
    let wifi = WifiProfile::wrap(&derive(&data, b"wifi/", ssid), pmk)?;
    data[WIFI..ACCOUNT].copy_from_slice(&wifi.0);
    seal_account(data, credentials)
}

fn seal_account(
    mut data: Zeroizing<[u8; LEN]>,
    credentials: &course::Credentials,
) -> Option<Zeroizing<[u8; LEN]>> {
    let account = course::Profile::wrap(&derive(&data, b"account/", &[]), credentials)?;
    data[ACCOUNT..TAG].copy_from_slice(account.record());
    let tag = prf(&data, b"record/", &data[..TAG]).finalize().into_bytes();
    data[TAG..].copy_from_slice(&tag);
    Some(data)
}

/// Borrow the read-only installation. The tag detects corruption, not malicious
/// firmware replacement. No installation is accepted for a different device.
pub struct Installation<'a>(&'a [u8; LEN]);

impl<'a> Installation<'a> {
    pub fn open(mac: [u8; 6], data: &'a [u8; LEN]) -> Option<Self> {
        if !data.starts_with(MAGIC) || data[4..10] != mac || data[KEY..WIFI] == [0; 32] {
            return None;
        }
        prf(data, b"record/", &data[..TAG])
            .verify_slice(&data[TAG..])
            .ok()?;
        Some(Self(data))
    }

    pub fn wifi(&self) -> WifiProfile {
        WifiProfile(self.0[WIFI..ACCOUNT].try_into().expect("fixed Wi-Fi slot"))
    }

    pub fn wifi_key(&self, ssid: &[u8]) -> Secret {
        derive(self.0, b"wifi/", ssid)
    }

    pub fn account(&self) -> Option<course::Credentials> {
        course::Profile::from_record(&self.0[ACCOUNT..TAG])?.open(&derive(self.0, b"account/", &[]))
    }

    /// Replace the course account without opening either stored credential.
    /// The returned installation still contains the original device secret.
    pub fn with_account(&self, credentials: &course::Credentials) -> Option<Zeroizing<[u8; LEN]>> {
        let mut data = Zeroizing::new(EMPTY);
        data[..ACCOUNT].copy_from_slice(&self.0[..ACCOUNT]);
        seal_account(data, credentials)
    }

    pub fn tls_seed(&self, context: &[u8]) -> Secret {
        derive(self.0, b"tls/", context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [2, 3, 4, 5, 6, 7];

    #[test]
    fn fresh_boot_recovers_both_credentials_without_a_prompt() {
        let user = course::Credentials::new("test@example.invalid", "sample-secret").unwrap();
        let data = seal(MAC, &[7; 32], b"341", &[8; 32], &user).unwrap();
        assert!(!data.windows(13).any(|s| s == b"sample-secret"));
        assert!(!data.windows(32).any(|s| s == [8; 32]));
        for _ in 0..2 {
            let local = Installation::open(MAC, &data).unwrap();
            assert!(local.wifi().open(&local.wifi_key(b"342")).is_none());
            assert_eq!(
                *local.wifi().open(&local.wifi_key(b"341")).unwrap(),
                [8; 32]
            );
            assert_eq!(local.account().unwrap().input(), user.input());
            assert_ne!(local.tls_seed(b"341"), local.wifi_key(b"341"));
            assert_ne!(local.tls_seed(b"341"), local.tls_seed(b"342"));
        }
    }

    #[test]
    fn replacing_account_preserves_device_binding_wifi_and_original_record() {
        let old = course::Credentials::new("old", "first-fixture").unwrap();
        let new = course::Credentials::new("new", "second-fixture").unwrap();
        let data = seal(MAC, &[7; 32], b"341", &[8; 32], &old).unwrap();
        let before = data.clone();
        let original = Installation::open(MAC, &data).unwrap();
        let mut updated = original.with_account(&new).unwrap();
        assert!(data == before);
        assert!(updated[..ACCOUNT] == data[..ACCOUNT]);
        assert!(updated[ACCOUNT..TAG] != data[ACCOUNT..TAG]);
        assert!(updated[TAG..] != data[TAG..]);
        let reopened = Installation::open(MAC, &updated).unwrap();
        assert_eq!(reopened.account().unwrap().input(), new.input());
        assert_eq!(reopened.wifi(), original.wifi());
        assert_eq!(
            *reopened.wifi().open(&reopened.wifi_key(b"341")).unwrap(),
            [8; 32]
        );
        assert_eq!(original.account().unwrap().input(), old.input());
        assert!(Installation::open([1; 6], &updated).is_none());
        updated[ACCOUNT] ^= 1;
        assert!(Installation::open(MAC, &updated).is_none());
    }

    #[test]
    fn reject_wrong_device_empty_or_damaged_installation() {
        let user = course::Credentials::new("fixture", "not-real").unwrap();
        assert!(seal(MAC, &[0; 32], b"341", &[8; 32], &user).is_none());
        assert!(Installation::open(MAC, &EMPTY).is_none());
        let mut data = seal(MAC, &[7; 32], b"341", &[8; 32], &user).unwrap();
        assert!(Installation::open([1; 6], &data).is_none());
        for i in 0..LEN {
            data[i] ^= 1;
            assert!(Installation::open(MAC, &data).is_none());
            data[i] ^= 1;
        }
    }
}
