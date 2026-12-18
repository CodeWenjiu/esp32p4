use super::{Aic8800, EMPTY_BLOCK, IdentityError, TransferError};
use esp_hal::{Async, timer::OneShotTimer};
use sdio::{BlockReadCommand, sdio::Cmd53BlockRead};
use wireless::aic8800::{
    MAX_RX_BLOCKS, Status,
    boot::{Stage, U02c},
    control,
    fullmac::{self, Info, Radio, Transport},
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
#[repr(align(64))]
pub struct RxBuffer([super::Block; MAX_RX_BLOCKS as usize]);

impl RxBuffer {
    pub const EMPTY: Self = Self([const { EMPTY_BLOCK }; MAX_RX_BLOCKS as usize]);
}

pub struct Channel<'a> {
    device: Aic8800<'a>,
    rx: Cmd53BlockRead<'a, 512>,
    delay: OneShotTimer<'static, Async>,
}

impl<'a> Aic8800<'a> {
    async fn open_channel(
        mut self,
        delay: OneShotTimer<'static, Async>,
        rx: &'a mut RxBuffer,
    ) -> Result<(Channel<'a>, Status), RadioError> {
        let status = self.read_status().await.map_err(RadioError::Transfer)?;
        let channel = Channel {
            device: self,
            rx: Self::rx_command(&mut rx.0),
            delay,
        };
        Ok((channel, status))
    }

    /// Restore volatile V3 settings after restarting F1. Only accept a running
    /// FullMAC; Q1 alone does not authorize a ROM upload or prove liveness.
    pub async fn attach_after_reset(
        mut self,
        delay: OneShotTimer<'static, Async>,
        rx: &'a mut RxBuffer,
    ) -> Result<(Radio<Channel<'a>>, Info), RadioError> {
        if !self.fifo.is_usable() {
            return Err(RadioError::Transfer(TransferError::LinkLost));
        }
        control::prepare(async |cmd, arg| self.bus.command(cmd, arg).await)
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
        delay: OneShotTimer<'static, Async>,
        rx: &'a mut RxBuffer,
        images: U02c<'_>,
        report: impl FnMut(Stage),
    ) -> Result<(Radio<Channel<'a>>, Info), RadioError> {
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

impl Channel<'_> {
    async fn attach(mut self, before: Status) -> Result<(Radio<Self>, Info), RadioError> {
        // A host reset leaves the radio's previous RX queue intact. Once
        // awake, Radio::attach drains it using the normal V3 receive path.
        control::wake(async |cmd, arg| self.device.bus.command(cmd, arg).await)
            .await
            .map_err(|e| RadioError::Transfer(TransferError::Status(e)))?;
        self.delay.delay_millis_async(5).await;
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
        control::acknowledge(async |cmd, arg| self.device.bus.command(cmd, arg).await)
            .await
            .map_err(TransferError::Status)
    }
}

impl wireless::aic8800::sta::DataTransport for Channel<'_> {
    async fn credits(&mut self) -> Result<u8, TransferError> {
        Ok(self.device.read_status().await?.data_credits())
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

impl Transport for Channel<'_> {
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
        self.delay.delay_millis_async(ms).await;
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
        self.device.write_blocks(&dma[..blocks.len()]).await
    }

    fn rx_buffer(&mut self) -> &[u8] {
        // Reuse sdio's contiguous byte view of the aligned DMA blocks.
        self.rx.buf()
    }

    async fn receive(&mut self) -> Result<usize, TransferError> {
        let status = self.device.read_status().await?;
        if status.has_other_irq() && status.is_soft_irq_pending() {
            self.acknowledge().await?;
        }
        let count = status
            .rx_blocks()
            .ok_or(TransferError::UnexpectedStatus(status))?;
        if count == 0 {
            return Ok(0);
        }
        let blocks = self
            .rx
            .buf
            .get_mut(..count)
            .ok_or(TransferError::InvalidCount(count))?;
        // Do not re-sample MISC or expose a partial aggregate between commands.
        self.device.read_fifo(blocks, Some(status)).await?;
        Ok(core::mem::size_of_val(blocks))
    }
}
