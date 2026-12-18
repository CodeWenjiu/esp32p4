//! Drive asynchronous Ethernet I/O outside smoltcp's synchronous token lifetimes.
use crate::{Buffers, Config, Error, Instant, Slots, Stack, State, port::MTU};

/// One up link, with Ethernet frames excluding FCS. An I/O error ends the session.
pub trait Device {
    type Error;

    fn mac(&self) -> [u8; 6];
    /// Return promptly even on an idle link so DHCP and socket timers advance.
    /// Yield when idle; `Ok(None)` means that no frame is ready this round.
    fn receive(
        &mut self,
        out: &mut [u8; MTU],
    ) -> impl Future<Output = Result<Option<usize>, Self::Error>>;
    /// `Ok(false)` leaves ownership with the stack; do not enqueue that frame.
    fn transmit(&mut self, frame: &[u8]) -> impl Future<Output = Result<bool, Self::Error>>;
    /// Yield before retrying a blocked transmission.
    fn wait_ms(&mut self, ms: u32) -> impl Future<Output = ()>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Exit<E> {
    Link(E),
    Stack(Error),
    DhcpTimeout,
    TxBlocked,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub frames: u32,
    pub arp: u32,
}

impl Counters {
    fn record(&mut self, frame: &[u8]) {
        self.frames = self.frames.wrapping_add(1);
        if frame[12..14] == [0x08, 0x06] {
            self.arp = self.arp.wrapping_add(1);
        }
    }
}

/// Per-session counters and duration of the current IPv4 state.
pub struct Progress {
    pub now: Instant,
    pub state_for_ms: u64,
    pub rx: Counters,
    pub tx: Counters,
}

/// Run one session using a monotonic clock. The callback may service sockets
/// after each poll; leave frame handoff (`poll`, `tx_done`) to the runner.
/// Exits after 60 s without a DHCP address or over 1 s of TX backpressure.
/// Discard the link on cancellation; an in-flight transfer may be incomplete.
pub async fn run<D: Device>(
    device: &mut D,
    seed: u64,
    config: Config,
    storage: &mut Buffers,
    mut now: impl FnMut() -> Instant,
    mut on_poll: impl FnMut(&mut Stack<'_>, &Progress),
) -> Exit<D::Error> {
    let mut slots = Slots::new();
    let mut state_since = now();
    let mut stack = match Stack::new(device.mac(), seed, state_since, config, &mut slots, storage) {
        Ok(stack) => stack,
        Err(e) => return Exit::Stack(e),
    };
    let mut progress = Progress {
        now: state_since,
        state_for_ms: 0,
        rx: Counters::default(),
        tx: Counters::default(),
    };
    let mut rx = [0; MTU];
    let mut pending = None;
    let mut blocked_since = None;
    loop {
        // Keep one RX frame across TX backpressure without overwriting either frame.
        if pending.is_none() {
            match device.receive(&mut rx).await {
                Ok(Some(n @ 14..=MTU)) => {
                    progress.rx.record(&rx[..n]);
                    pending = Some(n);
                }
                Ok(Some(_)) => return Exit::Stack(Error::InvalidFrame),
                Ok(None) => {}
                Err(e) => return Exit::Link(e),
            }
        }
        let frame = if stack.tx().is_none() {
            pending.take().map(|n| &rx[..n])
        } else {
            None
        };
        let previous = stack.state();
        progress.now = now();
        if let Err(e) = stack.poll(progress.now, frame) {
            return Exit::Stack(e);
        }
        if stack.state() != previous {
            state_since = progress.now;
        }
        progress.state_for_ms = (progress.now - state_since).total_millis();
        if stack.state() == State::Configuring && progress.state_for_ms >= 60_000 {
            return Exit::DhcpTimeout;
        }
        on_poll(&mut stack, &progress);
        let Some(tx) = stack.tx() else {
            blocked_since = None;
            continue;
        };
        match device.transmit(tx).await {
            Ok(true) => {
                progress.tx.record(tx);
                stack.tx_done();
                blocked_since = None;
            }
            Ok(false) => {
                let time = now();
                let start = *blocked_since.get_or_insert(time);
                if (time - start).total_millis() > 1_000 {
                    return Exit::TxBlocked;
                }
                device.wait_ms(1).await;
            }
            Err(e) => return Exit::Link(e),
        }
    }
}
