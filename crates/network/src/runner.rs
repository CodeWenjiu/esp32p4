//! Drive asynchronous Ethernet I/O outside smoltcp's synchronous token lifetimes.
use crate::{Config, Error, Instant, Network, Resources, Slots, Stack, State, port::MTU};
use core::{convert::Infallible, future::poll_fn, pin::pin, task::Poll};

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

/// An owned link with an asynchronous shutdown policy. Discard it on cancellation.
pub trait Session: Device + Sized {
    /// Only the adapter knows whether a link error still permits device I/O.
    fn close(self, cause: Option<&Self::Error>) -> impl Future<Output = Result<(), Self::Error>>;

    /// Preserve the runner's result unless shutdown itself failed.
    fn finish<R>(
        self,
        result: Result<R, Exit<Self::Error>>,
    ) -> impl Future<Output = Result<R, Exit<Self::Error>>> {
        async move {
            let cause = match &result {
                Err(Exit::Link(error)) => Some(error),
                _ => None,
            };
            self.close(cause).await.map_err(Exit::Link)?;
            result
        }
    }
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
#[derive(Clone, Copy)]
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
pub async fn run<D: Device, const TCP_RX: usize>(
    device: &mut D,
    seed: u64,
    config: Config,
    storage: &mut Resources<1, 1, TCP_RX>,
    now: impl FnMut() -> Instant,
    mut on_poll: impl FnMut(&mut Stack<'_>, &Progress),
) -> Exit<D::Error> {
    match run_with(device, seed, config, storage, now, async |net| {
        poll_fn(|_| {
            on_poll(&mut net.stack.borrow_mut(), &net.progress());
            Poll::<Infallible>::Pending
        })
        .await
    })
    .await
    {
        Err(exit) => exit,
        Ok(never) => match never {},
    }
}

/// Drive one link and its application in the same task, without an executor
/// dependency. Returning from `app` ends the session; a link error instead drops
/// the application and its sockets. A device operation is never raced/cancelled
/// by an application timeout. The device must yield and return regularly.
pub async fn run_with<D: Device, R, const TCP: usize, const UDP: usize, const TCP_RX: usize>(
    device: &mut D,
    seed: u64,
    config: Config,
    storage: &mut Resources<TCP, UDP, TCP_RX>,
    mut now: impl FnMut() -> Instant,
    app: impl AsyncFnOnce(&Network<'_>) -> R,
) -> Result<R, Exit<D::Error>> {
    let mut slots = Slots::new();
    let mut state_since = now();
    let stack = Stack::new(device.mac(), seed, state_since, config, &mut slots, storage)
        .map_err(Exit::Stack)?;
    let net = Network::new(stack, state_since);
    let mut app = pin!(app(&net));
    let mut progress = net.progress();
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
                Ok(Some(_)) => return Err(Exit::Stack(Error::InvalidFrame)),
                Ok(None) => {}
                Err(e) => return Err(Exit::Link(e)),
            }
        }
        progress.now = now();
        {
            let mut stack = net.stack.borrow_mut();
            let frame = if stack.tx().is_none() {
                pending.take().map(|n| &rx[..n])
            } else {
                None
            };
            let previous = stack.generation;
            stack.poll(progress.now, frame).map_err(Exit::Stack)?;
            if stack.generation != previous {
                state_since = progress.now;
                blocked_since = None;
            }
            progress.state_for_ms = (progress.now - state_since).total_millis();
            if stack.state() == State::Configuring && progress.state_for_ms >= 60_000 {
                return Err(Exit::DhcpTimeout);
            }
        }
        net.progress.set(progress);
        // Run exactly one application poll between device operations, even when
        // idle: DHCP renewals and timeouts must not wait for a socket wakeup.
        if let Poll::Ready(result) = poll_fn(|cx| Poll::Ready(app.as_mut().poll(cx))).await {
            return Ok(result);
        }
        let output = net
            .stack
            .borrow_mut()
            .output
            .take()
            .expect("runner owns TX");
        if output.len == 0 {
            blocked_since = None;
        } else if device
            .transmit(&output.bytes[..output.len])
            .await
            .map_err(Exit::Link)?
        {
            progress.tx.record(&output.bytes[..output.len]);
            if output.id != 0 {
                net.confirm_send(output.id);
                output.id = 0;
            }
            output.len = 0;
            blocked_since = None;
        } else {
            let time = now();
            let start = *blocked_since.get_or_insert(time);
            if (time - start).total_millis() > 1_000 {
                return Err(Exit::TxBlocked);
            }
            device.wait_ms(1).await;
        }
        net.stack.borrow_mut().output = Some(output);
    }
}
