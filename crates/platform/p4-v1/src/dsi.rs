//! ESP32-P4 ECO1 DSI host, DBI commands and RGB565 DPI output.
//! The PAC also exposes v3-only fields. Follow ESP-IDF v5.5.3's pre-v3
//! mipi_dsi_ll.h and mipi_dsi_brg_ll.h, not the v3 PLL and bridge reset model.

use crate::{dsi_plan, time};
use esp32p4::{DMA, EFUSE, HP_SYS_CLKRST, MIPI_DSI_BRIDGE, MIPI_DSI_HOST, PMU};

mod scanout;
pub(crate) use scanout::next_deadline;
pub use scanout::{Video, frames_done};

const TIMEOUT_US: u64 = 50_000;
const DMA_BURST_LEN: u16 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidConfig,
    /// Current VO3 control, analog register and expected (DREF, MUL).
    PowerConflict(u32, u32, u8, u8),
    DmaResetTimeout,
    Cache,
    PllLockTimeout,
    LaneStopTimeout,
    CommandTimeout,
    InvalidFrameBuffer,
    Busy,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub h_active: u16,
    pub hsw: u16,
    pub hbp: u16,
    pub hfp: u16,
    pub v_active: u16,
    pub vsw: u16,
    pub vbp: u16,
    pub vfp: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoConfig {
    pub virtual_channel: u8,
    pub pixel_clock_mhz: u16,
    pub timing: Timing,
    pub low_power_vact: bool,
}

fn delay_us(us: u64) {
    let start = time::micros();
    while time::micros().wrapping_sub(start) < us {}
}

fn wait(error: Error, mut ready: impl FnMut() -> bool) -> Result<(), Error> {
    let start = time::micros();
    while !ready() {
        if time::micros().wrapping_sub(start) >= TIMEOUT_US {
            return Err(error);
        }
    }
    Ok(())
}

fn hs_freq_range(mbps: u16) -> u8 {
    // Inclusive lower bounds, ESP32-P4 mipi_dsi_periph.c.
    const TABLE: &[(u16, u8)] = &[
        (80, 0x00),
        (90, 0x10),
        (100, 0x20),
        (110, 0x01),
        (130, 0x11),
        (140, 0x21),
        (150, 0x02),
        (170, 0x12),
        (180, 0x22),
        (200, 0x03),
        (220, 0x13),
        (240, 0x23),
        (250, 0x04),
        (270, 0x14),
        (300, 0x05),
        (330, 0x15),
        (360, 0x25),
        (400, 0x06),
        (450, 0x16),
        (500, 0x07),
        (550, 0x17),
        (600, 0x08),
        (650, 0x18),
        (700, 0x09),
        (750, 0x19),
        (800, 0x29),
        (850, 0x39),
        (900, 0x0A),
        (950, 0x1A),
        (1000, 0x2A),
        (1050, 0x3A),
        (1100, 0x0B),
        (1150, 0x1B),
        (1200, 0x2B),
        (1250, 0x3B),
        (1300, 0x0C),
        (1350, 0x1C),
        (1400, 0x2C),
        (1450, 0x3C),
    ];
    TABLE[TABLE.partition_point(|&(min, _)| min <= mbps) - 1].1
}

fn phy_write(host: &MIPI_DSI_HOST, addr: u8, val: u8) {
    let clock = |high| {
        host.phy_tst_ctrl0()
            .write(|w| w.phy_testclk().bit(high).phy_testclr().clear_bit())
    };
    clock(false);
    // The address is latched on a falling edge, data on a rising edge.
    host.phy_tst_ctrl1()
        .write(|w| unsafe { w.phy_testen().set_bit().phy_testdin().bits(addr) });
    clock(true);
    clock(false);
    host.phy_tst_ctrl1()
        .write(|w| unsafe { w.phy_testen().clear_bit().phy_testdin().bits(val) });
    clock(true);
    clock(false);
}

