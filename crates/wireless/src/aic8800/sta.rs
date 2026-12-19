//! Single legacy 20 MHz STA. No active discovery, roaming or implicit fallback
//! from an encrypted service to an open one. See x5-kernel aic8800_fdrv's
//! lmac_msg.h, lmac_mac.h and rwnx_msg_tx.c (non-TL4, fullmac).
use super::{
    data::{Ccmp, Link},
    fullmac::{Error, Poll, Radio, Transport},
    wpa2::{self, Handshake, Reply},
};
use crate::station::{Event, State};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const EAPOL: [u8; 2] = [0x88, 0x8e];

pub trait DataTransport: Transport {
    fn credits(&mut self) -> impl Future<Output = Result<u8, Self::Error>>;
}

#[derive(Clone, Copy)]
pub struct AccessPoint {
    ssid: [u8; 32],
    len: u8,
    bssid: [u8; 6],
    frequency: u16,
    rssi: i8,
    open: bool,
    rsn: [u8; 64],
    rsn_len: u8,
    privacy: bool,
}

impl AccessPoint {
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.len as usize]
    }
    pub fn bssid(&self) -> [u8; 6] {
        self.bssid
    }
    pub fn frequency(&self) -> u16 {
        self.frequency
    }
    pub fn rssi(&self) -> i8 {
        self.rssi
    }
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn supports_wpa2_psk(&self) -> bool {
        self.privacy && supports_psk_ccmp(self.rsn()) == Some(true)
    }

    pub(super) fn rsn(&self) -> &[u8] {
        &self.rsn[..usize::from(self.rsn_len)]
    }

    fn parse(params: &[u8], vif: u8) -> Option<Self> {
        let meta = params.first_chunk::<12>()?;
        let len = usize::from(u16::from_le_bytes([meta[0], meta[1]]));
        let frequency = u16::from_le_bytes([meta[4], meta[5]]);
        if meta[6] != 0
            || (meta[8] != vif && meta[8] != 0xff)
            || !(2412..=2462).contains(&frequency)
            || !(frequency - 2412).is_multiple_of(5)
        {
            return None;
        }
        let frame = params.get(12..12 + len)?;
        let hdr = frame.first_chunk::<36>()?;
        if !matches!(hdr[0], 0x80 | 0x50) || hdr[1] & 3 != 0 || hdr[34] & 3 != 1 {
            return None;
        }
        let bssid = hdr[16..22].try_into().ok()?;
        if hdr[16] & 1 != 0 || bssid == [0; 6] {
            return None;
        }
        let mut ap = Self {
            ssid: [0; 32],
            len: 0,
            bssid,
            frequency,
            rssi: meta[9] as i8,
            open: hdr[34] & 0x10 == 0,
            privacy: hdr[34] & 0x10 != 0,
            rsn: [0; 64],
            rsn_len: 0,
        };
        let mut fields = &frame[36..];
        let mut found = false;
        while !fields.is_empty() {
            let &[kind, n] = fields.first_chunk::<2>()?;
            let (value, rest) = fields[2..].split_at_checked(usize::from(n))?;
            match kind {
                0 if found || n > 32 => return None,
                0 => {
                    ap.ssid[..value.len()].copy_from_slice(value);
                    ap.len = n;
                    found = true;
                }
                48 => {
                    if ap.rsn_len != 0 || n == 0 || value.len() > ap.rsn.len() {
                        return None;
                    }
                    ap.open = false;
                    ap.rsn[..value.len()].copy_from_slice(value);
                    ap.rsn_len = n;
                }
                221 if value.starts_with(&[0, 0x50, 0xf2, 1]) => ap.open = false,
                _ => (),
            }
            fields = rest;
        }
        found.then_some(ap)
    }
}

