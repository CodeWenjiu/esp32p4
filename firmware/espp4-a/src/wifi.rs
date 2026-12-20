//! One owner of Slot 1 and the station. The UI never holds a radio handle.
use crate::{
    credentials::Vault,
    device::{EVENTS, RASTER_OR_TOUCH},
    persistence,
};
use board::p4::{Entropy, SdioSlot1};
use demo_ui::{
    Event,
    wifi::{MAX_NETWORKS, Network, Notice, Request, Security},
};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use firmware_common::psram::Psram;
use p4_runtime::{TaskTime, time::Delay};
use p4_wifi::{
    Wifi,
    aic8800::SessionAdapter,
    sdio::{Channel, RxBuffer, TransferError, WirelessHost, link},
};
use power_management::{Speed, p4::Power};
use wireless::aic8800::{
    boot::U02c,
    fullmac::{Error, Radio},
    sta::{AccessPoint, Station},
};
use zeroize::{Zeroize, Zeroizing};

type Transport<'a> = Channel<'a, Delay>;
type LinkError = Error<TransferError>;

pub static TIME: TaskTime = TaskTime::new();
// The UI permits one outstanding request. Never put a password in a copied
// event or a signal slot, which may retain its old contents after consumption.
static READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static COMMAND: Signal<CriticalSectionRawMutex, Command> = Signal::new();
static SECRET: Mutex<CriticalSectionRawMutex, [u8; 63]> = Mutex::new([0; 63]);

enum Command {
    Scan,
    Join { index: usize, len: usize },
    Reconnect { index: usize },
    Disconnect,
}

pub fn submit(request: Request<'_>) {
    COMMAND.signal(match request {
        Request::Scan => Command::Scan,
        Request::Join { index, password } => {
            SECRET.lock(|buf| buf[..password.len()].copy_from_slice(password));
            Command::Join {
                index,
                len: password.len(),
            }
        }
        Request::Reconnect { index } => Command::Reconnect { index },
        Request::Forget => return persistence::remember(None),
        Request::Disconnect => Command::Disconnect,
    });
}

pub fn ready() {
    READY.signal(());
}

pub async fn remembered(saved: bool) {
    notify(Notice::Remembered(saved)).await;
}

async fn notify(notice: Notice) {
    EVENTS.send(Event::Wifi(notice)).await;
}

pub struct Resources {
    host: WirelessHost,
    images: U02c<'static>,
    entropy: Entropy,
    vault: Option<Vault>,
    rx: &'static mut RxBuffer,
    ip: &'static mut network::Buffers,
}

impl Resources {
    // The synchronous SDHOST reset and image verification must precede the
    // executor. No commands reach the module until the first scan request.
    pub fn new(
        parts: impl Into<SdioSlot1>,
        entropy: Entropy,
        sha: esp_hal::peripherals::SHA<'static>,
        psram: &mut Psram,
    ) -> Option<Self> {
        let images = wireless::include_u02c!().ok()?;
        let host = WirelessHost::new(parts).ok()?;
        let rx = psram.reserve_slot::<RxBuffer>()?.write(RxBuffer::empty());
        let ip = psram
            .reserve_slot::<network::Buffers>()?
            .write(network::Buffers::new());
        Some(Self {
            host,
            images,
            entropy,
            vault: Vault::new(sha),
            rx,
            ip,
        })
    }
}

#[embassy_executor::task]
pub async fn task(resources: Option<Resources>, power: &'static Power) {
    TIME.measure(async {
        let Some(resources) = resources else {
            defmt::error!("Wi-Fi: startup resources unavailable");
            return notify(Notice::Unavailable).await;
        };
        READY.wait().await;
        let saved = persistence::profile().is_some();
        let auto = saved && resources.vault.is_some();
        if saved {
            remembered(true).await;
        }
        if auto {
            notify(Notice::AutoScanning).await;
        } else {
            wait_for_scan().await;
        }
        run(resources, power, auto).await;
        notify(Notice::Unavailable).await;
    })
    .await
}

async fn wait_for_scan() {
    // A disconnect can race a lost-link notification.
    while !matches!(COMMAND.wait().await, Command::Scan) {}
}

