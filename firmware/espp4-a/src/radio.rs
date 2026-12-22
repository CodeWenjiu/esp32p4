//! One SDHOST owner. Only a verified combo controller enables concurrent clients.
use crate::{ble, ble_boot, persistence, wifi};
use board::{
    Model,
    p4::{Entropy, SdioSlot1},
    smartarduino::P4DevKit,
};
use demo_ui::{bluetooth::Notice as Ble, wifi::Notice as Wifi};
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use firmware_common::psram::{FutureSlot, Psram};
use p4_runtime::{
    TaskTime,
    time::{Duration, Timer, with_timeout},
};
use p4_wifi::sdio::{RadioError, RxBuffer, WirelessHost};
use power_management::p4::Power;
use wireless::{
    aic8800::{
        boot::{
            U02c,
            combo::{BUNDLE_SIZE, Route, SdioConfig},
        },
        fullmac::Radio,
        mux,
    },
    provision::BleRequest,
};

pub static TIME: TaskTime = TaskTime::new();
static READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn ready() {
    READY.signal(());
}

struct Link {
    host: WirelessHost,
    entropy: Entropy,
    rx: &'static mut RxBuffer,
}

pub struct Resources {
    link: Link,
    wifi: Option<(wifi::Resources, U02c<'static>)>,
    workspace: &'static mut [u8],
    ble_host: FutureSlot<{ 32 * 1024 }>,
}

impl Resources {
    // The synchronous SDHOST reset and Wi-Fi image verification precede the executor.
    pub fn new(
        parts: impl Into<SdioSlot1>,
        entropy: Entropy,
        sha: esp_hal::peripherals::SHA<'static>,
        psram: &mut Psram,
    ) -> Option<Self> {
        let host = WirelessHost::new(parts).ok()?;
        let rx = psram.reserve_slot::<RxBuffer>()?.write(RxBuffer::empty());
        Some(Self {
            link: Link { host, entropy, rx },
            wifi: wifi::Resources::new(sha, psram),
            // Boot borrows the image only until HCI is confirmed. Reuse the
            // reservation for the two clients instead of keeping a second copy.
            workspace: psram.reserve(BUNDLE_SIZE.max(mux::WORKSPACE_BYTES))?,
            ble_host: psram.reserve_future()?,
        })
    }
}

enum Mode {
    Inspect,
    Wifi,
    Ble(Option<SdioConfig>),
}

// Only race requests, never running drivers. After the startup window the
// UART stops polling and, without a saved profile, we simply wait for touch.
async fn choose(serial: &mut impl board::Console, auto: bool) -> Option<Mode> {
    let touch = async {
        match select(ble::wait_for_scan(), wifi::wait_for_scan()).await {
            Either::First(()) => Mode::Ble(None),
            Either::Second(()) => Mode::Wifi,
        }
    };
    let mut touch = core::pin::pin!(touch);
    let boot = with_timeout(Duration::from_secs(5), ble_boot::request(serial));
    match select(boot, touch.as_mut()).await {
        Either::Second(mode) => Some(mode),
        Either::First(Err(_)) if auto => Some(Mode::Wifi),
        Either::First(Err(_)) => Some(touch.await),
        Either::First(Ok(Some((BleRequest::Inspect, None)))) => Some(Mode::Inspect),
        Either::First(Ok(Some((BleRequest::Scan, config)))) => {
            ble::notify(Ble::AutoScanning).await;
            Some(Mode::Ble(config))
        }
        Either::First(Ok(_)) => None,
    }
}

#[embassy_executor::task]
pub async fn task(
    resources: Option<Resources>,
    mut serial: <P4DevKit as Model>::Console,
    power: &'static Power,
) {
    READY.wait().await;
    TIME.measure(async {
        let Some(Resources {
            link,
            wifi,
            workspace,
            ble_host,
        }) = resources
        else {
            defmt::error!("Radio: startup resources unavailable");
            wifi::notify(Wifi::Unavailable).await;
            return ble::notify(Ble::Unavailable).await;
        };
        if persistence::profile().is_some() {
            wifi::remembered(true).await;
        }
        let auto = wifi.as_ref().is_some_and(|(w, _)| w.can_reconnect());
        if wifi.is_none() {
            wifi::notify(Wifi::Unavailable).await;
        }
        let Link {
            mut host,
            mut entropy,
            rx,
        } = link;
        let (scan_ble, config) = match choose(&mut serial, auto).await {
            Some(Mode::Inspect) => {
                wifi::notify(Wifi::Diagnostic).await;
                ble::notify(Ble::Diagnostic).await;
                return ble_boot::inspect(host, rx).await;
            }
            Some(Mode::Wifi) => (false, None),
            Some(Mode::Ble(config)) => (true, config),
            None => {
                defmt::error!("BLE: UI accepts only scan or inspection; radio untouched");
                wifi::notify(Wifi::Unavailable).await;
                return ble::notify(Ble::Unavailable).await;
            }
        };
        let route = ble_boot::open(
            &mut host,
            rx,
            &mut serial,
            config,
            || workspace.first_chunk_mut(),
            scan_ble,
        )
        .await;
        match route {
            Some(Route::Bluetooth(mailbox)) => {
                let mut random = [0; 6];
                let random = entropy.fill(&mut [&mut random]).ok().map(|_| random);
                let result = mux::run(
                    mailbox,
                    workspace,
                    |ms| Timer::after_millis(ms.into()),
                    async move |station, controller| {
                        let network = async move {
                            let Some((wifi, _)) = wifi else {
                                return core::future::pending().await;
                            };
                            if scan_ble {
                                wifi::wait_for_scan().await;
                            }
                            match Radio::attach_with_coexistence(station).await {
                                Ok((radio, _)) => {
                                    wifi::run(radio, entropy, wifi, power, auto && !scan_ble).await
                                }
                                Err(err) => defmt::error!(
                                    "Wi-Fi: combo attach failed: {}",
                                    defmt::Debug2Format(&err)
                                ),
                            }
                        };
                        // Only virtual clients race. The physical transfer always
                        // completes before mux polls either client again.
                        let bluetooth = ble_host.store(ble::run(controller, random, scan_ble));
                        select(network, bluetooth).await;
                    },
                )
                .await;
                if let Err(err) = result {
                    defmt::error!("Radio: shared SDIO stopped: {}", defmt::Debug2Format(&err));
                }
                ble::notify(Ble::Failed).await;
            }
            Some(other) => {
                ble::notify(Ble::NotEnabled).await;
                let Some((wifi, images)) = wifi else { return };
                if scan_ble {
                    wifi::wait_for_scan().await;
                }
                let boot = match other {
                    Route::Idle(channel) => channel.boot_idle(images, |_| {}).await,
                    Route::Wifi(channel) => {
                        Radio::attach(channel).await.map_err(RadioError::Protocol)
                    }
                    Route::Bluetooth(_) => unreachable!(),
                };
                match boot {
                    Ok((radio, _)) => {
                        wifi::run(radio, entropy, wifi, power, auto && !scan_ble).await
                    }
                    Err(err) => {
                        defmt::error!("Wi-Fi: radio boot failed: {}", defmt::Debug2Format(&err))
                    }
                }
            }
            None => ble::notify(Ble::Unavailable).await,
        }
        wifi::notify(Wifi::Unavailable).await;
    })
    .await
}
