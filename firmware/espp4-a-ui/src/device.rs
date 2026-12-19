//! ESPP4-A startup and memory policy shared by the two UI applications.
use board::{Board, Display, Touch, smartarduino::P4DevKit};
use embedded_alloc::LlffHeap;
use esp_hal::{
    clock::CpuClock,
    timer::{OneShotTimer, timg::TimerGroup},
};
use slint::ComponentHandle;
use slint_backend::p4::{self, RASTER_BYTES, Resources, Stats};

const HEAP_BYTES: usize = 128 * 1024;
#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();

pub fn run<C: ComponentHandle>(
    create: fn() -> Result<C, slint::PlatformError>,
    on_boot: fn(&C),
    tick: impl FnMut(&C, u64, &Stats) -> u32,
) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::_400MHz);
    let board = Board::<P4DevKit>::new(esp_hal::init(config));
    // SAFETY: the macro reserves dedicated static SRAM. This is the only entry,
    // before the first allocation; neither PSRAM frame belongs to the heap.
    unsafe {
        embedded_alloc::init!(HEAP, HEAP_BYTES);
    }
    let mut boot = board.boot;
    let timers = TimerGroup::new(board.runtime.timg0);
    let timer = OneShotTimer::new(timers.timer0).into_async();
    let result = board.display.into_panel().and_then(|mut panel| {
        let (width, height) = panel.size();
        let workspace = panel
            .take_workspace(RASTER_BYTES + width * height * 2)
            .or_else(|| panel.take_workspace(RASTER_BYTES))
            .unwrap_or_default();
        let resources = Resources {
            panel,
            graphics: board.graphics,
            timer,
            workspace,
            heap_usage: || (HEAP.used(), HEAP_BYTES),
        };
        p4::run(
            resources,
            &mut boot,
            || board.touch.into_controller(),
            create,
            on_boot,
            tick,
        )
    });
    if let Err(err) = result {
        defmt::error!("UI: display failed: {}", defmt::Debug2Format(&err));
    }
    firmware_common::monitor_boot(boot)
}
