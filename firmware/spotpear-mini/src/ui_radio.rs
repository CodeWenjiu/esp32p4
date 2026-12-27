//! One owner for the EXT transport. BLE takes one control step per network poll.
use super::{
    EVENTS, log,
    radio::{self, Error, Ext, Link},
};
use core::sync::atomic::{AtomicBool, Ordering};
use demo_ui::{
    Demo, Event, bluetooth as ble,
    wifi::{self, Network, Notice, Request, Security},
};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use p4_runtime::TaskTime;
use p4_v1::{Usb, micros};
use wireless::hosted::{rpc, scan};
use zeroize::{Zeroize, Zeroizing};

pub static TIME: TaskTime = TaskTime::new();

enum Command {
    Scan,
    Ble,
    Join(usize, usize),
}

// Each panel permits one outstanding request. A Wi-Fi request may queue behind BLE.
static COMMANDS: Channel<CriticalSectionRawMutex, Command, 2> = Channel::new();
// A disconnect may race a lease failure. It belongs only to the current link,
// never to the next scan or association.
static DISCONNECT: AtomicBool = AtomicBool::new(false);
static DERIVE: Signal<CriticalSectionRawMutex, (Network, usize)> = Signal::new();
static READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
// Never leave passwords or PMKs in a consumed channel slot. Ownership passes
// from the UI to hart 1, then back to the radio task via the two signals.
static SECRET: Mutex<CriticalSectionRawMutex, [u8; 63]> = Mutex::new([0; 63]);

pub fn bind(ui: &Demo) {
    wifi::bind(ui, |request| {
        let command = match request {
            Request::Scan => Command::Scan,
            Request::Join { index, password } => {
                SECRET.lock(|buf| buf[..password.len()].copy_from_slice(password));
                Command::Join(index, password.len())
            }
            Request::Disconnect => return DISCONNECT.store(true, Ordering::Relaxed),
            // This board never publishes a saved profile.
            Request::Forget | Request::Reconnect { .. } => return,
        };
        assert!(COMMANDS.try_send(command).is_ok());
    });
    ble::bind_scanner(ui, || assert!(COMMANDS.try_send(Command::Ble).is_ok()));
}

pub fn requested() -> bool {
    !COMMANDS.is_empty()
}

#[embassy_executor::task]
pub async fn derive() {
    loop {
        let (ap, len) = DERIVE.wait().await;
        let mut password = Zeroizing::new([0; 63]);
        SECRET.lock(|buf| {
            password.copy_from_slice(buf);
            buf.zeroize();
        });
        let mut key = Zeroizing::new([0; 32]);
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(
            &password[..len],
            &ap.ssid[..ap.len as usize],
            4096,
            &mut key[..],
        );
        password.zeroize();
        SECRET.lock(|buf| buf[..32].copy_from_slice(&key[..]));
        READY.signal(());
    }
}

async fn notify(notice: Notice) {
    EVENTS.send(Event::Wifi(notice)).await;
}

async fn scan_wifi(link: &mut Link, aps: &mut [Option<Network>]) -> Result<usize, Error> {
    aps.fill(None);
    let count = link.scan_count().await? as usize;
    let mut used = 0;
    // Fetch one at a time: a busy 2.4 GHz band can exceed one SDIO packet.
    for _ in 0..count.min(aps.len()) {
        let fields = link.call(rpc::RECORD, None).await?;
        let Ok(ap) = scan::AccessPoint::parse(rpc::Fields(fields.bytes(2)?)) else {
            continue;
        };
        if ap.ssid.is_empty() {
            continue;
        }
        let mut ssid = [0; 32];
        ssid[..ap.ssid.len()].copy_from_slice(ap.ssid);
        let network = Network {
            ssid,
            len: ap.ssid.len() as u8,
            bssid: ap.bssid,
            rssi: ap.rssi,
            security: match ap.security {
                scan::Security::Open => Security::Open,
                scan::Security::Wpa2 => Security::Wpa2,
                scan::Security::Unsupported => Security::Unsupported,
            },
        };
        aps[used] = Some(network);
        used += 1;
    }
    if count > aps.len() {
        link.call(rpc::CLEAR_LIST, None).await?;
    }
    for &ap in aps.iter().flatten() {
        notify(Notice::Found(ap)).await;
    }
    notify(Notice::Complete).await;
    Ok(used)
}

