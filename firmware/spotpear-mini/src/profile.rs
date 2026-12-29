//! One WPA2 profile. Without a wrapping key, only volatile reconnect is
//! possible. The radio permits USB export only with a protected hardware key.
use settings::WifiProfile;
use zeroize::Zeroizing;

type Key = Zeroizing<[u8; 32]>;

pub struct Profile(Credential);

enum Credential {
    Wrapped(WifiProfile),
    Volatile {
        ssid: [u8; 32],
        len: usize,
        pmk: Key,
    },
}

impl Profile {
    pub fn sealed(profile: WifiProfile) -> Self {
        Self(Credential::Wrapped(profile))
    }

    /// Build a candidate. Publish it only after association and DHCP succeed.
    pub fn new(ssid: &[u8], pmk: Key, wrapping_key: Option<Key>) -> Option<Self> {
        if ssid.is_empty() || ssid.len() > 32 || ssid.contains(&0) {
            return None;
        }
        if let Some(key) = wrapping_key
            && let Some(profile) = WifiProfile::wrap(&key, &pmk)
            && profile.open(&key).as_deref() == Some(&*pmk)
        {
            return Some(Self::sealed(profile));
        }
        let mut raw = [0; 32];
        raw[..ssid.len()].copy_from_slice(ssid);
        Some(Self(Credential::Volatile {
            ssid: raw,
            len: ssid.len(),
            pmk,
        }))
    }

    pub fn open(&self, ssid: &[u8], key: impl FnOnce(&[u8]) -> Option<Key>) -> Option<Key> {
        match &self.0 {
            Credential::Wrapped(profile) => profile.open(&*key(ssid)?),
            Credential::Volatile {
                ssid: raw,
                len,
                pmk,
            } => (ssid == &raw[..*len]).then(|| pmk.clone()),
        }
    }

    pub fn export(&self) -> Option<WifiProfile> {
        match self.0 {
            Credential::Wrapped(profile) => Some(profile),
            Credential::Volatile { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_protected_key_means_ram_only_and_exact_raw_ssid() {
        let p = Profile::new(b"lab\xff", Key::new([7; 32]), None).unwrap();
        assert!(p.export().is_none());
        assert!(p.open(b"lab", |_| None).is_none());
        assert_eq!(*p.open(b"lab\xff", |_| None).unwrap(), [7; 32]);
        assert!(Profile::new(&[0; 32], Key::new([0; 32]), None).is_none());
    }

    #[test]
    fn cold_boot_needs_the_original_device_and_ssid_key() {
        let p = Profile::new(b"lab", Key::new([9; 32]), Some(Key::new([2; 32]))).unwrap();
        let record = p.export().unwrap().record();
        let cold = Profile::sealed(WifiProfile::from_record(&record).unwrap());
        assert!(cold.open(b"lab", |_| None).is_none());
        assert!(cold.open(b"other", |_| Some(Key::new([1; 32]))).is_none());
        assert_eq!(
            *cold.open(b"lab", |_| Some(Key::new([2; 32]))).unwrap(),
            [9; 32]
        );
    }
}
