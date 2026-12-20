//! Unconfigured DevKit v1.1 resources. GPIO types preserve peripheral pin constraints.
use super::WirelessParts;
use display::{
    Profile,
    p4::{Backlight, Error, Panel, Pins},
};
use esp_hal::{
    gpio::{Level, Output},
    i2c::master::{Config, ConfigError, I2c},
    peripherals as p,
    time::Rate,
};
use touch::{Controller, st7123::St7123};

pub struct Extras {
    pub tsens: p::TSENS<'static>,
    pub camera: Camera,
    pub audio: Audio,
    pub sd_card: SdCardPins,
    pub usb_hs: p::USB_HS<'static>,
}

pub struct DsiDisplay {
    pub(super) profile: &'static Profile,
    pub(super) dsi: p::MIPI_DSI<'static>,
    pub(super) vdma: p::VDMA_CH0<'static>,
    pub(super) reset: p::GPIO46<'static>,
    /// ST7102 integrates display and touch; keep TP reset released while streaming.
    pub(super) touch_reset: p::GPIO47<'static>,
    pub(super) backlight: p::GPIO24<'static>,
    pub(super) ledc: p::LEDC<'static>,
}

impl crate::Display for DsiDisplay {
    type Panel = Panel;
    type Error = Error;

    fn into_panel(
        self,
        reserve: impl FnOnce(usize) -> Option<&'static mut [u8]>,
    ) -> Result<Self::Panel, Self::Error> {
        let pins = Pins {
            backlight: Backlight::new(self.ledc, self.backlight),
            // The TDDI touch controller shares the display's reset lifetime.
            enable: Some(Output::new(
                self.touch_reset,
                Level::High,
                Default::default(),
            )),
            reset: Output::new(self.reset, Level::High, Default::default()),
        };
        Panel::new(self.dsi, self.vdma, reserve, pins, self.profile)
    }
}

pub struct St7123Touch {
    pub(super) i2c: p::I2C1<'static>,
    pub(super) sda: p::GPIO49<'static>,
    pub(super) scl: p::GPIO48<'static>,
    pub(super) _interrupt: p::GPIO50<'static>,
}

impl crate::Touch for St7123Touch {
    type Error = ConfigError;

    /// Call after `Panel::start`. The panel owns TP_RST; like the board vendor,
    /// poll the controller instead of assuming an interrupt polarity on GPIO50.
    fn into_controller(self) -> Result<impl Controller, Self::Error> {
        // Leave timing margin below the ST7123 protocol's 400 kHz ceiling:
        // every update requires reading through the last supported slot.
        let config = Config::default().with_frequency(Rate::from_khz(300));
        let bus = I2c::new(self.i2c, config)?
            .with_sda(self.sda)
            .with_scl(self.scl)
            .into_async();
        Ok(St7123::new(bus))
    }
}

/// Camera control signals. The HAL does not expose a CSI receiver token.
pub struct Camera {
    pub i2c: p::LP_I2C0<'static>,
    pub sda: p::GPIO9<'static>,
    pub scl: p::GPIO10<'static>,
    pub reset: p::GPIO11<'static>,
    pub mclk: p::GPIO21<'static>,
}

pub struct Audio {
    pub i2c: p::I2C0<'static>,
    pub sda: p::GPIO28<'static>,
    pub scl: p::GPIO25<'static>,
    pub i2s: p::I2S0<'static>,
    pub dma: p::DMA_CH0<'static>,
    pub mclk: p::GPIO26<'static>,
    pub bclk: p::GPIO27<'static>,
    pub lrck: p::GPIO30<'static>,
    pub dout: p::GPIO31<'static>,
    pub din: p::GPIO29<'static>,
}

pub struct SdCardPins {
    /// Active low.
    pub power: p::GPIO4<'static>,
    pub clk: p::GPIO43<'static>,
    pub cmd: p::GPIO44<'static>,
    pub d0: p::GPIO39<'static>,
    pub d1: p::GPIO40<'static>,
    pub d2: p::GPIO41<'static>,
    pub d3: p::GPIO42<'static>,
    pub detect: p::GPIO45<'static>,
}

impl SdCardPins {
    /// Claim SDHOST for Slot 0 before a wireless driver takes ownership.
    pub fn with_host(self, network: WirelessParts) -> (p::SDHOST<'static>, Self) {
        (network.host, self)
    }
}
