//! One-shot, unauthenticated network time samples over UDP.
use crate::{IoError, Network};
use core::{net::Ipv4Addr, task::Poll};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtpError {
    Bind(IoError),
    Send(IoError),
    Receive(IoError),
    NoReply,
    UnexpectedSource,
    InvalidHeader,
    OriginMismatch,
    KissOfDeath([u8; 4]),
    Unsynchronized,
    InvalidStratum(u8),
    ZeroTransmit,
}

/// Query a single server on UDP port 123. Supply a fresh, non-secret random
/// nonce independent of the network seed. A zero nonce is mapped to one.
/// Allow up to two seconds for sending and then five seconds for a reply.
///
/// Returns the server's transmit time in Unix milliseconds, rounded down.
/// Dates are interpreted in [1970-01-01, 2106-02-07 06:28:16 UTC). The
/// all-zero timestamp denotes an unspecified time even at the 2036 rollover.
/// This sample is unauthenticated and includes no network delay correction.
/// The caller decides whether to accept it, retry or adjust a clock.
pub async fn query(net: &Network<'_>, ip: Ipv4Addr, nonce: u64) -> Result<u64, NtpError> {
    let nonce = nonce.max(1);
    let mut socket = net.udp_bind(0).map_err(NtpError::Bind)?;
    let mut packet = [0; 48];
    packet[0] = 0x23;
    packet[40..].copy_from_slice(&nonce.to_be_bytes());
    net.timeout(2000, socket.send_to(&packet, (ip, 123)))
        .await
        .map_err(NtpError::Send)?;

    // Start the reply deadline only after driver acceptance. A stray or stale
    // datagram must not consume the opportunity to receive the real answer.
    let mut last = NtpError::NoReply;
    let reply = socket.receive(|bytes, from| {
        if from != (ip, 123) {
            if last == NtpError::NoReply {
                last = NtpError::UnexpectedSource;
            }
            return Poll::Pending;
        }
        match ntp_reply(bytes, nonce) {
            Err(error @ (NtpError::InvalidHeader | NtpError::OriginMismatch)) => {
                last = error;
                Poll::Pending
            }
            result => Poll::Ready(Ok(result)),
        }
    });
    match net.timeout(5000, reply).await {
        Ok(result) => result,
        Err(IoError::Timeout) => Err(last),
        Err(error) => Err(NtpError::Receive(error)),
    }
}

fn ntp_reply(bytes: &[u8], nonce: u64) -> Result<u64, NtpError> {
    if bytes.len() < 48 || !matches!(bytes[0] & 0x3f, 0x1c | 0x24) {
        return Err(NtpError::InvalidHeader);
    }
    if bytes[24..32] != nonce.to_be_bytes() {
        return Err(NtpError::OriginMismatch);
    }
    // Only honor a server refusal after matching this request's origin.
    if bytes[1] == 0 {
        return Err(NtpError::KissOfDeath([
            bytes[12], bytes[13], bytes[14], bytes[15],
        ]));
    }
    if bytes[0] >> 6 == 3 {
        return Err(NtpError::Unsynchronized);
    }
    if bytes[1] > 15 {
        return Err(NtpError::InvalidStratum(bytes[1]));
    }
    if bytes[40..48] == [0; 8] {
        return Err(NtpError::ZeroTransmit);
    }
    // Unfold the 32-bit seconds relative to 1970. Modular subtraction
    // keeps the 2036 NTP era rollover continuous within the chosen range.
    const UNIX_EPOCH: u32 = 2_208_988_800;
    let seconds = u32::from_be_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
    let fraction = u32::from_be_bytes([bytes[44], bytes[45], bytes[46], bytes[47]]);
    Ok(u64::from(seconds.wrapping_sub(UNIX_EPOCH)) * 1_000 + ((u64::from(fraction) * 1_000) >> 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: u64 = 0x0123_4567_89ab_cdef;

    fn ntp_packet() -> [u8; 48] {
        let mut bytes = [0; 48];
        bytes[0] = 0x24; // Version 4, mode 4 (server).
        bytes[1] = 1; // Stratum 1.
        bytes[24..32].copy_from_slice(&NONCE.to_be_bytes());
        bytes[40..44].copy_from_slice(&3_786_825_600u32.to_be_bytes()); // 2020-01-01 UTC
        bytes
    }

    #[test]
    fn ntp_reply_accepts_valid_reply() {
        let bytes = ntp_packet();
        assert_eq!(ntp_reply(&bytes, NONCE), Ok(1_577_836_800_000));
        let mut extended = [0; 68];
        extended[..48].copy_from_slice(&bytes);
        assert_eq!(ntp_reply(&extended, NONCE), Ok(1_577_836_800_000));
    }

    #[test]
    fn ntp_reply_rejects_bad_packets() {
        let bytes = ntp_packet();
        use NtpError::*;
        assert_eq!(ntp_reply(&bytes[..47], NONCE), Err(InvalidHeader));
        assert_eq!(ntp_reply(&[], NONCE), Err(InvalidHeader));

        let reject = |mutate: fn(&mut [u8; 48]), reason| {
            let mut bytes = ntp_packet();
            mutate(&mut bytes);
            assert_eq!(ntp_reply(&bytes, NONCE), Err(reason));
        };
        reject(|b| b[0] = 0xe4, Unsynchronized);
        reject(|b| b[0] = 0x23, InvalidHeader);
        reject(|b| b[1] = 16, InvalidStratum(16));
        reject(|b| b[24] ^= 1, OriginMismatch);
        reject(|b| b[40..48].fill(0), ZeroTransmit);

        let mut refusal = bytes;
        refusal[0] = 0xe4;
        refusal[1] = 0;
        refusal[12..16].copy_from_slice(b"RATE");
        assert_eq!(ntp_reply(&refusal, NONCE), Err(KissOfDeath(*b"RATE")));
        assert_eq!(ntp_reply(&refusal, NONCE ^ 1), Err(OriginMismatch));
    }

    #[test]
    fn unix_milliseconds_span_the_ntp_rollover() {
        let mut bytes = ntp_packet();
        for (seconds, fraction, expected) in [
            (2_208_988_800u32, 0u32, 0),
            (u32::MAX, u32::MAX, 2_085_978_495_999),
            (0, 1, 2_085_978_496_000),
            (0, 1 << 31, 2_085_978_496_500),
            (1, 1 << 30, 2_085_978_497_250),
            (2_208_988_799, u32::MAX, 4_294_967_295_999),
        ] {
            bytes[40..44].copy_from_slice(&seconds.to_be_bytes());
            bytes[44..].copy_from_slice(&fraction.to_be_bytes());
            assert_eq!(ntp_reply(&bytes, NONCE), Ok(expected));
        }
    }
}
