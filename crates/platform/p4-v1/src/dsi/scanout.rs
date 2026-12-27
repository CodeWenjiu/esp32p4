//! One complete RGB565 frame per DW-GDMA transfer, as in esp_lcd_panel_dpi.c.
//! No CPU edits to a descriptor while the controller may still fetch it.

use super::{Dsi, Error, VideoConfig};
use crate::{cache, psram, time};
use core::{
    cell::{RefCell, UnsafeCell},
    future::poll_fn,
    sync::atomic::{AtomicU32, Ordering},
    task::{Poll, Waker},
};
use critical_section::Mutex;
use esp32p4::DMA;

const DSI_BRG_MEM_BASE: u32 = 0x5010_5000;
// Memory port 1 incrementing -> DSI port 0 fixed, 64-bit, bursts of 512/256.
const CTRL_LO: u32 = 1 | (1 << 6) | (3 << 8) | (3 << 11) | (8 << 14) | (7 << 18);
// ARLEN/AWLEN enabled, 16 each, LAST and VALID. Not a circular list.
const CTRL_HI: u32 = (1 << 6) | (16 << 7) | (1 << 15) | (16 << 16) | (1 << 30) | (1 << 31);
const DONE: u32 = 1 << 1;
const ERRORS: u32 = 0x023f_7fe0;
const CACHE_ERROR: u32 = 1 << 31;

#[repr(C, align(128))]
struct Descriptor(UnsafeCell<[u32; 16]>);
// SAFETY: the sole DSI owner initializes the isolated SRAM cache line before
// enabling CH1. Subsequently only the boot-hart transfer-done ISR rearms it.
unsafe impl Sync for Descriptor {}
static LLI: Descriptor = Descriptor(UnsafeCell::new([0; 16]));
static REQUESTED: AtomicU32 = AtomicU32::new(0);
static ACTIVE: AtomicU32 = AtomicU32::new(0);
static ERROR: AtomicU32 = AtomicU32::new(0);
static FRAMES: AtomicU32 = AtomicU32::new(0);
static WAIT: Mutex<RefCell<Option<Waker>>> = Mutex::new(RefCell::new(None));

pub fn frames_done() -> u32 {
    FRAMES.load(Ordering::Acquire)
}

fn pending() -> bool {
    ACTIVE.load(Ordering::Acquire) != REQUESTED.load(Ordering::Acquire)
}

/// Deferred to the boot hart before WFI, never wake Rust tasks from the ISR.
pub(crate) fn next_deadline() {
    if REQUESTED.load(Ordering::Acquire) != 0
        && (!pending() || ERROR.load(Ordering::Acquire) != 0)
        && let Some(waker) = critical_section::with(|cs| WAIT.borrow_ref_mut(cs).take())
    {
        waker.wake();
    }
}

/// # Safety
/// CH1 is stopped, LLI has valid fixed fields and `addr` is a published frame.
/// Run with interrupts masked on the boot hart.
#[inline(always)]
unsafe fn arm(addr: u32) -> bool {
    let ptr = LLI.0.get();
    unsafe {
        let dma = &*DMA::PTR;
        core::ptr::write_volatile(&raw mut (*ptr)[0], addr);
        core::ptr::write_volatile(&raw mut (*ptr)[9], CTRL_HI);
        if !cache::writeback_l1_unprotected(ptr as u32, size_of::<Descriptor>() as u32) {
            return false;
        }
        core::arch::asm!("fence iorw, iorw", options(nostack));
        dma.ch(0)
            .llp0()
            .write(|w| w.ch1_lms().set_bit().ch1_loc0().bits((ptr as u32) >> 6));
        dma.chen0().write(|w| w.bits(0x0101));
    }
    true
}

#[unsafe(link_section = ".text.p4_v1_vdma")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn p4_v1_vdma_isr() {
    // SAFETY: only CH1 is routed to this vector. LAST makes DMA_TFR_DONE
    // (not BLOCK_TFR_DONE) the point at which the previous buffer is retired.
    unsafe {
        let dma = &*DMA::PTR;
        let ch = dma.ch(0);
        let status = ch.intstatus0().read().bits();
        ch.intclear0().write(|w| w.bits(status));
        if status & ERRORS != 0 {
            ch.intsignal_enable0().write(|w| w.bits(0));
            ERROR.store(status, Ordering::Release);
            return;
        }
        if status & DONE == 0 {
            return;
        }
        let addr = REQUESTED.load(Ordering::Acquire);
        if !arm(addr) {
            ERROR.store(CACHE_ERROR, Ordering::Release);
            return;
        }
        ACTIVE.store(addr, Ordering::Release);
        FRAMES.fetch_add(1, Ordering::Release);
    }
}

