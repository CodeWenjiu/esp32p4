//! One owner for the EXT transport. BLE takes one control step per network poll.
use super::{
    EVENTS, log,
    radio::{self, Error, Ext, Link},
    ui_https::Courses,
    ui_vault::Vault,
};
use core::sync::atomic::{AtomicBool, Ordering};
use demo_ui::{
    Demo, Event, bluetooth as ble,
    wifi::{self, Network, Notice, Request, Security},
};
use embassy_futures::select::select3;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, with_timeout};
use firmware_spotpear_mini::{
    clock::{
        Clock,
        sync::{self, SyncError},
    },
    profile::Profile,
    reconnect::Reconnect,
};
use p4_runtime::TaskTime;
use p4_v1::{Usb, micros};
use wireless::hosted::{rpc, scan};
use zeroize::{Zeroize, Zeroizing};

pub static TIME: TaskTime = TaskTime::new();

static CLOCK: Mutex<CriticalSectionRawMutex, Option<Clock>> = Mutex::new(None);
static CLOCK_ERROR: Mutex<CriticalSectionRawMutex, Option<SyncError>> = Mutex::new(None);
static CHOOSING: AtomicBool = AtomicBool::new(false);
static FORGET: AtomicBool = AtomicBool::new(false);
static EXPORT: AtomicBool = AtomicBool::new(false);
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

#[derive(Clone, Copy)]
enum Command {
    Scan,
    Ble,
    Join(usize, usize),
    Reconnect(usize),
    Auto,
}

// Separate mailboxes let manual Wi-Fi work preempt an automatic scan even
// if a BLE request arrived first. Each panel has one outstanding request.
static WIFI: Channel<CriticalSectionRawMutex, Command, 1> = Channel::new();
static BLE: Channel<CriticalSectionRawMutex, (), 1> = Channel::new();
// A disconnect may race a lease failure. It belongs only to the current link,
// never to the next scan or association.
static DISCONNECT: AtomicBool = AtomicBool::new(false);
static DERIVE: Signal<CriticalSectionRawMutex, (Network, usize)> = Signal::new();
static READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
// Never leave passwords or PMKs in a consumed channel slot. Ownership passes
// from the UI to hart 1, then back to the radio task via the two signals.
static SECRET: Mutex<CriticalSectionRawMutex, [u8; 63]> = Mutex::new([0; 63]);

#[derive(Clone, Copy)]
pub enum Mode {
    Standard,
    Local,
}

pub fn bind(ui: &Demo, mode: Mode) {
    wifi::bind_mini(ui, |request| {
        let command = match request {
            Request::Scan => Command::Scan,
            Request::Join { index, password } => {
                SECRET.lock(|buf| buf[..password.len()].copy_from_slice(password));
                Command::Join(index, password.len())
            }
            Request::Disconnect => {
                DISCONNECT.store(true, Ordering::Relaxed);
                CHANGED.signal(());
                return;
            }
            Request::Reconnect { index } => Command::Reconnect(index),
            Request::Export => return EXPORT.store(true, Ordering::Relaxed),
            Request::Forget => {
                FORGET.store(true, Ordering::Relaxed);
                CHANGED.signal(());
                return;
            }
        };
        assert!(WIFI.try_send(command).is_ok());
    });
    if matches!(mode, Mode::Local) {
        wifi::set_local_setup(ui);
    }
    ble::bind_scanner(ui, || assert!(BLE.try_send(()).is_ok()));
}

pub struct Radio {
    pub ext: Ext,
    pub vault: Option<Vault>,
    pub scratch: &'static mut [u8],
}

impl Radio {
    pub fn mode(&self) -> Mode {
        match &self.vault {
            Some(Vault::Local(_)) => Mode::Local,
            _ => Mode::Standard,
        }
    }

    pub fn requested(&self) -> bool {
        self.vault.as_ref().and_then(Vault::saved).is_some() || !WIFI.is_empty() || !BLE.is_empty()
    }
}

pub fn clock() -> Option<Clock> {
    CLOCK.lock(|clock| *clock)
}

pub fn clock_message() -> &'static str {
    CLOCK_ERROR.lock(|error| error.map_or("等待网络校时", SyncError::label))
}

