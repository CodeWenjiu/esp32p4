//! ECO1 SDHOST slot 1, short responses and single-descriptor SDIO transfers.
use crate::{Gpio, micros};
use core::{future::poll_fn, task::Poll};
use esp32p4::{HP_SYS_CLKRST, LP_AON_CLKRST, SDHOST};

const SLOT: u32 = 1 << 16;
const START: u32 = 1 << 31;
const WAIT: u32 = 1 << 13;
const DONE: u32 = 1 << 2;
const DATA_OVER: u32 = 1 << 3;
// Response error, CRC, timeouts, FIFO, locked, start/end bit errors.
const ERRORS: u32 = 0xbfc2;

// Give IDMAC a private, permanently reserved bounce buffer. No DMA address
// points into a task future or caller slice, even if a transfer is forgotten.
#[repr(C, align(128))]
struct Dma {
    descriptor: [u32; 32],
    data: [u8; 1536],
}
pub struct Host {
    regs: SDHOST,
    dma: &'static mut Dma,
    dma_in_flight: bool,
}

fn fence() {
    // SAFETY: order descriptor/cache maintenance with peripheral MMIO.
    unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
}

#[derive(Debug, Clone, Copy)]
pub struct Error {
    pub cmd: u8,
    pub status: u32,
}

impl Host {
    pub(crate) fn new(regs: SDHOST, hp: &HP_SYS_CLKRST, aon: &LP_AON_CLKRST) -> Self {
        hp.soc_clk_ctrl1()
            .modify(|_, w| w.sdmmc_sys_clk_en().set_bit());
        let reset = aon.lp_aonclkrst_hp_sdmmc_emac_rst_ctrl();
        reset.modify(|_, w| w.lp_aonclkrst_rst_en_sdmmc().set_bit());
        reset.modify(|_, w| w.lp_aonclkrst_rst_en_sdmmc().clear_bit());
        hp.ref_clk_ctrl2()
            .modify(|_, w| w.ref_160m_clk_en().set_bit());
        hp.peri_clk_ctrl01().modify(|_, w| {
            w.sdio_ls_clk_src_sel()
                .clear_bit()
                .sdio_hs_mode()
                .clear_bit()
                .sdio_ls_clk_en()
                .set_bit()
        });
        let c = hp.peri_clk_ctrl02();
        // SAFETY: P4 sdmmc_ll LS configuration: PLL160M / 2, drive phase 1,
        // sample and self phase 0. The module clock is independent of CPU DFS.
        c.modify(|_, w| unsafe {
            w.sdio_ls_clk_edge_h()
                .bits(0)
                .sdio_ls_clk_edge_l()
                .bits(1)
                .sdio_ls_clk_edge_n()
                .bits(1)
                .sdio_ls_drv_clk_en()
                .set_bit()
                .sdio_ls_sam_clk_en()
                .set_bit()
                .sdio_ls_slf_clk_en()
                .set_bit()
                .sdio_ls_drv_clk_edge_sel()
                .bits(1)
                .sdio_ls_sam_clk_edge_sel()
                .bits(0)
                .sdio_ls_slf_clk_edge_sel()
                .bits(0)
        });
        c.modify(|_, w| w.sdio_ls_clk_edge_cfg_update().set_bit());
        c.modify(|_, w| w.sdio_ls_clk_edge_cfg_update().clear_bit());
        static DMA: static_cell::StaticCell<Dma> = static_cell::StaticCell::new();
        Self {
            regs,
            dma: DMA.init_with(|| Dma {
                descriptor: [0; 32],
                data: [0; 1536],
            }),
            dma_in_flight: false,
        }
    }

    /// Attach CLK, CMD, D0..D3. Keep the entire bus reserved while in use.
    pub fn attach(&mut self, gpio: &mut Gpio, pins: [usize; 6]) {
        gpio.slot1(pins);
    }

    pub async fn init(&mut self) -> Result<(), Error> {
        let r = &self.regs;
        // SAFETY: reset controller, FIFO and DMA. Leave IDMAC disabled.
        r.ctrl().write(|w| unsafe { w.bits(7) });
        wait(0, || (r.ctrl().read().bits() & 7 == 0).then_some(Ok(()))).await?;
        // SAFETY: maximum data and response timeouts; API also uses a wall-clock deadline.
        r.tmout().write(|w| unsafe { w.bits(u32::MAX) });
        r.ctype().reset();
        self.clock(100).await
    }

    async fn clock(&self, divider: u8) -> Result<(), Error> {
        let r = &self.regs;
        for step in 0..3 {
            // SAFETY: select slot 1 divider 1 only, gate the clock across changes.
            unsafe {
                match step {
                    0 => r.clkena().write(|w| w.bits(0)),
                    1 => {
                        r.clksrc().write(|w| w.bits(4));
                        r.clkdiv().write(|w| w.clk_divider1().bits(divider))
                    }
                    _ => r.clkena().write(|w| w.bits(2)),
                };
                r.cmdarg().write(|w| w.bits(0));
                r.cmd().write(|w| w.bits(START | SLOT | WAIT | (1 << 21)));
            }
            wait(0, || (!r.cmd().read().start_cmd().bit()).then_some(Ok(()))).await?;
        }
        Ok(())
    }

    /// Use after card selection and matching CCCR configuration. 4 MHz SDR.
    pub async fn data_clock(&mut self, wide: bool) -> Result<(), Error> {
        // SAFETY: slot 1 width bit, no 8-bit mode.
        self.regs
            .ctype()
            .write(|w| unsafe { w.bits(if wide { 2 } else { 0 }) });
        self.clock(10).await
    }

    pub async fn command(&mut self, cmd: u8, arg: u32) -> Result<u32, Error> {
        self.transfer(cmd, arg, &mut []).await
    }

