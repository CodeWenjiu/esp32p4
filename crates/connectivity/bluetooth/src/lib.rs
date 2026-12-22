//! Heap-free BLE central over an exclusive AIC mailbox or H4 link.
#![no_std]
#![forbid(unsafe_code)]

mod bridge;
pub mod interactive;

pub use bridge::{Controller as AicController, Error as TransportError, H4, with_controller};
pub use trouble_host;

use bt_hci::param::{FilterDuplicates, LeAdvEventKind, LeAdvReportsIter};
use core::cell::RefCell;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, signal::Signal};
use embassy_time::{Duration, Timer, with_timeout};
use trouble_host::prelude::*;
use wireless::aic8800::{fullmac, hci};

pub use trouble_host::prelude::{AddrKind, Address, BdAddr};

#[derive(Debug)]
pub enum Error<E> {
    Mailbox(hci::Error<E>),
    Host(BleHostError<bridge::Error>),
    Unsupported,
    InvalidLocalAddress,
    NotFound,
    Timeout,
    Stopped,
}

impl<E> From<BleHostError<bridge::Error>> for Error<E> {
    fn from(error: BleHostError<bridge::Error>) -> Self {
        Self::Host(error)
    }
}

#[derive(Debug)]
pub enum Event<'a> {
    Advertisement {
        address: Address,
        rssi: i8,
        connectable: bool,
        data: &'a [u8],
    },
    Connected(Address),
    DeviceName(&'a [u8]),
    Disconnected,
}

struct Reports<F> {
    emit: RefCell<F>,
    target: Option<Address>,
    seen: Signal<NoopRawMutex, ()>,
}

impl<F: FnMut(Event<'_>)> EventHandler for Reports<F> {
    fn on_adv_reports(&self, reports: LeAdvReportsIter<'_>) {
        for report in reports.map_while(Result::ok) {
            let address = Address::new(report.addr_kind, report.addr);
            let connectable = matches!(
                report.event_kind,
                LeAdvEventKind::AdvInd | LeAdvEventKind::AdvDirectInd
            );
            (self.emit.borrow_mut())(Event::Advertisement {
                address,
                rssi: report.rssi,
                connectable,
                data: report.data,
            });
            if connectable && self.target == Some(address) {
                self.seen.signal(());
            }
        }
    }
}

