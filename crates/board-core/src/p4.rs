//! ESP32-P4 implementations shared across pin maps.
use crate::{Button, Console, Led};
use core::sync::atomic::{AtomicBool, Ordering};
use esp_hal::{
    Blocking,
    gpio::{AnyPin, Input, Level, Output, OutputPin},
    peripherals::{ADC1, FLASH, RNG, SDHOST, SHA, TIMG0, TIMG1, TSENS},
    rng::{Trng, TrngError, TrngSource},
    tsens::{self, TemperatureSensor},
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

/// Pin-independent P4 resources. Moving a token out does not start the
/// executor, initialize the sensor or claim any external memory layout.
pub struct Soc {
    pub runtime: RuntimeParts,
    pub entropy: Entropy,
    pub tsens: TSENS<'static>,
    pub flash: FLASH<'static>,
    pub sha: SHA<'static>,
}

/// Move only the `Soc` tokens so the caller can still map the remaining HAL peripherals.
#[macro_export]
macro_rules! take_p4_soc {
    ($p:ident) => {
        $crate::p4::Soc {
            runtime: $crate::p4::RuntimeParts {
                timg0: $p.TIMG0,
                timg1: $p.TIMG1,
            },
            entropy: $crate::p4::Entropy::new($p.RNG, $p.ADC1),
            tsens: $p.TSENS,
            flash: $p.FLASH,
            sha: $p.SHA,
        }
    };
}

pub struct DieTemperature(TemperatureSensor<'static>);

impl DieTemperature {
    pub fn new(tsens: TSENS<'static>) -> Result<Self, tsens::ConfigError> {
        TemperatureSensor::new(tsens, Default::default()).map(Self)
    }

    pub fn celsius(&mut self) -> Option<f32> {
        // Only the default TSENS measurement range is calibrated here.
        self.0
            .get_temperature()
            .to_celsius()
            .filter(|t| (-10.0..=80.0).contains(t))
    }
}

/// The board must hand out the controller exactly once, to Slot 0 or Slot 1.
pub struct SdioSlot1 {
    pub host: SDHOST<'static>,
    pub pins: SdioPins,
}

/// Slot 1 uses the P4 GPIO matrix, unlike the fixed IO_MUX on Slot 0.
pub struct SdioPins {
    pub clk: AnyPin<'static>,
    pub cmd: AnyPin<'static>,
    pub d0: AnyPin<'static>,
    pub d1: AnyPin<'static>,
    pub d2: AnyPin<'static>,
    pub d3: AnyPin<'static>,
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
