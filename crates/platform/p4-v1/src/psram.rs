//! P4 ECO1 in-package HEX PSRAM, with its own MPLL and MSPI2/3 pair.
//! No Flash controller, Flash MMU or general-purpose GPIO is involved.
use crate::{
    analog::{Block, Bus},
    cache, time, tuning,
};
use esp32p4::{EFUSE, HP_SYS_CLKRST, IOMUX_MSPI_PIN, LP_AON_CLKRST, MEMSPI2, MEMSPI3, PMU};

pub struct Psram {
    axi: MEMSPI2,
    direct: MEMSPI3,
    pads: IOMUX_MSPI_PIN,
}

fn power(pmu: &PMU, efuse: &EFUSE) -> Option<()> {
    // IDF ldo_ll_voltage_to_dref_mul, unit 1 (VO2) at 1800 mV.
    // ECO1 BLK1 calibration, otherwise 0.80 V * (1 + 0.25 * 5).
    let sys = efuse.rd_mac_sys2().read().bits();
    let dref = (sys >> 28) as u8;
    let mul = ((efuse.rd_mac_sys3().read().bits() >> 3) & 7) as u8;
    let (dref, mul) = if sys & 0x1f00 != 0 && dref != 0 && mul != 0 {
        (dref, mul)
    } else {
        (6, 5)
    };
    let vo2 = pmu.ext_ldo_p1_0p1a();
    let analog = pmu.ext_ldo_p1_0p1a_ana();
    if vo2.read()._0p1a_xpd_1().bit() {
        // Never retune a live rail inherited from another bootloader.
        let v = analog.read();
        return (!vo2.read()._0p1a_tieh_1().bit()
            && v.ana_0p1a_dref_1().bits() == dref
            && v.ana_0p1a_mul_1().bits() == mul)
            .then_some(());
    }
    // SAFETY: bounded 4/3-bit trims above. Only VO2, never the 3.3 V bypass.
    analog.modify(|_, w| unsafe {
        w.ana_0p1a_dref_1()
            .bits(dref)
            .ana_0p1a_mul_1()
            .bits(mul)
            .ana_0p1a_en_vdet_1()
            .set_bit()
    });
    vo2.modify(|_, w| unsafe {
        w._0p1a_tieh_1()
            .clear_bit()
            ._0p1a_tieh_sel_1()
            .bits(0)
            ._0p1a_force_tieh_sel_1()
            .set_bit()
    });
    vo2.modify(|_, w| w._0p1a_xpd_1().set_bit());
    let start = time::micros();
    while time::micros() - start < 500 {}
    Some(())
}

fn mpll(hp: &HP_SYS_CLKRST, lp: &LP_AON_CLKRST, pmu: &PMU, bus: &mut Bus) -> Option<()> {
    pmu.rf_pwc().modify(|_, w| w.mspi_phy_xpd().set_bit());
    lp.lp_aonclkrst_hp_clk_ctrl()
        .modify(|_, w| w.lp_aonclkrst_hp_mpll_500m_clk_en().set_bit());
    let mut pll = bus.select(Block::Mpll)?;
    let cal = hp.ana_pll_ctrl0();
    cal.modify(|_, w| w.mspi_cal_stop().clear_bit());
    // clk_tree_ll.h: DHREF, pulse IR_CAL_RSTB, 40 MHz * 16 / 2.
    let result = (|| {
        let dhref = pll.read(3)?;
        pll.write(3, dhref | 0x30)?;
        let reset = pll.read(1)?;
        pll.write(1, reset & !0x20)?;
        pll.write(1, reset | 0x20)?;
        pll.write(2, tuning::PLL_CONFIG)?;
        time::wait_until(|| cal.read().mspi_cal_end().bit())
    })();
    cal.modify(|_, w| w.mspi_cal_stop().set_bit());
    result?;
    (pll.read(2)? == tuning::PLL_CONFIG).then_some(())
}

