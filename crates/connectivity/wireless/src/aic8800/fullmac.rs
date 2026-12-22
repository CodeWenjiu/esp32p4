//! Serial command channel for the D80N SDIO FullMAC ABI (non-TL4).
use super::{
    boot::{Stage, U02c},
    control::{self, Identity, Response},
    data::{self, Packet},
};

/// One complete SDIO transfer per call. No outstanding DMA on return.
pub trait Transport {
    type Error;
    /// Board-derived local unicast address for a module with a blank MAC.
    fn fallback_mac(&self) -> Option<[u8; 6]> {
        None
    }
    fn send(&mut self, frame: &[u8]) -> impl Future<Output = Result<(), Self::Error>>;
    /// Read one aggregate into transport-owned storage. Zero means FIFO empty.
    fn receive(&mut self) -> impl Future<Output = Result<usize, Self::Error>>;
    /// The prefix of the length returned by `receive` stays valid across sends
    /// until the next receive. Only this prefix belongs to the current transfer.
    fn rx_buffer(&mut self) -> &[u8];
    fn wait_ms(&mut self, ms: u32) -> impl Future<Output = ()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionStage {
    Attach,
    AfterManagementReset,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Transport(E),
    /// Warm attach failed before the first request. Counts exclude the failed aggregate.
    Drain {
        stale_rx: u8,
        stale_bytes: usize,
        source: E,
    },
    Frame(control::Error),
    Timeout(u16),
    VersionTimeout(VersionStage),
    InvalidReply(u16, usize),
    Rejected(u16, u16),
    Disconnected(u16),
    /// MM_CONNECTION_LOSS_IND carries a VIF index, not a reason code.
    ConnectionLost(u8),
    Unsupported(Identity),
    PatchPresent,
    CinitStarted(u32),
    NotReady(u32),
    Readback(u32),
    Write(u32, u32),
    InvalidMac([u8; 6]),
    InvalidNetwork,
    Authentication(super::AuthenticationError),
    RxNotIdle,
    SessionClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub mac: [u8; 6],
    pub lmac: u32,
    pub features: u32,
    pub max_stations: u16,
    pub max_interfaces: u8,
    pub boot_status: Option<u32>,
    /// Whole RX transfers discarded before a warm attach, not packet count.
    pub stale_rx: u8,
    pub stale_bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    ReadOnly,
    ComboRom,
    Configuring,
    Attaching,
    Ready,
    Station,
}

pub(super) enum Poll<'a> {
    Scan(&'a mut dyn FnMut(&[u8])),
    Active,
    IdleBackoff,
}

/// Only returned once the running MAC has answered MM_VERSION. Receive and
/// transmit buffers are independent: an indication can follow its CFM in the
/// same transfer, and may still be pending when the next request is sent.
pub struct Radio<T> {
    pub(super) io: T,
    pub(super) mac: [u8; 6],
    phase: Phase,
    coexistence: bool,
    pub(super) idle_reads: u8,
    offset: usize,
    end: usize,
}

impl<T: Transport> Radio<T> {
    fn new(io: T, phase: Phase) -> Self {
        Self {
            io,
            mac: [0; 6],
            phase,
            coexistence: false,
            idle_reads: 0,
            offset: 0,
            end: 0,
        }
    }

    pub(super) fn confirmed(io: T) -> Self {
        Self::new(io, Phase::Configuring)
    }

    /// Inspect transport counters without granting access to pending FIFO data.
    pub fn transport(&self) -> &T {
        &self.io
    }

    pub(super) fn claim(&mut self) -> Result<(), Error<T::Error>> {
        if self.phase != Phase::Ready {
            return Err(Error::SessionClosed);
        }
        // Claim before the first await: cancellation must not permit a second scan.
        self.phase = Phase::Configuring;
        Ok(())
    }

    pub(super) async fn add_station(&mut self) -> Result<u8, Error<T::Error>> {
        if self.coexistence {
            // Non-TL4 mm_set_coex_req: BT on, null CTS enabled, firmware
            // timeslots. Configure after MM_START, before the first VIF.
            let mut params = [0; 16];
            params[0] = 1;
            params[2] = 1;
            self.request::<0>(0x65, &params).await?;
        }
        let mut add = [0; 10];
        add[2..8].copy_from_slice(&self.mac);
        let [status, vif] = self.request(6, &add).await?;
        if status != 0 || vif == 0xff {
            return Err(Error::Rejected(7, status.into()));
        }
        self.phase = Phase::Station;
        Ok(vif)
    }

