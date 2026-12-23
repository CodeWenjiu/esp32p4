use crate::{
    dma_probe::Probe,
    glow::{self, Glow},
    telemetry,
    ticks::Ticks,
    usb,
};
use core::{
    arch::global_asm,
    panic::PanicInfo,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

use embassy_time::{Duration, Instant, Ticker, Timer, with_deadline};
use led::{Rgb, ws2812b};
use p4_runtime::{Hart, TaskTime};
use p4_v1::{Power, Sensor, Startup, Usb, Watchdog, memory, micros};
use power_management::Speed;
use static_cell::StaticCell;

static MONITOR: TaskTime = TaskTime::new();
static SYSTEM: TaskTime = TaskTime::new();
static TICKS: Ticks = Ticks::new();

const RGB_DATA: usize = 10;
const BOOT_BUTTON: usize = 35;

// Only the system task waits on TICKS. The animation consumes its verdict,
// never the worker's waker. A missing verdict must not leave a live-looking LED.
const GOOD: u8 = 1;
const FAILED: u8 = 2;
static VERDICT: AtomicU8 = AtomicU8::new(0);
static RMT_OK: AtomicBool = AtomicBool::new(false);

#[embassy_executor::task]
async fn indicator(mut tx: p4_v1::rmt::Tx, gpio: p4_v1::Gpio) {
    let mut glow = Glow::default();
    let mut status = 0;
    let mut expires = Instant::now() + Duration::from_secs(1);
    let period = Duration::from_micros(1_000_000 / u64::from(glow::FPS));
    // Place frames halfway between the 250/500/1000 ms diagnostic deadlines.
    let mut at = Instant::now() + period / 2;
    let mut sent = false;
    loop {
        Timer::at(at).await;
        let now = Instant::now();
        at += period;
        if at <= now {
            at = now + period;
        }
        let update = VERDICT.swap(0, Ordering::Relaxed);
        if update != 0 {
            status = update;
            expires = now + Duration::from_millis(1250);
        } else if now >= expires {
            status = FAILED;
        }
        let color = match status {
            GOOD => glow.next(gpio.is_low(BOOT_BUTTON)),
            FAILED => Rgb::new(8, 0, 0),
            _ => Rgb::OFF,
        };
        if tx.try_send(&ws2812b::frame(color)).is_err() {
            RMT_OK.store(false, Ordering::Relaxed);
            return;
        }
        // try_send verifies TX_END for the preceding frame, not the first one.
        RMT_OK.store(sent, Ordering::Relaxed);
        sent = true;
    }
}

struct Boot {
    id: Option<u32>,
    sha_us: Option<u32>,
    aes: bool,
    rates: [u32; 3],
    psram_ms: [u32; 3],
    ram: Result<&'static str, &'static str>,
    reserved: usize,
    rng: bool,
    reset: u32,
    wdt: bool,
}

global_asm!(
    include_str!("start.S"),
    main = sym run, fault = sym usb::fault, line = const p4_v1::TIMER_LINE,
);

// esp_app_desc_t, independent of esp-bootloader-esp-idf's v3 HAL dependency.
// espflash supplies the ELF SHA-256 at 0x90 when packaging the application.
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
    desc[180] = 16; // log2(64 KiB MMU page)
    desc
};

