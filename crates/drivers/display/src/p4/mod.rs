//! ESP32-P4 MIPI DSI scanout and independent DMA2D raster operations.
mod backlight;

pub use backlight::Backlight;

use crate::Profile;
use p4_graphics::{ALIGN, Layout, Probe};
pub use p4_graphics::{Graphics, Ppa, PpaError};

use embassy_futures::select::{Either, select};
use embedded_hal_async::delay::DelayNs;
use esp_hal::{
    dma::{DmaBufError, aligned::DmaAlignedMut},
    gpio::Output,
    mipi_dsi::{
        self, DataLanes, MipiDsi,
        dpi::{ColorFormat, DpiClockSource, DpiConfig, DsiDpi, FrameTiming},
    },
    peripherals::{MIPI_DSI, MIPI_DSI_BRIDGE, MIPI_DSI_HOST},
};

fn dpi_config(profile: &Profile) -> DpiConfig {
    let (h, v) = (profile.horizontal, profile.vertical);
    DpiConfig {
        virtual_channel: 0,
        pixel_clock_mhz: profile.pixel_clock_mhz.into(),
        dpi_clk_src: DpiClockSource::PllF240m,
        in_color_format: ColorFormat::Rgb565,
        out_color_format: ColorFormat::Rgb565,
        timing: FrameTiming {
            h_active: profile.width as u32,
            hsw: h.sync.into(),
            hbp: h.back_porch.into(),
            hfp: h.front_porch.into(),
            v_active: profile.height as u32,
            vsw: v.sync.into(),
            vbp: v.back_porch.into(),
            vfp: v.front_porch.into(),
        },
    }
}

#[derive(Debug)]
pub enum Error {
    InvalidProfile,
    FrameStorage {
        required: usize,
    },
    Buffer(DmaBufError),
    Readback {
        word: usize,
        expected: u32,
        actual: u32,
    },
    Dsi(mipi_dsi::ConfigError),
    Command {
        cmd: u8,
        source: mipi_dsi::dbi::Error,
    },
    CommandTimeout {
        cmd: u8,
        fifo: u32,
        phy: u32,
        host0: u32,
        host1: u32,
    },
    CommitTimeout {
        errors: Option<ScanErrors>,
    },
    VsyncTimeout {
        errors: Option<ScanErrors>,
    },
}

/// Owns the bus and the two PSRAM frames before the DMA starts.
pub struct Panel {
    bus: MipiDsi<'static>,
    pins: Pins,
    frames: &'static mut [u8],
    profile: &'static Profile,
    layout: Layout,
}

/// The board sets initial levels. Keep any shared enable pin alive throughout scanout.
pub struct Pins {
    pub backlight: Backlight,
    pub reset: Output<'static>,
    pub enable: Option<Output<'static>>,
}

impl<'a> From<&'a mut Panel> for Probe<'a> {
    fn from(panel: &'a mut Panel) -> Self {
        Self {
            layout: panel.layout,
            buffers: panel.frames_mut(),
        }
    }
}