    /// A nonempty credit counter is only a hint. Probe a running MAC without
    /// issuing any ROM command or attempting an upload on failure.
    pub async fn attach(io: T) -> Result<(Self, Info), Error<T::Error>> {
        let (mut radio, stale_rx, stale_bytes) = Self::running(io).await?;
        let mut info = radio.management(None).await?;
        info.stale_rx = stale_rx;
        info.stale_bytes = stale_bytes;
        Ok((radio, info))
    }

    /// Opt into Wi-Fi scheduling for a shared radio. This does not start
    /// Bluetooth or switch the HCI transport.
    pub async fn attach_with_coexistence(io: T) -> Result<(Self, Info), Error<T::Error>> {
        let (mut radio, info) = Self::attach(io).await?;
        radio.coexistence = true;
        Ok((radio, info))
    }

    /// Check a warm transport without resetting management or creating a VIF.
    pub(super) async fn running(io: T) -> Result<(Self, u8, usize), Error<T::Error>> {
        let mut radio = Self::new(io, Phase::Attaching);
        let (stale_rx, stale_bytes) = radio.drain_previous_session().await?;
        radio.version(VersionStage::Attach).await?;
        Ok((radio, stale_rx, stale_bytes))
    }

    /// Rebuild management after a clean link loss, not a failed bus transfer.
    /// Consuming the old radio invalidates both its interface and any aggregate
    /// tail. Only a fresh version probe and confirmed MM_RESET allow a new scan.
    pub async fn restart(self) -> Result<Self, Error<T::Error>> {
        let (mut radio, _) = Self::attach(self.io).await?;
        radio.coexistence = self.coexistence;
        Ok(radio)
    }

    pub async fn wait_ms(&mut self, ms: u32) {
        self.io.wait_ms(ms).await;
    }

    // Confirmations have no session ID. Never let an old MM_VERSION_CFM
    // satisfy our first request. Require two idle samples one millisecond apart.
    async fn drain_previous_session(&mut self) -> Result<(u8, usize), Error<T::Error>> {
        let mut discarded = 0;
        let mut bytes = 0;
        let mut idle = false;
        loop {
            let len = self.io.receive().await.map_err(|source| Error::Drain {
                stale_rx: discarded,
                stale_bytes: bytes,
                source,
            })?;
            if len > self.io.rx_buffer().len() {
                return Err(Error::Frame(control::Error::Truncated));
            }
            if len == 0 {
                if idle {
                    return Ok((discarded, bytes));
                }
                idle = true;
            } else {
                if discarded == 16 {
                    return Err(Error::RxNotIdle);
                }
                discarded += 1;
                bytes += len;
                idle = false;
            }
            self.io.wait_ms(1).await;
        }
    }

    /// Take over a quiescent FullMAC without management reset. Switch to
    /// single-response reads only after seeing a clean MM_VERSION reply.
    pub(super) async fn inspect_running(io: T) -> Result<Self, Error<T::Error>> {
        let (mut radio, _, _) = Self::running(io).await?;
        if radio.io.rx_buffer()[radio.offset..radio.end]
            .iter()
            .any(|&b| b != 0)
        {
            return Err(Error::RxNotIdle);
        }
        radio.phase = Phase::ReadOnly;
        Ok(radio)
    }

    pub(super) fn finish_inspection(&mut self) {
        debug_assert!(self.phase == Phase::ReadOnly);
        self.phase = Phase::Configuring;
    }

    /// Consume an exclusive, verified idle ROM transport. Check the
    /// identity and return the raw configuration slot, not a usable pointer
    /// or a running radio. No uploads, starts, HCI or warm recovery.
    pub async fn preflight_combo(io: T) -> Result<u32, Error<T::Error>> {
        Self::new(io, Phase::ReadOnly).check_combo().await
    }

    pub(super) async fn combo_rom(io: T) -> Result<Self, Error<T::Error>> {
        let mut radio = Self::new(io, Phase::ReadOnly);
        radio.check_combo().await?;
        radio.phase = Phase::ComboRom;
        Ok(radio)
    }