// RSNE body, IEEE 802.11: group CCMP-128, pairwise CCMP-128, PSK.
// Mixed mode is fine only if management frame protection is not mandatory.
fn supports_psk_ccmp(body: &[u8]) -> Option<bool> {
    let mut rest = body.strip_prefix(&[1, 0, 0, 0x0f, 0xac, 4])?;
    for selector in [4, 2] {
        let (count, bytes) = rest.split_first_chunk::<2>()?;
        let (suites, tail) = bytes.split_at_checked(4 * usize::from(u16::from_le_bytes(*count)))?;
        if !suites
            .as_chunks::<4>()
            .0
            .contains(&[0, 0x0f, 0xac, selector])
        {
            return Some(false);
        }
        rest = tail;
    }
    if rest.is_empty() {
        return Some(true);
    }
    let (caps, tail) = rest.split_first_chunk::<2>()?;
    if caps[0] & 0x40 != 0 {
        return Some(false);
    }
    if !tail.is_empty() {
        let (count, bytes) = tail.split_first_chunk::<2>()?;
        let (_, end) = bytes.split_at_checked(16 * usize::from(u16::from_le_bytes(*count)))?;
        if !matches!(end.len(), 0 | 4) {
            return None;
        }
    }
    Some(true)
}

fn channels(dst: &mut [u8]) {
    for (i, chan) in dst.as_chunks_mut::<6>().0.iter_mut().take(11).enumerate() {
        chan[..2].copy_from_slice(&(2412 + 5 * i as u16).to_le_bytes());
        chan[3] = 1; // CHAN_NO_IR, no probes; band 0, max power 0 dBm.
    }
}

pub struct Station<'a, T> {
    radio: &'a mut Radio<T>,
    vif: u8,
    state: State,
}

impl<T: Transport> Radio<T> {
    /// One station session per management reset. Cancellation cannot make a partially
    /// configured interface available for a second invocation.
    pub async fn scan(
        &mut self,
        found: impl FnMut(AccessPoint),
    ) -> Result<Station<'_, T>, Error<T::Error>> {
        self.claim()?;
        // HT/VHT/HE, aggregation and power save disabled. The aligned capability
        // structs occupy 32 + 12 + 56 bytes before the TX lifetime.
        let mut config = [0; 112];
        config[100..102].copy_from_slice(&1000u16.to_le_bytes());
        self.request::<0>(0x1400, &config).await?;
        let mut domain = [0; 254];
        channels(&mut domain);
        domain[252] = 11;
        self.request::<0>(0x1402, &domain).await?;
        let mut start = [0; 72];
        start[68..70].copy_from_slice(&20u16.to_le_bytes());
        self.request::<0>(2, &start).await?;
        let vif = self.add_station().await?;
        let mut state = State::Stopped;
        state.on_event(Event::Started);
        Station {
            radio: self,
            vif,
            state,
        }
        .rescan(0, found)
        .await
    }
}

impl<T: Transport> Station<'_, T> {
    /// Repeat passive discovery on this VIF. Consuming the station prevents
    /// association after a cancelled or partially completed scan.
    pub async fn rescan(
        self,
        delay_ms: u32,
        found: impl FnMut(AccessPoint),
    ) -> Result<Self, Error<T::Error>> {
        if delay_ms != 0 {
            self.radio.wait_ms(delay_ms).await;
        }
        self.rescan_buffered(0, found).await
    }

    /// Delay draining RX *after* submitting the scan to exercise aggregate reads.
    /// For transport diagnostics only: the module may drop results under load.
    pub async fn rescan_buffered(
        self,
        collect_ms: u16,
        mut found: impl FnMut(AccessPoint),
    ) -> Result<Self, Error<T::Error>> {
        let vif = self.vif;
        let mut scan = [0; 376];
        channels(&mut scan);
        scan[352..358].fill(0xff);
        scan[366] = vif;
        scan[367] = 11;
        let mut reply = [0; 3];
        let mut result = |bytes: &[u8]| {
            if let Some(ap) = AccessPoint::parse(bytes, vif) {
                found(ap);
            }
        };
        self.radio.send(0x1000, &scan).await?;
        if collect_ms != 0 {
            self.radio.wait_ms(collect_ms.into()).await;
        }
        self.radio
            .wait_reply(0x1000, &mut reply, 6000, Poll::Scan(&mut result))
            .await?;
        let [index, status, _] = reply;
        if index != vif {
            return Err(Error::InvalidReply(0x1001, 3));
        }
        if status != 0 {
            return Err(Error::Rejected(0x1001, status.into()));
        }
        Ok(self)
    }
}