fn dphy_ldo_power_on(pmu: &PMU, efuse: &EFUSE) -> Result<(), Error> {
    let (dref, mul) = dsi_plan::vo3(
        efuse.rd_mac_sys2().read().bits(),
        efuse.rd_mac_sys3().read().bits(),
    );
    let vo3 = pmu.ext_ldo_p0_0p2a();
    let analog = pmu.ext_ldo_p0_0p2a_ana();
    let rail = vo3.read();
    // USB resets can preserve the old Mini application's nominal 2.5 V
    // setting. Only migrate that exact signature, with DSI held in reset.
    if rail._0p2a_xpd_0().bit() {
        let v = analog.read();
        if rail._0p2a_force_tieh_sel_0().bit()
            && rail._0p2a_tieh_sel_0().bits() == 0
            && !rail._0p2a_tieh_0().bit()
            && v.ana_0p2a_dref_0().bits() == dref
            && v.ana_0p2a_mul_0().bits() == mul
        {
            return Ok(());
        }
        if (rail.bits(), v.bits()) != (0x4020_0180, 0x9300_0000) {
            return Err(Error::PowerConflict(rail.bits(), v.bits(), dref, mul));
        }
        vo3.modify(|_, w| w._0p2a_xpd_0().clear_bit());
        delay_us(500);
    }
    // SAFETY: VO3 only, bounded 4/3-bit trims for 2.5 V, no 3.3 V bypass.
    analog.modify(|_, w| unsafe {
        w.ana_0p2a_dref_0()
            .bits(dref)
            .ana_0p2a_mul_0()
            .bits(mul)
            .ana_0p2a_en_vdet_0()
            .set_bit()
    });
    vo3.modify(|_, w| unsafe {
        w._0p2a_tieh_0()
            .clear_bit()
            ._0p2a_tieh_sel_0()
            .bits(0)
            ._0p2a_force_tieh_sel_0()
            .set_bit()
    });
    vo3.modify(|_, w| w._0p2a_xpd_0().set_bit());
    delay_us(500);
    Ok(())
}

pub struct Dsi {
    host: MIPI_DSI_HOST,
    bridge: MIPI_DSI_BRIDGE,
    vdma: DMA,
    lane_mbps: u16,
}