impl Psram {
    pub(crate) fn new(axi: MEMSPI2, direct: MEMSPI3, pads: IOMUX_MSPI_PIN) -> Self {
        Self { axi, direct, pads }
    }

    fn controller(&self, hp: &HP_SYS_CLKRST) {
        hp.soc_clk_ctrl0()
            .modify(|_, w| w.psram_sys_clk_en().set_bit());
        hp.peri_clk_ctrl00()
            .modify(|_, w| w.psram_pll_clk_en().set_bit());
        hp.hp_rst_en0().modify(|_, w| {
            w.rst_en_dual_mspi_axi()
                .set_bit()
                .rst_en_dual_mspi_apb()
                .set_bit()
        });
        hp.hp_rst_en0().modify(|_, w| {
            w.rst_en_dual_mspi_axi()
                .clear_bit()
                .rst_en_dual_mspi_apb()
                .clear_bit()
        });
        // SAFETY: MPLL source /1, dedicated PSRAM pads at drive strength 2.
        hp.peri_clk_ctrl00().modify(|_, w| unsafe {
            w.psram_clk_src_sel()
                .bits(1)
                .psram_core_clk_div_num()
                .bits(0)
                .psram_core_clk_en()
                .set_bit()
        });
        self.pads(0, 15);
        // SAFETY: AP HEX CS setup / hold / delay = 4 / 4 / 3 cycles.
        self.axi.smem_ac().modify(|_, w| unsafe {
            w.cs_setup()
                .set_bit()
                .cs_hold()
                .set_bit()
                .split_trans_en()
                .set_bit()
                .cs_setup_time()
                .bits(3)
                .cs_hold_time()
                .bits(3)
                .cs_hold_delay()
                .bits(2)
        });
    }

    fn pads(&self, phase: u8, tap: u8) {
        let data = tap.saturating_sub(15);
        let strobe = 15u8.saturating_sub(tap);
        let p = &self.pads;
        for pin in [
            p.psram_d_pin0(),
            p.psram_q_pin0(),
            p.psram_wp_pin0(),
            p.psram_hold_pin0(),
            p.psram_dq4_pin0(),
            p.psram_dq5_pin0(),
            p.psram_dq6_pin0(),
            p.psram_dq7_pin0(),
            p.psram_dq8_pin0(),
            p.psram_dq9_pin0(),
            p.psram_dq10_pin0(),
            p.psram_dq11_pin0(),
            p.psram_dq12_pin0(),
            p.psram_dq13_pin0(),
            p.psram_dq14_pin0(),
            p.psram_dq15_pin0(),
            p.psram_ck_pin0(),
            p.psram_cs_pin0(),
        ] {
            // SAFETY: the 31 sweep points map to 4-bit data and strobe delays.
            pin.modify(|_, w| unsafe { w.drv().bits(2).dlc().bits(data) });
        }
        for pin in [p.psram_dqs_0_pin0(), p.psram_dqs_1_pin0()] {
            // SAFETY: identical phase (0..=3) and both edges on the two lanes.
            pin.modify(|_, w| unsafe {
                w.drv()
                    .bits(2)
                    .xpd()
                    .set_bit()
                    .phase()
                    .bits(phase)
                    .delay_90()
                    .bits(strobe)
                    .delay_270()
                    .bits(strobe)
            });
        }
    }

