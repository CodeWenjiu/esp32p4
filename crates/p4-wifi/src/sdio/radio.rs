use super::{Aic8800, EMPTY_BLOCK, IdentityError, TransferError};
use core::cell::Cell;
use embedded_hal_async::delay::DelayNs;
use esp_hal::{Async, time::Instant, timer::OneShotTimer};
use sdio::{BlockReadCommand, sdio::Cmd53BlockRead};
use wireless::aic8800::{
    MAX_RX_BLOCKS, Status,
    boot::{Stage, U02c},
    control,
    fullmac::{self, Info, Radio, Transport},
    poll_rx_status, read_data_credits,
};

#[derive(Debug)]
pub enum RadioError {
    Identity(IdentityError),
    Busy(Status),
    VersionTimeout {
        stage: fullmac::VersionStage,
        before: Status,
        awake: Status,
    },
    Transfer(TransferError),
    Protocol(fullmac::Error<TransferError>),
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

    /// Transfer ownership of both timers and the selected slot into the MAC session.
    pub async fn boot(
        self,
        delay: D,
        rx: &'a mut RxBuffer,
        images: U02c<'_>,
        report: impl FnMut(Stage),
    ) -> Result<(Radio<Channel<'a, D>>, Info), RadioError> {
        let (mut channel, status) = self.open_channel(delay, rx).await?;
        if status.q1 != 0 {
            return channel.attach(status).await;
        }

        let identity = channel
            .device
            .query_identity(&mut channel.delay)
            .await
            .map_err(RadioError::Identity)?;
        Radio::boot(channel, identity, images, report)
            .await
            .map_err(RadioError::Protocol)
    }
}

impl<'a, D: DelayNs> Channel<'a, D> {
    pub fn rx_meter(&self) -> &'a RxMeter {
        self.meter
    }

    async fn attach(mut self, before: Status) -> Result<(Radio<Self>, Info), RadioError> {
        // A host reset leaves the radio's previous RX queue intact. Once
        // awake, Radio::attach drains it using the normal V3 receive path.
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