pub fn clock_state(now_ms: u64) -> &'static str {
    if clock().and_then(|clock| clock.unix_ms(now_ms)).is_some() {
        return "ok";
    }
    CLOCK_ERROR.lock(|error| match error {
        None => "waiting",
        Some(SyncError::Dns(_)) => "dns-failed",
        Some(SyncError::Ntp(network::ntp::NtpError::NoReply)) => "no-reply",
        Some(SyncError::Ntp(_)) => "failed",
        Some(SyncError::Date) => "bad-date",
    })
}

pub struct Connection {
    pub local: Option<(u32, u32)>,
    pub online: bool,
    pub can_provision: bool,
}

pub fn update(ui: &Demo, now: u64) -> Connection {
    use slint::ComponentHandle;
    let choosing = wifi::choosing(ui);
    if CHOOSING.swap(choosing, Ordering::Relaxed) != choosing {
        CHANGED.signal(());
    }
    let local = clock().and_then(|c| c.local(now));
    wifi::set_time(ui, local.map(|(_, s)| s));
    let wifi = ui.global::<demo_ui::Wifi>();
    Connection {
        local,
        online: wifi.get_phase() == demo_ui::WifiPhase::Online && wifi.get_secure(),
        can_provision: wifi.get_can_export()
            && wifi.get_export_state() != demo_ui::WifiExport::Sending,
    }
}

pub fn headless() {
    CHOOSING.store(false, Ordering::Relaxed);
    CHANGED.signal(());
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

// Manual results are stable until the next manual scan. Automatic scans
// stream through the entire C6 list, keeping only the strongest matching AP.
async fn scan_wifi(
    link: &mut Link,
    client: &mut Client,
    mut manual: Option<&mut [Option<Network>]>,
) -> Result<Option<Network>, Error> {
    if let Some(aps) = &mut manual {
        aps.fill(None);
    }
    let count = u16::try_from(link.scan_count().await?).map_err(|_| Error::Card)?;
    let mut used = 0;
    let mut best: Option<Network> = None;
    for _ in 0..count {
        if manual.as_ref().is_some_and(|aps| used == aps.len())
            || (manual.is_none() && !WIFI.is_empty())
        {
            link.call(rpc::CLEAR_LIST, None).await?;
            break;
        }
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
        if let Some(aps) = &mut manual {
            aps[used] = Some(network);
            used += 1;
        }
        if best.is_none_or(|old| network.rssi > old.rssi) && client.key(&network).is_some() {
            best = Some(network);
        }
    }
    Ok(best)
}

struct Station<'a> {
    link: &'a mut Link,
    port: &'a Usb,
    streaming: bool,
    report_at: u64,
    supports_ble: bool,
    devices: [Option<ble::Device>; ble::MAX_DEVICES],
    used: usize,
    publish: Option<usize>,
}

