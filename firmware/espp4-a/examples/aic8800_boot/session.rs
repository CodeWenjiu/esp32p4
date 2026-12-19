//! Station policy for the example. Only a provisioned WPA2 target may reconnect.
use super::{Provisioning, ipv4};
use board::{
    Button,
    smartarduino::sdio::{Channel, TransferError},
};
use static_cell::ConstStaticCell;
use wireless::aic8800::{
    AuthenticationError,
    fullmac::{Error, Info, Radio},
    sta::{AccessPoint, Station},
};
use wireless::station::Reconnect;
use zeroize::Zeroizing;

const BACKOFF_MS: &[u32] = &[1000, 2000, 4000, 8000, 16000];
const RESCAN_MS: u32 = 60_000;
const DISCOVERY_RETRIES_MS: [u32; 2] = [250, 500];

/// No target means scan only. A provisioned target never falls back to open.
pub enum Target<'a> {
    Open {
        ssid: &'static [u8],
        bssid: [u8; 6],
    },
    Wpa2 {
        ssid: &'a [u8],
        pmk: &'a [u8; 32],
        mode: ipv4::Mode<'a>,
    },
}

impl Target<'_> {
    pub fn open_test() -> Option<Self> {
        let ssid = option_env!("ESPP4_TEST_OPEN_SSID")?.as_bytes();
        let mut parts = option_env!("ESPP4_TEST_OPEN_BSSID")?.split(':');
        let mut bssid = [0; 6];
        for byte in &mut bssid {
            let part = parts.next()?;
            if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            *byte = u8::from_str_radix(part, 16).ok()?;
        }
        if parts.next().is_some()
            || !(1..=32).contains(&ssid.len())
            || bssid == [0; 6]
            || bssid[0] & 1 != 0
        {
            return None;
        }
        Some(Self::Open { ssid, bssid })
    }

    async fn join(
        &self,
        station: Station<'_, Channel<'_>>,
        ap: &AccessPoint,
        input: &mut Provisioning,
        button: &mut impl Button,
        storage: &mut ipv4::Buffers,
    ) -> Option<ipv4::Outcome> {
        let mut snonce = Zeroizing::new([0; 32]);
        let Some((seed, cookie)) = input.session_random(&mut snonce) else {
            defmt::error!("AIC: TRNG unavailable");
            return None;
        };
        let result = match self {
            Self::Wpa2 { pmk, .. } => {
                defmt::info!(
                    "AIC: joining WPA2-PSK/CCMP AP at {} MHz, RSSI={}",
                    ap.frequency(),
                    ap.rssi()
                );
                station.connect_wpa2(ap, pmk, &snonce).await
            }
            Self::Open { .. } => {
                defmt::info!("AIC: press BOOT to join the configured open test AP");
                button.wait_for_release().await;
                button.wait_for_press().await;
                station.connect_open(ap).await
            }
        };
        drop(snonce);
        let link = match result {
            Ok(link) => link,
            Err(e) => return Some(ipv4::Outcome::Ended(ipv4::Exit::Link(e), false)),
        };
        if matches!(self, Self::Wpa2 { .. }) {
            defmt::info!("AIC: WPA2 keys installed, controlled port open");
        }
        let mode = match *self {
            Self::Wpa2 { mode, .. } => mode,
            Self::Open { .. } => ipv4::Mode::Normal,
        };
        Some(ipv4::run(link, seed, storage, mode, cookie).await)
    }
}

#[derive(Default)]
struct Scan {
    count: u32,
    ssid_seen: bool,
    selected: Option<AccessPoint>,
}

impl Scan {
    fn observe(&mut self, target: Option<&Target<'_>>, ap: AccessPoint) {
        self.count += 1;
        let Some(target) = target else { return };
        let ssid = match *target {
            Target::Open { ssid, .. } | Target::Wpa2 { ssid, .. } => ssid,
        };
        if ap.ssid() != ssid {
            return;
        }
        self.ssid_seen = true;
        let compatible = match *target {
            Target::Open { bssid, .. } => ap.is_open() && ap.bssid() == bssid,
            Target::Wpa2 { .. } => ap.supports_wpa2_psk(),
        };
        if compatible && self.selected.is_none_or(|prev| ap.rssi() > prev.rssi()) {
            self.selected = Some(ap);
        }
    }
}

// Retain only the terminal diagnostic, never a reference to the profile or radio.
pub enum Report {
    Scan(u32),
    NoMatchingAp,
    ScanFailed(Error<TransferError>),
    RestartFailed(Error<TransferError>),
    Ended(ipv4::Exit),
    Download(ipv4::DownloadReport),
}

impl Report {
    pub fn log(&self, info: &Info) {
        match self {
            Self::Scan(count) => defmt::info!(
                "AIC: passive scan complete, results={} lmac={=u32:#010x} boot={:?} stale_rx={} stale_bytes={}",
                count,
                info.lmac,
                info.boot_status,
                info.stale_rx,
                info.stale_bytes
            ),
            Self::NoMatchingAp => defmt::warn!("AIC: no matching AP with requested security"),
            Self::ScanFailed(e) => defmt::error!(
                "AIC: lmac={=u32:#010x} scan failed: {}",
                info.lmac,
                defmt::Debug2Format(e)
            ),
            Self::RestartFailed(e) => {
                defmt::error!("AIC: restart failed: {}", defmt::Debug2Format(e))
            }
            Self::Download(report) => report.log(),
            Self::Ended(exit) => match exit {
                ipv4::Exit::Link(e) => {
                    defmt::error!("AIC: session ended: {}", defmt::Debug2Format(e))
                }
                ipv4::Exit::Stack(e) => {
                    defmt::error!("IPv4: stack error: {}", defmt::Debug2Format(e))
                }
                ipv4::Exit::DhcpTimeout => defmt::error!("IPv4: DHCP timeout"),
                ipv4::Exit::TxBlocked => defmt::error!("AIC: TX credit timeout"),
            },
        }
    }
}

