//! Spotpear Mini v1.3 + EXT + 4-DSI-TOUCH-A. Flash-XIP only.
#![no_std]
#![no_main]

mod radio;
mod ui_course;
mod ui_course_setup;
mod ui_https;
mod ui_input;
mod ui_radio;
mod ui_vault;

use core::{
    arch::global_asm,
    fmt::Write as _,
    panic::PanicInfo,
    sync::atomic::{AtomicBool, Ordering},
};
use demo_ui::{App, Config, Event, Mailbox, Sample, SystemMemory, TaskLoad};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Timer, with_timeout};
use embedded_alloc::LlffHeap;
use firmware_spotpear_mini::{
    panel::{PANEL, PIXELS, power_on},
    pins::{BOOT_BUTTON, RGB_DATA},
};
use p4_runtime::{TaskTime, psram::Psram};
use p4_v1::{Power, Sensor, Startup, Usb, Watchdog, dsi, i2c, micros};
use power_management::Speed;
use slint_window::Ui;
use static_cell::StaticCell;

// On RV32 the full AP list -> WPA2 keyboard transition can fail an 8 KiB
// allocation even with 30 KiB free in a fragmented 128 KiB first-fit heap.
// Reserve headroom in PSRAM, separate from the frames and radio buffers.
const HEAP_BYTES: usize = 256 * 1024;
#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();
static EVENTS: Mailbox<CriticalSectionRawMutex> = Mailbox::new();
static UI_TIME: TaskTime = TaskTime::new();
static SAMPLE_TIME: TaskTime = TaskTime::new();

const SDA: usize = 7;
const SCL: usize = 8;

global_asm!(
    include_str!("v1/start.S"),
    main = sym main,
    fault = sym fault,
    line = const p4_v1::TIMER_LINE,
);

#[used]
#[unsafe(link_section = ".flash.appdesc")]
static APP_DESC: [u8; 256] = {
    const fn put(desc: &mut [u8; 256], offset: usize, bytes: &[u8]) {
        assert!(bytes.len() < 32);
        let mut i = 0;
        while i < bytes.len() {
            desc[offset + i] = bytes[i];
            i += 1;
        }
    }
    let mut desc = [0; 256];
    put(&mut desc, 0, &0xabcd5432u32.to_le_bytes());
    put(&mut desc, 16, env!("CARGO_PKG_VERSION").as_bytes());
    put(&mut desc, 48, env!("CARGO_BIN_NAME").as_bytes());
    put(&mut desc, 112, b"Rust");
    put(&mut desc, 178, &u16::MAX.to_le_bytes());
    desc[180] = 16;
    desc
};

// Workspace builds enable defmt assertions in embassy-sync via esp-hal.
// Keep binary records off the Mini's text-only USB console; panic still reports.
#[defmt::global_logger]
struct BinarySink;
static LOGGING: AtomicBool = AtomicBool::new(false);

// SAFETY: the atomic rejects concurrent or reentrant logging on both harts
// before a second formatter can be created; no peripheral is accessed.
unsafe impl defmt::Logger for BinarySink {
    fn acquire() {
        assert!(!LOGGING.swap(true, Ordering::Acquire));
    }
    unsafe fn release() {
        LOGGING.store(false, Ordering::Release);
    }
    unsafe fn write(_: &[u8]) {}
    unsafe fn flush() {}
}

