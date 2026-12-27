//! Decode ESP-Hosted Wi-Fi records and legacy LE Advertising Report events.
use super::{Error, rpc::Fields};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Unsupported,
}

#[derive(Clone, Copy)]
pub struct AccessPoint<'a> {
    pub ssid: &'a [u8],
    pub bssid: [u8; 6],
    pub rssi: i8,
    pub security: Security,
}

impl<'a> AccessPoint<'a> {
    /// `wifi_ap_record` uses a zero-padded 33-byte SSID on some C6 builds.
    pub fn parse(record: Fields<'a>) -> Result<Self, Error> {
        let raw = record.bytes(2)?;
        let ssid = raw.split(|&b| b == 0).next().unwrap_or_default();
        if raw.len() > 33 || ssid.len() > 32 || raw[ssid.len()..].iter().any(|&b| b != 0) {
            return Err(Error::Rpc);
        }
        let security = match record.number(6)? {
            0 => Security::Open,
            // WPA2-PSK, mixed WPA/WPA2-PSK and WPA2/WPA3 transition mode.
            3 | 4 | 7 => Security::Wpa2,
            _ => Security::Unsupported,
        };
        Ok(Self {
            ssid,
            bssid: record.bytes(1)?.try_into().map_err(|_| Error::Rpc)?,
            rssi: i8::try_from(record.number(5)? as i32).map_err(|_| Error::Rpc)?,
            security,
        })
    }
}

pub struct Advertisement<'a> {
    pub address: [u8; 6],
    pub random: bool,
    pub rssi: i8,
    pub name: &'a [u8],
}

fn name(mut ad: &[u8]) -> &[u8] {
    let mut short = &[][..];
    while let Some((&len, rest)) = ad.split_first() {
        let Some((field, tail)) = rest.split_at_checked(len.into()) else {
            break;
        };
        match field {
            [] => break,
            [9, complete @ ..] => return complete,
            [8, value @ ..] => short = value,
            _ => (),
        }
        ad = tail;
    }
    short
}

/// Ignore unrelated HCI events. The transport can include or strip the H4 type.
pub fn advertisements(event: &[u8], mut found: impl FnMut(Advertisement<'_>)) -> Result<u8, Error> {
    let event = event.strip_prefix(&[4]).unwrap_or(event);
    let [62, len, 2, count, rest @ ..] = event else {
        return Ok(0);
    };
    let mut rest = rest;
    if usize::from(*len) + 2 != event.len() {
        return Err(Error::Length);
    }
    for _ in 0..*count {
        let [_, kind, a, b, c, d, e, f, n @ 0..=31, data @ ..] = rest else {
            return Err(Error::Length);
        };
        let (ad, tail) = data
            .split_at_checked(usize::from(*n))
            .ok_or(Error::Length)?;
        let (&rssi, tail) = tail.split_first().ok_or(Error::Length)?;
        found(Advertisement {
            address: [*f, *e, *d, *c, *b, *a],
            random: kind & 1 != 0,
            rssi: rssi as i8,
            name: name(ad),
        });
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(Error::Length);
    }
    Ok(*count)
}
