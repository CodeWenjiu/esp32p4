//! Wi-Fi station lifecycle. The caller owns credentials, timeouts and retry policy.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Stopped,
    Disconnected,
    Connecting,
    Associated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Started,
    /// The driver accepted the connect request, not necessarily the connection.
    ConnectSubmitted,
    Associated,
    Disconnected,
    Stopped,
}

impl State {
    /// Ignore duplicate or out-of-order notifications. Return whether the link state changed.
    pub fn on_event(&mut self, event: Event) -> bool {
        let next = match (*self, event) {
            (_, Event::Stopped) => Self::Stopped,
            (Self::Stopped, Event::Started) => Self::Disconnected,
            (Self::Disconnected, Event::ConnectSubmitted) => Self::Connecting,
            (Self::Connecting, Event::Associated) => Self::Associated,
            (Self::Connecting | Self::Associated, Event::Disconnected) => Self::Disconnected,
            _ => return false,
        };
        let changed = *self != next;
        *self = next;
        changed
    }
}

/// Retry accounting for one provisioned target. The application decides which
/// faults allow another attempt, and when a connection counts as stable.
pub struct Reconnect<'a> {
    delays_ms: &'a [u32],
    rescan_ms: u32,
    attempted: usize,
    known_good: bool,
    missing: usize,
}

impl<'a> Reconnect<'a> {
    pub fn new(delays_ms: &'a [u32], rescan_ms: u32) -> Self {
        Self {
            delays_ms,
            rescan_ms,
            attempted: 0,
            known_good: false,
            missing: 0,
        }
    }

    pub fn mark_stable(&mut self) {
        self.known_good = true;
        self.attempted = 0;
        self.missing = 0;
    }

    /// Long outages must not exhaust the search for a previously stable AP.
    /// Once it reappears, association failures still have a finite budget.
    pub fn next_delay_ms(&mut self, missing_ap: bool) -> Option<u32> {
        // Missing scans advance backoff, but do not consume the remaining
        // association attempts. Intermittent beacons must not refill them either.
        if missing_ap && self.known_good && self.rescan_ms != 0 {
            let index = self.attempted.saturating_add(self.missing);
            self.missing = self.missing.saturating_add(1);
            return Some(self.delays_ms.get(index).copied().unwrap_or(self.rescan_ms));
        }
        self.missing = 0;
        let delay = *self.delays_ms.get(self.attempted)?;
        self.attempted += 1;
        Some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stable_targets_survive_extended_absence() {
        let mut retry = Reconnect::new(&[1, 2], 60);
        assert_eq!(retry.next_delay_ms(true), Some(1));
        assert_eq!(retry.next_delay_ms(true), Some(2));
        assert_eq!(retry.next_delay_ms(true), None);
        retry.mark_stable();
        assert_eq!(retry.next_delay_ms(false), Some(1));
        assert_eq!(retry.next_delay_ms(true), Some(2));
        for _ in 0..1440 {
            assert_eq!(retry.next_delay_ms(true), Some(60));
        }
        assert_eq!(retry.next_delay_ms(false), Some(2));
        assert_eq!(retry.next_delay_ms(true), Some(60));
        assert_eq!(retry.next_delay_ms(false), None);
        retry.mark_stable();
        assert_eq!(retry.next_delay_ms(false), Some(1));
    }

    #[test]
    fn disabled_rescan_keeps_one_finite_budget() {
        let mut retry = Reconnect::new(&[1, 2], 0);
        retry.mark_stable();
        assert_eq!(retry.next_delay_ms(true), Some(1));
        assert_eq!(retry.next_delay_ms(false), Some(2));
        assert_eq!(retry.next_delay_ms(true), None);
    }

    #[test]
    fn association_requires_a_submitted_request() {
        let mut state = State::default();
        assert!(!state.on_event(Event::ConnectSubmitted));
        assert!(state.on_event(Event::Started));
        assert!(state.on_event(Event::ConnectSubmitted));
        assert_eq!(state, State::Connecting);
        assert!(state.on_event(Event::Associated));
        assert!(!state.on_event(Event::Associated));
        assert_eq!(state, State::Associated);
    }

    #[test]
    fn late_association_cannot_revive_a_disconnected_link() {
        let mut state = State::Connecting;
        assert!(state.on_event(Event::Disconnected));
        assert!(!state.on_event(Event::Associated));
        assert_eq!(state, State::Disconnected);
    }

    #[test]
    fn disconnect_allows_retry_but_stop_requires_restart() {
        let mut state = State::Associated;
        assert!(state.on_event(Event::Disconnected));
        assert!(!state.on_event(Event::Disconnected));
        assert!(state.on_event(Event::ConnectSubmitted));
        assert!(state.on_event(Event::Stopped));
        assert!(!state.on_event(Event::Disconnected));
        assert!(!state.on_event(Event::Associated));
        assert_eq!(state, State::Stopped);
    }
}
