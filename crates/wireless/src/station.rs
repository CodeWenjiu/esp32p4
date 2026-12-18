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

#[cfg(test)]
mod tests {
    use super::*;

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
