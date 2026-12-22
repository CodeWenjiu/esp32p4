//! Only an RFC 3394 wrapped WPA2 PMK is serializable. The caller supplies a
//! device- and raw-SSID-specific wrapping key; open networks have no profile.
use aes_kw::KekAes256;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WifiProfile(pub(super) [u8; 40]);

impl core::fmt::Debug for WifiProfile {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("WifiProfile(REDACTED)")
    }
}

impl WifiProfile {
    pub fn wrap(key: &[u8; 32], pmk: &[u8; 32]) -> Option<Self> {
        let mut wrapped = Zeroizing::new([0; 40]);
        KekAes256::try_from(key.as_slice())
            .ok()?
            .wrap(pmk, &mut wrapped[..])
            .ok()?;
        Some(Self(*wrapped))
    }

    /// Failure (including a different SSID) releases no key bytes.
    pub fn open(&self, key: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>> {
        let mut pmk = Zeroizing::new([0; 32]);
        KekAes256::try_from(key.as_slice())
            .ok()?
            .unwrap(&self.0, &mut pmk[..])
            .ok()?;
        Some(pmk)
    }
}