struct Station<'a> {
    link: &'a mut Link,
    port: &'a Usb,
    supports_ble: bool,
    devices: [Option<ble::Device>; ble::MAX_DEVICES],
    used: usize,
    publish: Option<usize>,
}

impl Station<'_> {
    async fn start_scan(&mut self) {
        if self.supports_ble {
            self.used = 0;
            self.link.scanner.start();
        } else {
            EVENTS
                .send(Event::Bluetooth(ble::Notice::Unavailable))
                .await;
        }
    }

    async fn pump(&mut self, out: Option<&mut [u8; 1514]>) -> Result<Option<usize>, Error> {
        let (len, scan) = self
            .link
            .pump(out, |ad| {
                let existing = self.devices[..self.used]
                    .iter_mut()
                    .flatten()
                    .find(|d| d.address == ad.address && d.random == ad.random);
                let device = match existing {
                    Some(device) => device,
                    None if self.used < ble::MAX_DEVICES => {
                        self.used += 1;
                        self.devices[self.used - 1].insert(ble::Device {
                            name: [0; 31],
                            len: 0,
                            address: ad.address,
                            random: ad.random,
                            rssi: ad.rssi,
                            connectable: false,
                        })
                    }
                    None => return,
                };
                device.rssi = ad.rssi;
                if !ad.name.is_empty() {
                    device.len = ad.name.len() as u8;
                    device.name[..ad.name.len()].copy_from_slice(ad.name);
                }
            })
            .await?;
        match scan {
            Some(Ok(_)) => {
                log(
                    self.port,
                    format_args!("BLE devices={} wifi={}", self.used, self.link.connected),
                );
                self.publish = Some(0);
            }
            Some(Err(e)) => {
                e.report(|args| log(self.port, args));
                EVENTS.send(Event::Bluetooth(ble::Notice::Failed)).await;
            }
            None => (),
        }
        // A full scan is larger than the UI mailbox. Never hold a received
        // Ethernet frame waiting for Slint to drain the list.
        if let Some(i) = self.publish {
            let device = self.devices[..self.used].get(i).copied().flatten();
            let notice = device.map_or(ble::Notice::Complete, ble::Notice::Found);
            if EVENTS.try_send(Event::Bluetooth(notice)).is_ok() {
                self.publish = device.map(|_| i + 1);
            }
        }
        Ok(len)
    }

    // Also finish a scan if the network runner exits in the middle of it.
    // No other control RPC can use the link until BLE teardown completes.
    async fn finish_scan(&mut self) -> Result<(), Error> {
        while self.link.scanner.active() || self.publish.is_some() {
            self.pump(None).await?;
        }
        Ok(())
    }
}

impl network::Device for Station<'_> {
    type Error = Error;
    fn mac(&self) -> [u8; 6] {
        self.link.mac()
    }
    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Error> {
        self.link.transmit(frame).await
    }
    async fn wait_ms(&mut self, ms: u32) {
        self.link.wait_ms(ms).await;
    }
    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Error> {
        // During DHCP/online the Wi-Fi panel only permits a disconnect,
        // which uses its own flag; only BLE requests enter the command queue.
        if !self.link.scanner.active()
            && self.publish.is_none()
            && let Ok(Command::Ble) = COMMANDS.try_receive()
        {
            self.start_scan().await;
        }
        let len = self.pump(Some(out)).await?;
        if !self.link.connected {
            return Err(Error::Disconnected);
        }
        Ok(len)
    }
}

async fn configure(link: &mut Link, ap: Network, len: usize) -> Result<(), Error> {
    let mut key = Zeroizing::new([0; 32]);
    let pmk = match (ap.security, len) {
        (Security::Open, 0) => None,
        (Security::Wpa2, 8..=63) => {
            DERIVE.signal((ap, len));
            READY.wait().await;
            SECRET.lock(|buf| {
                key.copy_from_slice(&buf[..32]);
                buf.zeroize();
            });
            Some(&*key)
        }
        _ => return Err(Error::Profile),
    };
    let station = rpc::Station {
        ssid: &ap.ssid[..ap.len as usize],
        bssid: Some(&ap.bssid),
        pmk,
    };
    link.call(rpc::CONFIG, Some(station)).await?;
    Ok(())
}