impl<'a, T: DataTransport> Station<'a, T> {
    /// Only call for a specifically authorized open test AP. This does not
    /// attempt WPA authentication and never accepts an encrypted beacon.
    pub async fn connect_open(
        self,
        ap: &AccessPoint,
    ) -> Result<Association<'a, T>, Error<T::Error>> {
        if !ap.open || ap.len == 0 {
            return Err(Error::InvalidNetwork);
        }
        self.associate(ap).await
    }

    /// Use a PMK derived for this exact SSID and a fresh random SNonce per attempt.
    /// The controlled port stays closed throughout the initial four-way handshake.
    pub async fn connect_wpa2(
        self,
        ap: &AccessPoint,
        pmk: &[u8; 32],
        snonce: &[u8; 32],
    ) -> Result<Association<'a, T>, Error<T::Error>> {
        if ap.len == 0 || !ap.supports_wpa2_psk() || snonce == &[0; 32] {
            return Err(Error::InvalidNetwork);
        }
        let mut session = self.associate(ap).await?;
        let mut handshake = Handshake::new(pmk, snonce, session.link.mac, ap.bssid, ap.rsn());
        if let Err(error) = session.authenticate(&mut handshake).await {
            // Dropping the host session does not disassociate the FullMAC. Ask
            // it to leave (reason 3) while the bus is usable, but preserve the
            // authentication error even if the AP disconnects concurrently.
            if !matches!(
                error,
                Error::Disconnected(_) | Error::ConnectionLost(_) | Error::Transport(_)
            ) {
                let _ = session.disconnect().await;
            }
            return Err(error);
        }
        Ok(session)
    }

    async fn associate(mut self, ap: &AccessPoint) -> Result<Association<'a, T>, Error<T::Error>> {
        let mut req = [0; 320];
        req[0] = ap.len;
        req[1..33].copy_from_slice(&ap.ssid);
        req[34..40].copy_from_slice(&ap.bssid);
        req[40..42].copy_from_slice(&ap.frequency.to_le_bytes());
        if ap.open {
            req[48] = 4; // DISABLE_HT
        } else {
            req[48] = 0x09; // CONTROL_PORT_HOST | WPA_WPA2_IN_USE
            req[54..56].copy_from_slice(&(wpa2::RSNE.len() as u16).to_le_bytes());
            req[64..64 + wpa2::RSNE.len()].copy_from_slice(&wpa2::RSNE);
        }
        req[52..54].copy_from_slice(&EAPOL);
        req[61] = self.vif;
        let [status] = self.radio.request(0x1800, &req).await?;
        if status != 0 {
            return Err(Error::Rejected(0x1801, status.into()));
        }
        self.state.on_event(Event::ConnectSubmitted);
        let mac = self.radio.mac;
        let vif = self.vif;
        let link = self
            .radio
            .indication(0x1802, 10000, |p| {
                if p.len() != 852 || p[9] != vif {
                    return Err(Error::InvalidReply(0x1802, p.len()));
                }
                let status = u16::from_le_bytes([p[0], p[1]]);
                if status != 0 {
                    return Err(Error::Rejected(0x1802, status));
                }
                if p[2..8] != ap.bssid
                    || p[8] != 0
                    || p[10] == 0xff
                    || p[822] != 0
                    || p[824..826] != ap.frequency.to_le_bytes()
                {
                    return Err(Error::InvalidNetwork);
                }
                Ok(Link {
                    vif,
                    peer: p[10],
                    qos: p[12] != 0,
                    mac,
                    bssid: ap.bssid,
                })
            })
            .await?;
        self.state.on_event(Event::Associated);
        Ok(Association {
            station: self,
            link,
            security: None,
        })
    }
}

