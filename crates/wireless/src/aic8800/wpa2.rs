//! Initial RSN four-way handshake, PSK + CCMP-128 only (IEEE 802.11 §12.7).
//! No key reinstall, group rekey, PMF or legacy WPA/TKIP. On failure discard
//! the association; never expose an unauthenticated station to the IP layer.
#[cfg(test)]
mod tests;

use aes_kw::KekAes128;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use zeroize::Zeroizing;

pub(super) const RSNE: [u8; 22] = [
    48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0,
];
const FIXED: usize = 99;
const MIC: core::ops::Range<usize> = 81..97;
type HmacSha1 = Hmac<Sha1>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Malformed,
    Sequence,
    Mic,
    KeyData,
    SecurityMismatch,
    RekeyUnsupported,
    TimeoutM1,
    TimeoutM3,
}

pub(super) struct Keys {
    pub pairwise: Zeroizing<[u8; 16]>,
    pub group: Zeroizing<[u8; 16]>,
    pub index: u8,
    pub rsc: u64,
}

pub(super) enum Reply {
    Second,
    Fourth(Keys),
}

pub(super) struct Handshake<'a> {
    pmk: &'a [u8; 32],
    snonce: &'a [u8; 32],
    addresses: [[u8; 6]; 2],
    advertised: &'a [u8],
    first: Option<([u8; 32], u64)>,
    finished: bool,
}

fn mac(key: &[u8]) -> Result<HmacSha1, Failure> {
    HmacSha1::new_from_slice(key).map_err(|_| Failure::KeyData)
}

fn authenticated(key: &[u8], pkt: &[u8]) -> Result<HmacSha1, Failure> {
    let mut h = mac(key)?;
    h.update(&pkt[..MIC.start]);
    h.update(&[0; 16]);
    h.update(&pkt[MIC.end..]);
    Ok(h)
}

impl<'a> Handshake<'a> {
    pub fn new(
        pmk: &'a [u8; 32],
        snonce: &'a [u8; 32],
        sta: [u8; 6],
        ap: [u8; 6],
        advertised: &'a [u8],
    ) -> Self {
        Self {
            pmk,
            snonce,
            addresses: [sta.min(ap), sta.max(ap)],
            advertised,
            first: None,
            finished: false,
        }
    }

    fn derive(&self, anonce: &[u8; 32]) -> Result<Zeroizing<[u8; 48]>, Failure> {
        let mut ptk = Zeroizing::new([0u8; 48]);
        let mut prf = mac(self.pmk)?;
        prf.update(b"Pairwise key expansion\0");
        prf.update(&self.addresses[0]);
        prf.update(&self.addresses[1]);
        prf.update(anonce.min(self.snonce));
        prf.update(anonce.max(self.snonce));
        for (i, part) in ptk.chunks_mut(20).enumerate() {
            let mut h = prf.clone();
            h.update(&[i as u8]);
            let block = Zeroizing::new(<[u8; 20]>::from(h.finalize().into_bytes()));
            part.copy_from_slice(&block[..part.len()]);
        }
        Ok(ptk)
    }

