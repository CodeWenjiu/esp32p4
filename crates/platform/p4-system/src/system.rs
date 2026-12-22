use crate::{Config, PowerPolicy, Sample, SystemMemory, runtime, sampling::Window};
use embassy_executor::Spawner;
use esp_hal::{
    peripherals::{Peripherals, TIMG1, TSENS},
    timer::timg::Timer,
    tsens,
};
use power_management::p4::boot_clocks;

pub use board_core::{
    p4::{DieTemperature, RuntimeParts, Soc},
    take_p4_soc,
};
pub use embassy_time as time;
pub use power_management::p4::{PSRAM_TIMING, Power, cpu_mhz};
pub use runtime::{TaskTime, stack_usage};

/// Exclusive startup handle. The HAL tokens are returned separately so that
/// mapping a board never requires stealing or duplicating a peripheral.
pub struct System {
    power: &'static Power,
    policy: PowerPolicy,
}

impl System {
    /// Call once on a P4 v3.x boot hart, instead of calling esp_hal::init.
    /// This does not select any pins, start an executor or initialize TSENS.
    pub fn init(config: Config) -> (Self, Peripherals) {
        let peripherals = esp_hal::init(esp_hal::Config::default().with_cpu_clock(boot_clocks()));
        let power = Power::take_with_policy(runtime::idle_micros, config.power)
            .expect("power manager already taken");
        (
            Self {
                power,
                policy: config.power,
            },
            peripherals,
        )
    }

    /// Start shared Embassy time before scheduling application tasks. Only
    /// dynamic mode services the governor between polls and after WFI.
    pub fn run(self, parts: RuntimeParts, init: impl FnOnce(Context)) -> ! {
        let power = self.power;
        let start = |spawner, timers: runtime::Timers| {
            let alarm_time = runtime::start_time(spawner, timers.timer0);
            init(Context {
                spawner,
                power,
                alarm_time,
                timer1: timers.timer1,
                timg1: timers.timg1,
            });
        };
        match self.policy {
            PowerPolicy::Dynamic => runtime::run_with_hook(parts, start, |_| power.service()),
            PowerPolicy::Fixed(_) => runtime::run(parts, start),
        }
    }
}

/// The unused timer channels remain available for dedicated hardware deadlines.
pub struct Context {
    pub spawner: Spawner,
    pub power: &'static Power,
    pub alarm_time: &'static TaskTime,
    pub timer1: Timer<'static>,
    pub timg1: TIMG1<'static>,
}

impl Context {
    /// Create an independently sampled window; pass `[]` for CPU-only metrics.
    pub fn monitor<const N: usize>(&self, tasks: [&'static TaskTime; N]) -> Monitor<N> {
        Monitor {
            power: self.power,
            tasks,
            sensor: None,
            window: Window::default(),
        }
    }
}

/// No background sampling task. The caller decides when to sample and how to
/// publish the result. Task counters use the same interval as whole-hart load.
pub struct Monitor<const N: usize = 0> {
    power: &'static Power,
    tasks: [&'static TaskTime; N],
    sensor: Option<DieTemperature>,
    window: Window<N>,
}

impl<const N: usize> Monitor<N> {
    pub fn enable_temperature(&mut self, tsens: TSENS<'static>) -> Result<(), tsens::ConfigError> {
        self.sensor = Some(DieTemperature::new(tsens)?);
        Ok(())
    }

    pub fn snapshot(&mut self) -> Sample<N> {
        self.window.record(
            self.power.activity(),
            self.tasks.map(TaskTime::micros),
            cpu_mhz(),
            self.sensor.as_mut().and_then(DieTemperature::celsius),
        )
    }

    /// Align to uptime seconds and skip missed deadlines rather than accumulating drift.
    pub async fn next_second(&mut self) -> Sample<N> {
        let next = time::Instant::now().as_secs() + 1;
        time::Timer::at(time::Instant::from_secs(next)).await;
        self.snapshot()
    }
}

/// The linker excludes cache and ROM reservations. An application with a heap
/// or external memory can override the corresponding fields using struct update.
pub fn memory() -> SystemMemory {
    unsafe extern "C" {
        static L2_RAM_START: u8;
        static _stack_start_cpu0: u8;
    }
    SystemMemory {
        sram_capacity_bytes: (&raw const _stack_start_cpu0) as usize
            - (&raw const L2_RAM_START) as usize,
        stack_usage,
        heap_used_bytes: || 0,
        heap_capacity_bytes: 0,
        psram_capacity_bytes: 0,
        psram_reserved_bytes: 0,
    }
}
