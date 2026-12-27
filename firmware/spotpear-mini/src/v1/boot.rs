//! ECO1 hardware initialization, boot self-tests, and executor startup.

use super::{BOOT_BUTTON, RGB_DATA, dma_probe::Probe, radio, tasks};
use p4_v1::{Startup, Usb, micros};
use power_management::Speed;
use static_cell::StaticCell;

pub(super) struct Boot {
    pub id: Option<u32>,
    pub sha_us: Option<u32>,
    pub aes: bool,
    pub rates: [u32; 3],
    pub psram_ms: [u32; 3],
    pub ram: Result<&'static str, &'static str>,
    pub reserved: usize,
    pub rng: bool,
    pub reset: u32,
    pub wdt: bool,
}

pub fn run(flash: bool) -> ! {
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
    let samples = startup.sample_adc(parts.adc);
    let rng = samples.is_some();
    let dma = startup.dma(parts.dma);
    let host = flash.then(|| startup.sdhost(parts.sdhost));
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
        if !flash && let Ok(memory) = &mut ram {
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
    let mut ext = None;
    let ram = ram.and_then(|memory| {
        let mut pool = memory.into_reservations();
        slot = Some(pool.reserve_future().ok_or("reserve")?);
        probe = Some(Probe::new(dma, &mut pool).ok_or("dma-reserve")?);
        if let Some(host) = host {
            ext = Some(radio::Ext::new(host, &mut pool, samples).ok_or("radio-reserve")?);
        }
        reserved = pool.reserved_bytes();
        Ok(if !flash { "32MiB/full" } else { "32MiB/pages" })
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
        worker.spawn(tasks::worker_ticks().expect("one worker"));
        spawner.spawn(tasks::monitor(port, watchdog, flash, sensor, power).expect("one monitor"));
        spawner.spawn(tasks::system(port, boot, slot, probe, power).expect("one system task"));
        spawner.spawn(tasks::indicator(tx, gpio, port, ext, spawner).expect("one RGB indicator"));
    })
}
