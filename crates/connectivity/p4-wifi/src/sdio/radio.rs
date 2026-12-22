use super::{Aic8800, Block, EMPTY_BLOCK, IdentityError, TransferError, WirelessHost};
use core::cell::Cell;
use embedded_hal_async::delay::DelayNs;
use esp_hal::{Async, time::Instant, timer::OneShotTimer};
use sdio::{BlockReadCommand, sdio::Cmd53BlockRead};
use wireless::aic8800::{
    MAX_RX_BLOCKS, Status,
    boot::{Stage, U02c, combo},
    control,
    fullmac::{self, Info, Radio, Transport},
    hci, poll_rx_status, read_data_credits,
};

#[derive(Debug)]
pub enum RadioError {
    Init(super::Error),
    Identity(IdentityError),
    Busy(Status),
    VersionTimeout {
        stage: fullmac::VersionStage,
        before: Status,
        awake: Status,
    },
    Transfer(TransferError),
    Protocol(fullmac::Error<TransferError>),
    Hci(hci::Error<TransferError>),
}

impl WirelessHost {
    /// One-shot ROM diagnostic after a physical power cycle. A recovered or
    /// previously used link cannot be passed to this entry point.
    pub async fn preflight_combo<D: DelayNs>(
        &mut self,
        mut delay: D,
        timeout: D,
    ) -> Result<u32, RadioError> {
        let device = self
            .init_aic8800_cold(&mut delay, timeout)
            .await
            .map_err(RadioError::Init)?;
        device.check_rom(delay).await
    }

    /// Start an independently supplied, validated combo release. Call only
    /// after a known module power cycle and with a confirmed board profile.
    /// No selected-card recovery, F1 restart, GPIO wake, or Wi-Fi-only boot.
    pub async fn boot_combo<'a, D: DelayNs>(
        &'a mut self,
        mut delay: D,
        timeout: D,
        rx: &'a mut RxBuffer,
        images: &combo::Images<'_>,
        config: &combo::SdioConfig,
    ) -> Result<hci::Mailbox<Channel<'a, D>>, RadioError> {
        let mut device = self
            .init_aic8800_cold(&mut delay, timeout)
            .await
            .map_err(RadioError::Init)?;
        device
            .prepare_identity()
            .await
            .map_err(RadioError::Identity)?;
        let (channel, status) = device.open_channel(delay, rx).await?;
        if !status.is_idle_for_identity() {
            return Err(RadioError::Busy(status));
        }
        images.boot(channel, config).await.map_err(RadioError::Hci)
    }

    /// Recheck an already selected idle ROM. Never used as cold-start fallback.
    pub async fn recheck_combo<D: DelayNs>(
        &mut self,
        mut delay: D,
        timeout: D,
    ) -> Result<u32, RadioError> {
        let mut bus = self
            .take_bus(&mut delay, timeout)
            .await
            .map_err(RadioError::Init)?;
        let info = wireless::aic8800::inspect_selected_rom(&mut bus)
            .await
            .map_err(|err| RadioError::Init(super::Error::Aic8800(err)))?;
        let device = bus
            .verify(info, super::link::Speed::Initial, |_| {})
            .await
            .map_err(RadioError::Init)?;
        device.check_rom(delay).await
    }
}

impl<D: DelayNs> Aic8800<'_, D> {
    async fn check_rom(mut self, delay: D) -> Result<u32, RadioError> {
        self.prepare_identity()
            .await
            .map_err(RadioError::Identity)?;
        Radio::preflight_combo(RomChannel {
            device: self,
            delay,
            rx: RomBlock(EMPTY_BLOCK),
        })
        .await
        .map_err(RadioError::Protocol)
    }
}

// The ROM responds in one block. Do not use the running MAC's aggregate
// buffer, interrupt acknowledgement, wake or stale FIFO draining here.
#[repr(align(64))]
struct RomBlock(Block);

struct RomChannel<'a, D> {
    device: Aic8800<'a, D>,
    delay: D,
    rx: RomBlock,
}

impl<D: DelayNs> RomChannel<'_, D> {
    async fn require_idle(&mut self) -> Result<(), TransferError> {
        let status = self.device.read_status().await?;
        if !status.is_idle_for_identity() {
            return Err(TransferError::UnexpectedStatus(status));
        }
        Ok(())
    }
}