    fn set_clock(&self, div: u32) -> Result<(), &'static str> {
        // SAFETY: both controllers are idle and unmapped. N/H/L are encoded
        // as cycles minus one and use the same 320 MHz core clock.
        self.axi.sram_clk().write(|w| unsafe { w.bits(div) });
        self.direct.clock().write(|w| unsafe { w.bits(div) });
        if self.axi.sram_clk().read().bits() != div || self.direct.clock().read().bits() != div {
            return Err("divider");
        }
        self.axi
            .timing_cali()
            .modify(|_, w| w.dll_timing_cali().set_bit());
        self.axi
            .smem_timing_cali()
            .modify(|_, w| w.dll_timing_cali().set_bit());
        Ok(())
    }

    fn train(&mut self) -> Result<(), &'static str> {
        // Only the direct FIFO is used here. A stale cache line must never
        // qualify a sampling point. Both frequencies use the same RL/WL.
        const BASE: u32 = 0x80;
        let pattern = core::array::from_fn::<_, 32, _>(|i| {
            0xa55a_00ffu32.rotate_left(i as u32) ^ (i as u32).wrapping_mul(0x9e37_79b9)
        });
        for (i, &word) in pattern.iter().enumerate() {
            self.command(0x8080, BASE + 4 * i as u32, 8, 32, Some(word))?;
        }
        self.direct.ddr().modify(|_, w| w.var_dummy().clear_bit());
        self.set_clock(tuning::divider(tuning::FAST_MHZ))?;
        let (phase, tap) = tuning::train(|phase, tap, repeats| {
            self.pads(phase, tap);
            for _ in 0..repeats {
                for (i, block) in pattern.as_chunks::<16>().0.iter().enumerate() {
                    self.command(0, BASE + i as u32 * 64, 18, 512, None)?;
                    if block
                        .iter()
                        .enumerate()
                        .any(|(j, &word)| self.direct.w(j).read().bits() != word)
                    {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        })?;
        self.pads(phase, tap);
        self.direct.ddr().modify(|_, w| w.var_dummy().set_bit());
        Ok(())
    }

    pub(crate) fn probe(
        mut self,
        hp: &HP_SYS_CLKRST,
        lp: &LP_AON_CLKRST,
        pmu: &PMU,
        efuse: &EFUSE,
        bus: &mut Bus,
    ) -> Result<Memory, &'static str> {
        power(pmu, efuse).ok_or("rail")?;
        mpll(hp, lp, pmu, bus).ok_or("mpll")?;
        self.controller(hp);
        self.set_clock(tuning::divider(20))?;
        let vendor = (self.command(0x4040, 0, 8, 16, None)? >> 8) & 31;
        let density = self.command(0x4040, 2, 8, 16, None)? & 7;
        if !matches!(vendor, 0x0d | 0x1a) || density != 7 {
            return Err("identity");
        }
        // AP HEX 20/80 MHz: fixed latency RL=2, WL=2, 2 KiB burst, x16.
        for (reg, mask, bits) in [(0, 0x3f, 0x28), (4, 0xe0, 0x40), (8, 0x4f, 0x4b)] {
            let old = self.command(0x4040, reg, 8, 16, None)?;
            self.command(0xc0c0, reg, 0, 16, Some((old & !mask) | bits))?;
            if self.command(0x4040, reg, 8, 16, None)? & mask != bits {
                return Err("mode");
            }
        }
        let pattern = 0x5a69_c33c;
        self.command(0x8080, 0, 8, 32, Some(pattern))?;
        if self.command(0, 0, 18, 32, None)? != pattern {
            return Err("direct");
        }
        self.train()?;
        self.map();
        let mut memory = Memory { _controller: self };
        memory.check_pages()?;
        Ok(memory)
    }

    fn map(&self) {
        let s = &self.axi;
        // SAFETY: IDF esp_psram_impl_ap_hex.c / psram_ctrlr_ll.h. Field lengths
        // are encoded minus one. No cache or other master has touched PSRAM.
        unsafe {
            s.smem_ecc_ctrl().modify(|_, w| w.page_size().bits(3));
            s.cache_sctrl().modify(|_, w| {
                w.cache_usr_saddr_4byte()
                    .set_bit()
                    .usr_wr_sram_dummy()
                    .set_bit()
                    .usr_rd_sram_dummy()
                    .set_bit()
                    .cache_sram_usr_rcmd()
                    .set_bit()
                    .cache_sram_usr_wcmd()
                    .set_bit()
                    .sram_rdummy_cyclelen()
                    .bits(17)
                    .sram_wdummy_cyclelen()
                    .bits(7)
                    .sram_addr_bitlen()
                    .bits(31)
                    .sram_oct()
                    .set_bit()
            });
            s.sram_drd_cmd().write(|w| {
                w.cache_sram_usr_rd_cmd_bitlen()
                    .bits(15)
                    .cache_sram_usr_rd_cmd_value()
                    .bits(0)
            });
            s.sram_dwr_cmd().write(|w| {
                w.cache_sram_usr_wr_cmd_bitlen()
                    .bits(15)
                    .cache_sram_usr_wr_cmd_value()
                    .bits(0x8080)
            });
        }
        s.sram_cmd().modify(|_, w| {
            w.sdin_oct()
                .set_bit()
                .sdout_oct()
                .set_bit()
                .saddr_oct()
                .set_bit()
                .scmd_oct()
                .set_bit()
                .sdummy_wout()
                .set_bit()
                .sdin_hex()
                .set_bit()
                .sdout_hex()
                .set_bit()
        });
        s.ctrl1()
            .modify(|_, w| w.ar_splice_en().set_bit().aw_splice_en().set_bit());
        s.smem_ddr().modify(|_, w| {
            w.var_dummy()
                .set_bit()
                .rdat_swp()
                .clear_bit()
                .wdat_swp()
                .clear_bit()
                .en()
                .set_bit()
        });
        s.cache_fctrl()
            .modify(|_, w| w.axi_req_en().set_bit().close_axi_inf_en().clear_bit());
        for page in 0..SIZE / PAGE {
            // SAFETY: only the lower 512 entries in the independent PSRAM MMU.
            s.mmu_item_index()
                .write(|w| unsafe { w.mmu_item_index().bits(page) });
            s.mmu_item_content().write(|w| unsafe {
                w.paddr()
                    .bits(page as u16)
                    .access_spiram()
                    .set_bit()
                    .valid()
                    .set_bit()
            });
        }
        riscv::asm::fence();
    }

    fn command(
        &mut self,
        op: u16,
        mut addr: u32,
        dummy: u32,
        bits: u32,
        value: Option<u32>,
    ) -> Result<u32, &'static str> {
        if bits > 512 || (value.is_some() && bits > 32) {
            return Err("fifo");
        }
        let mut tx = value.unwrap_or_default();
        let mut rx = [0u32; 16];
        let mut cmd = Command {
            op,
            op_bits: 16,
            addr: &raw mut addr,
            addr_bits: 32,
            tx: &raw mut tx,
            tx_bits: bits,
            rx: rx.as_mut_ptr(),
            rx_bits: bits,
            dummy,
        };
        if value.is_some() {
            cmd.rx = core::ptr::null_mut();
            cmd.rx_bits = 0;
        } else {
            cmd.tx = core::ptr::null_mut();
            cmd.tx_bits = 0;
        }
        // SAFETY: early ROM opi_flash.h ABI; MSPI3 in OPI-DTR mode.
        // Pointers live through the call; reads fit the 64-byte FIFO, writes one word.
        unsafe {
            esp_rom_spi_set_op_mode(3, 7);
            esp_rom_spi_cmd_config(3, &mut cmd);
        }
        let s = &self.direct;
        s.misc()
            .modify(|_, w| w.cs0_dis().set_bit().cs1_dis().clear_bit());
        s.cmd().write(|w| w.usr().set_bit());
        time::wait_until(|| !s.cmd().read().usr().bit()).ok_or("mspi3")?;
        Ok(s.w(0).read().bits())
    }
}

