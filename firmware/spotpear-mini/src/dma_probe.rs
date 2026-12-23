//! One-shot diagnostic, run alongside the heartbeat on the boot-hart executor.
use core::{future::poll_fn, pin::pin, task::Poll};
use p4_runtime::{dma::LINE, psram::Psram};
use p4_v1::{
    Power,
    dma::{self, Dma, Error},
};
use static_cell::StaticCell;

const SIZE: usize = 16 * 1024;

#[repr(align(128))]
struct Local([u8; 2 * LINE]);

pub struct Probe {
    dma: Dma,
    buffers: &'static mut [u8],
}

impl Probe {
    pub fn new(dma: Dma, pool: &mut Psram) -> Option<Self> {
        Some(Self {
            dma,
            buffers: pool.reserve(4 * SIZE + LINE)?,
        })
    }

    pub async fn run(self, power: &Power) -> Result<u32, &'static str> {
        let Self { mut dma, buffers } = self;
        let (cancel, buffers) = buffers.split_at_mut(2 * SIZE);
        let (a, b) = cancel.split_at_mut(SIZE);
        {
            let mut transfer = pin!(dma.copy(power, a, b));
            let pending = poll_fn(|cx| Poll::Ready(transfer.as_mut().poll(cx).is_pending())).await;
            if !pending || !power.is_bus_locked() {
                return Err("pending");
            }
        }
        if power.is_bus_locked() {
            return Err("cancel");
        }
        let before = dma::interrupts();
        let (src, rest) = buffers.split_at_mut(SIZE);
        let (dst, guard) = rest.split_at_mut(SIZE);
        let pattern = |i: usize| (i.wrapping_mul(71) ^ (i >> 8)) as u8;
        for (i, byte) in src.iter_mut().enumerate() {
            *byte = pattern(i);
        }
        dst.fill(0x96);
        guard.fill(0x5a);
        let (src, dst, result) = dma.copy(power, src, dst).await;
        result.map_err(reason)?;
        if src != dst
            || src.iter().enumerate().any(|(i, &byte)| byte != pattern(i))
            || guard.iter().any(|&byte| byte != 0x5a)
        {
            return Err("data");
        }

        static SRAM: StaticCell<Local> = StaticCell::new();
        let (a, b) = SRAM.init(Local([0; 2 * LINE])).0.split_at_mut(LINE);
        a.fill(0x35);
        let (_, local, result) = dma.copy(power, a, b).await;
        result.map_err(reason)?;
        if local.iter().any(|&byte| byte != 0x35) {
            return Err("sram");
        }
        let (local, external, result) = dma.copy(power, local, &mut dst[..LINE]).await;
        result.map_err(reason)?;
        if external.iter().any(|&byte| byte != 0x35) {
            return Err("out");
        }
        external.fill(0xa3);
        let (_, local, result) = dma.copy(power, external, local).await;
        result.map_err(reason)?;
        let count = dma::interrupts().wrapping_sub(before);
        if local.iter().any(|&byte| byte != 0xa3) {
            return Err("back");
        }
        if count != 5 || power.is_bus_locked() {
            return Err("completion");
        }
        Ok(count)
    }
}

fn reason(error: Error) -> &'static str {
    match error {
        Error::InvalidBuffer => "buffer",
        Error::Busy => "busy",
        Error::Cache => "cache",
        Error::Timeout => "timeout",
        Error::Transfer { .. } => "transfer",
        Error::Incomplete => "incomplete",
    }
}
