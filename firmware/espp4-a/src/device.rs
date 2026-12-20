//! ESPP4-A startup, task ownership and memory policy.
use board::{Board, Button, Display, Model, Touch, smartarduino::P4DevKit};
use demo_ui::{App, Config, Contact, Event, Mailbox, Sample, SystemMemory};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embedded_alloc::LlffHeap;
use esp_hal::{time::Instant, tsens::TemperatureSensor};
use firmware_common::{
    frequency::{Governor, busy_percent, p4 as dfs},
    psram::Psram,
    runtime::{self, OneShot},
};
use slint_backend::p4::{self, RASTER_BYTES, Resources};
use touch::Controller;

const HEAP_BYTES: usize = 128 * 1024;
#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();
static EVENTS: Mailbox<CriticalSectionRawMutex> = Mailbox::new();

// A synchronous Slint draw can exceed the 25 ms I2C deadline at low CPU
// speeds. Let in-flight reads finish first; release before queueing events.
static RASTER_OR_TOUCH: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());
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
    let workspace = psram
        .reserve(RASTER_BYTES + width * height * 2)
        .or_else(|| psram.reserve(RASTER_BYTES))
        .unwrap_or_default();
    let memory = SystemMemory {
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
    let sensor = TemperatureSensor::new(board.extras.tsens, Default::default()).ok();
    board::p4::set_buffered_logging(true);
    runtime::run(board.runtime, |spawner, timers| {
        let [timer, touch_timer, debounce, sample_timer] = timers.into_four_one_shots();
        let resources = Resources {
            panel,
            graphics: board.graphics,
            timer,
            workspace,
        };
        spawner.spawn(button(board.boot, debounce).expect("BOOT task already spawned"));
        spawner.spawn(
            ui(
                spawner,
                resources,
                memory,
                board.touch,
                touch_timer,
                sensor,
                sample_timer,
            )
            .expect("UI task already spawned"),
        );
    })
}

#[embassy_executor::task]
async fn ui(
    spawner: Spawner,
    resources: Resources<'static>,
    memory: SystemMemory,
    touch: TouchParts,
    touch_timer: OneShot,
    mut sensor: Option<TemperatureSensor<'static>>,
    sample_timer: OneShot,
) {
    let size = resources.panel.size();
    let config = Config {
        chip: "ESP32-P4",
        core_id: 0,
        memory,
    };
    let initial = sample(&mut sensor, Instant::now(), None);
    let mut governor = Governor::new(initial.at_ms, runtime::idle_micros());
    let mut app = App::new(config, initial);

    let result = p4::run(
        resources,
        demo_ui::create,
        || {
            // The TDDI reset is shared. Don't even construct the I2C controller
            // until the first scanout has completed successfully.
            spawner
                .spawn(touch_input(touch, touch_timer, size).expect("touch task already spawned"));
            spawner.spawn(monitor(sensor, sample_timer).expect("monitor task already spawned"));
        },
        || EVENTS.ready_to_receive(),
        || RASTER_OR_TOUCH.lock(),
        |view, now_ms, _| {
            let update = app.tick(&EVENTS, view, now_ms);
            if let Some(speed) = governor.update(
                now_ms,
                runtime::idle_micros(),
                view.is_touch_active(),
                update.delay_ms == 0,
            ) {
                dfs::apply(speed);
            }
            update
        },
    )
    .await;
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
async fn touch_input(parts: TouchParts, mut timer: OneShot, size: (usize, usize)) {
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
                select(controller.read(), timer.delay_millis_async(25)).await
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
            timer.delay_millis_async(interval).await;
        }
    };
    select(STOP_TOUCH.wait(), poll).await;
}

#[embassy_executor::task]
async fn button(mut boot: <P4DevKit as Model>::Button, mut timer: OneShot) {
    let mut pressed = boot.is_pressed();
    loop {
        if pressed {
            boot.wait_for_release().await;
        } else {
            boot.wait_for_press().await;
        }
        timer.delay_millis_async(25).await;
        let current = boot.is_pressed();
        if current && !pressed {
            EVENTS.send(Event::Button).await;
        }
        pressed = current;
    }
}

fn sample(
    sensor: &mut Option<TemperatureSensor<'_>>,
    now: Instant,
    cpu_percent: Option<u8>,
) -> Sample {
    Sample {
        at_ms: now.duration_since_epoch().as_millis(),
        mhz: dfs::cpu_mhz(),
        cpu_percent,
        celsius: sensor
            .as_mut()
            .and_then(|s| s.get_temperature().to_celsius())
            // Valid range for the default P4 TSENS configuration.
            .filter(|t| (-10.0..=80.0).contains(t)),
    }
}

#[embassy_executor::task]
async fn monitor(mut sensor: Option<TemperatureSensor<'static>>, mut timer: OneShot) {
    let mut last = Instant::now();
    let mut idle = runtime::idle_micros();
    loop {
        // Anchor to uptime boundaries rather than accumulating render and logging latency.
        let ms = Instant::now().duration_since_epoch().as_millis();
        timer.delay_millis_async(1000 - (ms % 1000) as u32).await;
        let now = Instant::now();
        let current_idle = runtime::idle_micros();
        let percent = busy_percent((now - last).as_micros(), current_idle.wrapping_sub(idle));
        idle = current_idle;
        last = now;
        let reading = sample(&mut sensor, now, Some(percent));
        defmt::debug!(
            "Home: CPU {}% at {} MHz, heap {} KiB, die {:?} C, UART drops {}",
            percent,
            reading.mhz,
            HEAP.used().div_ceil(1024),
            reading.celsius,
            board::smartarduino::dropped_log_frames()
        );
        EVENTS.send(Event::Sample(reading)).await;
    }
}
