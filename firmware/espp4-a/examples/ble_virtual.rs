//! BLE host on P4, both controllers on the PC. No SDHOST, AIC or radio access.
#![no_std]
#![no_main]

use bluetooth::{Address, Error, Event, trouble_host::prelude::Uuid};
use board::{
    Board,
    smartarduino::{DebugRx, P4DevKit},
};
#[path = "common/virtual_link.rs"]
mod virtual_link;
use firmware_common as _;
use p4_system::runtime::{run, start_time};
use p4_system::time::Duration;

#[esp_hal::main]
fn main() -> ! {
    let Board { soc, devices } = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    run(soc.runtime, |spawner, timers| {
        start_time(spawner, timers.timer0);
        spawner.spawn(session(devices.debug_rx).expect("virtual BLE task already spawned"));
    })
}

#[embassy_executor::task]
async fn session(serial: DebugRx) {
    let link = virtual_link::Link::new(serial);
    let target = Address::random([0xcd, 0xab, 0x56, 0x34, 0x12, 0xc2]);
    let mut stage = 0;
    defmt::info!("BV: virtual controller ready v1");
    let result = bluetooth::with_gatt_h4(
        link,
        [1, 2, 3, 4, 5, 6],
        target,
        Duration::from_secs(8),
        |event| match event {
            Event::Advertisement {
                address,
                connectable: true,
                ..
            } if address == target && stage == 0 => {
                stage = 1;
                defmt::info!("BV: found virtual peripheral");
            }
            Event::Advertisement { .. } => (),
            Event::Connected(peer) if peer == target && stage == 1 => {
                stage = 2;
                defmt::info!("BV: connected");
            }
            Event::Disconnected if stage == 2 => stage = 3,
            _ => stage = 255,
        },
        async |client| {
            let mut name = [0; 248];
            let n = bluetooth::device_name(client, &mut name).await?;
            if &name[..n] != b"P4 virtual sensor" {
                return Err(Error::NotFound);
            }
            defmt::info!("BV: GAP name verified");
            let services = client.services_by_uuid(&Uuid::new_short(0x180f)).await?;
            let service = services.first().ok_or(Error::NotFound)?;
            let level = client
                .characteristic_by_uuid::<u8>(service, &Uuid::new_short(0x2a19))
                .await?;
            let mut data = [0; 2];
            if client.read_characteristic(&level, &mut data).await? != 1 || data[0] != 73 {
                return Err(Error::NotFound);
            }
            let mut listener = client.subscribe(&level, false).await?;
            for expected in [72, 71] {
                let update = listener.next().await;
                if update.is_indication() || update.as_ref() != [expected] {
                    return Err(Error::NotFound);
                }
                defmt::info!("BV: battery notification {}%", expected);
            }
            client.unsubscribe(&level).await?;
            Ok(())
        },
    )
    .await;
    match result {
        Ok(()) if stage == 3 => defmt::info!("BV: virtual GATT and disconnect complete"),
        _ => defmt::error!(
            "BV: failed at stage {}: {}",
            stage,
            defmt::Debug2Format(&result)
        ),
    }
}
