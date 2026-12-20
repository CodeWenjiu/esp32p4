//! SmartArduino ESPP4-A DevKit v1.1.
mod console;
mod onboard;
pub mod sdio;

use crate::{
    Board, Header, Model,
    p4::{DebugRx, Entropy, GpioButton, GpioLed, RuntimeParts},
};
pub use console::dropped_frames as dropped_log_frames;
use display::{p4::Graphics, st7102::PORTRAIT_480X854};
use esp_hal::{
    gpio::{AnyPin, Input, InputConfig, Level, Pull},
    peripherals::{
        GPIO14, GPIO15, GPIO16, GPIO17, GPIO18, GPIO19, GPIO54, PSRAM, Peripherals, SDHOST,
    },
};
pub use onboard::{Audio, Camera, Extras, SdCardPins};
use onboard::{DsiDisplay, St7123Touch};

pub struct P4DevKit;

impl Model for P4DevKit {
    type Peripherals = Peripherals;
    type Button = GpioButton;
    type Indicator = GpioLed;
    type Console = DebugRx;
    type Io = Header<AnyPin<'static>, 12>;
    type Network = WirelessParts;
    type Psram = PSRAM<'static>;
    type Display = DsiDisplay;
    type Touch = St7123Touch;
    type Graphics = Graphics;
    type Runtime = RuntimeParts;
    type Entropy = Entropy;
    type Extras = Extras;

    /// Only UART-DEBUG and BOOT are configured here. All other tokens stay idle.
    fn map(p: Peripherals) -> Board<Self> {
        let debug_rx = console::init(p.UART0, p.GPIO37, p.GPIO38);
        let boot = Input::new(p.GPIO35, InputConfig::default().with_pull(Pull::Up));
        Board {
            boot: GpioButton::new(boot, Level::Low),
            // LED1 is wired to the 3.3 V rail.
            led: None,
            debug_rx,
            runtime: RuntimeParts {
                timg0: p.TIMG0,
                timg1: p.TIMG1,
            },
            entropy: Entropy::new(p.RNG, p.ADC1),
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
                pins: WirelessPins {
                    clk: p.GPIO18,
                    cmd: p.GPIO19,
                    d0: p.GPIO14,
                    d1: p.GPIO15,
                    d2: p.GPIO16,
                    d3: p.GPIO17,
                    _reset: p.GPIO54,
                },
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
            touch: St7123Touch {
                i2c: p.I2C1,
                sda: p.GPIO49,
                scl: p.GPIO48,
                _interrupt: p.GPIO50,
            },
            extras: Extras {
                tsens: p.TSENS,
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
        }
    }
}

/// Slot 1 and the only controller shared with the TF card on Slot 0.
pub struct WirelessParts {
    host: SDHOST<'static>,
    pins: WirelessPins,
}

struct WirelessPins {
    clk: GPIO18<'static>,
    cmd: GPIO19<'static>,
    d0: GPIO14<'static>,
    d1: GPIO15<'static>,
    d2: GPIO16<'static>,
    d3: GPIO17<'static>,
    // The polarity and timing have not been confirmed. Never drive this pin.
    _reset: GPIO54<'static>,
}
