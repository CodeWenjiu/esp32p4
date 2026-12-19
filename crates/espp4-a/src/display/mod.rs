//! ESPP4-A DevKit v1.1 with the 4.96-inch ST7102 panel (portrait RGB565).
mod st7102;

use embassy_futures::select::{Either, select};
use esp_hal::{
    Async,
    dma::{DmaBufError, aligned::DmaAlignedMut},
    gpio::{Level, Output},
    mipi_dsi::{
        self, DataLanes, MipiDsi,
        dpi::{ColorFormat, DpiClockSource, DpiConfig, DsiDpi, FrameTiming},
    },
    peripherals::{MIPI_DSI_BRIDGE, MIPI_DSI_HOST, PSRAM},
    psram::Psram,
    timer::OneShotTimer,
};

use crate::onboard;

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 854;
const FRAME_BYTES: usize = WIDTH * HEIGHT * size_of::<u16>();
const BUFFER_BYTES: usize = FRAME_BYTES * 2;
// Covers both the DSI driver's 64-byte alignment and P4 PSRAM cache lines.
const ALIGN: usize = 128;
const _: () = assert!(FRAME_BYTES.is_multiple_of(ALIGN));

// SmartArduino board_devices.yaml: the HAL compensates HFP for PLL divider rounding.
const DPI: DpiConfig = DpiConfig {
    virtual_channel: 0,
    pixel_clock_mhz: 36.0,
    dpi_clk_src: DpiClockSource::PllF240m,
    in_color_format: ColorFormat::Rgb565,
    out_color_format: ColorFormat::Rgb565,
    timing: FrameTiming {
        h_active: WIDTH as u32,
        hsw: 5,
        hbp: 20,
        hfp: 60,
        v_active: HEIGHT as u32,
        vsw: 5,
        vbp: 6,
        vfp: 195,
    },
};

#[derive(Debug)]
pub enum Error {
    Psram {
        available: usize,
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
    memory: Psram,
    frames: &'static mut [u8],
}

struct Pins {
    reset: Output<'static>,
    _touch_reset: Output<'static>,
    backlight: Output<'static>,
}

impl Drop for Pins {
    fn drop(&mut self) {
        self.backlight.set_low();
    }
}

impl Panel {
    /// Run the HAL's synchronous PSRAM and D-PHY setup before starting the executor.
    pub fn new(parts: onboard::Display, psram: PSRAM<'static>) -> Result<Self, Error> {
        let backlight = Output::new(parts.backlight, Level::Low, Default::default());
        let memory = Psram::new(psram, Default::default());
        let (base, available) = memory.raw_parts();
        if base.is_null() || available < BUFFER_BYTES || !base.addr().is_multiple_of(ALIGN) {
            return Err(Error::Psram { available });
        }
        // SAFETY: the unique PSRAM token is consumed here and never exported. raw_parts
        // excludes any HAL-reserved PSRAM. Initialize the checked range before forming
        // references; only the DPI driver will access it after start consumes Panel.
        let frames = unsafe {
            base.write_bytes(0, BUFFER_BYTES);
            core::slice::from_raw_parts_mut(base, BUFFER_BYTES)
        };
        let config = mipi_dsi::Config::default()
            .with_num_data_lanes(DataLanes::_2)
            .with_lane_bit_rate_mbps(440.0);
        let bus = MipiDsi::new(parts.dsi, parts.vdma, config).map_err(Error::Dsi)?;
        let pins = Pins {
            _touch_reset: Output::new(parts.touch_reset, Level::High, Default::default()),
            reset: Output::new(parts.reset, Level::High, Default::default()),
            backlight,
        };
        Ok(Self {
            bus,
            pins,
            memory,
            frames,
        })
    }

    pub fn psram_bytes(&self) -> usize {
        self.memory.size()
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
        let (a, b) = self.frames.split_at_mut(FRAME_BYTES);
        [bytemuck::cast_slice_mut(a), bytemuck::cast_slice_mut(b)]
    }

    pub async fn start(mut self, timer: &mut OneShotTimer<'_, Async>) -> Result<Display, Error> {
        // TP_RST stays high throughout the LCD reset and the entire video session.
        timer.delay_millis_async(100).await;
        self.pins.reset.set_low();
        timer.delay_millis_async(100).await;
        self.pins.reset.set_high();
        timer.delay_millis_async(120).await;
        let mut dbi = self.bus.dbi(0);
        for &(cmd, params, ms) in st7102::INIT {
            dbi.write_cmd(cmd, params)
                .map_err(|source| Error::Command { cmd, source })?;
            if ms != 0 {
                timer.delay_millis_async(ms).await;
            }
        }
        // Match the ST7102 reference's disable_lp=false. esp-hal 1.3 preserves
        // LP_VACT_EN in dpi(); leaving it clear caused DPI_BUFF_PLD_UNDER even
        // on a static frame. Set it in command mode, before starting video.
        MIPI_DSI_HOST::regs()
            .vid_mode_cfg()
            .modify(|_, w| w.lp_vact_en().set_bit());
        let (a, b) = self.frames.split_at_mut(FRAME_BYTES);
        let dpi = self.bus.dpi(DPI, &[a, b]).map_err(Error::Dsi)?;
        let mut display = Display {
            pins: self.pins,
            dpi,
            _memory: self.memory,
        };
        display.wait_for_commit(timer).await?;
        display.wait_for_scan(timer).await?;
        display.pins.backlight.set_high();
        Ok(display)
    }
}

/// The pins blank the panel before the DMA and D-PHY are shut down on drop.
pub struct Display {
    pins: Pins,
    dpi: DsiDpi<'static>,
    _memory: Psram,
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

    async fn wait_for_scan(&mut self, timer: &mut OneShotTimer<'_, Async>) -> Result<(), Error> {
        // VDMA reading the front buffer does not prove the bridge is scanning.
        // The first wait may consume an already pending VSYNC; require a fresh one.
        let scan = async {
            self.dpi.wait_for_vsync_async().await;
            self.dpi.wait_for_vsync_async().await;
        };
        match select(scan, timer.delay_millis_async(150)).await {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(Error::VsyncTimeout {
                errors: self.take_errors(),
            }),
        }
    }

    /// Confirm the last flip without acquiring another frame. This checks VDMA,
    /// not whether the panel has displayed the pixels.
    pub async fn wait_for_commit(
        &mut self,
        timer: &mut OneShotTimer<'_, Async>,
    ) -> Result<(), Error> {
        // A flip can take two refresh periods. A stopped VDMA never wakes the HAL future.
        match select(
            self.dpi.wait_for_commit_async(),
            timer.delay_millis_async(150),
        )
        .await
        {
            Either::First(()) => Ok(()),
            Either::Second(()) => Err(Error::CommitTimeout {
                errors: self.take_errors(),
            }),
        }
    }

    /// Wait for the previous flip before lending out the back buffer. Cancellation or
    /// timeout never gives the caller access to a buffer that may still be scanned.
    pub async fn next_frame(
        &mut self,
        timer: &mut OneShotTimer<'_, Async>,
    ) -> Result<Frame<'_>, Error> {
        self.wait_for_commit(timer).await?;
        Ok(Frame(&mut self.dpi))
    }
}

pub struct Frame<'a>(&'a mut DsiDpi<'static>);

impl Frame<'_> {
    pub fn pixels(&mut self) -> &mut [u16] {
        bytemuck::cast_slice_mut(self.0.framebuffer_mut())
    }

    /// Hand the completed frame to VDMA. The HAL writes the cache back to PSRAM.
    pub fn commit(self) {
        self.0.commit();
    }
}