impl<D: DelayNs> Transport for RomChannel<'_, D> {
    type Error = TransferError;

    async fn wait_ms(&mut self, ms: u32) {
        self.delay.delay_ms(ms).await;
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), TransferError> {
        let mut tx = RomBlock(EMPTY_BLOCK);
        if frame.len() != tx.0.len() {
            return Err(TransferError::InvalidCount(frame.len().div_ceil(512)));
        }
        tx.0.copy_from_slice(frame);
        self.require_idle().await?;
        self.device.write_blocks(core::slice::from_ref(&tx.0)).await
    }

    async fn receive(&mut self) -> Result<usize, TransferError> {
        let status = self.device.read_status().await?;
        if status.is_idle_for_identity() {
            return Ok(0);
        }
        if !status.is_identity_reply() {
            return Err(TransferError::UnexpectedStatus(status));
        }
        self.device
            .read_fifo(core::slice::from_mut(&mut self.rx.0), Some(status))
            .await?;
        self.require_idle().await?;
        Ok(self.rx.0.len())
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx.0[..]
    }
}

/// One full V3 aggregate in DMA-capable RAM. Keep this out of the task stack.
// P4 internal RAM has 64-byte cache lines. Align the entire array, not
// individual blocks: CMD53 requires the original contiguous 512-byte layout.
#[repr(C, align(64))]
pub struct RxBuffer {
    blocks: [super::Block; MAX_RX_BLOCKS as usize],
    // The block array ends on a complete cache line. DMA never touches the meter.
    meter: RxMeter,
}

impl RxBuffer {
    pub const fn empty() -> Self {
        Self {
            blocks: [const { EMPTY_BLOCK }; MAX_RX_BLOCKS as usize],
            meter: RxMeter {
                counts: Cell::new(RxStats {
                    blocks: 0,
                    largest: 0,
                    split: 0,
                    crc_errors: 0,
                }),
                timing: Cell::new(None),
            },
        }
    }
}

/// A single-task counter shared with an application while the driver owns the FIFO.
pub struct RxMeter {
    counts: Cell<RxStats>,
    timing: Cell<Option<IoTiming>>,
}

/// Cumulative wall time in the serial FullMAC transport, including async waits.
/// These are disjoint operation durations, not CPU cycles or wire occupancy.
#[derive(Clone, Copy, Default)]
pub struct IoTiming {
    pub polls: u32,
    pub empty: u32,
    pub status_us: u64,
    pub read_us: u64,
    pub write_us: u64,
    pub wait_us: u64,
}

impl RxMeter {
    pub fn snapshot(&self) -> RxStats {
        self.counts.get()
    }

    pub fn reset(&self) {
        self.counts.set(RxStats::default());
        self.timing.set(None);
    }

    /// Enable clock reads only for explicit throughput diagnostics.
    pub fn start_timing(&self) {
        self.timing.set(Some(IoTiming::default()));
    }

    pub fn finish_timing(&self) -> Option<IoTiming> {
        self.timing.take()
    }

    fn start(&self) -> Option<Instant> {
        self.timing.get().map(|_| Instant::now())
    }

    fn elapsed(&self, start: Option<Instant>, update: impl FnOnce(&mut IoTiming, u64)) {
        if let (Some(start), Some(mut timing)) = (start, self.timing.get()) {
            update(&mut timing, start.elapsed().as_micros());
            self.timing.set(Some(timing));
        }
    }

    fn record(&self, count: usize) {
        let mut stats = self.snapshot();
        stats.blocks = stats.blocks.saturating_add(count as u32);
        stats.largest = stats.largest.max(count);
        if count > super::RX_CHUNK_BLOCKS {
            stats.split = stats.split.saturating_add(1);
        }
        self.counts.set(stats);
    }
}

/// Complete F1 RX aggregates since the last reset, in 512-byte blocks.
#[derive(Clone, Copy, Default)]
pub struct RxStats {
    pub blocks: u32,
    pub largest: usize,
    /// Aggregates requiring multiple fixed-address CMD53 reads.
    pub split: u32,
    /// F1 FIFO reads rejected by the controller. The first one ends the session.
    pub crc_errors: u32,
}

pub struct Channel<'a, D = OneShotTimer<'static, Async>> {
    device: Aic8800<'a, D>,
    meter: &'a RxMeter,
    rx: Cmd53BlockRead<'a, 512>,
    delay: D,
}

