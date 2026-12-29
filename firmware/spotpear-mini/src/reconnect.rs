//! Reconnect a remembered network using monotonic milliseconds. The radio
//! task owns the credentials and decides when manual operations take priority.

const FIRST_MS: u64 = 1_000;
const MAX_MS: u64 = 60_000;
const STABLE_MS: u64 = 60_000;

enum State {
    Disabled,
    Waiting { due: u64 },
    Connecting,
    Online { since: u64 },
}

pub struct Reconnect {
    state: State,
    delay_ms: u64,
}

impl Reconnect {
    pub const fn new(saved: bool) -> Self {
        Self {
            state: if saved {
                State::Waiting { due: 0 }
            } else {
                State::Disabled
            },
            delay_ms: FIRST_MS,
        }
    }

    /// While busy, the caller wakes us when manual work ends. An overdue
    /// attempt remains available even if that work took longer than the delay.
    pub fn wait_ms(&self, now_ms: u64, busy: bool) -> Option<u64> {
        match self.state {
            State::Waiting { due } if !busy => Some(due.saturating_sub(now_ms)),
            _ => None,
        }
    }

    /// Claim an automatic attempt exactly once, including the initial boot.
    pub fn take_due(&mut self, now_ms: u64, busy: bool) -> bool {
        if self.wait_ms(now_ms, busy) != Some(0) {
            return false;
        }
        self.state = State::Connecting;
        true
    }

    /// Call when DHCP succeeds for a remembered network. A successful
    /// manual connection can re-enable retries after an explicit disconnect.
    pub fn online(&mut self, now_ms: u64) {
        self.state = State::Online { since: now_ms };
    }

    /// An interrupted DHCP lease ends the continuous online interval.
    pub fn lease_lost(&mut self, now_ms: u64) {
        if let State::Online { since } = self.state {
            if now_ms.saturating_sub(since) >= STABLE_MS {
                self.delay_ms = FIRST_MS;
            }
            self.state = State::Connecting;
        }
    }

    /// Automatic attempt failed or the current network was lost. Short
    /// connections keep their backoff to avoid repeatedly hammering an AP.
    pub fn failed(&mut self, now_ms: u64) {
        self.lease_lost(now_ms);
        if !matches!(self.state, State::Connecting) {
            return;
        }
        self.state = State::Waiting {
            due: now_ms.saturating_add(self.delay_ms),
        };
        self.delay_ms = (self.delay_ms * 2).min(MAX_MS);
    }

    /// Explicit disconnect or forget cancels even an in-progress attempt.
    pub fn disable(&mut self) {
        *self = Self::new(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_network_retries_indefinitely_at_a_bounded_rate() {
        let mut retry = Reconnect::new(true);
        let mut now = u64::from(u32::MAX) - 50;
        for seconds in [1, 2, 4, 8, 16, 32, 60, 60, 60] {
            assert!(retry.take_due(now, false));
            assert!(!retry.take_due(now, false));
            retry.failed(now);
            retry.failed(now + 1);
            assert_eq!(retry.wait_ms(now, false), Some(seconds * 1_000));
            now += seconds * 1_000;
            assert!(!retry.take_due(now - 1, false));
        }
    }

    #[test]
    fn manual_work_defers_an_attempt_without_consuming_it() {
        let mut retry = Reconnect::new(true);
        assert_eq!(retry.wait_ms(0, true), None);
        assert!(!retry.take_due(0, true));
        assert!(retry.take_due(5_000, false));
        retry.failed(5_100);
        assert!(!retry.take_due(10_000, true));
        assert!(retry.take_due(10_001, false));
        retry.failed(10_010);
        assert_eq!(retry.wait_ms(10_010, false), Some(2_000));
    }

    #[test]
    fn only_a_stable_lease_resets_backoff() {
        let mut retry = Reconnect::new(true);
        assert!(retry.take_due(0, false));
        retry.failed(0);
        assert!(retry.take_due(1_000, false));
        retry.online(2_000);
        assert_eq!(retry.wait_ms(60_000, false), None);
        retry.failed(61_999);
        assert_eq!(retry.wait_ms(61_999, false), Some(2_000));
        assert!(retry.take_due(63_999, false));
        retry.online(64_000);
        retry.failed(124_000);
        assert_eq!(retry.wait_ms(124_000, false), Some(1_000));
    }

    #[test]
    fn a_dhcp_gap_does_not_count_as_stable_uptime() {
        let mut retry = Reconnect::new(true);
        assert!(retry.take_due(0, false));
        retry.failed(0);
        assert!(retry.take_due(1_000, false));
        retry.online(2_000);
        retry.lease_lost(20_000);
        retry.online(90_000);
        retry.failed(95_000);
        assert_eq!(retry.wait_ms(95_000, false), Some(2_000));
    }

    #[test]
    fn disconnect_and_forget_stay_disabled_until_manual_success() {
        let mut retry = Reconnect::new(false);
        assert!(!retry.take_due(0, false));
        retry.online(10);
        retry.disable();
        retry.failed(20);
        assert_eq!(retry.wait_ms(90_000, false), None);
        retry.online(90_001);
        retry.failed(90_002);
        assert!(retry.take_due(91_002, false));
        retry.disable();
        retry.failed(91_003);
        assert_eq!(retry.wait_ms(91_003, false), None);
    }
}
