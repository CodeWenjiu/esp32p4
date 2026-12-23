//! P4 AXI GDMA memory-to-memory descriptors. Addresses are bus addresses,
//! not CPU pointers. The platform owns cache maintenance and channel lifetime.

pub const LINE: usize = 128;
const BLOCK: usize = 4096 - LINE; // the size field is 12 bits
const LINKS: usize = 4;
pub const BATCH: usize = LINKS * BLOCK;
const OWNER: u32 = 1 << 31;
const EOF: u32 = 1 << 30;

#[repr(C, align(8))]
#[derive(Clone, Copy, Default)]
struct Link {
    flags: u32,
    data: u32,
    next: u32,
    reserved: u32,
}

/// Four RX/TX pairs occupy one isolated cache line. Keep this at a fixed
/// internal SRAM address from `prepare` until the channel has drained.
#[repr(C, align(128))]
#[derive(Default)]
pub struct Chain {
    rx: [Link; LINKS],
    tx: [Link; LINKS],
}

const _: () = assert!(size_of::<Chain>() == LINE);

impl Chain {
    pub fn addresses(&self) -> [u32; 2] {
        [self.rx.as_ptr() as u32, self.tx.as_ptr() as u32]
    }

    /// Build one bounded batch. The caller validates the memory domains.
    pub fn prepare(&mut self, dst: u32, src: u32, len: usize) -> bool {
        if !(1..=BATCH).contains(&len)
            || !(dst as usize | src as usize | len).is_multiple_of(LINE)
            || dst.checked_add(len as u32).is_none()
            || src.checked_add(len as u32).is_none()
        {
            return false;
        }
        let [rx, tx] = self.addresses();
        for (i, offset) in (0..len).step_by(BLOCK).enumerate() {
            let size = (len - offset).min(BLOCK);
            let last = offset + size == len;
            let next = |base: u32| {
                if last {
                    0
                } else {
                    base.wrapping_add(((i + 1) * size_of::<Link>()) as u32)
                }
            };
            self.rx[i] = Link {
                flags: OWNER | size as u32,
                data: dst + offset as u32,
                next: next(rx),
                reserved: 0,
            };
            self.tx[i] = Link {
                flags: OWNER | if last { EOF } else { 0 } | ((size as u32) << 12) | size as u32,
                data: src + offset as u32,
                next: next(tx),
                reserved: 0,
            };
        }
        true
    }

    pub fn received(&self, len: usize) -> bool {
        (1..=BATCH).contains(&len)
            && (0..len).step_by(BLOCK).enumerate().all(|(i, offset)| {
                let size = (len - offset).min(BLOCK);
                let flags = self.rx[i].flags;
                flags & OWNER == 0
                    && ((flags >> 12) & 0xfff) as usize == size
                    && (flags & EOF != 0) == (offset + size == len)
            })
    }
}

#[cfg(test)]
mod tests;
