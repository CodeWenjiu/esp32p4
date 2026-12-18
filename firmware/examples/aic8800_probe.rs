//! Verify the data lines with public CIS bytes, then sample V3 status without FIFO access.
#![no_std]
#![no_main]

use espp4_a::{
    Board,
    sdio::{Progress, WirelessHost, link::Event},
};
use firmware::runtime;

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
    runtime::run(board.from_cpu_intr2, board.timg0, |spawner, timers| {
        spawner.spawn(probe(host, timers).expect("probe already spawned"));
    })
}

#[embassy_executor::task]
async fn probe(mut host: WirelessHost, timers: runtime::Timers) {
    let (mut delay, timeout) = timers.into_one_shots();
    defmt::info!("AIC: async SDIO slot 1, 400 kHz, 1-bit");
    let mut device = match host.init_aic8800(&mut delay, timeout, progress).await {
        Ok(device) => device,
        Err(err) => {
            defmt::error!("AIC: {}", defmt::Debug2Format(&err));
            return;
        }
    };
    defmt::info!(
        "AIC: link verified, SMB={=bool}; F1 FIFO not tested",
        device.link().multi_block
    );
    match device.read_status().await {
        Ok(status) => defmt::info!(
            "AIC: V3 status pending={=u8:#04x} Q1={=u8:#04x} misc={=u8:#04x} data_credits={=u8} soft_irq={=bool} other_irq={=bool}",
            status.pending,
            status.q1,
            status.misc,
            status.data_credits(),
            status.is_soft_irq_pending(),
            status.has_other_irq()
        ),
        Err(err) => defmt::error!("AIC: F1 status read failed: {}", defmt::Debug2Format(&err)),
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