struct Line {
    buf: [u8; 63],
    len: usize,
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let take = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

fn log(port: &Usb, args: core::fmt::Arguments<'_>) {
    let mut line = Line {
        buf: [0; 63],
        len: 0,
    };
    let _ = write!(line, "mini-ui {args}");
    let len = line.len.min(61);
    line.buf[len..len + 2].copy_from_slice(b"\r\n");
    let _ = port.try_send(&line.buf[..len + 2]);
}

extern "C" fn fault(mcause: u32, mepc: u32) -> ! {
    let mut line = Line {
        buf: [0; 63],
        len: 0,
    };
    let _ = write!(line, "mini-ui FAULT c={mcause:#x} pc={mepc:#x}\r\n");
    // SAFETY: fatal path only; interrupted code never resumes.
    unsafe { Usb::halt(&line.buf[..line.len]) }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    // SAFETY: fatal path only.
    unsafe { Usb::halt(b"mini-ui PANIC\r\n") }
}

fn delay_ms(ms: u32, watchdog: &Watchdog) {
    let start = micros();
    while micros().wrapping_sub(start) < u64::from(ms) * 1000 {
        watchdog.feed();
    }
}

struct Panel {
    bus: dsi::Dsi,
    frames: &'static mut [u8],
    memory: SystemMemory,
}

fn init_panel(
    bus: Result<dsi::Dsi, dsi::Error>,
    i2c: &mut i2c::I2c,
    pool: &mut Psram,
    watchdog: &Watchdog,
    port: &Usb,
) -> Option<Panel> {
    let mut bus = bus
        .inspect_err(|e| log(port, format_args!("DSI: {e:?}")))
        .ok()?;
    let frames = pool.reserve(PIXELS * 2 * size_of::<u16>()).or_else(|| {
        log(port, format_args!("no space for frame buffers"));
        None
    })?;
    let heap = pool.reserve(HEAP_BYTES).or_else(|| {
        log(port, format_args!("no space for UI heap"));
        None
    })?;
    // SAFETY: this boot-only reservation is aligned and disjoint from the DMA
    // frames. Only the allocator uses it from now until reset, before Slint starts.
    unsafe { HEAP.init(heap.as_mut_ptr() as usize, heap.len()) };
    unsafe extern "C" {
        static _sram_start: u8;
        static _stack_start_cpu0: u8;
    }
    ui_course::init(pool)?;
    let memory = SystemMemory {
        sram_capacity_bytes: (&raw const _stack_start_cpu0) as usize
            - (&raw const _sram_start) as usize,
        stack_usage: p4_runtime::stack_usage,
        heap_used_bytes: || HEAP.used(),
        heap_capacity_bytes: HEAP_BYTES,
        psram_reserved_bytes: pool.reserved_bytes(),
        psram_capacity_bytes: pool.capacity_bytes(),
    };
    power_on(|addr, data| i2c.blocking_write(addr, data))
        .inspect_err(|(reg, _, e)| log(port, format_args!("backlight 0x45 reg={reg:02x}: {e:?}")))
        .ok()?;
    delay_ms(20, watchdog);
    for &(cmd, params, ms) in PANEL.init {
        bus.blocking_write_cmd(0, cmd, params)
            .inspect_err(|e| log(port, format_args!("DCS {cmd:02x}: {e:?}")))
            .ok()?;
        delay_ms(ms, watchdog);
    }
    Some(Panel {
        bus,
        frames,
        memory,
    })
}

const VIDEO: dsi::VideoConfig = dsi::VideoConfig {
    virtual_channel: 0,
    pixel_clock_mhz: PANEL.pixel_clock_mhz,
    timing: dsi::Timing {
        h_active: PANEL.width as u16,
        hsw: PANEL.horizontal.sync,
        hbp: PANEL.horizontal.back_porch,
        hfp: PANEL.horizontal.front_porch,
        v_active: PANEL.height as u16,
        vsw: PANEL.vertical.sync,
        vbp: PANEL.vertical.back_porch,
        vfp: PANEL.vertical.front_porch,
    },
    low_power_vact: PANEL.low_power_vact,
};

fn sample(power: &Power, sensor: Option<&Sensor>) -> Sample {
    Sample {
        at_ms: micros() / 1000,
        mhz: power.speed().mhz(),
        cpu_percent: None,
        tasks: None,
        celsius: sensor
            .and_then(Sensor::sample)
            .map(|t| t.tenths as f32 / 10.0),
    }
}

fn task_times() -> [u32; 6] {
    // The Mini has no dedicated alarm task.
    [
        UI_TIME.micros(),
        ui_input::TOUCH_TIME.micros(),
        0,
        ui_input::BUTTON_TIME.micros(),
        SAMPLE_TIME.micros(),
        ui_radio::TIME.micros(),
    ]
}

#[embassy_executor::task]
async fn monitor(power: &'static Power, sensor: Option<Sensor>) {
    let mut last = power.activity();
    let mut previous = task_times();
    loop {
        Timer::after_secs(1).await;
        SAMPLE_TIME
            .measure(async {
                let now = power.activity();
                let current = task_times();
                let mut reading = sample(power, sensor.as_ref());
                reading.cpu_percent = now.busy_since(last);
                reading.tasks = TaskLoad::between(previous, current, now.now_us - last.now_us);
                last = now;
                previous = current;
                EVENTS.send(Event::Sample(reading)).await;
            })
            .await;
    }
}

#[embassy_executor::task]
async fn ui(
    panel: Option<Panel>,
    initial: Sample,
    port: &'static Usb,
    watchdog: Watchdog,
    wireless: Option<ui_radio::Mode>,
) {
    if let Some(panel) = panel {
        render(panel, initial, port, &watchdog, wireless).await;
    }
    // Keep servicing the watchdog and draining events if the display fails.
    ui_radio::headless();
    let mut report_at = 0;
    loop {
        watchdog.feed();
        report_health(port, "off", micros(), &mut report_at);
        let _ = with_timeout(Duration::from_millis(100), EVENTS.receive()).await;
    }
}

// A monitor may attach long after DHCP and the first time query. Keep each
// report within one short USB packet, with no network or account identifiers.
fn report_health(port: &Usb, display: &str, now: u64, report_at: &mut u64) {
    if now >= *report_at {
        *report_at = now + 10_000_000;
        let frames = dsi::frames_done();
        let clock = ui_radio::clock_state(now / 1000);
        let course = ui_course::health();
        log(
            port,
            format_args!("ui={display} frames={frames} ntp={clock} course={course}"),
        );
    }
}

async fn render(
    panel: Panel,
    initial: Sample,
    port: &'static Usb,
    watchdog: &Watchdog,
    wireless: Option<ui_radio::Mode>,
) {
    let mut app = App::new(
        Config {
            chip: "ESP32-P4 Mini",
            core_id: 0,
            brightness: ui_input::INITIAL_BRIGHTNESS,
            memory: panel.memory,
        },
        initial,
    );
    let view = Ui::new(
        slint::PhysicalSize::new(PANEL.width as u32, PANEL.height as u32),
        || core::time::Duration::from_micros(micros()),
        demo_ui::create,
    );
    if let Some(mode) = wireless {
        ui_radio::bind(&view.component, mode);
        demo_ui::courses::bind(&view.component, ui_course_setup::request);
    }
    let mut video = match panel.bus.start_video(VIDEO, panel.frames) {
        Ok(video) => video,
        Err(e) => {
            log(port, format_args!("video: {e:?}"));
            return;
        }
    };
    let mut last_frame = 0;
    let mut report_at = micros() + 10_000_000;
    let mut check = micros() + 1_000_000;
    let mut draws = 0u32;
    loop {
        watchdog.feed();
        let now = micros();
        if now >= check {
            report_health(port, "on", now, &mut report_at);
            let frames = dsi::frames_done();
            if frames == last_frame || video.dma_error() != 0 {
                log(
                    port,
                    format_args!("scanout stopped: DMA={:x}", video.dma_error()),
                );
                return;
            }
            if last_frame == 0 {
                log(
                    port,
                    format_args!("Slint 480x800 draws={draws} frames={frames}"),
                );
            }
            last_frame = frames;
            check = now + 1_000_000;
        }
        let before = draws;
        let update = UI_TIME
            .measure(async {
                slint::platform::update_timers_and_animations();
                let update = app.tick(&EVENTS, &view, now / 1000);
                if wireless.is_some() {
                    let link = ui_radio::update(&view.component, now / 1000);
                    ui_course::update(&view.component, now / 1000, link);
                }
                ui_input::set_brightness(update.brightness);
                if let Some(back) = video.try_back_buffer_mut()
                    && view.draw(back)
                {
                    video.try_commit()?;
                    draws = draws.wrapping_add(1);
                }
                Ok::<_, dsi::Error>(update)
            })
            .await;
        let update = match update {
            Ok(update) => update,
            Err(e) => {
                log(port, format_args!("commit: {e:?}"));
                return;
            }
        };
        // Do not let an early input event advance Slint's swapped-buffer
        // history before the previous frame has actually retired.
        if draws != before
            && with_timeout(Duration::from_millis(100), video.wait_for_commit()).await != Ok(Ok(()))
        {
            log(
                port,
                format_args!("frame timeout: DMA={:x}", video.dma_error()),
            );
            return;
        }
        if update.delay_ms != 0 || draws == before {
            // A continuous animation with no damage has no DMA wait to pace it.
            let delay = view.wait_ms(if update.delay_ms == 0 {
                16
            } else {
                u64::from(update.delay_ms).min(250)
            });
            let _ = with_timeout(
                Duration::from_millis(delay.into()),
                EVENTS.ready_to_receive(),
            )
            .await;
        }
    }
}

extern "C" fn main(_flash: u32) -> ! {
    // SAFETY: the v1.3 trampoline installed the stack and vectors, with MIE
    // clear and the worker parked. This is the only owner of the peripherals.
    let (mut startup, parts) = unsafe { Startup::init() };

    static PORT: StaticCell<Usb> = StaticCell::new();
    let port: &'static Usb = PORT.init(parts.usb);
    let mut gpio = parts.gpio;
    gpio.input_pull_up(BOOT_BUTTON);
    let tx = startup.rmt_tx(parts.rmt, &mut gpio, RGB_DATA);
    let mut i2c = startup.i2c0(parts.i2c0, &mut gpio, SDA, SCL);
    let memory = startup.probe_psram(parts.psram);
    parts.watchdog.feed();
    let samples = startup.sample_adc(parts.adc);
    let vault = ui_vault::Vault::new(startup.hmac(parts.sha), startup.local_setup_mac());
    let host = startup.sdhost(parts.sdhost);
    let bus = startup.dsi(parts.dsi, PANEL.lanes, PANEL.lane_mbps);
    let worker = startup
        .start_worker()
        .inspect_err(|e| log(port, format_args!("worker: {e:?}")))
        .ok();
    let chip = startup
        .finish(Some(parts.tsens))
        .expect("unexpected clock tree");
    let power = chip.power();
    let _cpu = power.request_min_cpu(Speed::from_mhz(360).expect("ECO1 frequency"));
    let _bus = power.lock_bus();
    // Reserve the EXT task independently of the panel. Cold boot with a saved
    // network must work even if the backlight or DSI initialization fails.
    let mut pool = memory
        .inspect_err(|e| log(port, format_args!("PSRAM: {e}")))
        .ok()
        .map(|memory| memory.into_reservations());
    let ext = pool.as_mut().and_then(|pool| {
        Some(ui_radio::Radio {
            ext: radio::Ext::new(host, pool, samples)?,
            vault,
            scratch: pool.reserve(ui_https::SCRATCH)?,
        })
    });
    let panel = pool
        .as_mut()
        .and_then(|pool| init_panel(bus, &mut i2c, pool, &parts.watchdog, port));
    chip.run(|spawner, sensor| {
        let ext = ext.zip(worker).map(|(ext, worker)| {
            worker.spawn(ui_radio::derive().expect("one WPA2 worker"));
            ext
        });
        let wireless = ext.as_ref().map(ui_radio::Radio::mode);
        spawner.spawn(ui_input::indicator(tx, gpio, port, ext, spawner).expect("indicator"));
        let initial = sample(power, sensor.as_ref());
        let display = panel.is_some();
        spawner.spawn(ui(panel, initial, port, parts.watchdog, wireless).expect("UI"));
        if display {
            spawner.spawn(ui_input::panel(i2c, port).expect("panel I/O"));
            spawner.spawn(monitor(power, sensor).expect("telemetry"));
        }
    })
}