impl Panel {
    /// Request a single 128-byte aligned pair of RGB565 frames before starting DMA.
    pub fn new(
        dsi: MIPI_DSI<'static>,
        vdma: impl mipi_dsi::VdmaDmaChannel + 'static,
        reserve: impl FnOnce(usize) -> Option<&'static mut [u8]>,
        pins: Pins,
        profile: &'static Profile,
    ) -> Result<Self, Error> {
        let layout = Layout::new(profile.width, profile.height).ok_or(Error::InvalidProfile)?;
        let lanes = match profile.lanes {
            1 => DataLanes::_1,
            2 => DataLanes::_2,
            _ => return Err(Error::InvalidProfile),
        };
        if !(1..=240).contains(&profile.pixel_clock_mhz) {
            return Err(Error::InvalidProfile);
        }

        let config = mipi_dsi::Config::default()
            .with_num_data_lanes(lanes)
            .with_lane_bit_rate_mbps(profile.lane_mbps.into());
        let bus = MipiDsi::new(dsi, vdma, config).map_err(Error::Dsi)?;
        let required = 2 * layout.frame_bytes();
        let frames = reserve(required)
            .filter(|buf| buf.len() == required && buf.as_ptr().addr().is_multiple_of(ALIGN))
            .ok_or(Error::FrameStorage { required })?;
        Ok(Self {
            bus,
            pins,
            frames,
            profile,
            layout,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.layout.width(), self.layout.height())
    }

    /// Destructive test of the reserved frames only, including the boundary between them.
    pub fn test_memory(&mut self) -> Result<(), Error> {
        let words = bytemuck::cast_slice_mut::<_, u32>(self.frames);
        let mut words = DmaAlignedMut::new(words).map_err(Error::Buffer)?;
        let pattern = |i: usize| (i as u32).wrapping_mul(0x9e37_79b9) ^ 0xa55a_5aa5;
        for (i, word) in words.iter_mut().enumerate() {
            *word = pattern(i);
        }
        words.writeback();
        words.invalidate();
        for (i, &actual) in words.iter().enumerate() {
            let expected = pattern(i);
            if actual != expected {
                return Err(Error::Readback {
                    word: i,
                    expected,
                    actual,
                });
            }
        }
        words.fill(0);
        Ok(())
    }

    /// Both buffers are idle until `start`. Pixels are native-endian RGB565.
    pub fn frames_mut(&mut self) -> [&mut [u16]; 2] {
        let (a, b) = self.frames.split_at_mut(self.layout.frame_bytes());
        [bytemuck::cast_slice_mut(a), bytemuck::cast_slice_mut(b)]
    }

    /// Start scanout, then apply the initial backlight duty (0–100%) without a full-brightness flash.
    pub async fn start(
        mut self,
        timer: &mut impl DelayNs,
        brightness: u8,
    ) -> Result<Display, Error> {
        let [before, pulse, after] = self.profile.reset_ms;
        timer.delay_ms(before).await;
        self.pins.reset.set_low();
        timer.delay_ms(pulse).await;
        self.pins.reset.set_high();
        timer.delay_ms(after).await;
        let mut dbi = self.bus.dbi(0);
        let host = MIPI_DSI_HOST::regs();
        host.cmd_mode_cfg()
            .modify(|_, w| w.ack_rqst_en().bit(self.profile.command_ack));
        for &(cmd, params, ms) in self.profile.init {
            dbi.write_cmd(cmd, params)
                .map_err(|source| Error::Command { cmd, source })?;
            // esp-hal 1.3 spins on a full FIFO. Drain each packet before
            // submitting another so a stalled panel can't block the executor.
            for attempt in 0..=50 {
                let status = host.cmd_pkt_status().read();
                if status.gen_cmd_empty().bit_is_set() && status.gen_pld_w_empty().bit_is_set() {
                    break;
                }
                if attempt == 50 {
                    return Err(Error::CommandTimeout {
                        cmd,
                        fifo: status.bits(),
                        phy: host.phy_status().read().bits(),
                        host0: host.int_st0().read().bits(),
                        host1: host.int_st1().read().bits(),
                    });
                }
                timer.delay_us(100).await;
            }
            if ms != 0 {
                timer.delay_ms(ms).await;
            }
        }
        // esp-hal 1.3 preserves LP_VACT_EN in dpi(); set it in command mode.
        // Leaving it clear caused DPI_BUFF_PLD_UNDER on the ST7102.
        MIPI_DSI_HOST::regs()
            .vid_mode_cfg()
            .modify(|_, w| w.lp_vact_en().bit(self.profile.low_power_vact));
        let (a, b) = self.frames.split_at_mut(self.layout.frame_bytes());
        let dpi = self
            .bus
            .dpi(dpi_config(self.profile), &[a, b])
            .map_err(Error::Dsi)?;
        let mut display = Display {
            pins: self.pins,
            dpi,
        };
        display.wait_for_commit(timer).await?;
        display.wait_for_scan(timer).await?;
        display.set_brightness(brightness);
        Ok(display)
    }
}

/// The pins blank the panel before the DMA and D-PHY are shut down on drop.
pub struct Display {
    pins: Pins,
    dpi: DsiDpi<'static>,
}

/// DSI status at sampling time. Set bits are not event counts.
#[derive(Debug)]
pub struct ScanErrors {
    pub bridge_underrun: bool,
    pub host_underrun: bool,
    pub host0: u32,
    pub host1: u32,
}

impl Display {
    /// Set the backlight duty in percent, saturating at 100. Zero blanks the panel.
    pub fn set_brightness(&mut self, percent: u8) {
        self.pins.backlight.set_brightness(percent);
    }

    /// Sample latched faults without acknowledging the HAL's VSYNC interrupt.
    pub fn take_errors(&mut self) -> Option<ScanErrors> {
        let bridge = MIPI_DSI_BRIDGE::regs();
        let host = MIPI_DSI_HOST::regs();
        let bridge_underrun = bridge.int_raw().read().underrun().bit_is_set();
        if bridge_underrun {
            bridge.int_clr().write(|w| w.underrun().clear_bit_by_one());
        }
        let host0 = host.int_st0().read().bits();
        let host1 = host.int_st1().read();
        (bridge_underrun || host0 != 0 || host1.bits() != 0).then_some(ScanErrors {
            bridge_underrun,
            host_underrun: host1.dpi_buff_pld_under().bit_is_set(),
            host0,
            host1: host1.bits(),
        })
    }

    async fn wait_for_scan(&mut self, timer: &mut impl DelayNs) -> Result<(), Error> {
        // VDMA reading the front buffer does not prove the bridge is scanning.
        // The first wait may consume an already pending VSYNC; require a fresh one.
        let scan = async {
            self.dpi.wait_for_vsync_async().await;
            self.dpi.wait_for_vsync_async().await;
        };
        match select(scan, timer.delay_ms(150)).await {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(Error::VsyncTimeout {
                errors: self.take_errors(),
            }),
        }
    }

    /// Confirm the last flip without acquiring another frame. This checks VDMA,
    /// not whether the panel has displayed the pixels.
    pub async fn wait_for_commit(&mut self, timer: &mut impl DelayNs) -> Result<(), Error> {
        // A flip can take two refresh periods. A stopped VDMA never wakes the HAL future.
        match select(self.dpi.wait_for_commit_async(), timer.delay_ms(150)).await {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(Error::CommitTimeout {
                errors: self.take_errors(),
            }),
        }
    }

    /// Transfer ownership after the flip barrier. An in-flight DMA future must
    /// not expose the back buffer again, even if the future is forgotten.
    pub async fn next_frame(mut self, timer: &mut impl DelayNs) -> Result<Frame, Error> {
        self.wait_for_commit(timer).await?;
        Ok(Frame(self))
    }
}

pub struct Frame(Display);

// SAFETY: Frame owns the display after its flip barrier. Forgetting it
// also prevents further VDMA flips and reacquisition of the back buffer.
unsafe impl p4_graphics::Destination for Frame {
    fn pixels(&mut self) -> &mut [u16] {
        self.pixels()
    }
}

impl Frame {
    pub fn pixels(&mut self) -> &mut [u16] {
        bytemuck::cast_slice_mut(self.0.dpi.framebuffer_mut())
    }

    pub fn skip(self) -> Display {
        self.0
    }

    /// Hand the completed frame to VDMA. The HAL writes the cache back to PSRAM.
    pub fn commit(mut self) -> Display {
        self.0.dpi.commit();
        self.0
    }
}
