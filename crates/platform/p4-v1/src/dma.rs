//! ECO1 AXI GDMA pair 0, memory to memory. See ESP-IDF axi_dma_ll.h and
//! gdma_link.c. The interrupt masks both sources; only the owner clears RAW.
use crate::{Power, cache, interrupt::DMA_IRQS, time};
use core::{
    cell::RefCell,
    future::poll_fn,
    sync::atomic::Ordering,
    task::{Poll, Waker},
};
use critical_section::Mutex;
use esp32p4::{AXI_DMA, HP_SYS_CLKRST};
use p4_runtime::dma::{BATCH, Chain, LINE};
use static_cell::StaticCell;

const RX_EVENTS: u32 = 0x7ff;
const TX_EVENTS: u32 = 0x3ff;
const RX_ERRORS: u32 = RX_EVENTS & !0b11;
const TX_ERRORS: u32 = TX_EVENTS & !0b1011;
const RX_EOF: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidBuffer,
    Busy,
    Cache,
    Timeout,
    Transfer { rx: u32, tx: u32 },
    Incomplete,
}

struct Wait {
    before: u32,
    deadline: u64,
    waker: Waker,
}

static WAIT: Mutex<RefCell<Option<Wait>>> = Mutex::new(RefCell::new(None));

/// Called on the boot hart before WFI with MIE masked. The timeout shares
/// SYSTIMER with Embassy and disappears immediately on completion or Drop.
pub(crate) fn next_deadline(now: u64) -> u64 {
    let ready = critical_section::with(|cs| {
        let mut wait = WAIT.borrow_ref_mut(cs);
        match wait.as_ref() {
            Some(w) if w.before != interrupts() || now >= w.deadline => Ok(wait.take()),
            Some(w) => Err(w.deadline),
            None => Err(u64::MAX),
        }
    });
    match ready {
        Ok(w) => {
            if let Some(w) = w {
                w.waker.wake();
            }
            u64::MAX
        }
        Err(deadline) => deadline,
    }
}

pub fn interrupts() -> u32 {
    DMA_IRQS.load(Ordering::Acquire)
}

fn fence() {
    // SAFETY: order cached RAM and device accesses, including the channel drain.
    unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
}

fn accessible(buffer: &[u8]) -> bool {
    let addr = buffer.as_ptr().addr();
    let end = addr + buffer.len();
    addr.is_multiple_of(LINE)
        && buffer.len().is_multiple_of(LINE)
        && ((addr >= 0x4ff0_0000 && end <= 0x4ffc_0000)
            || (addr >= 0x4800_0000 && end <= 0x4a00_0000))
}

pub struct Dma {
    regs: AXI_DMA,
    storage: Option<&'static mut Chain>,
}

impl Dma {
    pub(crate) fn new(regs: AXI_DMA, hp: &HP_SYS_CLKRST) -> Self {
        static LINKS: StaticCell<Chain> = StaticCell::new();
        hp.soc_clk_ctrl1()
            .modify(|_, w| w.axi_pdma_sys_clk_en().set_bit());
        hp.hp_rst_en1().modify(|_, w| w.rst_en_axi_pdma().set_bit());
        hp.hp_rst_en1()
            .modify(|_, w| w.rst_en_axi_pdma().clear_bit());
        // SAFETY: same address windows as axi_dma_ll_set_default_memory_range;
        // accessible() further restricts data to SRAM and mapped HEX PSRAM.
        unsafe {
            regs.intr_mem_start_addr().write(|w| w.bits(0x4fc0_0000));
            regs.intr_mem_end_addr().write(|w| w.bits(0x4ffc_0000));
            regs.extr_mem_start_addr().write(|w| w.bits(0x4000_0000));
            regs.extr_mem_end_addr().write(|w| w.bits(0x4c00_0000));
        }
        Self {
            regs,
            storage: Some(LINKS.init(Chain::default())),
        }
    }

    /// Copy between disjoint, equally sized static SRAM/PSRAM buffers. Both
    /// starts and lengths must be 128-byte aligned. Dropping the future drains
    /// the channel but forfeits the buffers; forgetting it also forfeits the
    /// descriptor lease and bus lock. Never expose borrowed stack storage to DMA.
    pub async fn copy(
        &mut self,
        power: &Power,
        source: &'static mut [u8],
        destination: &'static mut [u8],
    ) -> (&'static mut [u8], &'static mut [u8], Result<(), Error>) {
        let result = if source.len() != destination.len()
            || source.is_empty()
            || !accessible(source)
            || !accessible(destination)
        {
            Err(Error::InvalidBuffer)
        } else {
            let _lock = power.lock_bus();
            let mut result = Ok(());
            for (src, dst) in source.chunks(BATCH).zip(destination.chunks_mut(BATCH)) {
                result = self.batch(src, dst).await;
                if result.is_err() {
                    break;
                }
            }
            result
        };
        (source, destination, result)
    }

