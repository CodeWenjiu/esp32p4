use std::{num::NonZeroU32, path::PathBuf, time::Duration};

use clap::{Args, Subcommand};
use miette::{Result, ensure};
use wireless::provision::{self, Frame, SdioTiming};

use crate::diagnostics::radio::Check;

use super::{Action, Request, Source};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Reset and provision Wi-Fi on the running firmware, without flashing.
    Wifi(Credentials),
    /// Reset, provision Wi-Fi and check connectivity (default: board self-check).
    Net {
        #[command(flatten)]
        credentials: Credentials,
        #[command(flatten)]
        options: Network,
    },
    /// Reset into the installed BLE example or UI. Passive scan unless --inspect or --peer is set.
    Ble {
        #[command(flatten)]
        target: Diagnostic,
        /// Only connect to this exact public:AA:BB:CC:DD:EE:FF or random:... address.
        #[arg(long)]
        peer: Option<String>,
        /// Read the running firmware configuration without scanning or HCI commands.
        #[arg(long, conflicts_with_all = ["peer", "cold_combo", "sdio_coant_base"])]
        inspect: bool,
        /// Cold start only after a module power cycle. Supply the authorized combo-check directory (eight .h or eight .bin files).
        #[arg(long, requires = "sdio_coant_base")]
        cold_combo: Option<PathBuf>,
        /// Confirm SDIO COANT (mode 5, port 1, power 0x6f2f) and known post-patch settings base (0x...); never use a preflight guess.
        #[arg(long, requires = "cold_combo", value_parser = parse_settings_base)]
        sdio_coant_base: Option<u32>,
    },
    /// Reset into virtual BLE. With --app combo-virtual, also scan real Wi-Fi.
    BleVirtual(Diagnostic),
    /// Reset into the installed coprocessor diagnostic example without flashing.
    Coprocessor {
        #[command(flatten)]
        target: Diagnostic,
        /// Request a single passive channel survey on warm Wi-Fi firmware; no credentials.
        #[arg(long)]
        survey: bool,
    },
    /// Reset the P4 and run an SDIO diagnostic without provisioning Wi-Fi.
    Sdio {
        #[command(flatten)]
        target: Diagnostic,
        #[command(subcommand)]
        command: Sdio,
    },
}

impl Command {
    pub(super) fn request(self) -> Result<Request> {
        match self {
            Self::Wifi(credentials) => Request::wifi(credentials, None),
            Self::Net {
                credentials,
                options,
            } => Request::wifi(credentials, Some(options)),
            Self::Ble {
                target,
                peer,
                inspect,
                cold_combo,
                sdio_coant_base,
            } => {
                let frame = ble_frame(inspect, peer.as_deref(), sdio_coant_base)?;
                Ok(match cold_combo {
                    Some(dir) => {
                        Request::diagnostic(target, 65_000, Provision::BleCold(frame, dir))
                    }
                    None => Request::diagnostic(target, 35_000, Provision::Ble(frame)),
                })
            }
            Self::BleVirtual(target) => {
                Ok(Request::diagnostic(target, 35_000, Provision::BleVirtual))
            }
            Self::Coprocessor { target, survey } => {
                let ms = if survey { 20_000 } else { 10_000 };
                Ok(Request::diagnostic(
                    target,
                    ms,
                    Provision::Coprocessor { survey },
                ))
            }
            Self::Sdio { target, command } => {
                let (frame, ms) = match command {
                    Sdio::Reset => (provision::sdio_reset(), 15_000),
                    Sdio::Timing {
                        mhz,
                        phase,
                        divider,
                    } => {
                        let high = SdioTiming::HIGH_SPEED;
                        let phase = phase.unwrap_or(if mhz == high.mhz { high.phase } else { 0 });
                        let frame = SdioTiming {
                            mhz,
                            phase,
                            divider,
                        }
                        .encode()
                        .ok_or_else(|| {
                            miette::miette!(
                                "SDIO timing: 20 MHz phase 0 or 40 MHz phase 0–3; divider 2 or 4"
                            )
                        })?;
                        (frame, 30_000)
                    }
                };
                Ok(Request::diagnostic(target, ms, Provision::Sdio(frame)))
            }
        }
    }
}

#[derive(Args)]
pub(crate) struct Diagnostic {
    board: String,
    /// Application hosting the diagnostic (ble, ble-virtual, coprocessor, otherwise wifi).
    #[arg(long, global = true)]
    app: Option<String>,
    #[arg(long, global = true, conflicts_with_all = ["app", "release"])]
    elf: Option<PathBuf>,
    #[arg(long, global = true)]
    release: bool,
    #[arg(long, global = true)]
    capture_ms: Option<NonZeroU32>,
}

#[derive(Args)]
pub(crate) struct Credentials {
    #[command(flatten)]
    target: Diagnostic,
    #[arg(env = "WIFI_SSID", hide_env_values = true)]
    ssid: Option<String>,
    /// Visible in argv and shell history. Omit to prompt securely.
    password: Option<String>,
}

#[derive(Args)]
pub(crate) struct Network {
    /// Repeat the selected check (1–30; default 1, LAN 5, benchmark 10).
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=30))]
    rounds: Option<u8>,
    /// Check the board from Linux via ARP, ping, UDP and TCP.
    #[arg(long, group = "mode")]
    lan: bool,
    /// Benchmark UDP/TCP round trips from Linux.
    #[arg(long, group = "mode")]
    bench: bool,
    /// HTTP GET instead of self-check (default: 5 MiB from Cloudflare).
    #[arg(long, group = "mode", num_args = 0..=1, default_missing_value = "http://speed.cloudflare.com/__down?bytes=5242880", conflicts_with = "rounds")]
    download: Option<String>,
    #[arg(long, conflicts_with = "mode")]
    http_host: Option<String>,
    #[arg(long, conflicts_with = "mode")]
    ntp_host: Option<String>,
    /// SDIO clock in MHz for self-check and download.
    #[arg(long, value_parser = ["20", "40"], conflicts_with_all = ["lan", "bench"])]
    sdio: Option<String>,
}

