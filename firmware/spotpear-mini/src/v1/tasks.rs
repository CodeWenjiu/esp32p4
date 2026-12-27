//! Cooperative Embassy tasks for the v1.3 heartbeat, diagnostics, and status LED.

use super::{BOOT_BUTTON, boot::Boot, dma_probe::Probe, radio, usb};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use embassy_time::{Duration, Instant, Ticker, Timer, with_deadline};
use firmware_spotpear_mini::{
    glow::{self, Glow},
    telemetry,
    ticks::Ticks,
};
use led::{Rgb, ws2812b};
use p4_runtime::{Hart, TaskTime};
use p4_v1::{Power, Sensor, Usb, Watchdog, memory, micros};

static MONITOR: TaskTime = TaskTime::new();
static SYSTEM: TaskTime = TaskTime::new();
static TICKS: Ticks = Ticks::new();

// Only the system task waits on TICKS. The animation consumes its verdict,
// never the worker's waker. A missing verdict must not leave a live-looking LED.
const GOOD: u8 = 1;
const FAILED: u8 = 2;
static VERDICT: AtomicU8 = AtomicU8::new(0);
static RMT_OK: AtomicBool = AtomicBool::new(false);

#[embassy_executor::task]
pub(super) async fn indicator(
    mut tx: p4_v1::rmt::Tx,
    mut gpio: p4_v1::Gpio,
    port: &'static Usb,
    mut ext: Option<radio::Ext>,
    spawner: embassy_executor::Spawner,
) {
    let mut trigger = radio::Trigger::default();
    let mut glow = Glow::default();
    let mut status = 0;
    let mut expires = Instant::now() + Duration::from_secs(1);
    let period = Duration::from_micros(1_000_000 / u64::from(glow::FPS));
    // Place frames halfway between the 250/500/1000 ms diagnostic deadlines.
    let mut at = Instant::now() + period / 2;
    let mut sent = false;
    loop {
        Timer::at(at).await;
        if ext.is_some()
            && trigger.requested(port)
            && let Some(mut ext) = ext.take()
        {
            ext.host.attach(&mut gpio, [18, 19, 14, 15, 16, 17]);
            spawner.spawn(radio::run(port, ext).expect("one radio"));
        }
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
            FAILED => Rgb::new(255, 0, 0),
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

#[embassy_executor::task]
pub(super) async fn worker_ticks() {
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
pub(super) async fn monitor(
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
pub(super) async fn system(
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
                    usb::report(port, format_args!("psram_ms={slow}/{mid}/{fast}"));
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