async fn online(
    station: &mut Station<'_>,
    seed: u64,
    storage: &mut network::Buffers,
    port: &Usb,
) -> Result<(), Error> {
    use network::State;
    DISCONNECT.store(false, Ordering::Relaxed);
    notify(Notice::Dhcp).await;
    network::run_with(
        station,
        seed,
        network::Config::Dhcp,
        storage,
        || network::Instant::from_micros(micros() as i64),
        async |net| {
            let mut previous = State::Configuring;
            loop {
                if DISCONNECT.load(Ordering::Relaxed) {
                    return;
                }
                let state = net.state();
                if state != previous {
                    match state {
                        State::Configuring => notify(Notice::Dhcp).await,
                        State::Online(ip) => {
                            log(port, format_args!("Wi-Fi DHCP ready"));
                            notify(Notice::Online(ip)).await;
                        }
                    }
                    previous = state;
                }
                net.wait_for_update(100).await;
            }
        },
    )
    .await
    .map_err(|e| match e {
        network::Exit::Link(e) => e,
        network::Exit::DhcpTimeout => Error::DhcpTimeout,
        _ => Error::Network,
    })
}

async fn session(
    host: p4_v1::sdhost::Host,
    seeds: Option<[u64; 2]>,
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
    port: &Usb,
) -> Result<(), Error> {
    let mut link = Link::new(host);
    let init = radio::probe(&mut link, |args| log(port, args)).await?;
    let mut station = Station {
        link: &mut link,
        port,
        supports_ble: init.ble(),
        devices: [None; ble::MAX_DEVICES],
        used: 0,
        publish: None,
    };
    let mut aps = [None; wifi::MAX_NETWORKS];
    let mut started = false;
    loop {
        match COMMANDS.receive().await {
            Command::Ble => {
                station.start_scan().await;
                station.finish_scan().await?;
            }
            Command::Scan if !init.wifi() => notify(Notice::Unavailable).await,
            Command::Scan => {
                if !started {
                    station.link.start_wifi().await?;
                    started = true;
                }
                let count = scan_wifi(station.link, &mut aps).await?;
                log(port, format_args!("Wi-Fi networks={count}"));
            }
            Command::Join(index, len) => {
                let seed = seeds.ok_or(Error::NoSeed)?[0] ^ micros();
                let ap = aps.get(index).copied().flatten().ok_or(Error::Profile)?;
                configure(station.link, ap, len).await?;
                match station.link.connect().await {
                    Ok(()) => (),
                    Err(e @ (Error::Disconnected | Error::Timeout | Error::Rpc(..))) => {
                        let cancel = !matches!(e, Error::Disconnected);
                        e.report(|args| log(port, args));
                        if cancel {
                            let _ = station.link.call(rpc::DISCONNECT, None).await;
                        }
                        notify(Notice::JoinFailed).await;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                let result = online(&mut station, seed, radio::init_buffers(buffers), port).await;
                let notice = match result {
                    Ok(()) => Notice::Disconnected,
                    Err(Error::DhcpTimeout) => Notice::DhcpTimeout,
                    Err(Error::Disconnected | Error::Network) => Notice::Lost,
                    Err(e) => return Err(e),
                };
                if station.link.connected {
                    station.finish_scan().await?;
                    if station.link.connected {
                        station.link.call(rpc::DISCONNECT, None).await?;
                    }
                }
                notify(notice).await;
                station.finish_scan().await?;
            }
        }
    }
}

#[embassy_executor::task]
pub async fn run(ext: Ext, port: &'static Usb) {
    let Ext {
        host,
        seeds,
        buffers,
        task,
    } = ext;
    if let Err(e) = TIME
        .measure(task.store(session(host, seeds, buffers, port)))
        .await
    {
        SECRET.lock(|buf| buf.zeroize());
        e.report(|args| log(port, args));
        notify(Notice::Unavailable).await;
        EVENTS.send(Event::Bluetooth(ble::Notice::Failed)).await;
    }
}