impl Station<'_> {
    // A timeout may happen before the command even leaves the P4. Keep the
    // radio usable but do not report a successful disconnect without evidence.
    async fn disconnect(&mut self) -> Result<bool, Error> {
        for _ in 0..2 {
            match self.link.call(rpc::DISCONNECT, None).await {
                Ok(_) | Err(Error::Disconnected) => {
                    self.link.connected = false;
                    return Ok(true);
                }
                Err(e @ (Error::Rpc(..) | Error::Timeout)) => {
                    e.report(|args| log(self.port, args));
                    if !self.link.connected {
                        return Ok(true);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }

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
        let tick = now();
        if tick >= self.report_at {
            self.report_at = tick + 30_000;
            log(
                self.port,
                format_args!(
                    "ext stream={} max-batch={} tx={}",
                    u8::from(self.streaming),
                    self.link.receiver.largest_batch(),
                    self.link.sent
                ),
            );
        }
        // During DHCP/online the Wi-Fi panel only permits a disconnect,
        // which uses its own flag; only BLE requests enter the command queue.
        if !self.link.scanner.active() && self.publish.is_none() && BLE.try_receive().is_ok() {
            self.start_scan().await;
        }
        let len = self.pump(Some(out)).await?;
        if !self.link.connected {
            return Err(Error::Disconnected);
        }
        Ok(len)
    }
}

fn now() -> u64 {
    micros() / 1000
}

fn ssid(ap: &Network) -> &[u8] {
    &ap.ssid[..ap.len as usize]
}

struct Client {
    vault: Option<Vault>,
    saved: Option<Profile>,
    retry: Reconnect,
}

impl Client {
    fn new(mut vault: Option<Vault>) -> Self {
        // Fail closed if the ROM service is unavailable or ignores the SSID.
        if let Some(keys) = &mut vault {
            let a = keys.wifi_key(b"test A");
            let b = keys.wifi_key(b"test B");
            if a.is_none() || b.is_none() || a == b {
                vault = None;
            }
        }
        let saved = vault.as_ref().and_then(Vault::saved).map(Profile::sealed);
        Self {
            vault,
            retry: Reconnect::new(saved.is_some()),
            saved,
        }
    }

    fn forget_if_requested(&mut self) {
        if FORGET.swap(false, Ordering::Relaxed) {
            self.saved = None;
            self.retry.disable();
            EXPORT.store(false, Ordering::Relaxed);
        }
    }

    async fn next(&mut self) -> Command {
        loop {
            self.forget_if_requested();
            if DISCONNECT.swap(false, Ordering::Relaxed) {
                self.retry.disable();
                notify(Notice::Disconnected).await;
            }
            if let Ok(cmd) = WIFI.try_receive() {
                return cmd;
            }
            if BLE.try_receive().is_ok() {
                return Command::Ble;
            }
            let busy = CHOOSING.load(Ordering::Relaxed);
            let at = now();
            if self.retry.take_due(at, busy) {
                return Command::Auto;
            }
            let ready = select3(
                CHANGED.wait(),
                WIFI.ready_to_receive(),
                BLE.ready_to_receive(),
            );
            match self.retry.wait_ms(at, busy) {
                Some(ms) => {
                    let _ = with_timeout(Duration::from_millis(ms), ready).await;
                }
                None => {
                    ready.await;
                }
            }
        }
    }

    fn key(&mut self, ap: &Network) -> Option<Zeroizing<[u8; 32]>> {
        if ap.security != Security::Wpa2 {
            return None;
        }
        self.saved
            .as_ref()?
            .open(ssid(ap), |name| self.vault.as_mut()?.wifi_key(name))
    }

    async fn configure(
        &mut self,
        link: &mut Link,
        ap: Network,
        password_len: Option<usize>,
    ) -> Result<Option<Profile>, Error> {
        let pmk = match (ap.security, password_len) {
            (Security::Open, Some(0)) => None,
            (Security::Wpa2, Some(len @ 8..=63)) => {
                DERIVE.signal((ap, len));
                READY.wait().await;
                let mut key = Zeroizing::new([0; 32]);
                SECRET.lock(|buf| {
                    key.copy_from_slice(&buf[..32]);
                    buf.zeroize();
                });
                Some(key)
            }
            (Security::Wpa2, None) => Some(self.key(&ap).ok_or(Error::Profile)?),
            _ => return Err(Error::Profile),
        };
        link.call(
            rpc::CONFIG,
            Some(rpc::Station {
                ssid: ssid(&ap),
                bssid: Some(&ap.bssid),
                pmk: pmk.as_deref(),
            }),
        )
        .await?;
        // Never overwrite a known-good credential on a failed association.
        Ok(pmk.and_then(|key| {
            let wrapping = self.vault.as_mut().and_then(|h| h.wifi_key(ssid(&ap)));
            Profile::new(ssid(&ap), key, wrapping)
        }))
    }

    async fn monitor(
        &mut self,
        net: &network::Network<'_>,
        mut candidate: Option<Profile>,
        port: &Usb,
        usb_export: bool,
    ) {
        use network::State;
        let protected = candidate.is_some();
        let mut previous = State::Configuring;
        loop {
            self.forget_if_requested();
            if DISCONNECT.load(Ordering::Relaxed) {
                return;
            }
            let state = net.state();
            if state != previous {
                match state {
                    State::Configuring => {
                        self.retry.lease_lost(now());
                        notify(Notice::Dhcp).await;
                    }
                    State::Online(ip) => {
                        log(port, format_args!("Wi-Fi DHCP ready"));
                        if let Some(profile) = candidate.take() {
                            self.saved = Some(profile);
                            notify(Notice::Remembered(true)).await;
                        }
                        if protected && self.saved.is_some() {
                            self.retry.online(now());
                        } else {
                            self.retry.disable();
                        }
                        notify(Notice::Online(ip)).await;
                        let export = usb_export
                            && protected
                            && self.saved.as_ref().and_then(Profile::export).is_some();
                        notify(Notice::Exportable(export)).await;
                    }
                }
                previous = state;
            }
            if EXPORT.swap(false, Ordering::Relaxed) {
                let sent = usb_export
                    && protected
                    && matches!(state, State::Online(_))
                    && self
                        .saved
                        .as_ref()
                        .and_then(Profile::export)
                        .is_some_and(|profile| {
                            let mut line = [0; 61];
                            line[..59].copy_from_slice(&profile.record());
                            line[59..].copy_from_slice(b"\r\n");
                            port.try_send(&line)
                        });
                notify(Notice::Exported(sent)).await;
            }
            net.wait_for_update(100).await;
        }
    }
}

// A time query may be pending for several seconds. Race only application
// futures, never SDIO transactions. A manual disconnect cancels the query.
async fn sync_clock(net: &network::Network<'_>, mut nonce: u64, port: &Usb) {
    loop {
        net.wait_online().await;
        CLOCK_ERROR.lock(|e| *e = None);
        let result = sync::sample(net, &mut nonce, now, |host, ip, error| {
            if let Some(ip) = ip {
                log(port, format_args!("NTP {ip} {error:?}"));
            } else {
                log(port, format_args!("NTP {host} {error:?}"));
            }
        })
        .await;
        let delay = match result {
            Ok(sample) => {
                CLOCK.lock(|clock| *clock = Some(sample));
                log(port, format_args!("NTP updated"));
                3_600_000
            }
            Err(error) if error.lease_changed() => continue,
            Err(error) => {
                // Keep an earlier sample until its own expiry, including when
                // an hourly refresh fails or the station changes networks.
                CLOCK_ERROR.lock(|e| *e = Some(error));
                60_000
            }
        };
        net.wait_for_update(delay).await;
    }
}

async fn online(
    station: &mut Station<'_>,
    seeds: [u64; 2],
    storage: &mut network::Buffers,
    client: &mut Client,
    courses: &mut Courses,
    candidate: Option<Profile>,
    port: &Usb,
) -> Result<(), Error> {
    notify(Notice::Dhcp).await;
    // Return the vault to the radio before any subsequent scan.
    let mut vault = client.vault.take();
    let usb_export = matches!(vault, Some(Vault::Hardware(_)));
    let result = network::run_with(
        station,
        seeds[0] ^ micros(),
        network::Config::Dhcp,
        storage,
        || network::Instant::from_micros(micros() as i64),
        async |net| {
            if candidate.is_some() {
                select3(
                    client.monitor(net, candidate, port, usb_export),
                    sync_clock(net, seeds[1] ^ micros(), port),
                    courses.run(net, vault.as_mut(), seeds, port),
                )
                .await;
            } else {
                client.monitor(net, None, port, false).await;
            }
        },
    )
    .await;
    client.vault = vault;
    courses.disconnect();
    result.map_err(|e| match e {
        network::Exit::Link(e) => e,
        network::Exit::DhcpTimeout => Error::DhcpTimeout,
        _ => Error::Network,
    })
}

async fn session(
    host: p4_v1::sdhost::Host,
    vault: Option<Vault>,
    seeds: Option<[u64; 2]>,
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
    scratch: &'static mut [u8],
    port: &Usb,
) -> Result<(), Error> {
    let mut client = Client::new(vault);
    let mut courses = Courses::new(scratch);
    if client.saved.is_some() {
        notify(Notice::Remembered(true)).await;
    }
    let mut link = Link::new(host);
    // The EXT can take longer than the P4 to power up. Only retry transient
    // startup faults, never a card identity or protocol mismatch.
    let mut attempts = 0;
    let init = loop {
        match radio::probe(&mut link, |args| log(port, args)).await {
            Ok(init) => break init,
            Err(e @ (Error::Bus(..) | Error::Timeout)) if attempts < 2 => {
                e.report(|args| log(port, args));
                embassy_time::Timer::after_millis(500 << attempts).await;
                attempts += 1;
            }
            Err(e) => return Err(e),
        }
    };
    let mut station = Station {
        link: &mut link,
        port,
        streaming: init.streaming,
        report_at: now() + 15_000,
        supports_ble: init.ble(),
        devices: [None; ble::MAX_DEVICES],
        used: 0,
        publish: None,
    };
    let mut aps = [None; wifi::MAX_NETWORKS];
    let mut started = false;
    loop {
        let command = client.next().await;
        if matches!(command, Command::Ble) {
            station.start_scan().await;
            station.finish_scan().await?;
            continue;
        }
        if !init.wifi() {
            client.retry.disable();
            notify(Notice::Unavailable).await;
            continue;
        }
        let auto = matches!(command, Command::Auto);
        if auto {
            notify(Notice::AutoScanning).await;
        }
        if !started {
            match station.link.start_wifi().await {
                Ok(()) => started = true,
                Err(e @ (Error::Rpc(..) | Error::Disconnected | Error::Timeout)) => {
                    e.report(|args| log(port, args));
                    client.retry.failed(now());
                    if !auto || WIFI.is_empty() {
                        notify(Notice::Lost).await;
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        let manual_ap = |index: usize| aps.get(index).copied().flatten().ok_or(Error::Profile);
        let (ap, password_len) = match command {
            Command::Scan | Command::Auto => {
                let list = (!auto).then_some(&mut aps[..]);
                let saved = match scan_wifi(station.link, &mut client, list).await {
                    Ok(saved) => saved,
                    Err(e @ (Error::Rpc(..) | Error::Disconnected | Error::Timeout)) => {
                        e.report(|args| log(port, args));
                        client.retry.failed(now());
                        if !auto || WIFI.is_empty() {
                            notify(Notice::Lost).await;
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                client.forget_if_requested();
                let saved = saved.filter(|_| client.saved.is_some());
                if !auto {
                    for &ap in aps.iter().flatten() {
                        notify(Notice::Found(ap)).await;
                    }
                    if let Some(ap) = saved
                        && let Some(index) = aps.iter().position(|row| *row == Some(ap))
                    {
                        notify(Notice::SavedIndex(index)).await;
                    }
                    notify(Notice::Complete).await;
                    continue;
                }
                if !WIFI.is_empty() || DISCONNECT.load(Ordering::Relaxed) {
                    client.retry.failed(now());
                    continue;
                }
                let Some(ap) = saved else {
                    client.retry.failed(now());
                    notify(Notice::Lost).await;
                    continue;
                };
                (ap, None)
            }
            Command::Join(index, len) => (manual_ap(index)?, Some(len)),
            Command::Reconnect(index) => (manual_ap(index)?, None),
            Command::Ble => unreachable!(),
        };
        let seeds = seeds.ok_or(Error::NoSeed)?;
        if password_len.is_none() {
            notify(Notice::Reconnecting(ap)).await;
        }
        DISCONNECT.store(false, Ordering::Relaxed);
        EXPORT.store(false, Ordering::Relaxed);
        let association = async {
            let candidate = client.configure(station.link, ap, password_len).await?;
            station.link.connect().await?;
            Ok(candidate)
        }
        .await;
        let candidate = match association {
            Ok(candidate) => candidate,
            Err(e @ (Error::Disconnected | Error::Timeout | Error::Rpc(..) | Error::Profile)) => {
                let cancel = !matches!(e, Error::Disconnected | Error::Profile);
                e.report(|args| log(port, args));
                if cancel {
                    station.disconnect().await?;
                }
                client.retry.failed(now());
                notify(Notice::JoinFailed).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        let result = online(
            &mut station,
            seeds,
            radio::init_buffers(buffers),
            &mut client,
            &mut courses,
            candidate,
            port,
        )
        .await;
        let mut notice = match result {
            Ok(()) => Notice::Disconnected,
            Err(Error::DhcpTimeout) => Notice::DhcpTimeout,
            Err(Error::Disconnected | Error::Network | Error::Timeout) => Notice::Lost,
            Err(e) => return Err(e),
        };
        station.finish_scan().await?;
        let disconnected = !station.link.connected || station.disconnect().await?;
        client.forget_if_requested();
        if DISCONNECT.swap(false, Ordering::Relaxed) {
            client.retry.disable();
            notice = Notice::Disconnected;
        } else {
            client.retry.failed(now());
        }
        notify(if disconnected {
            notice
        } else {
            Notice::DisconnectUnconfirmed
        })
        .await;
    }
}

#[embassy_executor::task]
pub async fn run(radio: Radio, port: &'static Usb) {
    let Radio {
        ext,
        vault,
        scratch,
    } = radio;
    let Ext {
        host,
        seeds,
        buffers,
        task,
    } = ext;
    if let Err(e) = TIME
        .measure(task.store(session(host, vault, seeds, buffers, scratch, port)))
        .await
    {
        SECRET.lock(|buf| buf.zeroize());
        e.report(|args| log(port, args));
        notify(Notice::Unavailable).await;
        EVENTS.send(Event::Bluetooth(ble::Notice::Failed)).await;
    }
}