impl Dsi {
    pub(crate) fn new(
        (host, bridge, vdma): (MIPI_DSI_HOST, MIPI_DSI_BRIDGE, DMA),
        hp: &HP_SYS_CLKRST,
        pmu: &PMU,
        efuse: &EFUSE,
        lanes: u8,
        lane_mbps: u16,
    ) -> Result<Self, Error> {
        if !(1..=2).contains(&lanes) {
            return Err(Error::InvalidConfig);
        }
        let (m, n) = dsi_plan::pll(lane_mbps).ok_or(Error::InvalidConfig)?;

        hp.soc_clk_ctrl0()
            .modify(|_, w| w.gdma_cpu_clk_en().set_bit());
        hp.soc_clk_ctrl1()
            .modify(|_, w| w.dsi_sys_clk_en().set_bit().gdma_sys_clk_en().set_bit());
        hp.hp_rst_en0()
            .modify(|_, w| w.rst_en_dsi_brg().set_bit().rst_en_gdma().set_bit());
        let supply = dphy_ldo_power_on(pmu, efuse);
        hp.hp_rst_en0()
            .modify(|_, w| w.rst_en_dsi_brg().clear_bit().rst_en_gdma().clear_bit());
        supply?;
        hp.ref_clk_ctrl2()
            .modify(|_, w| w.ref_20m_clk_en().set_bit());
        hp.ref_clk_ctrl1()
            .modify(|_, w| w.ref_240m_clk_en().set_bit());
        // On ECO1 selector 0 feeds both PHY clocks from PLL_F20M.
        hp.peri_clk_ctrl02()
            .modify(|_, w| unsafe { w.mipi_dsi_dphy_clk_src_sel().bits(0) });
        hp.peri_clk_ctrl03().modify(|_, w| {
            w.mipi_dsi_dphy_cfg_clk_en()
                .set_bit()
                .mipi_dsi_dphy_pll_refclk_en()
                .set_bit()
        });
        host.phy_if_cfg()
            .modify(|_, w| unsafe { w.n_lanes().bits(lanes - 1) });
        host.pwr_up().modify(|_, w| w.shutdownz().set_bit());
        host.phy_rstz().modify(|_, w| w.phy_shutdownz().set_bit());
        host.phy_rstz().modify(|_, w| w.phy_rstz().clear_bit());
        host.phy_rstz().modify(|_, w| w.phy_rstz().set_bit());
        host.phy_rstz()
            .modify(|_, w| w.phy_enableclk().set_bit().phy_forcepll().set_bit());
        phy_write(&host, 0x44, hs_freq_range(lane_mbps) << 1);
        phy_write(&host, 0x19, 0x30);
        phy_write(&host, 0x17, n - 1);
        phy_write(&host, 0x18, ((m - 1) & 0x1F) as u8);
        phy_write(&host, 0x18, 0x80 | ((m - 1) >> 5) as u8);
        wait(Error::PllLockTimeout, || {
            host.phy_status().read().phy_lock().bit()
        })?;
        let mask = (1 << 2) | (1 << 4) | if lanes == 2 { 1 << 7 } else { 0 };
        wait(Error::LaneStopTimeout, || {
            host.phy_status().read().bits() & mask == mask
        })?;

        // Keep the clock lane in LP throughout panel reset and DBI setup.
        host.mode_cfg().modify(|_, w| w.cmd_video_mode().set_bit());
        host.lpclk_ctrl().modify(|_, w| {
            w.auto_clklane_ctrl()
                .clear_bit()
                .phy_txrequestclkhs()
                .clear_bit()
        });
        host.phy_tmr_cfg()
            .modify(|_, w| unsafe { w.phy_hs2lp_time().bits(50).phy_lp2hs_time().bits(104) });
        host.phy_tmr_lpclk_cfg()
            .modify(|_, w| unsafe { w.phy_clkhs2lp_time().bits(46).phy_clklp2hs_time().bits(128) });
        host.pckhdl_cfg().modify(|_, w| {
            w.crc_rx_en()
                .set_bit()
                .ecc_rx_en()
                .set_bit()
                .eotp_tx_en()
                .set_bit()
                .bta_en()
                .clear_bit()
        });
        // Byte clock = bit rate / 8. Escape must not exceed 20 MHz.
        host.clkmgr_cfg().modify(|_, w| unsafe {
            w.to_clk_division()
                .bits(((lane_mbps + 40) / 80) as u8)
                .tx_esc_clk_division()
                .bits(lane_mbps.div_ceil(160).max(2) as u8)
        });
        unsafe {
            host.to_cnt_cfg().write(|w| w.bits(0));
            host.hs_wr_to_cnt().write(|w| w.bits(0));
            host.lp_wr_to_cnt().write(|w| w.bits(0));
            host.phy_tmr_rd_cfg()
                .modify(|_, w| w.max_rd_time().bits(6000));
            host.phy_if_cfg()
                .modify(|_, w| w.phy_stop_wait_time().bits(0x3F));
        }
        host.cmd_mode_cfg().modify(|_, w| {
            w.tear_fx_en()
                .clear_bit()
                .ack_rqst_en()
                .clear_bit()
                .gen_sw_0p_tx()
                .set_bit()
                .gen_sw_1p_tx()
                .set_bit()
                .gen_sw_2p_tx()
                .set_bit()
                .gen_sr_0p_tx()
                .set_bit()
                .gen_sr_1p_tx()
                .set_bit()
                .gen_sr_2p_tx()
                .set_bit()
                .gen_lw_tx()
                .set_bit()
                .dcs_sw_0p_tx()
                .set_bit()
                .dcs_sw_1p_tx()
                .set_bit()
                .dcs_sr_0p_tx()
                .set_bit()
                .dcs_lw_tx()
                .set_bit()
                .max_rd_pkt_size()
                .set_bit()
        });
        Ok(Self {
            host,
            bridge,
            vdma,
            lane_mbps,
        })
    }

