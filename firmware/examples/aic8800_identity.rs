//! Configure volatile V3 transport and query two chip identity words via the ROM.
#![no_std]
#![no_main]

use espp4_a::{Board, sdio::WirelessHost};
use firmware::runtime;

#[esp_hal::main]
fn main() -> ! {
    let board = Board::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(board.sdhost, board.wireless) {
        Ok(host) => host,
        Err(e) => {
            defmt::error!("AIC: SDHOST setup: {}", defmt::Debug2Format(&e));
            firmware::monitor_boot(board.boot)
        }
    };
    runtime::run(board.from_cpu_intr2, board.timg0, |spawner, timers| {
        spawner.spawn(identify(host, timers).expect("identity already spawned"));
    })
}

#[embassy_executor::task]
async fn identify(mut host: WirelessHost, timers: runtime::Timers) {
    let (mut delay, timeout) = timers.into_one_shots();
    let device = match host.init_aic8800(&mut delay, timeout, |_| {}).await {
        Ok(device) => device,
        Err(e) => {
            defmt::error!("AIC: link: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    defmt::info!("AIC: D40LN V3, querying chip identity over F1");
    match device.identify(&mut delay).await {
        Ok(id) => defmt::info!(
            "AIC: identity chip_word={=u32:#010x} sub_word={=u32:#010x}",
            id.chip_word,
            id.sub_word
        ),
        Err(e) => defmt::error!("AIC: identity failed: {}", defmt::Debug2Format(&e)),
    }
}
