//! Bounded subset of ESP-Hosted-MCU common/proto/esp_hosted_rpc.proto (2.12).
//! Only one command is outstanding; responses carry both its ID and its UID.
use super::Error;
use zeroize::Zeroizing;

pub const GET_MAC: u32 = 0x101;
pub const SET_MODE: u32 = 0x104;
pub const INIT: u32 = 0x116;
pub const START: u32 = 0x118;
pub const STOP: u32 = 0x119;
pub const CONNECT: u32 = 0x11a;
pub const DISCONNECT: u32 = 0x11b;
pub const CONFIG: u32 = 0x11c;
pub const SCAN: u32 = 0x11e;
pub const COUNT: u32 = 0x120;
pub const RECORDS: u32 = 0x121;
pub const CLEAR_LIST: u32 = 0x122;
pub const RECORD: u32 = 0x15f;
pub const STORAGE: u32 = 0x139;
pub const FEATURE: u32 = 0x183;
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Bluetooth {
    Init = 1,
    Deinit = 2,
    Enable = 3,
    Disable = 4,
}
pub const CONNECTED: u32 = 0x307;
pub const DISCONNECTED: u32 = 0x308;

fn varint(bytes: &mut &[u8]) -> Result<u64, Error> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let (&b, rest) = bytes.split_first().ok_or(Error::Rpc)?;
        *bytes = rest;
        if shift == 63 && b > 1 {
            return Err(Error::Rpc);
        }
        value |= u64::from(b & 127) << shift;
        if b < 128 {
            return Ok(value);
        }
    }
    Err(Error::Rpc)
}

pub type Field<'a> = (u32, u64, &'a [u8]);
#[derive(Clone, Copy)]
pub struct Fields<'a>(pub &'a [u8]);
impl<'a> Fields<'a> {
    pub fn next_field(&mut self) -> Result<Option<Field<'a>>, Error> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let key = u32::try_from(varint(&mut self.0)?).map_err(|_| Error::Rpc)?;
        if key < 8 {
            return Err(Error::Rpc);
        }
        let len = match key & 7 {
            0 => return Ok(Some((key >> 3, varint(&mut self.0)?, &[]))),
            1 => 8,
            5 => 4,
            2 => usize::try_from(varint(&mut self.0)?).map_err(|_| Error::Rpc)?,
            _ => return Err(Error::Rpc),
        };
        let (value, rest) = self.0.split_at_checked(len).ok_or(Error::Rpc)?;
        self.0 = rest;
        Ok(Some((key >> 3, 0, value)))
    }
    pub fn number(mut self, id: u32) -> Result<u32, Error> {
        while let Some((tag, n, _)) = self.next_field()? {
            if tag == id {
                return Ok(n as u32);
            }
        }
        Ok(0)
    }
    pub fn bytes(mut self, id: u32) -> Result<&'a [u8], Error> {
        while let Some((tag, _, v)) = self.next_field()? {
            if tag == id {
                return Ok(v);
            }
        }
        Err(Error::Rpc)
    }
}

pub struct Message<'a> {
    pub id: u32,
    pub uid: u32,
    pub fields: Fields<'a>,
}
impl<'a> Message<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < 12
            || data[..3] != [1, 6, 0]
            || data[9] != 2
            || usize::from(u16::from_le_bytes([data[10], data[11]])) != data.len() - 12
        {
            return Err(Error::Rpc);
        }
        let root = Fields(&data[12..]);
        let id = root.number(2)?;
        let kind = root.number(1)?;
        if !matches!((kind, &data[3..9]), (2, b"RPCRsp") | (3, b"RPCEvt")) || id >> 8 != kind {
            return Err(Error::Rpc);
        }
        let fields = Fields(root.bytes(id)?);
        Ok(Self {
            id,
            uid: root.number(3)?,
            fields,
        })
    }
}

pub type Packet = Zeroizing<[u8; 192]>;
struct Writer<'a>(&'a mut [u8], usize);
impl Writer<'_> {
    fn put(&mut self, v: &[u8]) -> Result<(), Error> {
        let end = self.1 + v.len();
        self.0
            .get_mut(self.1..end)
            .ok_or(Error::Length)?
            .copy_from_slice(v);
        self.1 = end;
        Ok(())
    }
    fn int(&mut self, mut n: u32) -> Result<(), Error> {
        while n >= 128 {
            self.put(&[n as u8 | 128])?;
            n >>= 7;
        }
        self.put(&[n as u8])
    }
    fn nested(
        &mut self,
        tag: u32,
        body: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.int(tag << 3 | 2)?;
        let at = self.1;
        self.put(&[0])?;
        body(self)?;
        let len = self.1 - at - 1;
        if len >= 128 {
            return Err(Error::Length);
        }
        self.0[at] = len as u8;
        Ok(())
    }
}