    fn header(&self, vc: u8, kind: u8, data: u16) -> Result<(), Error> {
        wait(Error::CommandTimeout, || {
            !self.host.cmd_pkt_status().read().gen_cmd_full().bit()
        })?;
        let [lo, hi] = data.to_le_bytes();
        // SAFETY: callers check the VC and use fixed six-bit DCS data types.
        self.host.gen_hdr().write(|w| unsafe {
            w.gen_vc()
                .bits(vc)
                .gen_dt()
                .bits(kind)
                .gen_wc_lsbyte()
                .bits(lo)
                .gen_wc_msbyte()
                .bits(hi)
        });
        Ok(())
    }

    /// Startup only. A drained TX FIFO is not proof a panel is attached.
    pub fn blocking_write_cmd(&mut self, vc: u8, cmd: u8, params: &[u8]) -> Result<(), Error> {
        if vc > 3 || params.len() >= usize::from(u16::MAX) {
            return Err(Error::InvalidConfig);
        }
        match params {
            [] => self.header(vc, 0x05, cmd.into())?,
            [arg] => self.header(vc, 0x15, u16::from_le_bytes([cmd, *arg]))?,
            _ => {
                let mut bytes = core::iter::once(cmd).chain(params.iter().copied());
                while let Some(first) = bytes.next() {
                    let mut word = [first, 0, 0, 0];
                    for byte in &mut word[1..] {
                        *byte = bytes.next().unwrap_or(0);
                    }
                    wait(Error::CommandTimeout, || {
                        !self.host.cmd_pkt_status().read().gen_pld_w_full().bit()
                    })?;
                    self.host
                        .gen_pld_data()
                        .write(|w| unsafe { w.bits(u32::from_le_bytes(word)) });
                }
                self.header(vc, 0x39, (1 + params.len()) as u16)?;
            }
        }
        wait(Error::CommandTimeout, || {
            let st = self.host.cmd_pkt_status().read();
            st.gen_cmd_empty().bit() && st.gen_pld_w_empty().bit()
        })
    }

