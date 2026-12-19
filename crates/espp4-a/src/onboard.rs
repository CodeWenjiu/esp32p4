//! Unconfigured DevKit v1.1 resources. GPIO types preserve peripheral pin constraints.
use crate::WirelessParts;
use esp_hal::peripherals as p;

pub struct Onboard {
    pub display: Display,
    pub touch: Touch,
    pub camera: Camera,
    pub audio: Audio,
    pub sd_card: SdCardPins,
    pub usb_hs: p::USB_HS<'static>,
}

pub struct Display {
    pub dsi: p::MIPI_DSI<'static>,
    pub vdma: p::VDMA_CH0<'static>,
    pub reset: p::GPIO46<'static>,
    pub backlight: p::GPIO24<'static>,
}

pub struct Touch {
    pub i2c: p::I2C1<'static>,
    pub sda: p::GPIO49<'static>,
    pub scl: p::GPIO48<'static>,
    pub reset: p::GPIO47<'static>,
    pub interrupt: p::GPIO50<'static>,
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
