//! Try each distinct address at most once per round, on the same DHCP lease.
use super::Clock;
use core::net::Ipv4Addr;
use network::{IoError, ntp::NtpError};

#[cfg(test)]
mod tests;

// Keep the existing source first. A second provider also covers DNS failure
// and networks where neither address of the first provider answers.
const SERVERS: [&str; 2] = ["time.cloudflare.com", "ntp.aliyun.com"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError {
    Dns(IoError),
    Ntp(NtpError),
    Date,
}

impl SyncError {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dns(_) => "校时域名解析失败，稍后重试",
            Self::Ntp(NtpError::NoReply) => "校时服务器无响应，稍后重试",
            Self::Ntp(NtpError::KissOfDeath(_)) => "校时服务器拒绝请求，稍后重试",
            Self::Ntp(NtpError::Bind(_) | NtpError::Send(_) | NtpError::Receive(_)) => {
                "校时网络异常，稍后重试"
            }
            Self::Ntp(_) | Self::Date => "校时数据异常，稍后重试",
        }
    }

    pub fn lease_changed(self) -> bool {
        matches!(
            self,
            Self::Dns(IoError::LeaseChanged | IoError::Offline)
                | Self::Ntp(
                    NtpError::Bind(IoError::Offline)
                        | NtpError::Receive(IoError::LeaseChanged)
                        | NtpError::Send(IoError::LeaseChanged)
                )
        )
    }
}

pub async fn sample(
    net: &network::Network<'_>,
    nonce: &mut u64,
    now: impl Fn() -> u64,
    report: impl FnMut(&'static str, Option<Ipv4Addr>, SyncError),
) -> Result<Clock, SyncError> {
    try_sources(
        nonce,
        async |host| net.timeout(5000, net.resolve_pair(host)).await,
        async |ip, nonce| network::ntp::query(net, ip, nonce).await,
        now,
        report,
    )
    .await
}

async fn try_sources(
    nonce: &mut u64,
    mut resolve: impl AsyncFnMut(&'static str) -> Result<(Ipv4Addr, Option<Ipv4Addr>), IoError>,
    mut query: impl AsyncFnMut(Ipv4Addr, u64) -> Result<u64, NtpError>,
    now: impl Fn() -> u64,
    mut report: impl FnMut(&'static str, Option<Ipv4Addr>, SyncError),
) -> Result<Clock, SyncError> {
    let mut tried = [None; SERVERS.len() * 2];
    let mut count = 0;
    let mut last = SyncError::Dns(IoError::NoAnswer);
    for host in SERVERS {
        let (first, alternate) = match resolve(host).await {
            Ok(pair) => pair,
            Err(error) => {
                let error = SyncError::Dns(error);
                report(host, None, error);
                if error.lease_changed() {
                    return Err(error);
                }
                // A failure after reaching a server is more useful than a
                // later DNS error for an unrelated fallback name.
                if count == 0 {
                    last = error;
                }
                continue;
            }
        };
        for ip in [Some(first), alternate].into_iter().flatten() {
            if tried[..count].contains(&Some(ip)) {
                continue;
            }
            tried[count] = Some(ip);
            count += 1;
            *nonce = nonce.wrapping_add(1).max(1);
            last = match query(ip, *nonce).await {
                Ok(ms) => match Clock::new(ms, now()) {
                    Some(clock) => return Ok(clock),
                    None => SyncError::Date,
                },
                Err(error) => SyncError::Ntp(error),
            };
            report(host, Some(ip), last);
            if last.lease_changed() {
                return Err(last);
            }
            if matches!(last, SyncError::Ntp(NtpError::KissOfDeath(_))) {
                break;
            }
        }
    }
    Err(last)
}