impl Network {
    fn check(self) -> Result<(Check, u32)> {
        if self.lan {
            return Ok((Check::Lan(self.rounds.unwrap_or(5)), 45_000));
        }
        if self.bench {
            return Ok((Check::Bench(self.rounds.unwrap_or(10)), 45_000));
        }
        let high = self.sdio.as_deref() == Some("40");
        if let Some(url) = self.download {
            let frame = provision::download_targets(&url, high).ok_or_else(|| {
                miette::miette!("expected http://host[:port]/path, up to 64 bytes")
            })?;
            return Ok((Check::Board(frame), 180_000));
        }
        let http = self.http_host.as_deref().unwrap_or("example.com");
        let ntp = self.ntp_host.as_deref().unwrap_or("time.cloudflare.com");
        let rounds = self.rounds.unwrap_or(1);
        let frame = match (high, rounds) {
            (true, _) => provision::high_speed_targets(http, ntp, rounds),
            (false, 1) => provision::targets(http, ntp),
            (false, _) => provision::stress_targets(http, ntp, rounds),
        }
        .ok_or_else(|| miette::miette!("self-check targets must be DNS names up to 32 ASCII bytes, without scheme, port or path"))?;
        let ms = if rounds == 1 {
            90_000
        } else {
            60_000 * (1 + u32::from(rounds))
        };
        Ok((Check::Board(frame), ms))
    }
}

#[derive(Subcommand)]
pub(crate) enum Sdio {
    /// Restart F1 and verify the running FullMAC. Interrupts Wi-Fi.
    Reset,
    /// Exercise SDIO RX using passive scans.
    Timing {
        #[arg(long, default_value_t = SdioTiming::HIGH_SPEED.mhz)]
        mhz: u8,
        #[arg(long)]
        phase: Option<u8>,
        #[arg(long, default_value_t = SdioTiming::HIGH_SPEED.divider)]
        divider: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Provision {
    Wifi {
        ssid: String,
        password: Option<String>,
        check: Option<Check>,
    },
    Sdio(Frame),
    Ble(Frame),
    BleCold(Frame, PathBuf),
    BleVirtual,
    Coprocessor {
        survey: bool,
    },
}

fn parse_settings_base(value: &str) -> Result<u32, String> {
    let base = value
        .strip_prefix("0x")
        .filter(|digits| digits.len() <= 8 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|digits| u32::from_str_radix(digits, 16).ok());
    use wireless::aic8800::boot::combo::{SDIO_REFERENCE, SdioConfig};
    base.filter(|&v| SdioConfig::new(v, SDIO_REFERENCE).is_some())
        .ok_or_else(|| "expected a confirmed, aligned hexadecimal settings base (0x...)".into())
}

fn ble_frame(inspect: bool, peer: Option<&str>, settings: Option<u32>) -> Result<Frame> {
    use provision::BleRequest;
    let invalid =
        || miette::miette!("expected public:AA:BB:CC:DD:EE:FF or random:AA:BB:CC:DD:EE:FF");
    let request = if inspect {
        BleRequest::Inspect
    } else if let Some(peer) = peer {
        let mut parts = peer.split(':');
        let random = match parts.next() {
            Some("public") => false,
            Some("random") => true,
            _ => return Err(invalid()),
        };
        let mut address = [0; 6];
        for byte in &mut address {
            let part = parts.next().ok_or_else(invalid)?;
            if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            *byte = u8::from_str_radix(part, 16).map_err(|_| invalid())?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        BleRequest::Connect { random, address }
    } else {
        BleRequest::Scan
    };
    match settings {
        Some(base) => request.encode_combo(base),
        None => request.encode(),
    }
    .ok_or_else(invalid)
}

impl Request {
    fn diagnostic(target: Diagnostic, default_ms: u32, provision: Provision) -> Self {
        let source = Source {
            board: Some(target.board),
            app: target.app.or_else(|| {
                Some(
                    match provision {
                        Provision::Ble(_) | Provision::BleCold(_, _) => "ble",
                        Provision::BleVirtual => "ble-virtual",
                        Provision::Coprocessor { .. } => "coprocessor",
                        _ => "wifi",
                    }
                    .into(),
                )
            }),
            elf: target.elf,
            release: target.release,
        };
        let ms = target.capture_ms.map_or(default_ms, NonZeroU32::get);
        Self {
            duration: Some(Duration::from_millis(ms.into())),
            provision: Some(provision),
            ..Self::new(Action::Probe, source)
        }
    }

    fn wifi(credentials: Credentials, network: Option<Network>) -> Result<Self> {
        let Credentials {
            target,
            ssid,
            password,
        } = credentials;
        let ssid = ssid.unwrap_or_default();
        ensure!(
            (1..=32).contains(&ssid.len()),
            "specify a 1–32 byte SSID or set WIFI_SSID"
        );
        let (check, ms) = match network {
            Some(net) => {
                let (check, ms) = net.check()?;
                (Some(check), ms)
            }
            None => (None, 30_000),
        };
        Ok(Self::diagnostic(
            target,
            ms,
            Provision::Wifi {
                ssid,
                password: password.filter(|p| !p.is_empty()),
                check,
            },
        ))
    }
}