/// Scan passively for five seconds. Only a matching connectable advertisement
/// can start a connection. Read the GAP device name, then disconnect. `random`
/// is fresh board entropy, not the address of the remote device.
pub async fn run<T: fullmac::Transport>(
    mailbox: hci::Mailbox<T>,
    random: [u8; 6],
    target: Option<Address>,
    emit: impl FnMut(Event<'_>),
) -> Result<(), Error<T::Error>> {
    check_capabilities(&mailbox, target.is_some())?;
    with_controller(mailbox, async |controller| {
        central(
            controller,
            random,
            target,
            emit,
            Duration::from_secs(5),
            async |client, events| {
                let mut name = [0; 248];
                let n = device_name(client, &mut name).await?;
                (events.borrow_mut())(Event::DeviceName(&name[..n]));
                Ok(())
            },
        )
        .await
    })
    .await
    .map_err(Error::Mailbox)?
}

fn check_capabilities<T: fullmac::Transport>(
    mailbox: &hci::Mailbox<T>,
    connect: bool,
) -> Result<(), Error<T::Error>> {
    let le = mailbox.info().le.as_ref().ok_or(Error::Unsupported)?;
    // Trouble 0.8 uses the LE v1 buffer report for link credits. A shared
    // BR/EDR pool would leave the GATT client waiting with zero credits.
    if !le.supports_legacy_scan() || le.buffers.is_none() {
        return Err(Error::Unsupported);
    }
    if connect
        && (!le.supports_legacy_create_connection()
        || le.commands[26] & 0x20 == 0 // LE Create Connection Cancel
        || !matches!(le.buffers, Some(hci::LeBuffers::Dedicated { bytes: 27.., .. })))
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}

pub type Client<'a, C> = GattClient<'a, C, DefaultPacketPool, 4>;
pub type H4Controller<T> = ExternalController<bridge::Wire<T>, 2>;

/// Read the GAP Device Name as bytes, not necessarily trusted terminal text.
pub async fn device_name<C: Controller<Error = TransportError>>(
    client: &Client<'_, C>,
    name: &mut [u8; 248],
) -> Result<usize, BleHostError<TransportError>> {
    let gap = client.services_by_uuid(&Uuid::new_short(0x1800)).await?;
    let service = gap.first().ok_or(trouble_host::Error::NotFound)?;
    client
        .read_characteristic_by_uuid(service, &Uuid::new_short(0x2a00), name)
        .await
}

/// Scan for `target` and keep a single GATT client alive for the callback.
/// `timeout` covers MTU exchange and the callback, not discovery or cleanup.
/// Use this deadline rather than cancelling the outer future: even on timeout
/// the runner needs to complete the disconnect and the last mailbox transfer.
pub async fn with_gatt<T: fullmac::Transport>(
    mailbox: hci::Mailbox<T>,
    random: [u8; 6],
    target: Address,
    timeout: Duration,
    emit: impl FnMut(Event<'_>),
    app: impl AsyncFnOnce(&Client<'_, AicController<'_>>) -> Result<(), Error<T::Error>>,
) -> Result<(), Error<T::Error>> {
    check_capabilities(&mailbox, true)?;
    with_controller(mailbox, async |controller| {
        central(
            controller,
            random,
            Some(target),
            emit,
            timeout,
            async |client, _| app(client).await,
        )
        .await
    })
    .await
    .map_err(Error::Mailbox)?
}

/// Like [`with_gatt`] on a dedicated H4 controller without AIC framing. The
/// caller must supply a legacy LE controller with dedicated ACL buffers.
pub async fn with_gatt_h4<T: H4>(
    link: T,
    random: [u8; 6],
    target: Address,
    timeout: Duration,
    emit: impl FnMut(Event<'_>),
    app: impl AsyncFnOnce(&Client<'_, H4Controller<T>>) -> Result<(), Error<core::convert::Infallible>>,
) -> Result<(), Error<core::convert::Infallible>> {
    central(
        ExternalController::new(bridge::Wire(link)),
        random,
        Some(target),
        emit,
        timeout,
        async |client, _| app(client).await,
    )
    .await
}

fn local_address<E>(mut random: [u8; 6]) -> Result<Address, Error<E>> {
    random[5] |= 0xc0;
    if random == [0, 0, 0, 0, 0, 0xc0] || random == [0xff; 6] {
        return Err(Error::InvalidLocalAddress);
    }
    Ok(Address::random(random))
}

async fn scan<E, T: H4>(
    central: &mut Central<'_, H4Controller<T>, DefaultPacketPool>,
    seen: &Signal<NoopRawMutex, ()>,
) -> Result<bool, Error<E>> {
    let mut scanner = Scanner::new(central);
    let scan = scanner
        .scan(&ScanConfig {
            active: false,
            interval: Duration::from_millis(60),
            window: Duration::from_millis(30),
            filter_duplicates: FilterDuplicates::Enabled,
            ..Default::default()
        })
        .await?;
    let found = with_timeout(Duration::from_secs(5), seen.wait())
        .await
        .is_ok();
    scan.stop().await;
    Ok(found)
}

async fn connect<'a, E, T: H4>(
    central: &mut Central<'a, H4Controller<T>, DefaultPacketPool>,
    target: Address,
) -> Result<Connection<'a, DefaultPacketPool>, Error<E>> {
    let config = ConnectConfig {
        scan_config: ScanConfig {
            filter_accept_list: &[target],
            ..Default::default()
        },
        connect_params: Default::default(),
    };
    let Ok(connection) = with_timeout(Duration::from_secs(8), central.connect(&config)).await
    else {
        // Dropping connect requests LE Create Connection Cancel. Keep the
        // host runner alive to process its terminal event.
        Timer::after_millis(500).await;
        return Err(Error::Timeout);
    };
    Ok(connection?)
}

async fn central<E, T: H4, F: FnMut(Event<'_>)>(
    controller: H4Controller<T>,
    random: [u8; 6],
    target: Option<Address>,
    emit: F,
    timeout: Duration,
    app: impl AsyncFnOnce(&Client<'_, H4Controller<T>>, &RefCell<F>) -> Result<(), Error<E>>,
) -> Result<(), Error<E>> {
    let address = local_address(random)?;
    let reports = Reports {
        emit: RefCell::new(emit),
        target,
        seen: Signal::new(),
    };
    let mut resources = HostResources::<DefaultPacketPool, 1, 3>::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .build();
    let mut runner = stack.runner();
    let discover = async {
        let mut central = stack.central();
        let seen = scan(&mut central, &reports.seen).await?;
        let Some(target) = target else {
            return Ok(None);
        };
        if !seen {
            return Err(Error::NotFound);
        }
        connect(&mut central, target).await.map(Some)
    };
    let work = async {
        let Some(connection) = with_timeout(Duration::from_secs(20), discover)
            .await
            .map_err(|_| Error::Timeout)??
        else {
            return Ok(());
        };
        let peer = connection.peer_address();
        let disconnected = async {
            loop {
                if let ConnectionEvent::Disconnected { .. } = connection.next().await {
                    (reports.emit.borrow_mut())(Event::Disconnected);
                    break;
                }
            }
        };
        let mut disconnected = core::pin::pin!(disconnected);
        let result = with_timeout(timeout, async {
            if Some(peer) != target {
                return Err(Error::NotFound);
            }
            (reports.emit.borrow_mut())(Event::Connected(peer));
            let client = Client::new(&stack, &connection).await?;
            match select(client.task(), app(&client, &reports.emit)).await {
                Either::First(r) => {
                    r?;
                    Err(Error::Stopped)
                }
                Either::Second(r) => r,
            }
        });
        // Drain connection events even while subscribed. A remote disconnect
        // must interrupt a waiting listener, not wait out the application timer.
        let result = match select(disconnected.as_mut(), result).await {
            Either::First(()) => return Err(Error::Stopped),
            Either::Second(result) => result,
        };
        connection.disconnect();
        with_timeout(Duration::from_secs(5), disconnected)
            .await
            .map_err(|_| Error::Timeout)?;
        result.map_err(|_| Error::Timeout)?
    };
    match select(runner.run_with_handler(&reports), work).await {
        Either::First(r) => {
            r?;
            Err(Error::Stopped)
        }
        Either::Second(r) => r,
    }
}
