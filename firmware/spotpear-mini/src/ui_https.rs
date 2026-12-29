//! One fixed, authenticated upstream. No redirects or replay after partial I/O.
//! Large buffers live in the caller's PSRAM reservation.
use super::{
    ui_course, ui_course_setup, ui_radio,
    ui_vault::{COURSE_RECORD as RECORD, Vault},
};
use course_schedule::service::{HOST, PORT, Service, Transport, TransportError as Error};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use firmware_spotpear_mini::course::{destination, dns_budget_ms, http_error};
use network::{IoError, Network, TcpStream, http};
use p4_v1::{Usb, micros};
use settings::course::Profile;

const REQUEST: usize = 2048;
pub const SCRATCH: usize = p4_tls::STORAGE + REQUEST + 32 * 1024;

struct Socket<'n, 'a>(TcpStream<'n, 'a>);

impl ErrorType for Socket<'_, '_> {
    type Error = ErrorKind;
}

impl Read for Socket<'_, '_> {
    async fn read(&mut self, data: &mut [u8]) -> Result<usize, ErrorKind> {
        self.0.read(data).await.map_err(|_| ErrorKind::Other)
    }
}

impl Write for Socket<'_, '_> {
    async fn write(&mut self, data: &[u8]) -> Result<usize, ErrorKind> {
        self.0.write_all(data).await.map_err(|_| ErrorKind::Other)?;
        Ok(data.len())
    }
    async fn flush(&mut self) -> Result<(), ErrorKind> {
        self.0.flush().await.map_err(|_| ErrorKind::Other)
    }
}

struct Https<'n, 'a> {
    net: &'n Network<'a>,
    vault: &'n mut Vault,
    boot: [u64; 2],
    storage: &'n mut [u8],
    port: &'n Usb,
}

impl Https<'_, '_> {
    async fn send(
        &mut self,
        request: &[u8],
        response: &mut [u8],
        limit_ms: u64,
        timeout: &mut Error,
    ) -> Result<usize, Error> {
        let start = micros();
        let answer = self
            .net
            .timeout(dns_budget_ms(limit_ms), self.net.resolve(HOST))
            .await;
        let ip = destination(answer);
        if let Err(cause) = answer {
            let action = if ip.is_ok() { "fallback" } else { "stop" };
            let ms = micros().saturating_sub(start) / 1000;
            super::log(
                self.port,
                format_args!("course DNS {cause:?} {ms}ms {action}"),
            );
        }
        let ip = ip?;
        *timeout = Error::Connect;
        let stream = self.net.tcp_connect(ip, PORT).await.map_err(|e| {
            super::log(self.port, format_args!("course TCP {e:?}"));
            Error::Connect
        })?;
        *timeout = Error::Handshake;
        let tick = micros();
        let unix_ms = ui_radio::clock()
            .and_then(|c| c.unix_ms(tick / 1000))
            .ok_or(Error::Tls)?;
        // Uniqueness inputs are public. Derive the seed with a separate
        // TLS domain under the hardware or installation secret.
        let context = [self.boot[0], self.boot[1], tick, unix_ms].map(u64::to_be_bytes);
        let seed = self
            .vault
            .tls_seed(context.as_flattened())
            .ok_or(Error::Tls)?;
        let mut tls =
            p4_tls::Connection::connect(Socket(stream), self.storage, HOST, unix_ms / 1000, &seed)
                .await
                .map_err(|e| {
                    super::log(self.port, format_args!("course TLS {e:?}"));
                    match e {
                        p4_tls::Error::Io => Error::Handshake,
                        _ => Error::Tls,
                    }
                })?;
        drop(seed);
        // Account for time spent in synchronous steps of the handshake.
        if micros().saturating_sub(start) >= limit_ms * 1000 {
            return Err(Error::Handshake);
        }
        *timeout = Error::Timeout;
        http::exchange(&mut tls, request, response)
            .await
            .map_err(|error| {
                super::log(self.port, format_args!("course HTTP {error:?}"));
                http_error(error)
            })
    }
}

impl Transport for Https<'_, '_> {
    async fn exchange(&mut self, request: &[u8], response: &mut [u8]) -> Result<usize, Error> {
        self.exchange_before(request, response, 12).await
    }

    async fn exchange_before(
        &mut self,
        request: &[u8],
        response: &mut [u8],
        timeout_s: u32,
    ) -> Result<usize, Error> {
        let ms = u64::from(timeout_s.min(12)) * 1000;
        let mut timeout = Error::Dns;
        let before = self.net.progress();
        let result = self
            .net
            .timeout(ms, async {
                Ok(self.send(request, response, ms, &mut timeout).await)
            })
            .await
            .unwrap_or_else(|e| {
                Err(match e {
                    IoError::Timeout => timeout,
                    _ => Error::Network,
                })
            });
        if let Err(error) = result {
            let after = self.net.progress();
            let elapsed = (after.now - before.now).total_millis();
            let rx = after.rx.frames.wrapping_sub(before.rx.frames);
            let tx = after.tx.frames.wrapping_sub(before.tx.frames);
            super::log(
                self.port,
                format_args!("course {error:?} {elapsed}ms rx={rx} tx={tx}"),
            );
        }
        result
    }
}

pub struct Courses {
    service: Service<16>,
    scratch: &'static mut [u8],
}

impl Courses {
    pub fn new(scratch: &'static mut [u8]) -> Self {
        Self {
            service: Service::new(),
            scratch,
        }
    }

    pub fn disconnect(&mut self) {
        self.service.disconnect();
        ui_course::publish(&self.service);
    }

    pub async fn run(
        &mut self,
        net: &Network<'_>,
        vault: Option<&mut Vault>,
        boot: [u64; 2],
        port: &Usb,
    ) {
        let Some(vault) = vault else {
            ui_course::status("设备密钥不可用");
            return core::future::pending().await;
        };
        let (account, enrollment_key) = match vault {
            Vault::Hardware(hw) => {
                let Some(key) = hw.derive(b"Mini/Course/KW/v1/", HOST.as_bytes()) else {
                    ui_course::status("设备密钥不可用");
                    return core::future::pending().await;
                };
                let Some(account) =
                    Profile::from_record(RECORD).and_then(|profile| profile.open(&key))
                else {
                    ui_course::status(if RECORD.is_empty() {
                        "未配置账号"
                    } else {
                        "配置不匹配"
                    });
                    return ui_course_setup::run(port, Some(&key)).await;
                };
                (account, Some(key))
            }
            Vault::Local(local) => {
                let Some(account) = local.account() else {
                    ui_course::status("配置不匹配");
                    return core::future::pending().await;
                };
                (account, None)
            }
        };
        let (storage, http) = self.scratch.split_at_mut(p4_tls::STORAGE);
        let (request, response) = http.split_at_mut(REQUEST);
        let mut transport = Https {
            net,
            vault,
            boot,
            storage,
            port,
        };
        let task = ui_course::run(
            net,
            &mut self.service,
            &mut transport,
            &account,
            request,
            response,
            port,
        );
        if let Some(key) = enrollment_key {
            embassy_futures::select::select(ui_course_setup::run(port, Some(&key)), task).await;
        } else {
            task.await;
        }
    }
}
