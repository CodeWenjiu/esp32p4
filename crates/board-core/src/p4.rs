//! ESP32-P4 implementations shared across pin maps.
use crate::{Button, Console, Led};
use core::sync::atomic::{AtomicBool, Ordering};
use esp_hal::{
    Blocking,
    gpio::{Input, Level, Output, OutputPin},
    peripherals::{ADC1, RNG, TIMG0, TIMG1},
    rng::{Trng, TrngError, TrngSource},
    uart::{RxError, UartRx},
};

// Diagnostic images and panic reports need synchronous delivery, even with
// interrupts masked. Only opt into buffering when the application can service TX.
static BUFFER_LOGS: AtomicBool = AtomicBool::new(false);

pub fn set_buffered_logging(enabled: bool) {
    BUFFER_LOGS.store(enabled, Ordering::Relaxed);
}

pub fn is_buffered_logging() -> bool {
    BUFFER_LOGS.load(Ordering::Relaxed)
}

pub struct RuntimeParts {
    pub timg0: TIMG0<'static>,
    pub timg1: TIMG1<'static>,
}

pub struct Entropy {
    rng: RNG<'static>,
    adc: ADC1<'static>,
}

impl Entropy {
    pub fn new(rng: RNG<'static>, adc: ADC1<'static>) -> Self {
        Self { rng, adc }
    }

    /// Keep the ADC entropy source active only for this batch of reads.
    pub fn fill(&mut self, buffers: &mut [&mut [u8]]) -> Result<(), TrngError> {
        let _source = TrngSource::new(self.rng.reborrow(), self.adc.reborrow());
        let rng = Trng::try_new()?;
        for buf in buffers {
            rng.read(buf);
        }
        Ok(())
    }
}

pub type DebugRx = UartRx<'static, Blocking>;

impl Console for DebugRx {
    type Error = RxError;

    fn try_read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.read_buffered(buf)
    }
}

pub struct GpioButton {
    input: Input<'static>,
    active: Level,
}

impl GpioButton {
    pub fn new(input: Input<'static>, active: Level) -> Self {
        Self { input, active }
    }

    async fn wait_for_level(&mut self, level: Level) {
        match level {
            Level::Low => self.input.wait_for_low().await,
            Level::High => self.input.wait_for_high().await,
        }
    }
}

impl Button for GpioButton {
    fn is_pressed(&self) -> bool {
        self.input.level() == self.active
    }

    async fn wait_for_press(&mut self) {
        self.wait_for_level(self.active).await;
    }

    async fn wait_for_release(&mut self) {
        self.wait_for_level(!self.active).await;
    }
}

pub struct GpioLed {
    output: Output<'static>,
    active: Level,
}

impl GpioLed {
    /// Set the inactive level before enabling the output driver.
    pub fn new(pin: impl OutputPin + 'static, active: Level) -> Self {
        Self {
            output: Output::new(pin, !active, Default::default()),
            active,
        }
    }
}

impl Led for GpioLed {
    fn set(&mut self, on: bool) {
        self.output
            .set_level(if on { self.active } else { !self.active });
    }

    fn is_on(&self) -> bool {
        self.output.output_level() == self.active
    }
}
