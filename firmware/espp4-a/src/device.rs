//! ESPP4-A startup, task ownership and memory policy.
use crate::{ble, persistence, radio, wifi};
use board::{
    Board, Button, Display, Touch,
    smartarduino::{Boot, P4DevKit, TouchParts},
};
use demo_ui::{App, Config, Contact, Event, Mailbox};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embedded_alloc::LlffHeap;
use firmware_common::psram::Psram;
use p4_system::{
    Monitor, Power, Speed, System, SystemMemory, TaskTime,
    time::{Delay, Timer},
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

pub fn run() -> ! {
    let (system, peripherals) = System::init(Default::default());
    let Board { soc, devices } = Board::<P4DevKit>::new(peripherals);
    // SAFETY: the macro reserves dedicated static SRAM. This is the only entry,
    // before the first allocation; neither PSRAM frame belongs to the heap.
    unsafe {
        embedded_alloc::init!(HEAP, HEAP_BYTES);
    }
    let mut psram = Psram::new(devices.psram, p4_system::PSRAM_TIMING);
    let panel = match devices.display.into_panel(|bytes| psram.reserve(bytes)) {
        Ok(panel) => panel,
        Err(err) => {
            defmt::error!("UI: display failed: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(devices.boot)
        }
    };
    let (width, height) = panel.size();
    let canvas_bytes = RASTER_BYTES + width * height * 2;
    let workspace = psram
        .reserve(canvas_bytes + App::STRIP_BYTES)
        .or_else(|| psram.reserve(canvas_bytes))
        .or_else(|| psram.reserve(RASTER_BYTES))
        .unwrap_or_default();
    let wireless = radio::Resources::new(devices.network, soc.entropy, soc.sha, &mut psram);
    let memory = SystemMemory {
        heap_used_bytes: || HEAP.used(),
        heap_capacity_bytes: HEAP_BYTES,
        psram_capacity_bytes: psram.capacity_bytes(),
        psram_reserved_bytes: psram.reserved_bytes(),
        ..p4_system::memory()
    };
    defmt::info!(
        "System: CPU {} MHz, heap capacity {} B, PSRAM reserved {} / {} B",
        p4_system::cpu_mhz(),
        memory.heap_capacity_bytes,
        memory.psram_reserved_bytes,
        memory.psram_capacity_bytes
    );
    board::p4::set_buffered_logging(true);
    system.run(soc.runtime, |ctx| {
        let (spawner, power) = (ctx.spawner, ctx.power);
        let mut metrics = ctx.monitor([
            &UI_TIME,
            &TOUCH_TIME,
            ctx.alarm_time,
            &BUTTON_TIME,
            &MONITOR_TIME,
            &radio::TIME,
        ]);
        if let Err(err) = metrics.enable_temperature(soc.tsens) {
            defmt::warn!("TSENS unavailable: {}", defmt::Debug2Format(&err));
        }
        let config = Config {
            chip: "ESP32-P4",
            core_id: 0,
            brightness: persistence::init(soc.flash, spawner, power),
            memory,
        };

        let resources = Resources {
            panel,
            graphics: devices.graphics,
            timer: Delay,
            workspace,
        };
        spawner.spawn(button(devices.boot).expect("BOOT task already spawned"));
        spawner.spawn(
            radio::task(wireless, devices.debug_rx, power).expect("radio task already spawned"),
        );
        spawner.spawn(
            ui(spawner, resources, config, power, devices.touch, metrics)
                .expect("UI task already spawned"),
        );
    })
}

#[embassy_executor::task]
async fn ui(
    spawner: Spawner,
    resources: Resources<Delay>,
    config: Config,
    power: &'static Power,
    touch: TouchParts,
    mut metrics: Monitor<6>,
) {
    let size = resources.panel.size();
    let mut brightness = config.brightness;
    let initial = metrics.snapshot();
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
                spawner.spawn(monitor(metrics).expect("monitor task already spawned"));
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
async fn button(mut boot: Boot) {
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

#[embassy_executor::task]
async fn monitor(mut metrics: Monitor<6>) {
    MONITOR_TIME
        .measure(async {
            loop {
                let reading = metrics.next_second().await;
                if let Some(percent) = reading.cpu_percent {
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
