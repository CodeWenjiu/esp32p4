//! UI adapter. The radio task, not the page, owns the lifetime of a link.
use crate::device::EVENTS;
use bluetooth::{
    AddrKind,
    interactive::{self, Command, Update},
};

use demo_ui::{
    Event,
    bluetooth::{Device, MAX_DEVICES, Notice, Request},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use wireless::aic8800::{fullmac::Transport, hci::Mailbox};

static COMMAND: Signal<CriticalSectionRawMutex, Request> = Signal::new();

pub fn submit(request: Request) {
    COMMAND.signal(request);
}

pub async fn wait_for_scan() {
    while COMMAND.wait().await != Request::Scan {}
}

pub async fn notify(notice: Notice) {
    EVENTS.send(Event::Bluetooth(notice)).await;
}

async fn publish(update: Update) {
    notify(match update {
        Update::Found(peer) => {
            let mut address = peer.address.addr.into_inner();
            address.reverse();
            Notice::Found(Device {
                name: peer.name,
                len: peer.len,
                address,
                random: peer.address.kind == AddrKind::RANDOM,
                rssi: peer.rssi,
                connectable: peer.connectable,
            })
        }
        Update::Complete => {
            defmt::info!("BLE: scan complete");
            Notice::Complete
        }
        Update::Connected => Notice::Connected,
        Update::ConnectFailed => Notice::ConnectFailed,
        Update::Lost => Notice::Lost,
        Update::Disconnected => Notice::Disconnected,
    })
    .await;
}

pub async fn run<T: Transport<Error: core::fmt::Debug>>(
    mailbox: Mailbox<T>,
    random: Option<[u8; 6]>,
    scan: bool,
) {
    let Some(random) = random else {
        defmt::error!("BLE: no entropy for local address");
        notify(Notice::Unavailable).await;
        return core::future::pending().await;
    };
    if !scan {
        wait_for_scan().await;
    }
    submit(Request::Scan);
    let result = interactive::run::<MAX_DEVICES, _>(
        mailbox,
        random,
        async || match COMMAND.wait().await {
            Request::Scan => Command::Scan,
            Request::Connect(index) => Command::Connect(index),
            Request::Disconnect => Command::Disconnect,
        },
        publish,
    )
    .await;
    if let Err(err) = result {
        defmt::error!("BLE: session stopped: {}", defmt::Debug2Format(&err));
        // Capability and address checks precede any host traffic. Keep the
        // station running; a failed live mailbox instead ends the shared session.
        if matches!(
            err,
            bluetooth::Error::Unsupported | bluetooth::Error::InvalidLocalAddress
        ) {
            notify(Notice::Unavailable).await;
            core::future::pending::<()>().await;
        }
    }
}