async fn run(resources: Resources, power: &Power, mut auto: bool) {
    let Resources {
        mut host,
        images,
        mut entropy,
        mut vault,
        rx,
        ip,
    } = resources;
    let mut client = Client {
        entropy: &mut entropy,
        vault: vault.as_mut(),
        ip,
        power,
    };
    let mut delay = Delay;
    let device = match host
        .init_aic8800(&mut delay, Delay, link::Speed::Standard, |_| {})
        .await
    {
        Ok(device) => device,
        Err(e) => {
            defmt::error!("Wi-Fi: SDIO setup failed: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    let (mut radio, _) = match device.boot(delay, rx, images, |_| {}).await {
        Ok(result) => result,
        Err(e) => {
            defmt::error!("Wi-Fi: radio boot failed: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    loop {
        let end = match session(&mut radio, &mut client, core::mem::take(&mut auto)).await {
            Ok(end) => end,
            Err(e) => {
                defmt::error!("Wi-Fi: radio stopped: {}", defmt::Debug2Format(&e));
                return;
            }
        };
        notify(end).await;
        wait_for_scan().await;
        // A consumed station must not be reused. Never restart a failed bus.
        radio = match radio.restart().await {
            Ok(next) => next,
            Err(e) => {
                defmt::error!("Wi-Fi: restart failed: {}", defmt::Debug2Format(&e));
                return;
            }
        };
    }
}

fn security(ap: &AccessPoint) -> Security {
    if ap.is_open() {
        Security::Open
    } else if ap.supports_wpa2_psk() {
        Security::Wpa2
    } else {
        Security::Unsupported
    }
}

// Keep the strongest beacon per (raw SSID, security), sorted by RSSI. Neither
// a duplicate nor an unrenderable name may redirect a tap to another network.
#[derive(Default)]
struct Results([Option<AccessPoint>; MAX_NETWORKS]);

impl Results {
    fn observe(&mut self, ap: AccessPoint) {
        if ap.ssid().iter().all(|&b| b == 0) {
            return;
        }
        if let Some(i) = self.0.iter().position(|p| {
            p.is_some_and(|old| old.ssid() == ap.ssid() && security(&old) == security(&ap))
        }) {
            if self.0[i].is_some_and(|old| old.rssi() >= ap.rssi()) {
                return;
            }
            self.0[i..].rotate_left(1);
            self.0[MAX_NETWORKS - 1] = None;
        }
        if let Some(i) = self
            .0
            .iter()
            .position(|p| p.is_none_or(|old| old.rssi() < ap.rssi()))
        {
            self.0[i..].rotate_right(1);
            self.0[i] = Some(ap);
        }
    }

    fn saved_index(&self, vault: Option<&mut Vault>) -> Option<usize> {
        let profile = persistence::profile()?;
        let vault = vault?;
        self.0.iter().flatten().position(|ap| {
            security(ap) == Security::Wpa2 && vault.open(ap.ssid(), profile).is_some()
        })
    }

    async fn publish(&self, saved: Option<usize>) {
        let mut count = 0;
        for ap in self.0.iter().flatten() {
            notify(Notice::Found(network_row(ap))).await;
            count += 1;
        }
        if let Some(index) = saved {
            notify(Notice::SavedIndex(index)).await;
        }
        defmt::info!("Wi-Fi: passive scan complete, networks={}", count);
        notify(Notice::Complete).await;
    }
}

fn network_row(ap: &AccessPoint) -> Network {
    let mut ssid = [0; 32];
    ssid[..ap.ssid().len()].copy_from_slice(ap.ssid());
    Network {
        ssid,
        len: ap.ssid().len() as u8,
        bssid: ap.bssid(),
        rssi: ap.rssi(),
        security: security(ap),
    }
}

struct Client<'a> {
    entropy: &'a mut Entropy,
    vault: Option<&'a mut Vault>,
    ip: &'a mut network::Buffers,
    power: &'a Power,
}

async fn session(
    radio: &mut Radio<Transport<'_>>,
    client: &mut Client<'_>,
    mut auto: bool,
) -> Result<Notice, LinkError> {
    let mut results = Results::default();
    let mut station = radio.scan(|ap| results.observe(ap)).await?;
    loop {
        let saved = results.saved_index(client.vault.as_deref_mut());
        let command = if core::mem::take(&mut auto)
            && let Some(index) = saved
        {
            Command::Reconnect { index }
        } else {
            results.publish(saved).await;
            COMMAND.wait().await
        };
        match command {
            Command::Scan => {
                results.0.fill(None);
                station = station.rescan(0, |ap| results.observe(ap)).await?;
            }
            Command::Join { index, len } => {
                let mut password = Zeroizing::new([0; 63]);
                SECRET.lock(|buf| {
                    password.copy_from_slice(buf);
                    buf.zeroize();
                });
                let Some(Some(ap)) = results.0.get(index) else {
                    return Ok(Notice::JoinFailed);
                };
                return join(station, ap, Some(&mut password[..len]), client).await;
            }
            Command::Reconnect { index } => {
                let Some(Some(ap)) = results.0.get(index) else {
                    return Ok(Notice::JoinFailed);
                };
                if saved != Some(index) {
                    return Ok(Notice::JoinFailed);
                }
                notify(Notice::Reconnecting(network_row(ap))).await;
                return join(station, ap, None, client).await;
            }
            Command::Disconnect => return Ok(Notice::Disconnected),
        }
    }
}

async fn join(
    station: Station<'_, Transport<'_>>,
    ap: &AccessPoint,
    password: Option<&mut [u8]>,
    client: &mut Client<'_>,
) -> Result<Notice, LinkError> {
    let Client {
        entropy,
        vault,
        ip,
        power,
    } = client;
    let mut seed = [0; 8];
    let mut nonce = Zeroizing::new([0; 32]);
    if entropy.fill(&mut [&mut seed, &mut nonce[..]]).is_err() {
        return Ok(Notice::JoinFailed);
    }
    let mut pending = None;
    let result = match (security(ap), password) {
        (Security::Wpa2, Some(password)) if (8..=63).contains(&password.len()) => {
            let mut pmk = Zeroizing::new([0; 32]);
            {
                // PBKDF2 is synchronous. Don't run it across a pending I2C read.
                let _permit = RASTER_OR_TOUCH.lock().await;
                let _boost = power.request_min_cpu(Speed::MAX);
                pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, ap.ssid(), 4096, &mut pmk[..]);
                password.zeroize();
            }
            pending = vault.as_mut().and_then(|vault| vault.seal(ap.ssid(), &pmk));
            station.connect_wpa2(ap, &pmk, &nonce).await
        }
        (Security::Wpa2, None) => {
            let Some(pmk) =
                persistence::profile().and_then(|profile| vault.as_mut()?.open(ap.ssid(), profile))
            else {
                return Ok(Notice::JoinFailed);
            };
            station.connect_wpa2(ap, &pmk, &nonce).await
        }
        (Security::Open, Some([])) => station.connect_open(ap).await,
        _ => return Ok(Notice::JoinFailed),
    };
    drop(nonce);
    let association = match result {
        Ok(link) => link,
        Err(
            Error::Authentication(_)
            | Error::Disconnected(_)
            | Error::ConnectionLost(_)
            | Error::Rejected(_, _)
            | Error::InvalidNetwork,
        ) => return Ok(Notice::JoinFailed),
        Err(e) => return Err(e),
    };
    notify(Notice::Dhcp).await;
    let wifi = Wifi::new(SessionAdapter::new(association));
    let end = wifi
        .run(u64::from_le_bytes(seed), ip, async |net| {
            let mut previous = network::State::Configuring;
            loop {
                if matches!(COMMAND.try_take(), Some(Command::Disconnect)) {
                    break;
                }
                let state = net.state();
                if state != previous {
                    notify(match state {
                        network::State::Online(addr) => {
                            // Neither bad credentials nor a DHCP timeout may evict a working profile.
                            if let Some(profile) = pending.take() {
                                persistence::remember(Some(profile));
                            }
                            Notice::Online(addr)
                        }
                        network::State::Configuring => Notice::Dhcp,
                    })
                    .await;
                    previous = state;
                }
                net.wait_for_update(100).await;
            }
        })
        .await;
    match end {
        Ok(()) => Ok(Notice::Disconnected),
        Err(network::Exit::DhcpTimeout) => Ok(Notice::DhcpTimeout),
        Err(
            network::Exit::Link(
                Error::Disconnected(_) | Error::ConnectionLost(_) | Error::Authentication(_),
            )
            | network::Exit::TxBlocked,
        ) => Ok(Notice::Lost),
        Err(network::Exit::Link(e)) => Err(e),
        Err(network::Exit::Stack(_)) => Ok(Notice::Lost),
    }
}
