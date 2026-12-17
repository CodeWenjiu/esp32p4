//! Wi-Fi station lifecycle. The caller owns credentials, timeouts and retry policy.

use core::net::Ipv4Addr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Stopped,
    Disconnected,
    Connecting,
    Associated,
    Online(Ipv4Addr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Started,
    /// The driver accepted the connect request, not necessarily the connection.
    ConnectSubmitted,
    Associated,
    GotIpv4(Ipv4Addr),
    LostIpv4,
    Disconnected,
    Stopped,
}

impl State {
    /// Apply one ordered driver event. Ignore duplicates and out-of-order
    /// notifications, in particular late DHCP replies after a disconnect.
    /// Returns whether the state (including the IP address) changed.
    pub fn on_event(&mut self, event: Event) -> bool {
        let next = match (*self, event) {
            (_, Event::Stopped) => Self::Stopped,
            (Self::Stopped, Event::Started) => Self::Disconnected,
            (Self::Disconnected, Event::ConnectSubmitted) => Self::Connecting,
            (Self::Connecting, Event::Associated) => Self::Associated,
            (Self::Associated | Self::Online(_), Event::GotIpv4(ip)) if !ip.is_unspecified() => {
                Self::Online(ip)
            }
            (Self::Online(_), Event::LostIpv4) => Self::Associated,
            (Self::Connecting | Self::Associated | Self::Online(_), Event::Disconnected) => {
                Self::Disconnected
            }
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

    const IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

    #[test]
    fn association_is_not_ip_connectivity() {
        let mut state = State::default();
        assert!(!state.on_event(Event::ConnectSubmitted));
        assert!(state.on_event(Event::Started));
        assert!(state.on_event(Event::ConnectSubmitted));
        assert!(!state.on_event(Event::GotIpv4(IP)));
        assert!(state.on_event(Event::Associated));
        assert!(!state.on_event(Event::GotIpv4(Ipv4Addr::UNSPECIFIED)));
        assert_eq!(state, State::Associated);
        assert!(state.on_event(Event::GotIpv4(IP)));
        assert_eq!(state, State::Online(IP));
        assert!(!state.on_event(Event::GotIpv4(IP)));
    }

    #[test]
    fn renews_and_invalidates_addresses_without_losing_association() {
        let mut state = State::Online(IP);
        let new_ip = Ipv4Addr::new(192, 0, 2, 2);
        assert!(state.on_event(Event::GotIpv4(new_ip)));
        assert_eq!(state, State::Online(new_ip));
        assert!(state.on_event(Event::LostIpv4));
        assert_eq!(state, State::Associated);
    }

    #[test]
    fn disconnect_allows_retry_but_stop_requires_restart() {
        let mut state = State::Online(IP);
        assert!(state.on_event(Event::Disconnected));
        assert!(!state.on_event(Event::GotIpv4(IP)));
        assert!(state.on_event(Event::ConnectSubmitted));
        assert!(state.on_event(Event::Stopped));
        assert!(!state.on_event(Event::Disconnected));
        assert!(!state.on_event(Event::Associated));
        assert_eq!(state, State::Stopped);
    }
}
