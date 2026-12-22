//! ESPP4-A startup, task ownership and memory policy.
use crate::{ble, persistence, radio, wifi};
use board::p4::DieTemperature;
use board::{Board, Button, Display, Model, Touch, smartarduino::P4DevKit};
use demo_ui::{App, Config, Contact, Event, Mailbox, Sample, SystemMemory, TaskLoad};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embedded_alloc::LlffHeap;
use firmware_common::psram::Psram;
use p4_runtime::{
    self as runtime, TaskTime,
    time::{Delay, Timer},
};
use power_management::{
    Activity, Speed,
    p4::{self as dfs, Power},
};
use slint_backend::p4::{self, RASTER_BYTES, Resources};
use touch::Controller;

const PLAYBACK_FLOOR: Speed = Speed::from_mhz(200).unwrap();
const HEAP_BYTES: usize = 128 * 1024;
#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();
pub(super) static EVENTS: Mailbox<CriticalSectionRawMutex> = Mailbox::new();
static UI_TIME: TaskTime = TaskTime::new();
static TOUCH_TIME: TaskTime = TaskTime::new();
static BUTTON_TIME: TaskTime = TaskTime::new();
static MONITOR_TIME: TaskTime = TaskTime::new();

// A synchronous Slint draw can exceed the 25 ms I2C deadline at low CPU
// speeds. Let in-flight reads finish first; release before queueing events.
pub(super) static RASTER_OR_TOUCH: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());
static STOP_TOUCH: Signal<CriticalSectionRawMutex, ()> = Signal::new();

type TouchParts = <P4DevKit as Model>::Touch;

pub fn run() -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(dfs::boot_clocks());
    let board = Board::<P4DevKit>::new(esp_hal::init(config));
    // SAFETY: the macro reserves dedicated static SRAM. This is the only entry,
    // before the first allocation; neither PSRAM frame belongs to the heap.
    unsafe {
        embedded_alloc::init!(HEAP, HEAP_BYTES);
    }
    let mut psram = Psram::new(board.psram, dfs::PSRAM_TIMING);
    let panel = match board.display.into_panel(|bytes| psram.reserve(bytes)) {
        Ok(panel) => panel,
        Err(err) => {
            defmt::error!("UI: display failed: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(board.boot)
        }
    };
    let (width, height) = panel.size();
    let canvas_bytes = RASTER_BYTES + width * height * 2;
    let workspace = psram
        .reserve(canvas_bytes + App::STRIP_BYTES)
        .or_else(|| psram.reserve(canvas_bytes))
        .or_else(|| psram.reserve(RASTER_BYTES))
        .unwrap_or_default();
    let wireless =
        radio::Resources::new(board.network, board.soc.entropy, board.soc.sha, &mut psram);
    unsafe extern "C" {
        static L2_RAM_START: u8;
        static _stack_start_cpu0: u8;
    }
    // The linker excludes the L2 cache and ROM reservations from this range.
    let memory = SystemMemory {
        sram_capacity_bytes: (&raw const _stack_start_cpu0) as usize
            - (&raw const L2_RAM_START) as usize,
        stack_usage: runtime::stack_usage,
        heap_used_bytes: || HEAP.used(),
        heap_capacity_bytes: HEAP_BYTES,
        psram_capacity_bytes: psram.capacity_bytes(),
        psram_reserved_bytes: psram.reserved_bytes(),
    };
    defmt::info!(
        "System: CPU {} MHz, heap capacity {} B, PSRAM reserved {} / {} B",
        dfs::cpu_mhz(),
        memory.heap_capacity_bytes,
        memory.psram_reserved_bytes,
        memory.psram_capacity_bytes
    );
    let sensor = DieTemperature::new(board.soc.tsens).ok();
    board::p4::set_buffered_logging(true);
    let power = Power::take(runtime::idle_micros).expect("power manager already taken");
    runtime::run_with_hook(
        board.soc.runtime,
        |spawner, timers| {
            let config = Config {
                chip: "ESP32-P4",
                core_id: 0,
                brightness: persistence::init(board.soc.flash, spawner, power),
                memory,
            };
            let alarm_time = runtime::start_time(spawner, timers.timer0);
            let resources = Resources {
                panel,
                graphics: board.graphics,
                timer: Delay,
                workspace,
            };
            spawner.spawn(button(board.boot).expect("BOOT task already spawned"));
            spawner.spawn(
                radio::task(wireless, board.debug_rx, power).expect("radio task already spawned"),
            );
            spawner.spawn(
                ui(
                    spawner,
                    resources,
                    config,
                    power,
                    board.touch,
                    sensor,
                    alarm_time,
                )
                .expect("UI task already spawned"),
            );
        },
        |_| power.service(),
    )
}