impl<'a, D: DelayNs> Aic8800<'a, D> {
    async fn open_channel(
        mut self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<(Channel<'a, D>, Status), RadioError> {
        let status = self.read_status().await.map_err(RadioError::Transfer)?;
        rx.meter.reset();
        let channel = Channel {
            device: self,
            meter: &rx.meter,
            rx: Self::rx_command(&mut rx.blocks),
            delay,
        };
        Ok((channel, status))
    }

    /// Restore volatile V3 settings after restarting F1. Only accept a running
    /// FullMAC; Q1 alone does not authorize a ROM upload or prove liveness.
    pub async fn attach_after_reset(
        mut self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<(Radio<Channel<'a, D>>, Info), RadioError> {
        if !self.fifo.is_usable() {
            return Err(RadioError::Transfer(TransferError::LinkLost));
        }
        control::prepare(&mut self.bus)
            .await
            .map_err(|e| RadioError::Transfer(TransferError::Status(e)))?;
        let (channel, status) = self.open_channel(delay, rx).await?;
        if status.q1 == 0 {
            return Err(RadioError::Busy(status));
        }
        channel.attach(status).await
    }

    /// Inspect the running SDIO coexistence configuration without talking to HCI.
    pub async fn inspect_combo(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<combo::Running, RadioError> {
        combo::inspect(self.hci_channel(delay, rx).await?)
            .await
            .map_err(RadioError::Protocol)
    }

    /// Warm Wi-Fi transport for diagnostics with an independent HCI source.
    /// Reject combo firmware before sending any mailbox command.
    pub async fn wifi_only_channel(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<Channel<'a, D>, RadioError> {
        combo::wifi_only(self.hci_channel(delay, rx).await?)
            .await
            .map_err(RadioError::Hci)
    }

    /// Exclusive warm diagnostic. Never fall back to a ROM query or Wi-Fi boot.
    pub async fn probe_hci(self, delay: D, rx: &'a mut RxBuffer) -> Result<hci::Info, RadioError> {
        hci::probe(self.hci_channel(delay, rx).await?)
            .await
            .map_err(RadioError::Hci)
    }

    /// Keep a known non-BLE transport available for an explicit Wi-Fi request.
    /// Ambiguous or failed transactions consume the transport instead.
    pub async fn route_ble(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<combo::Route<Channel<'a, D>>, RadioError> {
        let (mut channel, status) = self.open_channel(delay, rx).await?;
        if status.is_idle_for_identity() {
            return Ok(combo::Route::Idle(channel));
        }
        if status.q1 == 0 {
            return Err(RadioError::Busy(status));
        }
        channel.wake().await?;
        combo::route(channel).await.map_err(RadioError::Hci)
    }

    async fn hci_channel(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
    ) -> Result<Channel<'a, D>, RadioError> {
        let (mut channel, status) = self.open_channel(delay, rx).await?;
        if status.q1 == 0 {
            return Err(RadioError::Busy(status));
        }
        channel.wake().await?;
        Ok(channel)
    }

    /// Transfer ownership of both timers and the selected slot into the MAC session.
    pub async fn boot(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
        images: U02c<'_>,
        report: impl FnMut(Stage),
    ) -> Result<(Radio<Channel<'a, D>>, Info), RadioError> {
        let (channel, status) = self.open_channel(delay, rx).await?;
        if status.q1 != 0 {
            return channel.attach(status).await;
        }
        channel.boot_idle(images, report).await
    }
}

impl<'a, D: DelayNs> Channel<'a, D> {
    /// Wi-Fi only. Recheck the idle state in query_identity after any UI wait.
    pub async fn boot_idle(
        mut self,
        images: U02c<'_>,
        report: impl FnMut(Stage),
    ) -> Result<(Radio<Self>, Info), RadioError> {
        let identity = self
            .device
            .query_identity(&mut self.delay)
            .await
            .map_err(RadioError::Identity)?;
        Radio::boot(self, identity, images, report)
            .await
            .map_err(RadioError::Protocol)
    }
    pub fn rx_meter(&self) -> &'a RxMeter {
        self.meter
    }

    async fn wake(&mut self) -> Result<Status, RadioError> {
        control::wake(&mut self.device.bus)
            .await
            .map_err(|e| RadioError::Transfer(TransferError::Status(e)))?;
        self.delay.delay_ms(5).await;
        let awake = self
            .device
            .read_status()
            .await
            .map_err(RadioError::Transfer)?;
        if awake.pending & 0x10 == 0 || awake.q1 == 0 {
            return Err(RadioError::Busy(awake));
        }
        Ok(awake)
    }

    async fn attach(mut self, before: Status) -> Result<(Radio<Self>, Info), RadioError> {
        let awake = self.wake().await?;
        Radio::attach(self).await.map_err(|error| match error {
            fullmac::Error::VersionTimeout(stage) => RadioError::VersionTimeout {
                stage,
                before,
                awake,
            },
            other => RadioError::Protocol(other),
        })
    }

    async fn acknowledge(&mut self) -> Result<(), TransferError> {
        control::acknowledge(&mut self.device.bus)
            .await
            .map_err(TransferError::Status)
    }
}

impl<D: DelayNs> wireless::aic8800::sta::DataTransport for Channel<'_, D> {
    async fn credits(&mut self) -> Result<u8, TransferError> {
        let start = self.meter.start();
        let credits = read_data_credits(self.device.status_bus()?).await;
        self.meter.elapsed(start, |t, us| t.status_us += us);
        credits.map_err(TransferError::Status)
    }
}