    pub fn handle(&mut self, frame: &[u8], out: &mut [u8; 121]) -> Result<Reply, Failure> {
        if self.finished {
            return Err(Failure::Sequence);
        }
        let hdr = frame.first_chunk::<FIXED>().ok_or(Failure::Malformed)?;
        let len = usize::from(u16::from_be_bytes([hdr[2], hdr[3]])) + 4;
        let pkt = frame.get(..len).ok_or(Failure::Malformed)?;
        if !matches!(hdr[0], 1..=3)
            || hdr[1] != 3
            || hdr[4] != 2
            || hdr[7..9] != [0, 16]
            || len != FIXED + usize::from(u16::from_be_bytes([hdr[97], hdr[98]]))
        {
            return Err(Failure::Malformed);
        }
        let replay = u64::from_be_bytes(hdr[9..17].try_into().map_err(|_| Failure::Malformed)?);
        let anonce: [u8; 32] = hdr[17..49].try_into().map_err(|_| Failure::Malformed)?;
        if anonce == [0; 32] || self.snonce == &[0; 32] || &anonce == self.snonce {
            return Err(Failure::Sequence);
        }
        let info = u16::from_be_bytes([hdr[5], hdr[6]]);
        let ptk = self.derive(&anonce)?;
        out.fill(0);
        out[..2].copy_from_slice(&[2, 3]);
        out[4] = 2;
        out[9..17].copy_from_slice(&hdr[9..17]);
        let (response, flags, size) = match info {
            0x008a => {
                if self
                    .first
                    .is_some_and(|(nonce, prev)| nonce != anonce || replay < prev)
                {
                    return Err(Failure::Sequence);
                }
                self.first = Some((anonce, replay));
                out[17..49].copy_from_slice(self.snonce);
                out[97..99].copy_from_slice(&(RSNE.len() as u16).to_be_bytes());
                out[FIXED..].copy_from_slice(&RSNE);
                (Reply::Second, 0x010au16, out.len())
            }
            0x13ca => {
                let (nonce, prev) = self.first.ok_or(Failure::Sequence)?;
                if anonce != nonce || replay <= prev {
                    return Err(Failure::Sequence);
                }
                authenticated(&ptk[..16], pkt)?
                    .verify_truncated_left(&pkt[MIC])
                    .map_err(|_| Failure::Mic)?;
                let wrapped = &pkt[FIXED..];
                if !(24..=264).contains(&wrapped.len()) || !wrapped.len().is_multiple_of(8) {
                    return Err(Failure::KeyData);
                }
                let mut plain = Zeroizing::new([0u8; 256]);
                let data = &mut plain[..wrapped.len() - 8];
                KekAes128::try_from(&ptk[16..32])
                    .map_err(|_| Failure::KeyData)?
                    .unwrap(wrapped, data)
                    .map_err(|_| Failure::KeyData)?;
                let (index, group) = gtk(data, self.advertised)?;
                let mut pairwise = Zeroizing::new([0; 16]);
                pairwise.copy_from_slice(&ptk[32..]);
                let rsc =
                    u64::from_le_bytes(hdr[65..73].try_into().map_err(|_| Failure::Malformed)?);
                if rsc >> 48 != 0 {
                    return Err(Failure::KeyData);
                }
                self.finished = true;
                (
                    Reply::Fourth(Keys {
                        pairwise,
                        group,
                        index,
                        rsc,
                    }),
                    0x030au16,
                    FIXED,
                )
            }
            _ => return Err(Failure::Sequence),
        };
        out[2..4].copy_from_slice(&((size - 4) as u16).to_be_bytes());
        out[5..7].copy_from_slice(&flags.to_be_bytes());
        let tag = authenticated(&ptk[..16], &out[..size])?
            .finalize()
            .into_bytes();
        out[MIC].copy_from_slice(&tag[..16]);
        Ok(response)
    }
}

fn gtk(mut data: &[u8], advertised: &[u8]) -> Result<(u8, Zeroizing<[u8; 16]>), Failure> {
    let mut seen = false;
    let mut key = None;
    while !data.is_empty() {
        if data[0] == 0xdd && data[1..].iter().all(|&b| b == 0) {
            break;
        }
        let (&[kind, n], tail) = data.split_first_chunk::<2>().ok_or(Failure::KeyData)?;
        let (v, rest) = tail.split_at_checked(n.into()).ok_or(Failure::KeyData)?;
        match kind {
            48 if seen || v != advertised => return Err(Failure::SecurityMismatch),
            48 => seen = true,
            221 if v.starts_with(&[0, 15, 172, 1]) => {
                if v.len() != 22 || key.is_some() || v[4] & 0xf8 != 0 || v[5] != 0 {
                    return Err(Failure::KeyData);
                }
                let mut group = Zeroizing::new([0; 16]);
                group.copy_from_slice(&v[6..]);
                key = Some((v[4] & 3, group));
            }
            _ => (),
        }
        data = rest;
    }
    if !seen {
        return Err(Failure::SecurityMismatch);
    }
    key.ok_or(Failure::KeyData)
}