#[embassy_executor::task]
async fn ui(
    spawner: Spawner,
    resources: Resources<Delay>,
    config: Config,
    power: &'static Power,
    touch: TouchParts,
    mut sensor: Option<DieTemperature>,
    alarm_time: &'static TaskTime,
) {
    let size = resources.panel.size();
    let mut brightness = config.brightness;
    let initial = sample(&mut sensor, power.activity(), None);
    let mut app = App::new(config, initial);

    let mut demand = power.request_min_cpu(Speed::MIN);

    let result = UI_TIME
        .measure(p4::run(
            resources,
            || {
                demo_ui::create().inspect(|ui| {
                    demo_ui::wifi::bind(ui, wifi::submit);
                    demo_ui::bluetooth::bind(ui, ble::submit);
                })
            },
            || {
                // The TDDI reset is shared. Don't even construct the I2C controller
                // until the first scanout has completed successfully.
                radio::ready();
                spawner.spawn(touch_input(touch, size, power).expect("touch task already spawned"));
                spawner.spawn(
                    monitor(sensor, alarm_time, power).expect("monitor task already spawned"),
                );
            },
            || EVENTS.ready_to_receive(),
            || RASTER_OR_TOUCH.lock(),
            || power.lock_bus(),
            |view, now_ms, _, strip| {
                let update = app.tick(&EVENTS, view, now_ms);
                if brightness != update.brightness {
                    brightness = update.brightness;
                    persistence::changed(brightness);
                }
                demand.set_min(
                    if update.slide.is_some()
                        || view.is_touch_active()
                        || view.is_animating()
                        || app.is_drawing()
                    {
                        Speed::MAX
                    } else if update.delay_ms == 0 {
                        PLAYBACK_FLOOR
                    } else {
                        Speed::MIN
                    },
                );
                app.paint_strip(view, strip);
                update
            },
        ))
        .await;
    drop(demand);
    // A lost display also releases TP_RST. Stop I2C, but keep BOOT diagnostics
    // responsive without blocking the executor or leaving a full mailbox.
    STOP_TOUCH.signal(());
    if let Err(err) = result {
        defmt::error!("UI: display failed: {}", defmt::Debug2Format(&err));
    }
    loop {
        if let Event::Button = EVENTS.receive().await {
            defmt::info!("BOOT: pressed");
        }
    }
}

#[embassy_executor::task]
async fn touch_input(parts: TouchParts, size: (usize, usize), power: &'static Power) {
    let mut controller = match parts.into_controller() {
        Ok(controller) => controller,
        Err(err) => {
            defmt::error!(
                "UI: touch setup failed, use BOOT: {}",
                defmt::Debug2Format(&err)
            );
            return;
        }
    };
    let mut contact = Contact::new(size);
    let mut online = None;
    let poll = async {
        loop {
            let result = {
                let _permit = RASTER_OR_TOUCH.lock().await;
                let _bus = power.lock_bus();
                select(controller.read(), Timer::after_millis(25)).await
            };
            let event = match result {
                Either::First(Ok(report)) => {
                    if online != Some(true) {
                        defmt::info!("UI: touch online");
                    }
                    online = Some(true);

                    contact.update(report)
                }
                failure => {
                    if online != Some(false) {
                        if let Either::First(Err(err)) = failure {
                            defmt::warn!(
                                "UI: touch read failed, retrying: {}",
                                defmt::Debug2Format(&err)
                            );
                        } else {
                            defmt::warn!("UI: touch read timed out, retrying");
                        }
                    }
                    online = Some(false);
                    Some(contact.cancel())
                }
            };
            if let Some(event) = event {
                EVENTS.send(event).await;
            }
            let interval = if online == Some(false) {
                1000
            } else if contact.active() {
                8
            } else {
                16
            };
            Timer::after_millis(interval).await;
        }
    };
    TOUCH_TIME.measure(select(STOP_TOUCH.wait(), poll)).await;
}

#[embassy_executor::task]
async fn button(mut boot: <P4DevKit as Model>::Button) {
    BUTTON_TIME
        .measure(async {
            let mut pressed = boot.is_pressed();
            loop {
                if pressed {
                    boot.wait_for_release().await;
                } else {
                    boot.wait_for_press().await;
                }
                Timer::after_millis(25).await;
                let current = boot.is_pressed();
                if current && !pressed {
                    EVENTS.send(Event::Button).await;
                }
                pressed = current;
            }
        })
        .await
}

fn sample(sensor: &mut Option<DieTemperature>, now: Activity, cpu_percent: Option<u8>) -> Sample {
    Sample {
        at_ms: now.now_us / 1000,
        mhz: dfs::cpu_mhz(),
        cpu_percent,
        tasks: None,
        celsius: sensor.as_mut().and_then(DieTemperature::celsius),
    }
}

#[embassy_executor::task]
async fn monitor(
    mut sensor: Option<DieTemperature>,
    alarm_time: &'static TaskTime,
    power: &'static Power,
) {
    MONITOR_TIME
        .measure(async {
            let counters = || {
                [
                    UI_TIME.micros(),
                    TOUCH_TIME.micros(),
                    alarm_time.micros(),
                    BUTTON_TIME.micros(),
                    MONITOR_TIME.micros(),
                    radio::TIME.micros(),
                ]
            };
            let mut previous = counters();
            let mut last = power.activity();
            loop {
                // Anchor to uptime boundaries rather than accumulating render and logging latency.
                let ms = power.activity().now_us / 1000;
                Timer::at(runtime::time::Instant::from_millis((ms / 1000 + 1) * 1000)).await;
                let now = power.activity();
                let percent = now.busy_since(last);
                let mut reading = sample(&mut sensor, now, percent);
                let current = counters();
                reading.tasks =
                    TaskLoad::between(previous, current, now.now_us.saturating_sub(last.now_us));
                previous = current;
                last = now;
                if let Some(percent) = percent {
                    defmt::debug!(
                        "Home: CPU {}% at {} MHz, heap {} KiB, die {:?} C, UART drops {}",
                        percent,
                        reading.mhz,
                        HEAP.used().div_ceil(1024),
                        reading.celsius,
                        board::smartarduino::dropped_log_frames()
                    );
                }
                EVENTS.send(Event::Sample(reading)).await;
            }
        })
        .await
}