    /// CMD53, 32-bit aligned lengths, 512-byte blocks or byte mode.
    pub async fn transfer(&mut self, cmd: u8, arg: u32, data: &mut [u8]) -> Result<u32, Error> {
        let r = &self.regs;
        // A cancelled or failed IDMAC operation retires the buffer until reboot.
        if self.dma_in_flight {
            return Err(Error { cmd, status: 0 });
        }
        let writing = arg >> 31 != 0;
        let mut flags = START | SLOT | WAIT | (1 << 29) | u32::from(cmd);
        flags |= match cmd {
            0 => 1 << 15,
            5 => 1 << 6,
            3 | 7 | 52 | 53 => (1 << 6) | (1 << 8),
            _ => return Err(Error { cmd, status: 0 }),
        };
        if cmd == 53 {
            let count = (arg & 511) as usize;
            let (size, len) = if arg & (1 << 27) != 0 {
                (512, count * 512)
            } else {
                let n = if count == 0 { 512 } else { count };
                (n, n)
            };
            if len == 0 || len != data.len() || len > 1536 || !len.is_multiple_of(4) {
                return Err(Error { cmd, status: 0 });
            }
            flags |= (1 << 9) | (u32::from(writing) << 10);
            // Flush any tail left in the FIFO before reusing the data path.
            r.ctrl().modify(|_, w| w.fifo_reset().set_bit());
            wait(cmd, || {
                (!r.ctrl().read().fifo_reset().bit()).then_some(Ok(()))
            })
            .await?;
            if writing {
                self.dma.data[..len].copy_from_slice(data);
            }
            let addr = self.dma.descriptor.as_mut_ptr() as u32;
            // OWN, CH, FIRST, LAST. The descriptor and data occupy disjoint lines.
            self.dma.descriptor[..4].copy_from_slice(&[
                0x8000_001c,
                len as u32,
                self.dma.data.as_mut_ptr() as u32,
                0,
            ]);
            // SAFETY: exclusive aligned SRAM, prior transfer completed; clean both
            // descriptor and data before handing them off to the bus master.
            if !unsafe { crate::cache::writeback(addr, 128 + len.next_multiple_of(128) as u32) } {
                return Err(Error { cmd, status: 0 });
            }
            fence();
            self.dma_in_flight = true;
            // SAFETY: sizes checked above, no automatic stop for CMD53. CTRL bits
            // 5 and 25 enable IDMAC; BMOD reset clears the descriptor base.
            unsafe {
                r.blksiz().write(|w| w.bits(size as u32));
                r.bytcnt().write(|w| w.bits(len as u32));
                r.idsts().write(|w| w.bits(u32::MAX));
                r.ctrl().write(|w| w.bits((1 << 5) | (1 << 25)));
                r.bmod().write(|w| w.swr().set_bit());
                r.idinten().write(|w| w.bits(0x337));
                r.dbaddr().write(|w| w.bits(addr));
                r.bmod().write(|w| w.de().set_bit().fb().set_bit());
                r.pldmnd().write(|w| w.bits(1));
            }
        } else if !data.is_empty() {
            return Err(Error { cmd, status: 0 });
        }
        // SAFETY: clear stale W1C events and submit a short-response command.
        unsafe {
            r.rintsts().write(|w| w.bits(0xffff));
            r.cmdarg().write(|w| w.bits(arg));
            r.cmd().write(|w| w.bits(flags));
        }
        let expected = if cmd == 53 { DONE | DATA_OVER } else { DONE };
        let result = wait(cmd, || {
            let status = r.rintsts().read().bits();
            if status & ERRORS != 0 {
                return Some(Err(Error { cmd, status }));
            }
            if cmd == 53 {
                let dma = r.idsts().read();
                if dma.fbe().bit() || dma.du().bit() {
                    return Some(Err(Error {
                        cmd,
                        status: dma.bits(),
                    }));
                }
                // DATA_OVER is the controller's completion condition. Verify
                // descriptor ownership after draining IDMAC below.
            }
            (status & expected == expected).then(|| Ok(r.resp0().read().bits()))
        })
        .await
        .map_err(|e| {
            if e.status == 0 {
                Error {
                    cmd,
                    status: r.rintsts().read().bits() & 0xffff | r.idsts().read().bits() << 16,
                }
            } else {
                e
            }
        });
        if cmd == 53 {
            r.bmod().reset();
            r.ctrl().write(|w| w.dma_reset().set_bit());
            result?;
            wait(cmd, || {
                (!r.ctrl().read().dma_reset().bit()).then_some(Ok(()))
            })
            .await?;
            fence();
            // SAFETY: DMA completion and reset observed. Only the private aligned
            // storage is invalidated; the client buffer is never directly DMA'd.
            let addr = self.dma.descriptor.as_mut_ptr() as u32;
            if !unsafe {
                crate::cache::invalidate(addr, 128 + data.len().next_multiple_of(128) as u32)
            } || self.dma.descriptor[0] >> 31 != 0
            {
                return Err(Error {
                    cmd,
                    status: 0x80000000,
                });
            }
            if !writing {
                data.copy_from_slice(&self.dma.data[..data.len()]);
            }
            self.dma_in_flight = false;
        }
        result
    }
}

// Short, deadline-bounded hardware waits yield between status reads.
async fn wait<T>(cmd: u8, mut check: impl FnMut() -> Option<Result<T, Error>>) -> Result<T, Error> {
    let start = micros();
    poll_fn(|cx| {
        if let Some(result) = check() {
            return Poll::Ready(result);
        }
        if micros().wrapping_sub(start) > 100_000 {
            return Poll::Ready(Err(Error { cmd, status: 0 }));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}