    // Private: copy owns both static ranges even when this future is leaked.
    async fn batch(&mut self, src: &[u8], dst: &mut [u8]) -> Result<(), Error> {
        let len = dst.len();
        let dst = dst.as_mut_ptr() as u32;
        let src = src.as_ptr() as u32;
        let chain = self.storage.as_deref_mut().ok_or(Error::Busy)?;
        if !chain.prepare(dst, src, len) {
            return Err(Error::InvalidBuffer);
        }
        let [rx_addr, tx_addr] = chain.addresses();
        // SAFETY: disjoint full cache lines, not yet visible to DMA. StaticCell
        // gives Chain its own aligned internal line outside the task future.
        if !unsafe {
            cache::writeback(src, len as u32)
                && cache::writeback(dst, len as u32)
                && cache::writeback(rx_addr, LINE as u32)
        } {
            return Err(Error::Cache);
        }
        let storage = self.storage.take();
        let active = Active {
            owner: self,
            storage,
            dst,
            len: len as u32,
        };
        let regs = &active.owner.regs;
        let rx = regs.in_ch(0);
        let tx = regs.out_ch(0);
        let before = interrupts();
        let deadline = time::micros() + 20_000;
        // SAFETY: ECO1 AXI M2M dummy trigger 6, sibling channels, 128-byte
        // bursts and validated full-width descriptor addresses. Arm RX first.
        unsafe {
            rx.in_int().clr().write(|w| w.bits(RX_EVENTS));
            tx.out_int().clr().write(|w| w.bits(TX_EVENTS));
            rx.in_peri_sel().write(|w| w.peri_in_sel().bits(6));
            tx.out_peri_sel().write(|w| w.peri_out_sel().bits(6));
            rx.in_conf0()
                .write(|w| w.mem_trans_en().set_bit().in_burst_size_sel().bits(4));
            tx.out_conf0()
                .write(|w| w.out_eof_mode().set_bit().out_burst_size_sel().bits(4));
            rx.in_link2().write(|w| w.inlink_addr().bits(rx_addr));
            tx.out_link2().write(|w| w.outlink_addr().bits(tx_addr));
            rx.in_int().ena().write(|w| w.bits(RX_ERRORS | RX_EOF));
            tx.out_int().ena().write(|w| w.bits(TX_ERRORS));
        }
        let mut start = Some(|| {
            fence();
            rx.in_link1()
                .write(|w| w.inlink_auto_ret().clear_bit().inlink_start().set_bit());
            tx.out_link1().write(|w| w.outlink_start().set_bit());
        });
        poll_fn(|cx| {
            if start.is_none() {
                if interrupts() != before {
                    return Poll::Ready(Ok(()));
                }
                if time::micros() >= deadline {
                    return Poll::Ready(Err(Error::Timeout));
                }
            }
            let wait = Wait {
                before,
                deadline,
                waker: cx.waker().clone(),
            };
            critical_section::with(|cs| WAIT.borrow(cs).replace(Some(wait)));
            // Publish the waiter before either link can finish. Even an immediate
            // EOF yields between batches; prepare_sleep checks the IRQ counter.
            if let Some(start) = start.take() {
                start();
            }
            Poll::Pending
        })
        .await?;
        let rx = rx.in_int().raw().read().bits();
        let tx = tx.out_int().raw().read().bits();
        if rx & (RX_EOF | RX_ERRORS) != RX_EOF || tx & TX_ERRORS != 0 {
            return Err(Error::Transfer { rx, tx });
        }
        drop(active);
        if !self
            .storage
            .as_ref()
            .is_some_and(|chain| chain.received(len))
        {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}

struct Active<'a> {
    owner: &'a mut Dma,
    storage: Option<&'static mut Chain>,
    dst: u32,
    len: u32,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let regs = &self.owner.regs;
        let rx = regs.in_ch(0);
        let tx = regs.out_ch(0);
        rx.in_int().ena().reset();
        tx.out_int().ena().reset();
        critical_section::with(|cs| WAIT.borrow(cs).take());
        tx.out_link1().modify(|_, w| w.outlink_stop().set_bit());
        tx.out_conf0().modify(|_, w| w.out_cmd_disable().set_bit());
        rx.in_link1().modify(|_, w| w.inlink_stop().set_bit());
        rx.in_conf0().modify(|_, w| w.in_cmd_disable().set_bit());
        fence();
        // A stuck master must not return its storage to safe code. The boot
        // watchdog can reset the chip if the bus cannot be drained.
        time::wait_until(|| {
            regs.in_reset_avail_ch(0).read().in_reset_avail().bit()
                && regs.out_reset_avail_ch(0).read().out_reset_avail().bit()
        })
        .expect("AXI drain");
        rx.in_conf0().modify(|_, w| w.in_rst().set_bit());
        tx.out_conf0().modify(|_, w| w.out_rst().set_bit());
        rx.in_conf0().reset();
        tx.out_conf0().reset();
        fence();
        let storage = self.storage.take().expect("AXI descriptor lease");
        // SAFETY: neither DMA nor the CPU can still be writing either range.
        assert!(unsafe {
            cache::invalidate(self.dst, self.len)
                && cache::invalidate(storage as *mut Chain as u32, LINE as u32)
        });
        self.owner.storage = Some(storage);
    }
}