pub struct Association<'a, T> {
    station: Station<'a, T>,
    link: Link,
    security: Option<(Ccmp, wpa2::GroupKeys)>,
}

impl<T: DataTransport> Association<'_, T> {
    async fn install(&mut self, key: &[u8; 16], group: Option<u8>) -> Result<(), Error<T::Error>> {
        let mut req = Zeroizing::new([0; 44]);
        req[0] = group.unwrap_or(0);
        req[1] = if group.is_none() {
            self.link.peer
        } else {
            0xff
        };
        req[4] = 16;
        req[8..24].copy_from_slice(key);
        req[40] = 2; // MAC_CIPHER_CCMP
        req[41] = self.link.vif;
        req[43] = u8::from(group.is_none());
        // U02C omits the trailing two padding bytes of the C mm_key_add_cfm.
        let [status, _hw_key_idx] = self.station.radio.request(0x24, &req[..]).await?;
        if status != 0 {
            return Err(Error::Rejected(0x25, status.into()));
        }
        Ok(())
    }

    async fn authenticate(&mut self, handshake: &mut Handshake<'_>) -> Result<(), Error<T::Error>> {
        let mut rx = [0; 1514];
        let mut tx = [0; 14 + 121];
        tx[..6].copy_from_slice(&self.link.bssid);
        tx[6..12].copy_from_slice(&self.link.mac);
        tx[12..14].copy_from_slice(&EAPOL);
        let mut sent_second = false;
        let mut credits_left = 250;
        for _ in 0..6000 {
            let Some(frame) = self.station.radio.next_data(Poll::Active).await? else {
                continue;
            };
            let Some(n) = self.link.ethernet(frame, &mut rx) else {
                continue;
            };
            if rx[..6] != self.link.mac || rx[6..12] != self.link.bssid || rx[12..14] != EAPOL {
                continue;
            }
            let mut out = [0; 121];
            let reply = handshake
                .handle(&rx[14..n], &mut out)
                .map_err(Error::Authentication)?;
            let len = match reply {
                Reply::Second => 121,
                Reply::Fourth(_) => 99,
            };
            tx[14..14 + len].copy_from_slice(&out[..len]);
            while !self.send_data(&tx[..14 + len]).await? {
                if credits_left == 0 {
                    return Err(Error::Timeout(0x888e));
                }
                credits_left -= 1;
                self.wait_ms(1).await;
            }
            sent_second = true;
            if let Reply::Fourth(keys) = reply {
                // Queue M4 before installing the PTK, as for the initial unencrypted M2.
                self.install(&keys.pairwise, None).await?;
                self.install(&keys.group, Some(keys.index)).await?;
                self.station
                    .radio
                    .request::<0>(0x1404, &[self.link.peer, 1])
                    .await?;
                self.security = Some((Ccmp::new(keys.index, keys.rsc), keys.into_group()));
                return Ok(());
            }
        }
        Err(Error::Authentication(if sent_second {
            wpa2::Failure::TimeoutM3
        } else {
            wpa2::Failure::TimeoutM1
        }))
    }

    /// A lost association or a failed transport must never trigger another bus command.
    pub async fn disconnect_after(
        self,
        cause: Option<&Error<T::Error>>,
    ) -> Result<(), Error<T::Error>> {
        match cause {
            Some(Error::Disconnected(_) | Error::ConnectionLost(_) | Error::Transport(_)) => Ok(()),
            _ => self.disconnect().await,
        }
    }

    /// End the local session even if the AP disconnects before the confirmation.
    pub async fn disconnect(self) -> Result<(), Error<T::Error>> {
        match self
            .station
            .radio
            .request::<0>(0x1803, &[3, 0, self.link.vif, 0])
            .await
        {
            Ok([]) | Err(Error::Disconnected(_) | Error::ConnectionLost(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn transport(&self) -> &T {
        self.station.radio.transport()
    }

    pub fn mac(&self) -> [u8; 6] {
        self.link.mac
    }
    pub async fn wait_ms(&mut self, ms: u32) {
        self.station.radio.io.wait_ms(ms).await;
    }
    pub fn state(&self) -> State {
        self.station.state
    }

    async fn rekey(&mut self, frame: &[u8]) -> Result<Option<usize>, Error<T::Error>> {
        if frame[..6] != self.link.mac || frame[6..12] != self.link.bssid {
            return Ok(None);
        }
        // A cancelled key install must not leave a reusable association with
        // mismatched hardware keys and software replay counters.
        let (mut ccmp, mut group) = self.security.take().ok_or(Error::SessionClosed)?;
        self.station.state = State::Disconnected;
        let mut response = [0; 99];
        if group
            .handle(&frame[14..], &mut response)
            .map_err(Error::Authentication)?
        {
            self.install(&group.key, Some(group.index)).await?;
            ccmp.replace_group(group.index, group.rsc);
        }
        let mut tx = [0; 14 + 99];
        tx[..6].copy_from_slice(&self.link.bssid);
        tx[6..12].copy_from_slice(&self.link.mac);
        tx[12..14].copy_from_slice(&EAPOL);
        tx[14..].copy_from_slice(&response);
        for _ in 0..250 {
            if self.send_data(&tx).await? {
                self.security = Some((ccmp, group));
                self.station.state = State::Associated;
                return Ok(None);
            }
            self.wait_ms(1).await;
        }
        Err(Error::Timeout(0x888e))
    }

    /// Poll a single indication/MPDU. A down link closes this association.
    pub async fn receive(
        &mut self,
        out: &mut [u8; 1514],
    ) -> Result<Option<usize>, Error<T::Error>> {
        if self.station.state == State::Disconnected {
            return Err(Error::SessionClosed);
        }
        let result = match self.station.radio.next_data(Poll::IdleBackoff).await {
            Ok(Some(bytes)) => {
                match self
                    .link
                    .decode(bytes, out, self.security.as_mut().map(|s| &mut s.0))
                {
                    Some(n) if self.security.is_some() && out[12..14] == EAPOL => {
                        self.rekey(&out[..n]).await
                    }
                    n => Ok(n),
                }
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        if result.is_err() {
            self.station.state.on_event(Event::Disconnected);
        }
        result
    }

    /// False means no credit: retain the Ethernet frame and poll again later.
    pub async fn transmit(&mut self, eth: &[u8]) -> Result<bool, Error<T::Error>> {
        if self.station.state == State::Disconnected {
            return Err(Error::SessionClosed);
        }
        if self.security.is_some() && eth.get(12..14) == Some(&EAPOL) {
            return Err(Error::Authentication(wpa2::Failure::RekeyUnsupported));
        }
        let result = self.send_data(eth).await;
        if matches!(result, Err(Error::Transport(_))) {
            self.station.state.on_event(Event::Disconnected);
        }
        result
    }

    async fn send_data(&mut self, eth: &[u8]) -> Result<bool, Error<T::Error>> {
        self.station.radio.idle_reads = 0;
        let io = &mut self.station.radio.io;
        if io.credits().await.map_err(Error::Transport)? == 0 {
            return Ok(false);
        }
        let mut out = [0; 1536];
        let len = self.link.encode(eth, &mut out).map_err(Error::Frame)?;
        io.send(&out[..len]).await.map_err(Error::Transport)?;
        Ok(true)
    }
}
