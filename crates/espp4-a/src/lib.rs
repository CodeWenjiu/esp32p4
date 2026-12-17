//! SmartArduino ESPP4-A DevKit v1.1.
#![no_std]

mod console;

use esp_hal::{
    gpio::{Input, InputConfig, Pull},
    peripherals::{GPIO14, GPIO15, GPIO16, GPIO17, GPIO18, GPIO19, GPIO54},
};

pub struct Board {
    pub boot: BootButton,
    pub wireless: WirelessPins,
}

pub struct BootButton(Input<'static>);

impl BootButton {
    pub fn is_pressed(&self) -> bool {
        self.0.is_low()
    }
}

/// SDMMC slot 1 is wired inside the module. Keep reset and SDIO untouched
/// until a driver takes ownership; the removable card uses slot 0.
pub struct WirelessPins {
    pub clk: GPIO18<'static>,
    pub cmd: GPIO19<'static>,
    pub d0: GPIO14<'static>,
    pub d1: GPIO15<'static>,
    pub d2: GPIO16<'static>,
    pub d3: GPIO17<'static>,
    pub reset: GPIO54<'static>,
}

/// Initializes the chip and the UART-DEBUG console. Call once at startup.
pub fn init() -> Board {
    let p = esp_hal::init(esp_hal::Config::default());
    console::init(p.UART0, p.GPIO37, p.GPIO38);

    Board {
        boot: BootButton(Input::new(
            p.GPIO35,
            InputConfig::default().with_pull(Pull::Up),
        )),
        wireless: WirelessPins {
            clk: p.GPIO18,
            cmd: p.GPIO19,
            d0: p.GPIO14,
            d1: p.GPIO15,
            d2: p.GPIO16,
            d3: p.GPIO17,
            reset: p.GPIO54,
        },
    }
}
