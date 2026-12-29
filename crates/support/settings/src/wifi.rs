//! Only an RFC 3394 wrapped WPA2 PMK is serializable. The caller supplies a
//! device- and raw-SSID-specific wrapping key; open networks have no profile.
use aes_kw::KekAes256;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WifiProfile(pub(super) [u8; 40]);

impl core::fmt::Debug for WifiProfile {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("WifiProfile(REDACTED)")
    }
}

impl WifiProfile {
    /// One canonical transport record, without its USB CRLF framing.
    /// The key wrap is authenticated by `open`, never by the transport.
    pub fn from_record(record: &[u8]) -> Option<Self> {
        let payload = record.strip_prefix(b"P4W1:")?;
        let mut wrapped = [0; 40];
        if payload.len() != 54 || URL_SAFE_NO_PAD.decode_slice(payload, &mut wrapped).ok()? != 40 {
            return None;
        }
        Some(Self(wrapped))
    }

    pub fn record(&self) -> [u8; 59] {
        let mut out = [0; 59];
        out[..5].copy_from_slice(b"P4W1:");
        URL_SAFE_NO_PAD
            .encode_slice(self.0, &mut out[5..])
            .expect("40 bytes encode to 54");
        out
    }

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