pub const SIZE: u32 = 32 * 1024 * 1024;
const PAGE: u32 = 64 * 1024;
pub(crate) const BASE: u32 = 0x4800_0000;
const UNCACHED: u32 = BASE + 0x4000_0000;

pub struct Memory {
    _controller: Psram,
}

impl Memory {
    /// Configured rate after successful divider readback and DQS training.
    pub const CLOCK_MHZ: u32 = tuning::FAST_MHZ;

    pub fn into_reservations(self) -> p4_runtime::psram::Psram {
        // SAFETY: consumes the sole mapped controller. PAC tokens have no drop
        // side effects, and no code remaps this region or uses its uncached alias
        // after this point. Only the checked mapping is exposed, not spare pages.
        let free = unsafe { core::slice::from_raw_parts_mut(BASE as *mut _, SIZE as usize) };
        p4_runtime::psram::Psram::from_region(SIZE as usize, free)
    }
    /// Destructive RAM-download diagnostic only. Complete each pass over all
    /// addresses before comparing. A cache hit alone must not satisfy the test.
    pub fn verify_all(&mut self, seed: u32, mut feed: impl FnMut()) -> Result<(), &'static str> {
        // Vary the pattern between DFS points so a lost write cannot pass by
        // returning the previous run's data at the same address.
        let salt = 0xace1_cab5 ^ seed.wrapping_mul(0x85eb_ca6b);
        let pattern = |addr: u32| addr.wrapping_mul(0x9e37_79b1).rotate_left(13) ^ salt;
        let pages = (BASE..BASE + SIZE).step_by(PAGE as usize);
        for page in pages.clone() {
            // SAFETY: exclusive mapping of whole aligned pages; no DMA clients yet.
            unsafe {
                for addr in (page..page + PAGE).step_by(4) {
                    (addr as *mut u32).write_volatile(pattern(addr));
                }
                if !cache::writeback(page, PAGE) || !cache::invalidate(page, PAGE) {
                    return Err("sync");
                }
            }
            feed();
        }
        for page in pages {
            for addr in (page..page + PAGE).step_by(4) {
                // SAFETY: the first pass initialized every word in this mapping.
                if unsafe { (addr as *const u32).read_volatile() } != pattern(addr) {
                    return Err("data");
                }
            }
            feed();
        }
        Ok(())
    }

    fn check_pages(&mut self) -> Result<(), &'static str> {
        // SAFETY: exclusive mapping, no live references or DMA. Write all pages
        // before reading any back to expose aliased address bits and stale lines.
        unsafe {
            if !cache::invalidate(BASE, SIZE) {
                return Err("invalidate");
            }
            for offset in (0..SIZE).step_by(PAGE as usize) {
                ((UNCACHED + offset) as *mut u32).write_volatile(offset ^ 0x5ac3_962d);
                ((UNCACHED + offset + PAGE - 4) as *mut u32).write_volatile(offset ^ 0xa53c_69d2);
            }
            riscv::asm::fence();
            for offset in (0..SIZE).step_by(PAGE as usize) {
                if ((UNCACHED + offset) as *const u32).read_volatile() != offset ^ 0x5ac3_962d
                    || ((UNCACHED + offset + PAGE - 4) as *const u32).read_volatile()
                        != offset ^ 0xa53c_69d2
                {
                    return Err("alias");
                }
            }
            if (BASE as *const u32).read_volatile() != 0x5ac3_962d {
                return Err("cached");
            }
            (BASE as *mut u32).write_volatile(0xcafe_3141);
            if !cache::writeback(BASE, 128)
                || (UNCACHED as *const u32).read_volatile() != 0xcafe_3141
            {
                return Err("writeback");
            }
        }
        Ok(())
    }
}

#[repr(C)]
struct Command {
    op: u16,
    op_bits: u16,
    addr: *mut u32,
    addr_bits: u32,
    tx: *mut u32,
    tx_bits: u32,
    rx: *mut u32,
    rx_bits: u32,
    dummy: u32,
}
unsafe extern "C" {

    fn esp_rom_spi_set_op_mode(id: i32, mode: u32);
    fn esp_rom_spi_cmd_config(id: i32, cmd: *mut Command);
}
