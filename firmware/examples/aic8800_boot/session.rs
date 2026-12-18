//! Station policy for the example. Only a provisioned WPA2 target may reconnect.
use super::{Provisioning, ipv4};
use espp4_a::{
    BootButton,
    sdio::{Channel, TransferError},
};
use static_cell::ConstStaticCell;
use wireless::aic8800::{
    AuthenticationError,
    fullmac::{Error, Info, Radio},
    sta::{AccessPoint, Station},
};
use zeroize::Zeroizing;

const BACKOFF_MS: [u32; 5] = [1000, 2000, 4000, 8000, 16000];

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

    fn matches(&self, ap: &AccessPoint) -> bool {
        match *self {
            Self::Open { ssid, bssid } => ap.is_open() && ap.bssid() == bssid && ap.ssid() == ssid,
            Self::Wpa2 { ssid, .. } => ap.ssid() == ssid && ap.supports_wpa2_psk(),
        }
    }

    async fn join(
        &self,
        station: Station<'_, Channel<'_>>,
        ap: &AccessPoint,
        input: &mut Provisioning,
        button: &mut BootButton,
        storage: &mut network::Buffers,
    ) -> Option<(ipv4::Exit, bool)> {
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
            Err(e) => return Some((ipv4::Exit::Link(e), false)),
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

// Retain only the terminal diagnostic, never a reference to the profile or radio.
pub enum Report {
    Scan(u32),
    ScanFailed(Error<TransferError>),
    RestartFailed(Error<TransferError>),
    Ended(ipv4::Exit),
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
            Self::ScanFailed(e) => defmt::error!(
                "AIC: lmac={=u32:#010x} scan failed: {}",
                info.lmac,
                defmt::Debug2Format(e)
            ),
            Self::RestartFailed(e) => {
                defmt::error!("AIC: restart failed: {}", defmt::Debug2Format(e))
            }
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

pub async fn run(
    mut radio: Radio<Channel<'_>>,
    info: &Info,
    target: Option<Target<'_>>,
    input: &mut Provisioning,
    button: &mut BootButton,
) -> Option<Report> {
    static STORAGE: ConstStaticCell<network::Buffers> =
        ConstStaticCell::new(network::Buffers::new());
    let storage = STORAGE.take();
    let mut retries = 0;
    loop {
        let mut count = 0u32;
        let mut selected: Option<AccessPoint> = None;
        let station = match radio
            .scan(|ap| {
                count += 1;
                if target.as_ref().is_some_and(|t| t.matches(&ap))
                    && selected.is_none_or(|prev| ap.rssi() > prev.rssi())
                {
                    selected = Some(ap);
                }
            })
            .await
        {
            Ok(station) => station,
            Err(e) => return Some(Report::ScanFailed(e)),
        };
        let Some(target) = target.as_ref() else {
            return Some(Report::Scan(count));
        };
        defmt::info!("AIC: passive scan complete, results={}", count);
        let ended = if let Some(ap) = selected {
            let (exit, stable) = target.join(station, &ap, input, button, storage).await?;
            // A flapping link must not reset the budget on every lease.
            if stable {
                retries = 0;
            }
            if !recoverable(&exit) {
                return Some(Report::Ended(exit));
            }
            Some(Report::Ended(exit))
        } else {
            defmt::warn!("AIC: no matching AP with requested security");
            None
        };
        // A diagnostic run measures a single association, never a replacement link.
        if !matches!(
            target,
            Target::Wpa2 {
                mode: ipv4::Mode::Normal,
                ..
            }
        ) {
            return ended;
        }
        let Some(&delay_ms) = BACKOFF_MS.get(retries) else {
            return ended;
        };
        if let Some(report) = ended {
            report.log(info);
        }
        retries += 1;
        defmt::warn!(
            "AIC: reconnect {}/{} in {} ms",
            retries,
            BACKOFF_MS.len(),
            delay_ms
        );
        radio.wait_ms(delay_ms).await;
        radio = match radio.restart().await {
            Ok(radio) => radio,
            Err(e) => return Some(Report::RestartFailed(e)),
        };
    }
}
