//! Fixed-address CMD53 transfers. A host DMA abort cannot rewind a card FIFO.
use core::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    LinkLost,
    InvalidCount(usize),
    Command(E),
}

/// One cursor per verified link, shared by RX and TX. Only a new link can
/// replace a lost cursor; there is deliberately no in-place retry or clear.
pub struct Fifo {
    usable: bool,
}

impl Default for Fifo {
    fn default() -> Self {
        Self::new()
    }
}

impl Fifo {
    pub const fn new() -> Self {
        Self { usable: true }
    }

    pub fn is_usable(&self) -> bool {
        self.usable
    }

    /// Each range indexes the host buffer in blocks, never the device address.
    /// A nine-bit zero count would start an open-ended transfer. The BSP sets
    /// `limit` from the DMA capacity, or to `count` for indivisible writes.
    pub async fn transfer<E>(
        &mut self,
        count: usize,
        limit: usize,
        mut issue: impl AsyncFnMut(Range<usize>) -> Result<(), E>,
    ) -> Result<(), Error<E>> {
        if !self.usable {
            return Err(Error::LinkLost);
        }
        for n in [count, limit] {
            if !(1..=511).contains(&n) {
                return Err(Error::InvalidCount(n));
            }
        }
        // Set before the first await so cancellation also poisons the cursor.
        self.usable = false;
        for start in (0..count).step_by(limit) {
            issue(start..(start + limit).min(count))
                .await
                .map_err(Error::Command)?;
        }
        self.usable = true;
        Ok(())
    }
}
