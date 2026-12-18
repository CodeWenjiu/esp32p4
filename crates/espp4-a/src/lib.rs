//! SmartArduino ESPP4-A DevKit v1.1.
#![no_std]

mod console;
pub mod sdio;

use esp_hal::{
    gpio::{Input, InputConfig, Pull},
    peripherals::{
        ADC1, FROM_CPU_INTR2, GPIO14, GPIO15, GPIO16, GPIO17, GPIO18, GPIO19, GPIO35, GPIO54,
        Peripherals, RNG, SDHOST, TIMG0,
    },
};

pub struct Board {
    pub boot: BootButton,
    pub debug_rx: esp_hal::uart::UartRx<'static, esp_hal::Blocking>,
    pub timg0: TIMG0<'static>,
    pub from_cpu_intr2: FROM_CPU_INTR2<'static>,
    pub wireless: WirelessPins,
    pub rng: RNG<'static>,
    pub adc1: ADC1<'static>,
    pub sdhost: SDHOST<'static>,
}

impl Board {
    /// Installs the UART-DEBUG console and configures BOOT, leaving SDHOST idle.
    pub fn new(p: Peripherals) -> Self {
        let debug_rx = console::init(p.UART0, p.GPIO37, p.GPIO38);

        Self {
            boot: BootButton::new(p.GPIO35),
            debug_rx,
            timg0: p.TIMG0,
            from_cpu_intr2: p.FROM_CPU_INTR2,
            sdhost: p.SDHOST,
            rng: p.RNG,
            adc1: p.ADC1,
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
}

pub struct BootButton(Input<'static>);

impl BootButton {
    fn new(pin: GPIO35<'static>) -> Self {
        Self(Input::new(pin, InputConfig::default().with_pull(Pull::Up)))
    }

    pub fn is_pressed(&self) -> bool {
        self.0.is_low()
    }

    /// Waits for the raw pressed level, without debouncing.
    pub async fn wait_for_press(&mut self) {
        self.0.wait_for_low().await;
    }

    /// Waits for the raw released level, without debouncing.
    pub async fn wait_for_release(&mut self) {
        self.0.wait_for_high().await;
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