extern "C" fn run(flash: u32) -> ! {
    // SAFETY: start.S installed the ECO1 vectors in low SRAM with MIE masked.
    // The ROM relinquished peripherals and PSRAM. Hart 1 is parked, with its
    // own stack and entry in mini.x/start.S and both FROM_CPU lines reserved.
    let (mut startup, parts) = unsafe { Startup::init() };
    let watchdog = parts.watchdog;
    let mut gpio = parts.gpio;
    gpio.input_pull_up(BOOT_BUTTON);
    let tx = startup.rmt_tx(parts.rmt, &mut gpio, RGB_DATA);
    static PORT: StaticCell<Usb> = StaticCell::new();
    let port: &'static Usb = PORT.init(parts.usb);
    let id = startup.flash_id(parts.flash);
    let aes = startup.test_aes(parts.aes);
    let mut sha = startup.sha256(parts.sha);
    let mut ram = startup.probe_psram(parts.psram);
    let rng = startup.sample_adc(parts.adc).is_some();
    let dma = startup.dma(parts.dma);
    let worker = startup.start_worker().expect("core1 launch");
    let chip = startup
        .finish(Some(parts.tsens))
        .expect("unexpected clock tree");
    let power = chip.power();
    let mut rates = [0; 3];
    let mut psram_ms = [0; 3];
    let mut boost = power.request_min_cpu(Speed::MIN);
    for (i, mhz) in [90, 180, 360].into_iter().enumerate() {
        boost.set_min(Speed::from_mhz(mhz).unwrap());
        rates[i] = p4_v1::measure_mhz();
        if flash == 0
            && let Ok(memory) = &mut ram
        {
            let start = micros();
            if let Err(err) = memory.verify_all(mhz, || watchdog.feed()) {
                ram = Err(err);
            }
            psram_ms[i] = ((micros() - start) / 1000) as u32;
        }
    }
    let start = micros();
    let sha_us = sha.self_test().then(|| (micros() - start) as u32);
    let mut slot = None;
    let mut probe = None;
    let mut reserved = 0;
    let ram = ram.and_then(|memory| {
        let mut pool = memory.into_reservations();
        slot = Some(pool.reserve_future().ok_or("reserve")?);
        probe = Some(Probe::new(dma, &mut pool).ok_or("dma-reserve")?);
        reserved = pool.reserved_bytes();
        Ok(if flash == 0 {
            "32MiB/full"
        } else {
            "32MiB/pages"
        })
    });
    let boot = Boot {
        id,
        sha_us,
        aes,
        rates,
        psram_ms,
        ram,
        reserved,
        rng,
        reset: parts.reset_reason,
        wdt: watchdog.is_enabled(),
    };
    drop(boost);
    chip.run(|spawner, sensor| {
        worker.spawn(worker_ticks().expect("one worker"));
        spawner.spawn(monitor(port, watchdog, flash != 0, sensor, power).expect("one monitor"));
        spawner.spawn(system(port, boot, slot, probe, power).expect("one system task"));
        spawner.spawn(indicator(tx, gpio).expect("one RGB indicator"));
    })
}

#[embassy_executor::task]
async fn worker_ticks() {
    // Stagger the shared comparator: worker at .25 s, report at .50 s, monitor
    // at the second. Each tick must wake the sleeping boot task via its waker.
    Timer::after_millis(250).await;
    let mut ticker = Ticker::every(Duration::from_secs(1));
    while p4_v1::current_hart() == Hart::Worker {
        let idle = Hart::Worker.idle_micros();
        TICKS.signal();
        ticker.next().await;
        if Hart::Worker.idle_micros().wrapping_sub(idle) < 900_000 {
            return;
        }
    }
}

#[embassy_executor::task]
async fn monitor(
    port: &'static Usb,
    watchdog: Watchdog,
    flash: bool,
    sensor: Option<Sensor>,
    power: &'static Power,
) {
    MONITOR
        .measure(async {
            let mut ticker = Ticker::every(Duration::from_secs(1));
            let mut previous_idle = 0;
            loop {
                // Keep the bootloader watchdog effective even with no USB host.
                watchdog.feed();
                let idle = p4_runtime::idle_micros();
                let packet = telemetry::packet(
                    flash,
                    micros() as u32,
                    p4_v1::timer_interrupts(),
                    idle.wrapping_sub(previous_idle),
                    power.speed().mhz(),
                    sensor.as_ref().and_then(Sensor::sample),
                );
                usb::send(port, &packet);
                previous_idle = idle;
                ticker.next().await;
            }
        })
        .await
}