    fn configure_video(&self, config: VideoConfig) -> Result<usize, Error> {
        let t = config.timing;
        let pclk = u32::from(config.pixel_clock_mhz);
        let htotal = u32::from(t.hsw) + u32::from(t.hbp) + u32::from(t.h_active) + u32::from(t.hfp);
        let vtotal = u32::from(t.vsw) + u32::from(t.vbp) + u32::from(t.v_active) + u32::from(t.vfp);
        if config.virtual_channel > 3
            || pclk == 0
            || !240u32.is_multiple_of(pclk)
            || t.h_active == 0
            || t.v_active == 0
            || htotal > 0xfff
            || vtotal > 0xfff
            || t.vsw.max(t.vbp).max(t.vfp) > 0x3ff
        {
            return Err(Error::InvalidConfig);
        }
        let frame_bytes = usize::from(t.h_active) * usize::from(t.v_active) * 2;
        let div = 240 / pclk;
        let scale = |x: u32| (x * u32::from(self.lane_mbps) + 4 * pclk) / (8 * pclk);
        let hsw = scale(u32::from(t.hsw));
        let hbp = scale(u32::from(t.hbp));
        let line = scale(htotal);
        if hsw.max(hbp) > 0xfff || line > 0x7fff {
            return Err(Error::InvalidConfig);
        }

        // SAFETY: DSI exclusively owns these DPI clock fields. PLL_F240M is
        // independent of the CPU dividers; only exact divisors are accepted.
        unsafe {
            (*HP_SYS_CLKRST::PTR).peri_clk_ctrl03().modify(|_, w| {
                w.mipi_dsi_dpiclk_src_sel()
                    .bits(1)
                    .mipi_dsi_dpiclk_div_num()
                    .bits((div - 1) as u8)
                    .mipi_dsi_dpiclk_en()
                    .set_bit()
            });
        }
        let host = &self.host;
        let bridge = &self.bridge;
        // SAFETY: dimensions and byte-clock timings fit the ECO1 register widths above.
        unsafe {
            host.dpi_vcid()
                .modify(|_, w| w.dpi_vcid().bits(config.virtual_channel));
            host.dpi_color_coding()
                .modify(|_, w| w.dpi_color_coding().bits(0));
            host.dpi_cfg_pol().write(|w| w.bits(0));
            host.vid_mode_cfg().modify(|_, w| {
                w.vid_mode_type()
                    .bits(2)
                    .lp_vsa_en()
                    .set_bit()
                    .lp_vbp_en()
                    .set_bit()
                    .lp_vfp_en()
                    .set_bit()
                    .lp_vact_en()
                    .bit(config.low_power_vact)
                    .lp_hbp_en()
                    .set_bit()
                    .lp_hfp_en()
                    .set_bit()
                    .lp_cmd_en()
                    .set_bit()
                    .vpg_en()
                    .clear_bit()
            });
            host.vid_pkt_size()
                .modify(|_, w| w.vid_pkt_size().bits(t.h_active));
            host.vid_num_chunks()
                .modify(|_, w| w.vid_num_chunks().bits(0));
            host.vid_null_size()
                .modify(|_, w| w.vid_null_size().bits(0));
            host.vid_hsa_time()
                .modify(|_, w| w.vid_hsa_time().bits(hsw as u16));
            host.vid_hbp_time()
                .modify(|_, w| w.vid_hbp_time().bits(hbp as u16));
            host.vid_hline_time()
                .modify(|_, w| w.vid_hline_time().bits(line as u16));
            host.vid_vsa_lines()
                .modify(|_, w| w.vsa_lines().bits(t.vsw));
            host.vid_vbp_lines()
                .modify(|_, w| w.vbp_lines().bits(t.vbp));
            host.vid_vactive_lines()
                .modify(|_, w| w.v_active_lines().bits(t.v_active));
            host.vid_vfp_lines()
                .modify(|_, w| w.vfp_lines().bits(t.vfp));
            bridge
                .dpi_h_cfg0()
                .modify(|_, w| w.htotal().bits(htotal as u16).hdisp().bits(t.h_active));
            bridge
                .dpi_h_cfg1()
                .modify(|_, w| w.hsync().bits(t.hsw).hbank().bits(t.hbp));
            bridge
                .dpi_v_cfg0()
                .modify(|_, w| w.vtotal().bits(vtotal as u16).vdisp().bits(t.v_active));
            bridge
                .dpi_v_cfg1()
                .modify(|_, w| w.vsync().bits(t.vsw).vbank().bits(t.vbp));
            bridge.raw_num_cfg().modify(|_, w| {
                w.raw_num_total()
                    .bits((frame_bytes as u32).div_ceil(8))
                    .unalign_64bit_en()
                    .bit(!frame_bytes.is_multiple_of(8))
                    .raw_num_total_set()
                    .set_bit()
            });
            bridge.dpi_misc_config().modify(|_, w| {
                w.fifo_underrun_discard_vcnt()
                    .bits(t.h_active)
                    .dpi_en()
                    .clear_bit()
            });
            // ECO1 shares raw_type for input and output. dpi_type is v3-only.
            bridge.pixel_type().modify(|_, w| {
                w.raw_type()
                    .bits(2)
                    .dpi_config()
                    .bits(0)
                    .data_in_type()
                    .clear_bit()
            });
            bridge.dma_flow_ctrl().modify(|_, w| {
                w.dsi_dma_flow_controller()
                    .clear_bit()
                    .dma_flow_multiblk_num()
                    .bits(1)
            });
            bridge
                .dma_frame_interval()
                .modify(|_, w| w.dma_multiblk_en().clear_bit());
            bridge
                .dma_req_cfg()
                .modify(|_, w| w.dma_burst_len().bits(DMA_BURST_LEN));
            bridge
                .raw_buf_almost_empty_thrd()
                .modify(|_, w| w.dsi_raw_buf_almost_empty_thrd().bits(1024 - DMA_BURST_LEN));
        }
        bridge.en().modify(|_, w| w.dsi_en().set_bit());
        bridge
            .dpi_config_update()
            .write(|w| w.dpi_config_update().set_bit());
        Ok(frame_bytes)
    }
}
