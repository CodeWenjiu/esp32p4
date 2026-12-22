//! Shared telemetry after the board has installed its console.
use esp_hal::flash::Flash;
use p4_system::{Monitor, Soc, System};

pub fn run(system: System, soc: Soc, dropped_log_frames: fn() -> u32) -> ! {
    match Flash::new(soc.flash, Default::default()) {
        Ok(flash) => defmt::info!("P4: flash {} B", flash.capacity()),
        Err(err) => defmt::warn!("Flash capacity unavailable: {}", defmt::Debug2Format(&err)),
    }
    system.run(soc.runtime, |ctx| {
        let mut monitor = ctx.monitor([]);
        if let Err(err) = monitor.enable_temperature(soc.tsens) {
            defmt::warn!("TSENS unavailable: {}", defmt::Debug2Format(&err));
        }
        ctx.spawner
            .spawn(report(monitor, dropped_log_frames).expect("monitor already running"));
    })
}

#[embassy_executor::task]
async fn report(mut monitor: Monitor, dropped_log_frames: fn() -> u32) {
    let memory = p4_system::memory();
    let mut sample = monitor.snapshot();
    loop {
        let (used, capacity) = (memory.stack_usage)();
        defmt::info!(
            "P4: {} ms, {} MHz, CPU {:?}%, die {:?} C, SRAM {} B, stack {}/{} B, log drops {}",
            sample.at_ms,
            sample.mhz,
            sample.cpu_percent,
            sample.celsius,
            memory.sram_capacity_bytes,
            used,
            capacity,
            dropped_log_frames()
        );
        sample = monitor.next_second().await;
    }
}
