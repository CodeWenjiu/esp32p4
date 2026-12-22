//! SmartArduino ESPP4-A DevKit v1.1.
mod onboard;

pub use crate::dropped_log_frames;
pub use crate::p4::{DebugRx, GpioButton as Boot};
use crate::{
    Board, Header, Model,
    p4::{SdioPins, SdioSlot1, Soc},
};
use display::{p4::Graphics, st7102::PORTRAIT_480X854};
use esp_hal::{
    gpio::{AnyPin, Input, InputConfig, Level, Pull},
    peripherals::{GPIO54, PSRAM, Peripherals, SDHOST},
};
pub use onboard::{Audio, Camera, DsiDisplay, Extras, SdCardPins, St7123Touch as TouchParts};

/// LED1 is wired to the 3.3 V rail, not a controllable GPIO.
pub struct P4DevKit {
    pub boot: Boot,
    pub debug_rx: DebugRx,
    pub io: Header<AnyPin<'static>, 12>,
    pub network: WirelessParts,
    pub psram: PSRAM<'static>,
    pub display: DsiDisplay,
    pub touch: TouchParts,
    pub graphics: Graphics,
    pub extras: Extras,
}

impl P4DevKit {
    pub const FLASH_BYTES: usize = 16 * 1024 * 1024;
}

impl Model for P4DevKit {
    type Peripherals = Peripherals;
    type Soc = Soc;

    /// Only UART-DEBUG and BOOT are configured here. All other tokens stay idle.
    fn map(p: Peripherals) -> Board<Self> {
        let debug_rx = crate::console::uart(p.UART0, p.GPIO37, p.GPIO38);
        let boot = Input::new(p.GPIO35, InputConfig::default().with_pull(Pull::Up));
        let soc = board_core::take_p4_soc!(p);
        let devices = Self {
            boot: Boot::new(boot, Level::Low),
            debug_rx,
            // Logical order is part of the BSP API. See docs/board.md for JP2 positions.
            io: Header::new([
                p.GPIO0.into(),
                p.GPIO1.into(),
                p.GPIO6.into(),
                p.GPIO7.into(),
                p.GPIO8.into(),
                p.GPIO12.into(),
                p.GPIO13.into(),
                p.GPIO20.into(),
                p.GPIO22.into(),
                p.GPIO23.into(),
                p.GPIO51.into(),
                p.GPIO52.into(),
            ]),
            network: WirelessParts {
                host: p.SDHOST,
                pins: SdioPins {
                    clk: p.GPIO18.into(),
                    cmd: p.GPIO19.into(),
                    d0: p.GPIO14.into(),
                    d1: p.GPIO15.into(),
                    d2: p.GPIO16.into(),
                    d3: p.GPIO17.into(),
                },
                _reset: p.GPIO54,
            },
            psram: p.PSRAM,
            display: DsiDisplay {
                profile: &PORTRAIT_480X854,
                dsi: p.MIPI_DSI,
                vdma: p.VDMA_CH0,
                reset: p.GPIO46,
                touch_reset: p.GPIO47,
                backlight: p.GPIO24,
                ledc: p.LEDC,
            },
            graphics: Graphics {
                ppa: p.PPA,
                background: p.DMA2D_TX_CH0,
                foreground: p.DMA2D_TX_CH1,
                rx: p.DMA2D_RX_CH0,
            },
            touch: TouchParts {
                i2c: p.I2C1,
                sda: p.GPIO49,
                scl: p.GPIO48,
                _interrupt: p.GPIO50,
            },
            extras: Extras {
                camera: Camera {
                    i2c: p.LP_I2C0,
                    sda: p.GPIO9,
                    scl: p.GPIO10,
                    reset: p.GPIO11,
                    mclk: p.GPIO21,
                },
                audio: Audio {
                    i2c: p.I2C0,
                    sda: p.GPIO28,
                    scl: p.GPIO25,
                    i2s: p.I2S0,
                    dma: p.DMA_CH0,
                    mclk: p.GPIO26,
                    bclk: p.GPIO27,
                    lrck: p.GPIO30,
                    dout: p.GPIO31,
                    din: p.GPIO29,
                },
                sd_card: SdCardPins {
                    power: p.GPIO4,
                    clk: p.GPIO43,
                    cmd: p.GPIO44,
                    d0: p.GPIO39,
                    d1: p.GPIO40,
                    d2: p.GPIO41,
                    d3: p.GPIO42,
                    detect: p.GPIO45,
                },
                usb_hs: p.USB_HS,
            },
        };
        Board { soc, devices }
    }
}

/// Slot 1 and the only controller shared with the TF card on Slot 0.
pub struct WirelessParts {
    host: SDHOST<'static>,
    pins: SdioPins,
    // The polarity and timing have not been confirmed. Never drive this pin.
    _reset: GPIO54<'static>,
}

impl From<WirelessParts> for SdioSlot1 {
    fn from(parts: WirelessParts) -> Self {
        Self {
            host: parts.host,
            pins: parts.pins,
        }
    }
}
