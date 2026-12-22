//! Exclusive BLE central. Cold boot needs an explicit request and pinned bundle.
#![no_std]
#![no_main]

use bluetooth::{AddrKind, Address, BdAddr, Event};
#[path = "../src/ble_boot.rs"]
mod ble_boot;
use board::{Board, Model, p4::Entropy, smartarduino::P4DevKit};
use firmware_common as _;
use p4_runtime::{
    self as runtime,
    time::{Duration, with_timeout},
};
use p4_wifi::sdio::{RxBuffer, WirelessHost};
use static_cell::ConstStaticCell;
use wireless::{
    aic8800::boot::combo::{BUNDLE_SIZE, Route},
    provision::BleRequest,
};

static BUNDLE: ConstStaticCell<[u8; BUNDLE_SIZE]> = ConstStaticCell::new([0; BUNDLE_SIZE]);

static RX: ConstStaticCell<RxBuffer> = ConstStaticCell::new(RxBuffer::empty());

#[esp_hal::main]
fn main() -> ! {
    let board = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    let host = match WirelessHost::new(board.network) {
        Ok(host) => host,
        Err(err) => {
            defmt::error!("BLE: SDHOST setup: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(board.boot)
        }
    };
    runtime::run(board.soc.runtime, |spawner, timers| {
        runtime::start_time(spawner, timers.timer0);
        spawner.spawn(
            session(host, board.debug_rx, board.soc.entropy).expect("BLE task already spawned"),
        );
    })
}

#[embassy_executor::task]
async fn session(
    mut host: WirelessHost,
    mut serial: <P4DevKit as Model>::Console,
    mut entropy: Entropy,
) {
    let Ok(Some((operation, config))) =
        with_timeout(Duration::from_secs(5), ble_boot::request(&mut serial)).await
    else {
        defmt::error!("BLE: invalid request, timeout or UART error; radio untouched");
        return;
    };
    let target = match operation {
        BleRequest::Inspect => return ble_boot::inspect(host, RX.take()).await,
        BleRequest::Scan => None,
        BleRequest::Connect {
            random,
            mut address,
        } => {
            address.reverse();
            let kind = if random {
                AddrKind::RANDOM
            } else {
                AddrKind::PUBLIC
            };
            Some(Address::new(kind, BdAddr::new(address)))
        }
    };
    let mut random = [0; 6];
    if entropy.fill(&mut [&mut random]).is_err() {
        defmt::error!("BLE: no entropy for local address");
        return;
    }
    let Some(Route::Bluetooth(mailbox)) = ble_boot::open(
        &mut host,
        RX.take(),
        &mut serial,
        config,
        || Some(BUNDLE.take()),
        true,
    )
    .await
    else {
        return;
    };
    let result = bluetooth::run(mailbox, random, target, |event| match event {
        Event::Advertisement {
            address,
            rssi,
            connectable,
            ..
        } => {
            let kind = if address.kind == AddrKind::RANDOM {
                "random"
            } else {
                "public"
            };
            defmt::info!(
                "BLE: {}:{} RSSI={} connectable={}",
                kind,
                defmt::Display2Format(&address),
                rssi,
                connectable
            );
        }
        Event::Connected(address) => {
            defmt::info!("BLE: connected {}", defmt::Display2Format(&address))
        }
        // Device names are untrusted: never forward raw control characters to the terminal.
        Event::DeviceName(name) => defmt::info!("BLE: device name bytes={=[u8]:02x}", name),
        Event::Disconnected => defmt::info!("BLE: disconnected"),
    })
    .await;
    match result {
        Ok(()) if target.is_some() => defmt::info!("BLE: GATT read and disconnect complete"),
        Ok(()) => defmt::info!("BLE: scan complete"),
        Err(err) => defmt::error!("BLE: session: {}", defmt::Debug2Format(&err)),
    }
}
