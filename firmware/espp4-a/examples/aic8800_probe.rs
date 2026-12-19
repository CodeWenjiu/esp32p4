//! Verify SDIO and sample V3 status. Only query the ROM on a fresh BOOT press.
#![no_std]
#![no_main]

use board::{
    Board, Button, Model,
    smartarduino::{
        P4DevKit,
        sdio::{
            Progress, WirelessHost,
            link::{Event, Speed},
        },
    },
};
use firmware_common::runtime;

#[esp_hal::main]
fn main() -> ! {
    let parts = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(parts.network) {
        Ok(host) => host,
        Err(err) => {
            defmt::error!("AIC: SDHOST setup: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(parts.boot)
        }
    };
    runtime::run(parts.runtime, |spawner, timers| {
        spawner.spawn(probe(host, timers, parts.boot).expect("probe already spawned"));
    })
}

#[embassy_executor::task]
async fn probe(
    mut host: WirelessHost,
    timers: runtime::Timers,
    mut button: <P4DevKit as Model>::Button,
) {
    let (mut delay, timeout) = timers.into_one_shots();
    defmt::info!("AIC: async SDIO slot 1, 400 kHz, 1-bit");
    let mut device = match host
        .init_aic8800(&mut delay, timeout, Speed::High, progress)
        .await
    {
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
    let status = match device.read_status().await {
        Ok(status) => status,
        Err(err) => {
            defmt::error!("AIC: F1 status read failed: {}", defmt::Debug2Format(&err));
            return;
        }
    };
    defmt::info!(
        "AIC: V3 status pending={=u8:#04x} Q1={=u8:#04x} misc={=u8:#04x} data_credits={=u8} soft_irq={=bool} other_irq={=bool}",
        status.pending,
        status.q1,
        status.misc,
        status.data_credits(),
        status.is_soft_irq_pending(),
        status.has_other_irq()
    );
    if !device.link().multi_block || !status.is_idle_for_identity() {
        defmt::info!("AIC: skipping ROM query (no block mode or F1 not idle)");
        return;
    }

    defmt::info!("AIC: press BOOT to query ROM identity via F1 FIFO");
    button.wait_for_release().await;
    button.wait_for_press().await;
    match device.identify(&mut delay).await {
        Ok(id) => defmt::info!(
            "AIC: identity chip_word={=u32:#010x} sub_word={=u32:#010x}",
            id.chip_word,
            id.sub_word
        ),
        Err(err) => defmt::error!("AIC: identity failed: {}", defmt::Debug2Format(&err)),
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