#[embassy_executor::task]
async fn system(
    port: &'static Usb,
    boot: Boot,
    slot: Option<p4_runtime::psram::FutureSlot<512>>,
    probe: Option<Probe>,
    power: &'static Power,
) {
    let first = Instant::now() + Duration::from_millis(500);
    let dma = match probe {
        Some(probe) => SYSTEM.measure(probe.run(power)).await,
        None => Err("reserve"),
    };
    let report = SYSTEM.measure(async move {
        let mut ticks = 0u32;
        let mut deadline = first;
        let mut index = 0;
        let mut last = [0; 2];
        loop {
            // The reporting deadline doubles as the worker watchdog. Keep
            // reporting a missed tick, even if the USB host reconnects later.
            let next = with_deadline(deadline, TICKS.after(ticks)).await;
            // A pending value first noticed by the timeout poll is not proof
            // that the worker's cross-hart wake actually reached this task.
            let healthy = Instant::now() < deadline && next == Ok(ticks.wrapping_add(1));
            VERDICT.store(if healthy { GOOD } else { FAILED }, Ordering::Relaxed);
            Timer::at(deadline).await;
            deadline += Duration::from_secs(1);
            if !healthy {
                usb::report(port, format_args!("fail=core1:tick"));
                continue;
            }
            ticks = ticks.wrapping_add(1);
            if !RMT_OK.load(Ordering::Relaxed) {
                usb::report(port, format_args!("fail=rmt:tx"));
                continue;
            }
            let (used, total) = memory::sram();
            let (sp, stack) = p4_runtime::stack_usage();
            let counters = [MONITOR.micros(), SYSTEM.micros()];
            let [start, mid, peak] = boot.rates;

            match index {
                0 if boot.rates != [90, 180, 360] => {
                    usb::report(port, format_args!("fail=dfs:{start}/{mid}/{peak}"))
                }
                0 => match boot.ram {
                    Ok(check) => usb::report(
                        port,
                        format_args!(
                            "dfs={start}/{mid}/{peak} psram={check} b={} mhz={} dma=1",
                            boot.reserved,
                            p4_v1::Memory::CLOCK_MHZ
                        ),
                    ),
                    Err(error) => usb::report(port, format_args!("fail=psram:{error}")),
                },
                1 => usb::report(
                    port,
                    format_args!(
                        "sram={used}/{total} sp={sp}/{stack} peak={} rmt=ok",
                        memory::stack_peak()
                    ),
                ),
                2 => match (boot.id, boot.sha_us) {
                    (Some(id), Some(us)) => usb::report(
                        port,
                        format_args!(
                            "jedec={id:06x} flash={}MiB sha256_us={us}",
                            1u32 << ((id & 255) - 20)
                        ),
                    ),
                    (None, _) => usb::report(port, format_args!("fail=flash-id")),
                    _ => usb::report(port, format_args!("fail=sha256")),
                },
                3 if !boot.aes => usb::report(port, format_args!("fail=aes")),
                3 if !boot.rng => usb::report(port, format_args!("fail=adc_rng")),
                3 => usb::report(
                    port,
                    format_args!(
                        "reset=0x{:02x} wdt={} adc_rng=ok aes=128/256",
                        boot.reset, boot.wdt
                    ),
                ),
                4 => match dma {
                    Ok(count) => usb::report(port, format_args!("dma=ok irq={count}")),
                    Err(err) => usb::report(port, format_args!("fail=dma:{err}")),
                },
                5 => {
                    let boot_ipi = p4_v1::ipi_interrupts(Hart::Boot);
                    let worker_ipi = p4_v1::ipi_interrupts(Hart::Worker);
                    usb::report(
                        port,
                        format_args!("core1=ok ticks={ticks} ipi={boot_ipi}/{worker_ipi}"),
                    );
                }
                7 => {
                    let [slow, mid, fast] = boot.psram_ms;
                    usb::report(port, format_args!("psram_ms={slow}/{mid}/{fast}"))
                }
                _ => usb::report(
                    port,
                    format_args!(
                        "poll_us={}/{} drop={}",
                        counters[0].wrapping_sub(last[0]),
                        counters[1].wrapping_sub(last[1]),
                        usb::dropped()
                    ),
                ),
            }
            last = counters;
            index = (index + 1) % if boot.psram_ms[2] != 0 { 8 } else { 7 };
        }
    });
    // Keep the heartbeat and watchdog in SRAM even if PSRAM failed to initialize.
    match slot {
        Some(slot) => slot.store(report).await,
        None => report.await,
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    usb::fault(u32::MAX, 0)
}