    pub(super) async fn confirm_combo(&mut self) -> Result<(), Error<T::Error>> {
        // No warm drain, management reset or interface creation on a fresh boot.
        self.version(VersionStage::Attach).await?;
        self.phase = Phase::Configuring;
        Ok(())
    }

    pub async fn boot(
        io: T,
        identity: Identity,
        images: U02c<'_>,
        report: impl FnMut(Stage),
    ) -> Result<(Self, Info), Error<T::Error>> {
        let mut radio = Self::new(io, Phase::Configuring);
        let boot_status = radio.load(identity, images, report).await?;
        let info = radio.management(Some(boot_status)).await?;
        Ok((radio, info))
    }

    async fn version(&mut self, stage: VersionStage) -> Result<[u8; 28], Error<T::Error>> {
        let version = self.request::<28>(4, &[]).await.map_err(|err| match err {
            Error::Timeout(_) => Error::VersionTimeout(stage),
            other => other,
        })?;
        if version[26] == 0 || version[..4] == [0; 4] {
            return Err(Error::InvalidReply(5, version.len()));
        }
        Ok(version)
    }

    async fn management(&mut self, boot_status: Option<u32>) -> Result<Info, Error<T::Error>> {
        self.request::<2>(0x7b, &[1, 0, 0x20, 0]).await?;
        let mut mac = self.request::<6>(0x73, &1u32.to_le_bytes()).await?;
        if mac == [0; 6] {
            mac = self
                .io
                .fallback_mac()
                .filter(|addr| addr[0] & 3 == 2)
                .ok_or(Error::InvalidMac(mac))?;
        }
        if mac[0] & 1 != 0 {
            return Err(Error::InvalidMac(mac));
        }
        self.request::<0>(0, &[]).await?;
        let version = self.version(VersionStage::AfterManagementReset).await?;
        let words = version.as_chunks::<4>().0;
        self.mac = mac;
        self.phase = Phase::Ready;
        Ok(Info {
            mac,
            lmac: u32::from_le_bytes(words[0]),
            features: u32::from_le_bytes(words[5]),
            max_stations: u16::from_le_bytes([version[24], version[25]]),
            max_interfaces: version[26],
            boot_status,
            stale_rx: 0,
            stale_bytes: 0,
        })
    }

    pub(super) async fn send(&mut self, id: u16, params: &[u8]) -> Result<(), Error<T::Error>> {
        let mut out = zeroize::Zeroizing::new([0; 1536]);
        let len = control::encode(&mut out[..], id, id >> 10, params).map_err(Error::Frame)?;
        self.io.send(&out[..len]).await.map_err(Error::Transport)
    }

    pub(super) fn has_pending(&mut self) -> Result<bool, Error<T::Error>> {
        let pending = self
            .io
            .rx_buffer()
            .get(self.offset..self.end)
            .ok_or(Error::Frame(control::Error::Truncated))?;
        Ok(!pending.is_empty() && !pending.starts_with(&[0, 0]))
    }