fn recoverable(exit: &ipv4::Exit) -> bool {
    matches!(
        exit,
        ipv4::Exit::DhcpTimeout
            | ipv4::Exit::TxBlocked
            | ipv4::Exit::Link(
                Error::Disconnected(_)
                    | Error::ConnectionLost(_)
                    | Error::Authentication(AuthenticationError::RekeyUnsupported)
            )
    )
}

/// Exercise F1 without selecting an AP or retrying a failed transport.
pub async fn check_timing(mut radio: Radio<Channel<'_>>) {
    const COLLECT_MS: [u16; 4] = [250, 500, 1000, 1500];
    let meter = radio.transport().rx_meter();
    meter.reset();
    let mut results = 0u32;
    let scan = async {
        let mut station = radio.scan(|_| results += 1).await?;
        for ms in COLLECT_MS {
            station = station.rescan_buffered(ms, |_| results += 1).await?;
        }
        Ok::<_, Error<TransferError>>(())
    }
    .await;
    let stats = meter.snapshot();
    defmt::info!(
        "AIC: SDIO timing results={} scan_blocks={} split_rx={} scan_max_blocks={}",
        results,
        stats.blocks,
        stats.split,
        stats.largest
    );
    match scan {
        Err(e) => defmt::error!("AIC: SDIO timing scan failed: {}", defmt::Debug2Format(&e)),
        Ok(()) if results == 0 || stats.split == 0 => {
            defmt::error!("AIC: inconclusive: need scan results and a multi-command RX aggregate")
        }
        Ok(()) => {
            defmt::info!("AIC: {} passive scans completed", COLLECT_MS.len() + 1);
            defmt::info!("AIC: SDIO timing verified");
        }
    }
}

pub async fn run(
    mut radio: Radio<Channel<'_>>,
    info: &Info,
    target: Option<Target<'_>>,
    input: &mut Provisioning,
    button: &mut impl Button,
) -> Option<Report> {
    static STORAGE: ConstStaticCell<ipv4::Buffers> = ConstStaticCell::new(ipv4::Buffers::new());
    let storage = STORAGE.take();
    let auto = matches!(
        target,
        Some(Target::Wpa2 {
            mode: ipv4::Mode::Normal,
            ..
        })
    );
    let mut retries = Reconnect::new(BACKOFF_MS, RESCAN_MS);
    loop {
        let mut results = Scan::default();
        let scan = radio.scan(|ap| results.observe(target.as_ref(), ap)).await;
        let ended = match scan {
            Err(e @ (Error::Disconnected(_) | Error::ConnectionLost(_))) => Report::ScanFailed(e),
            Err(e) => return Some(Report::ScanFailed(e)),
            Ok(mut station) => {
                let Some(target) = target.as_ref() else {
                    return Some(Report::Scan(results.count));
                };
                // Discovery can miss a beacon. Retry before the first association
                // only; diagnostics must never replace a failed link mid-test.
                if !auto && matches!(target, Target::Wpa2 { .. }) {
                    for delay in DISCOVERY_RETRIES_MS {
                        if results.selected.is_some() {
                            break;
                        }
                        defmt::warn!(
                            "AIC: scan miss, results={} ssid_seen={=bool}; rescanning in {} ms",
                            results.count,
                            results.ssid_seen,
                            delay
                        );
                        results = Scan::default();
                        station = match station
                            .rescan(delay, |ap| results.observe(Some(target), ap))
                            .await
                        {
                            Ok(station) => station,
                            Err(e) => return Some(Report::ScanFailed(e)),
                        };
                    }
                }
                defmt::info!(
                    "AIC: passive scan complete, results={} ssid_seen={=bool}",
                    results.count,
                    results.ssid_seen
                );
                if let Some(ap) = results.selected {
                    let (exit, stable) = match target
                        .join(station, &ap, input, button, storage)
                        .await?
                    {
                        ipv4::Outcome::Download(report) => return Some(Report::Download(report)),
                        ipv4::Outcome::Ended(exit, stable) => (exit, stable),
                    };
                    if !recoverable(&exit) {
                        return Some(Report::Ended(exit));
                    }
                    if stable {
                        retries.mark_stable();
                    }
                    Report::Ended(exit)
                } else {
                    Report::NoMatchingAp
                }
            }
        };
        // A diagnostic run measures a single association, never a replacement link.
        if !auto {
            return Some(ended);
        }
        let Some(delay_ms) = retries.next_delay_ms(matches!(ended, Report::NoMatchingAp)) else {
            defmt::warn!("AIC: reconnect budget exhausted");
            return Some(ended);
        };
        ended.log(info);
        defmt::warn!("AIC: reconnect in {} ms", delay_ms);
        radio.wait_ms(delay_ms).await;
        radio = match radio.restart().await {
            Ok(radio) => radio,
            Err(e) => return Some(Report::RestartFailed(e)),
        };
    }
}
