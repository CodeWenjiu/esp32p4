//! Standalone system telemetry. Only the log sink assumes a particular pin.
#![no_std]
#![no_main]

use esp_hal::{Blocking, uart::UartTx};
use firmware_common as _;
use p4_system::{Monitor, System, take_p4_soc};
use static_cell::StaticCell;

#[esp_hal::main]
fn main() -> ! {
    let (system, p) = System::init(Default::default());
    let soc = take_p4_soc!(p);
    static TX: StaticCell<UartTx<'static, Blocking>> = StaticCell::new();
    let tx = UartTx::new(p.UART0, Default::default())
        .expect("UART0")
        .with_tx(p.GPIO37);
    esp_log::init(TX.init(tx));

    system.run(soc.runtime, |ctx| {
        let mut monitor = ctx.monitor([]);
        if let Err(err) = monitor.enable_temperature(soc.tsens) {
            defmt::warn!("TSENS unavailable: {}", defmt::Debug2Format(&err));
        }
        ctx.spawner
            .spawn(report(monitor).expect("monitor already running"));
    })
}

#[embassy_executor::task]
async fn report(mut monitor: Monitor) {
    let memory = p4_system::memory();
    let mut sample = monitor.snapshot();
    loop {
        let (used, capacity) = (memory.stack_usage)();
        defmt::info!(
            "P4: {} ms, {} MHz, CPU {:?}%, die {:?} C, SRAM {} B, stack {}/{} B",
            sample.at_ms,
            sample.mhz,
            sample.cpu_percent,
            sample.celsius,
            memory.sram_capacity_bytes,
            used,
            capacity
        );
        sample = monitor.next_second().await;
    }
}
