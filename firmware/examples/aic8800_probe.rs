//! Verify the AIC8800D40LN data lines using only public CIS bytes, never the FIFOs.
#![no_std]
#![no_main]

#[path = "async_probe/executor.rs"]
mod executor;

use esp_hal::{
    interrupt,
    timer::{
        OneShotTimer,
        timg::{Timer, TimerGroup},
    },
};
use espp4_a::{
    Board,
    sdio::{Progress, WirelessHost, link::Event},
};

#[esp_hal::main]
fn main() -> ! {
    let board = Board::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(board.sdhost, board.wireless) {
        Ok(host) => host,
        Err(err) => {
            defmt::error!("AIC: SDHOST setup: {}", defmt::Debug2Format(&err));
            firmware::monitor_boot(board.boot)
        }
    };
    let timers = TimerGroup::new(board.timg0);
    let spawner = executor::start(board.from_cpu_intr2);
    spawner.spawn(probe(host, timers.timer0, timers.timer1).expect("probe already spawned"));
    loop {
        interrupt::wait_for_interrupt();
    }
}

#[embassy_executor::task]
async fn probe(mut host: WirelessHost, delay: Timer<'static>, timeout: Timer<'static>) {
    let mut delay = OneShotTimer::new(delay).into_async();
    let timeout = OneShotTimer::new(timeout).into_async();
    defmt::info!("AIC: async SDIO slot 1, 400 kHz, 1-bit");
    match host.init_aic8800(&mut delay, timeout, progress).await {
        Ok(device) => defmt::info!(
            "AIC: link verified, SMB={=bool}; F1 FIFO not tested",
            device.link().multi_block
        ),
        Err(err) => defmt::error!("AIC: {}", defmt::Debug2Format(&err)),
    }
}

fn progress(event: Progress<'_>) {
    match event {
        Progress::FunctionReady(info) => match &info.enumeration {
            Some(card) => defmt::info!(
                "AIC: D40LN (c8a1:9085) RCA={=u16:#06x} F1 ready, block_size={=u16}",
                card.rca,
                info.block_size
            ),
            None => defmt::info!(
                "AIC: CMD5 timeout; resumed D40LN via CMD52, F1 ready, block_size={=u16}",
                info.block_size
            ),
        },
        Progress::Link(Event::Capabilities {
            revision,
            caps,
            speed,
            max_block,
            max_hz,
        }) => defmt::info!(
            "AIC: CCCR rev={=u8} caps={=u8:#04x} speed={=u8:#04x}; FUNCE F0 max_block={=u16}, default={=u32} kHz",
            revision,
            caps,
            speed,
            max_block,
            max_hz / 1000
        ),
        Progress::Link(Event::Verified(config)) => defmt::info!(
            "AIC: F0 CMD53 CIS x3 OK, {=u8}-bit {=u32} kHz",
            if config.four_bit { 4u8 } else { 1u8 },
            config.hz / 1000
        ),
    }
}