    pub(super) async fn next(
        &mut self,
        poll: &mut Poll<'_>,
    ) -> Result<Packet<'_>, Error<T::Error>> {
        if !matches!(poll, Poll::IdleBackoff) {
            self.idle_reads = 0;
        }
        if !self.has_pending()? {
            // No verified board wake IRQ. Back off only on an idle data path;
            // command timeouts count 1 ms polls and aggregates need no wait.
            let delay = if self.idle_reads >= 16 { 4 } else { 1 };
            self.io.wait_ms(delay).await;
            self.end = self.io.receive().await.map_err(Error::Transport)?;
            self.offset = 0;
            if self.end == 0 {
                self.idle_reads = self.idle_reads.saturating_add(1);
                return Ok(Packet::Other);
            }
            self.idle_reads = 0;
        }
        let bytes = self
            .io
            .rx_buffer()
            .get(self.offset..self.end)
            .ok_or(Error::Frame(control::Error::Truncated))?;
        let (packet, count) = data::split(bytes).map_err(Error::Frame)?;
        self.offset += count;
        // Require one exact confirmation per read-only or combo boot command.
        // Never reuse a pre-existing aggregate tail as the next reply.
        if matches!(self.phase, Phase::ReadOnly | Phase::ComboRom) {
            let Packet::Message(msg) = packet else {
                return Err(Error::RxNotIdle);
            };
            if self.phase == Phase::ReadOnly && msg.id != control::DBG_READ_CFM {
                return Err(Error::Frame(control::Error::UnexpectedId(msg.id)));
            }
            if count != 16 + msg.params.len() || bytes[count..].iter().any(|&b| b != 0) {
                return Err(Error::RxNotIdle);
            }
            return Ok(Packet::Message(msg));
        }
        match packet {
            Packet::Message(Response {
                id: 0x1805,
                params: [lo, hi, ..],
            }) => Err(Error::Disconnected(u16::from_le_bytes([*lo, *hi]))),
            Packet::Message(Response {
                id: 0x43,
                params: [vif],
            }) => Err(Error::ConnectionLost(*vif)),
            Packet::Message(Response { id: 0x1004, params }) => {
                if let Poll::Scan(found) = poll {
                    found(params);
                }
                Ok(Packet::Other)
            }
            // Channel/survey/RSSI, late scan acknowledgement and TX queue
            // notifications. SDIO data credits come from Q1, not the TXQ delta.
            Packet::Message(Response {
                id: 68 | 69 | 79 | 87 | 0x1009 | 0x140b,
                ..
            }) => Ok(Packet::Other),
            _ => Ok(packet),
        }
    }

    pub(super) async fn next_data(
        &mut self,
        mut poll: Poll<'_>,
    ) -> Result<Option<&[u8]>, Error<T::Error>> {
        match self.next(&mut poll).await? {
            Packet::Data(frame) => Ok(Some(frame)),
            Packet::Other => Ok(None),
            Packet::Message(msg) => Err(Error::Frame(control::Error::UnexpectedId(msg.id))),
        }
    }

    pub(super) async fn request<const N: usize>(
        &mut self,
        id: u16,
        params: &[u8],
    ) -> Result<[u8; N], Error<T::Error>> {
        let mut reply = [0; N];
        self.request_into(id, params, &mut reply, 250, Poll::Active)
            .await?;
        Ok(reply)
    }

    pub(super) async fn request_into(
        &mut self,
        id: u16,
        params: &[u8],
        reply: &mut [u8],
        polls: u16,
        poll: Poll<'_>,
    ) -> Result<(), Error<T::Error>> {
        self.send(id, params).await?;
        self.wait_reply(id, reply, polls, poll).await
    }

    pub(super) async fn wait_reply(
        &mut self,
        id: u16,
        reply: &mut [u8],
        polls: u16,
        poll: Poll<'_>,
    ) -> Result<(), Error<T::Error>> {
        self.wait_control(id, id + 1, polls, poll, |p| {
            if p.len() != reply.len() {
                return Err(Error::InvalidReply(id + 1, p.len()));
            }
            reply.copy_from_slice(p);
            Ok(())
        })
        .await
    }

    pub(super) async fn indication<R>(
        &mut self,
        id: u16,
        polls: u16,
        decode: impl FnOnce(&[u8]) -> Result<R, Error<T::Error>>,
    ) -> Result<R, Error<T::Error>> {
        self.wait_control(id, id, polls, Poll::Active, decode).await
    }

    async fn wait_control<R>(
        &mut self,
        id: u16,
        expected: u16,
        polls: u16,
        mut poll: Poll<'_>,
        decode: impl FnOnce(&[u8]) -> Result<R, Error<T::Error>>,
    ) -> Result<R, Error<T::Error>> {
        // Only an old VIF during takeover or a confirmed station can produce
        // data. No control operation owns that data, regardless of its ID.
        let may_receive_data = matches!(self.phase, Phase::Attaching | Phase::Station);
        for _ in 0..polls {
            match self.next(&mut poll).await? {
                Packet::Message(msg) if msg.id == expected => return decode(msg.params),
                Packet::Message(msg) => {
                    return Err(Error::Frame(control::Error::UnexpectedId(msg.id)));
                }
                Packet::Data(bytes) if !may_receive_data => {
                    return Err(Error::InvalidReply(id, bytes.len()));
                }
                Packet::Data(_) | Packet::Other => {}
            }
        }
        Err(Error::Timeout(id))
    }
}