// Control transfers can contain temporal keys. Wipe DMA scratch on completion,
// cancellation and errors, after the HAL has released the buffer.
#[repr(align(64))]
struct TxBlocks([super::Block; 3]);
impl Drop for TxBlocks {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for block in &mut self.0 {
            block[..].zeroize();
        }
    }
}

impl<D: DelayNs> Transport for Channel<'_, D> {
    type Error = TransferError;
    fn fallback_mac(&self) -> Option<[u8; 6]> {
        let mut mac: [u8; 6] = esp_hal::efuse::base_mac_address()
            .as_bytes()
            .try_into()
            .ok()?;
        if mac == [0; 6] || mac[0] & 3 != 0 {
            return None;
        }
        mac[0] |= 2;
        Some(mac)
    }
    async fn wait_ms(&mut self, ms: u32) {
        let start = self.meter.start();
        self.delay.delay_ms(ms).await;
        self.meter.elapsed(start, |t, us| t.wait_us += us);
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), TransferError> {
        let mut storage = TxBlocks([const { EMPTY_BLOCK }; 3]);
        let dma = &mut storage.0;
        let (blocks, tail) = frame.as_chunks::<512>();
        if !tail.is_empty() || blocks.len() > dma.len() {
            return Err(TransferError::InvalidCount(blocks.len()));
        }
        for (dest, src) in dma.iter_mut().zip(blocks) {
            dest.copy_from_slice(src);
        }
        let start = self.meter.start();
        let result = self.device.write_blocks(&dma[..blocks.len()]).await;
        self.meter.elapsed(start, |t, us| t.write_us += us);
        result
    }

    fn rx_buffer(&mut self) -> &[u8] {
        // Reuse sdio's contiguous byte view of the aligned DMA blocks.
        self.rx.buf()
    }

    async fn receive(&mut self) -> Result<usize, TransferError> {
        let start = self.meter.start();
        let status = poll_rx_status(self.device.status_bus()?)
            .await
            .map_err(TransferError::Status)?;
        let count = if let Some(status) = status {
            if status.has_other_irq() && status.is_soft_irq_pending() {
                self.acknowledge().await?;
            }
            status
                .rx_blocks()
                .ok_or(TransferError::UnexpectedStatus(status))?
        } else {
            0
        };
        self.meter.elapsed(start, |t, us| {
            t.status_us += us;
            t.polls += 1;
            t.empty += u32::from(count == 0);
        });
        if count == 0 {
            return Ok(0);
        }
        let blocks = self
            .rx
            .buf
            .get_mut(..count)
            .ok_or(TransferError::InvalidCount(count))?;
        // Do not re-sample MISC or expose a partial aggregate between commands.
        let start = self.meter.start();
        let result = self.device.read_fifo(blocks, status).await;
        self.meter.elapsed(start, |t, us| t.read_us += us);
        if let Err(error) = result {
            if matches!(
                error,
                TransferError::Read {
                    source: sdio::MmcError::Crc,
                    ..
                }
            ) {
                let mut stats = self.meter.snapshot();
                stats.crc_errors = stats.crc_errors.saturating_add(1);
                self.meter.counts.set(stats);
            }
            return Err(error);
        }
        self.meter.record(count);
        Ok(core::mem::size_of_val(blocks))
    }
}
