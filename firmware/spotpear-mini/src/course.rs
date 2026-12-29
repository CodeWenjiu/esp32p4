//! iClass connection policy and public diagnostic labels. Never format the
//! response, a course ID or the server's free-form error into serial output.
use core::net::Ipv4Addr;
use course_schedule::{
    Error,
    service::{Failure, Stage, TransportError},
};
use network::{IoError, http};

mod timetable;
pub use timetable::{Row, Timetable};

// A record observed on the Mini's LAN and checked with TLS 1.2 on port 8181.
// This is only a TCP destination. SNI, certificate validation and HTTP Host
// always use course_schedule::service::HOST, including on this path.
const ICLASS_FALLBACK: Ipv4Addr = Ipv4Addr::new(124, 16, 75, 106);

/// Preserve time for TCP and TLS even near the end of a submission window.
pub fn dns_budget_ms(exchange_ms: u64) -> u64 {
    (exchange_ms / 4).min(2500)
}

pub fn destination(answer: Result<Ipv4Addr, IoError>) -> Result<Ipv4Addr, TransportError> {
    match answer {
        Ok(ip) => Ok(ip),
        Err(IoError::NoAnswer | IoError::NoDns | IoError::Timeout) => Ok(ICLASS_FALLBACK),
        Err(IoError::LeaseChanged | IoError::Offline) => Err(TransportError::Network),
        Err(_) => Err(TransportError::Dns),
    }
}

pub fn http_error(error: http::Error) -> TransportError {
    match error {
        http::Error::Status(401 | 403) => TransportError::Unauthorized,
        http::Error::Status(code) => TransportError::HttpStatus(code),
        http::Error::BodyTooLong | http::Error::HeadersTooLong => TransportError::Capacity,
        http::Error::Read | http::Error::Write | http::Error::UnexpectedEof => {
            TransportError::Network
        }
        _ => TransportError::Http,
    }
}

pub fn failure_label(stage: Stage, failure: Failure) -> &'static str {
    use TransportError as T;
    match (stage, failure) {
        (_, Failure::Clock | Failure::Window) => "时钟异常",
        (_, Failure::Credentials) => "配置不匹配",
        (Stage::Submit, _) => "签到待回查",
        (_, Failure::Transport(T::Tls)) => "证书或安全连接失败",
        (_, Failure::Transport(T::Dns)) => "课程域名解析失败，稍后重试",
        (_, Failure::Transport(T::Connect)) => "课程服务器连接失败，稍后重试",
        (_, Failure::Transport(T::Handshake)) => "安全连接中断或超时，稍后重试",
        (_, Failure::Transport(T::Timeout)) => "课程请求超时，稍后重试",
        (_, Failure::Transport(T::Network)) => "课程网络异常，稍后重试",
        (_, Failure::Transport(T::Http)) => "HTTP 响应格式异常，稍后重试",
        (_, Failure::Transport(T::HttpStatus(_))) => "HTTP 状态异常，稍后重试",
        (_, Failure::Transport(T::Capacity)) => "课程数据过长",
        (Stage::Login, Failure::Transport(T::Unauthorized)) => "服务器拒绝登录，稍后重试",
        (Stage::Login, Failure::Response(Error::ServiceStatus)) => "课程服务拒绝登录，稍后重试",
        (Stage::Login, Failure::Response(_)) => "登录响应格式异常，稍后重试",
        (_, Failure::Transport(T::Unauthorized)) => "登录已失效，稍后重试",
        (Stage::Schedule, Failure::Response(_)) => "课表异常，稍后重试",
        (Stage::Timestamp, Failure::Response(_)) => "时钟异常",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_first_and_no_fallback_across_a_lease_change() {
        assert_eq!(dns_budget_ms(12_000), 2500);
        assert_eq!(dns_budget_ms(1000), 250);
        assert_eq!(dns_budget_ms(0), 0);
        let fresh = Ipv4Addr::new(192, 0, 2, 1);
        assert_eq!(destination(Ok(fresh)), Ok(fresh));
        for cause in [IoError::NoAnswer, IoError::NoDns, IoError::Timeout] {
            assert_eq!(destination(Err(cause)), Ok(ICLASS_FALLBACK));
        }
        for cause in [IoError::LeaseChanged, IoError::Offline] {
            assert_eq!(destination(Err(cause)), Err(TransportError::Network));
        }
        for cause in [IoError::Busy, IoError::InvalidName] {
            assert_eq!(destination(Err(cause)), Err(TransportError::Dns));
        }
    }

    #[test]
    fn login_distinguishes_denial_from_network_and_decode_failures() {
        let label = |error| failure_label(Stage::Login, Failure::Transport(error));
        let rejected = failure_label(Stage::Login, Failure::Response(Error::ServiceStatus));
        assert!(rejected.contains("拒绝登录"));
        assert_eq!(
            http_error(http::Error::Status(403)),
            TransportError::Unauthorized
        );
        assert!(label(http_error(http::Error::Status(401))).contains("拒绝登录"));
        assert_eq!(
            http_error(http::Error::Status(503)),
            TransportError::HttpStatus(503)
        );
        for error in [
            TransportError::Dns,
            TransportError::Connect,
            TransportError::Handshake,
            TransportError::Timeout,
            http_error(http::Error::Read),
            http_error(http::Error::InvalidFraming),
            http_error(http::Error::Status(503)),
            http_error(http::Error::BodyTooLong),
        ] {
            assert!(!label(error).contains("拒绝"));
            assert_eq!(
                failure_label(Stage::Submit, Failure::Transport(error)),
                "签到待回查"
            );
        }
        assert!(
            failure_label(Stage::Login, Failure::Response(Error::InvalidResponse))
                .contains("格式异常")
        );
    }
}