impl Dsi {
    /// Start RGB565 scanout from two contiguous, cache-line aligned PSRAM frames.
    pub fn start_video(
        self,
        config: VideoConfig,
        frames: &'static mut [u8],
    ) -> Result<Video, Error> {
        // The boot-hart ISR and the initial arm maintain the same SRAM cache line.
        if crate::current_hart() != p4_runtime::Hart::Boot {
            return Err(Error::InvalidConfig);
        }
        let frame_bytes = self.configure_video(config)?;
        let address = frames.as_ptr() as u32;
        if frames.len() != 2 * frame_bytes
            || !address.is_multiple_of(128)
            || !frame_bytes.is_multiple_of(128)
            || address < psram::BASE
            || frames.as_ptr_range().end as u32 > psram::BASE + psram::SIZE
        {
            return Err(Error::InvalidFrameBuffer);
        }
        let dma = &self.vdma;
        dma.reset0().write(|w| w.dmac_rst().set_bit());
        time::wait_until(|| !dma.reset0().read().dmac_rst().bit()).ok_or(Error::DmaResetTimeout)?;
        // SAFETY: the reservation covers complete cache lines and is not yet
        // visible to DMA. Only the front frame is needed for the initial arm.
        if !unsafe { cache::writeback(address, frame_bytes as u32) } {
            return Err(Error::Cache);
        }
        let ch = dma.ch(0);
        // SAFETY: CH1 has just been reset. The descriptor is 16 words at the
        // start of a private cache line, with a zero next pointer and 64-bit beats.
        unsafe {
            let ptr = LLI.0.get();
            (*ptr)[2] = DSI_BRG_MEM_BASE;
            (*ptr)[4] = (frame_bytes / 8) as u32 - 1;
            (*ptr)[8] = CTRL_LO;
            dma.commonreg_intsignal_enable0().write(|w| w.bits(0));
            dma.cfg0()
                .modify(|_, w| w.dmac_en().set_bit().int_en().set_bit());
            ch.cfg0().write(|w| {
                w.ch1_src_multblk_type()
                    .bits(3)
                    .ch1_dst_multblk_type()
                    .bits(3)
            });
            ch.cfg1().write(|w| {
                w.ch1_tt_fc()
                    .bits(1)
                    .ch1_hs_sel_src()
                    .clear_bit()
                    .ch1_hs_sel_dst()
                    .clear_bit()
                    .ch1_dst_per()
                    .bits(0)
                    .ch1_ch_prior()
                    .bits(1)
                    .ch1_src_osr_lmt()
                    .bits(4)
                    .ch1_dst_osr_lmt()
                    .bits(1)
            });
            ch.llp1().write_with_zero(|w| w);
            ch.intclear0().write(|w| w.bits(u32::MAX));
            ch.intstatus_enable0().write(|w| w.bits(DONE | ERRORS));
            ch.intsignal_enable0().write(|w| w.bits(DONE | ERRORS));
            REQUESTED.store(address, Ordering::Release);
            ACTIVE.store(address, Ordering::Release);
            if !critical_section::with(|_| arm(address)) {
                return Err(Error::Cache);
            }
        }
        // Only release the video packetizer once the first DMA frame is armed.
        self.host.pwr_up().modify(|_, w| w.shutdownz().clear_bit());
        self.host
            .mode_cfg()
            .modify(|_, w| w.cmd_video_mode().clear_bit());
        self.host.lpclk_ctrl().modify(|_, w| {
            w.auto_clklane_ctrl()
                .set_bit()
                .phy_txrequestclkhs()
                .set_bit()
        });
        self.host.pwr_up().modify(|_, w| w.shutdownz().set_bit());
        self.bridge
            .dpi_misc_config()
            .modify(|_, w| w.dpi_en().set_bit());
        self.bridge
            .dpi_config_update()
            .write(|w| w.dpi_config_update().set_bit());
        Ok(Video {
            _bus: self,
            frames,
            frame_bytes,
            front: 0,
        })
    }
}

pub struct Video {
    _bus: Dsi,
    frames: &'static mut [u8],
    frame_bytes: usize,
    front: usize,
}

impl Video {
    pub fn dma_error(&self) -> u32 {
        ERROR.load(Ordering::Acquire)
    }

    pub fn try_back_buffer_mut(&mut self) -> Option<&mut [u16]> {
        if pending() || self.dma_error() != 0 {
            return None;
        }
        let start = (1 - self.front) * self.frame_bytes;
        let bytes = &mut self.frames[start..start + self.frame_bytes];
        // SAFETY: both frames are 128-byte aligned and initialized. Until a
        // commit publishes this address, the ISR can only rearm the other one.
        Some(unsafe {
            core::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), self.frame_bytes / 2)
        })
    }

    pub fn try_commit(&mut self) -> Result<(), Error> {
        if pending() || self.dma_error() != 0 {
            return Err(Error::Busy);
        }
        let back = 1 - self.front;
        let addr = self.frames.as_ptr() as u32 + (back * self.frame_bytes) as u32;
        // SAFETY: back owns the entire range and is not yet published to DMA.
        if !unsafe { cache::writeback(addr, self.frame_bytes as u32) } {
            return Err(Error::Cache);
        }
        self.front = back;
        REQUESTED.store(addr, Ordering::Release);
        Ok(())
    }

    pub async fn wait_for_commit(&mut self) -> Result<(), u32> {
        poll_fn(|cx| {
            let error = self.dma_error();
            if error != 0 {
                Poll::Ready(Err(error))
            } else if !pending() {
                Poll::Ready(Ok(()))
            } else {
                critical_section::with(|cs| WAIT.borrow(cs).replace(Some(cx.waker().clone())));
                Poll::Pending
            }
        })
        .await
    }
}