/// Encode a WPA2 PMK as the 64 hexadecimal characters accepted by the STA driver.
/// Never put the passphrase on SDIO or in a Flash-backed Wi-Fi configuration.
pub fn request(
    out: &mut Packet,
    id: u32,
    uid: u32,
    profile: Option<(&[u8], &[u8; 32])>,
) -> Result<usize, Error> {
    let station = profile.map(|(ssid, pmk)| Station {
        ssid,
        bssid: None,
        pmk: Some(pmk),
    });
    encode(out, id, uid, station, None)
}

pub fn bluetooth(out: &mut Packet, uid: u32, command: Bluetooth) -> Result<usize, Error> {
    encode(out, FEATURE, uid, None, Some(command))
}

/// A selected scan entry can pin the association to its exact BSSID.
/// No PMK means an explicitly chosen open network.
pub struct Station<'a> {
    pub ssid: &'a [u8],
    pub bssid: Option<&'a [u8; 6]>,
    pub pmk: Option<&'a [u8; 32]>,
}

pub fn configure(out: &mut Packet, uid: u32, station: Station<'_>) -> Result<usize, Error> {
    encode(out, CONFIG, uid, Some(station), None)
}

fn encode(
    out: &mut Packet,
    id: u32,
    uid: u32,
    profile: Option<Station<'_>>,
    bt: Option<Bluetooth>,
) -> Result<usize, Error> {
    let mut w = Writer(&mut out[..], 0);
    w.put(b"\x01\x06\0RPCRsp\x02\0\0\x08\x01\x10")?;
    w.int(id)?;
    w.int(24)?;
    w.int(uid)?;
    w.nested(id, |w| match id {
        INIT => w.nested(1, |w| {
            // Dynamic TX, AMPDU, no NVS, single-core C6, IDF WIFI_INIT_CONFIG_MAGIC.
            for (key, value) in [
                (1, 10),
                (2, 32),
                (3, 1),
                (5, 32),
                (8, 1),
                (9, 1),
                (13, 6),
                (15, 752),
                (16, 32),
                (18, 1),
                (19, 7),
                (20, 0x1f2f3f4f),
                (22, 5),
                (23, 3),
            ] {
                w.int(key << 3)?;
                w.int(value)?;
            }
            Ok(())
        }),
        FEATURE => w.put(&[8, 1, 16, bt.ok_or(Error::Rpc)? as u8]),
        STORAGE | SET_MODE => w.put(&[8, 1]),
        SCAN => w.put(&[16, 1]), // blocking scan on the coprocessor only
        RECORDS => w.put(&[8, 6]),
        CONFIG => {
            let Station { ssid, bssid, pmk } = profile.ok_or(Error::Rpc)?;
            if !(1..=32).contains(&ssid.len()) || ssid.contains(&0) {
                return Err(Error::Rpc);
            }
            w.nested(2, |w| {
                w.nested(2, |w| {
                    w.nested(1, |w| w.put(ssid))?;
                    w.nested(2, |w| {
                        let Some(pmk) = pmk else { return Ok(()) };
                        let hex = b"0123456789abcdef";
                        for &v in pmk {
                            w.put(&[hex[(v >> 4) as usize], hex[(v & 15) as usize]])?;
                        }
                        Ok(())
                    })?;
                    if let Some(mac) = bssid {
                        w.put(&[32, 1])?;
                        w.nested(5, |w| w.put(mac))?;
                    }
                    if pmk.is_some() {
                        w.nested(9, |w| w.put(&[16, 3]))?; // WPA2-PSK minimum
                    }
                    w.nested(10, |w| w.put(&[8, 1]))
                })
            })
        }
        START | GET_MAC | COUNT | RECORD | CLEAR_LIST | CONNECT | DISCONNECT | STOP => Ok(()),
        _ => Err(Error::Unsupported),
    })?;
    let n = w.1;
    out[10..12].copy_from_slice(&((n - 12) as u16).to_le_bytes());
    Ok(n)
}
