//! ESP-Hosted SDIO RX. The slave publishes a cumulative 20-bit byte count,
//! not a count of packets or padded bus blocks. See Espressif's
//! esp_serial_slave_link/essl_sdio.c and esp-hosted-mcu/sdio_drv.c.
use super::{END, Error, HEADER, MAX, wire_len};

const NEW_PACKET: u32 = 1 << 23;
const MASK: u32 = (1 << 20) - 1;
// Keep every computed FIFO address far above the shared register window.
const MAX_BATCH: usize = 64 * 1024;

/// A single DMA-sized staging area, independent of the number of frames in
/// a burst. The caller retains the current frame while handling RPC or STA.
pub struct Receiver {
    counter: Option<u32>,
    remaining: usize,
    chunk: [u8; MAX],
    start: usize,
    end: usize,
    largest: usize,
}

impl Default for Receiver {
    fn default() -> Self {
        Self {
            counter: None,
            remaining: 0,
            chunk: [0; MAX],
            start: 0,
            end: 0,
            largest: 0,
        }
    }
}

impl Receiver {
    pub fn largest_batch(&self) -> usize {
        self.largest
    }

    /// Obtain one complete frame, retaining the rest for subsequent calls.
    /// The transfer arguments are function-1 address, write flag, and data.
    /// Discard the receiver on a failed/cancelled transfer or framing error.
    pub async fn read<E: From<Error>>(
        &mut self,
        out: &mut [u8; MAX],
        mut transfer: impl AsyncFnMut(u32, bool, &mut [u8]) -> Result<(), E>,
    ) -> Result<bool, E> {
        if self.start == self.end && self.remaining == 0 {
            // Sample INT_RAW and PKT_LEN together. A new publication can race
            // the interrupt clear, so also check the counter on idle polls.
            let mut status = [0; 20];
            transfer(0x50, false, &mut status).await?;
            let raw = u32::from_le_bytes(status[..4].try_into().unwrap());
            let count = u32::from_le_bytes(status[16..].try_into().unwrap());
            if raw == u32::MAX || count == u32::MAX {
                return Err(Error::Length.into());
            }
            if raw != 0 {
                transfer(0xd4, true, &mut status[..4]).await?;
            }
            let Some(previous) = self.counter else {
                // A still-powered C6 retains its count across a host reset.
                // Bootstrap with the signalled startup frame, never 0 as an
                // assumed origin. The controller pads this read to MAX.
                if raw & NEW_PACKET == 0 {
                    return Ok(false);
                }
                transfer(END - MAX as u32, false, out).await?;
                self.counter = Some(count);
                return Ok(true);
            };
            let n = (count.wrapping_sub(previous) & MASK) as usize;
            if n == 0 {
                return Ok(false);
            }
            if !(HEADER + 1..=MAX_BATCH).contains(&n) {
                return Err(Error::Length.into());
            }
            self.counter = Some(count);
            self.remaining = n;
            self.largest = self.largest.max(n);
        }

        // Headers as well as payloads can straddle a DMA boundary. Only the
        // last bus transfer is padded; there is no padding between frames.
        let mut copied = 0;
        let mut target = HEADER;
        loop {
            if self.start == self.end {
                if self.remaining == 0 {
                    return Err(Error::Length.into());
                }
                let n = self.remaining.min(MAX);
                transfer(
                    END - self.remaining as u32,
                    false,
                    &mut self.chunk[..n.next_multiple_of(512)],
                )
                .await?;
                self.remaining -= n;
                self.start = 0;
                self.end = n;
            }
            let take = (target - copied).min(self.end - self.start);
            out[copied..copied + take].copy_from_slice(&self.chunk[self.start..self.start + take]);
            self.start += take;
            copied += take;
            if copied == target {
                if target != HEADER {
                    return Ok(true);
                }
                target = wire_len(out)?;
            }
        }
    }
}
