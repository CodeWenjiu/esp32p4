//! Adapt the authorized FullMAC link to the generic Ethernet runner.
use super::check::Check;
use esp_hal::time::Instant;
use espp4_a::sdio::{Channel, TransferError};
use network::{
    Buffers, Config, Device, State,
    diagnostics::{Event, SelfCheck},
};
use wireless::aic8800::{fullmac::Error, sta::Association};

pub type Exit = network::Exit<Error<TransferError>>;

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Normal,
    Lan,
    SelfCheck { http: &'a str, ntp: &'a str },
}

fn report_self_check(event: Event) {
    match event {
        Event::Finished(true) => defmt::info!("SELF: PASS"),
        Event::Finished(false) => defmt::error!("SELF: FAIL (see stage results)"),
        Event::InvalidLease => defmt::error!("SELF: missing or invalid gateway/DNS"),
        Event::EchoUnavailable => defmt::error!("SELF: cannot start ICMP echo"),
        Event::LeaseChanged => defmt::error!("SELF: DHCP configuration changed"),
        other => defmt::info!("SELF: {}", defmt::Debug2Format(&other)),
    }
}

struct Wifi<'a, 'b>(Association<'a, Channel<'b>>);

impl Device for Wifi<'_, '_> {
    type Error = Error<TransferError>;

    fn mac(&self) -> [u8; 6] {
        self.0.mac()
    }

    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Self::Error> {
        self.0.receive(out).await
    }

    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Self::Error> {
        self.0.transmit(frame).await
    }

    async fn wait_ms(&mut self, ms: u32) {
        self.0.wait_ms(ms).await;
    }
}

fn now() -> network::Instant {
    network::Instant::from_millis(Instant::now().duration_since_epoch().as_millis() as i64)
}

/// Also report whether this session ever held an address for 60 consecutive seconds.
pub async fn run(
    link: Association<'_, Channel<'_>>,
    seed: u64,
    storage: &mut Buffers,
    mode: Mode<'_>,
    cookie: u64,
) -> (Exit, bool) {
    let mut device = Wifi(link);
    let mac = device.mac();
    let (mut check, mut outbound) = match mode {
        Mode::Normal => (None, None),
        Mode::Lan => (Some(Check::new(cookie)), None),
        Mode::SelfCheck { http, ntp } => (None, Some(SelfCheck::new(http, ntp, cookie))),
    };
    let mut stable = false;
    let mut previous = State::Configuring;
    let mut report = now();
    defmt::info!("AIC: associated, requesting DHCPv4");
    let exit = network::run(
        &mut device,
        seed,
        Config::Dhcp,
        storage,
        now,
        |stack, progress| {
            let state = stack.state();
            let changed = state != previous;
            if changed {
                if check.is_some() && matches!(previous, State::Online(_)) {
                    Check::close(stack);
                    check = None;
                    defmt::warn!("NET: stopped (address changed)");
                }
                previous = state;
                defmt::info!("IPv4: {}", defmt::Debug2Format(&state));
            }
            if matches!(state, State::Online(_)) && progress.state_for_ms >= 60_000 {
                stable = true;
            }
            if let Some(test) = outbound.as_mut()
                && let Some(event) = test.poll(stack, progress.now)
            {
                report_self_check(event);
            }
            if let (State::Online(ip), Some(service)) = (state, check.as_mut()) {
                if progress.state_for_ms >= 60_000 || service.poll(stack, ip).is_err() {
                    Check::close(stack);
                    check = None;
                    defmt::warn!("NET: stopped (deadline or socket error)");
                } else {
                    if changed {
                        let mut bytes = [0; 8];
                        bytes[2..].copy_from_slice(&mac);
                        defmt::info!(
                            "NET: ready {} {=u64:x} {=u64:x}",
                            defmt::Display2Format(&ip),
                            u64::from_be_bytes(bytes),
                            service.cookie
                        );
                    }
                    if changed || (progress.now - report).total_millis() >= 1000 {
                        defmt::info!(
                            "NET: stats rx={} tx={} arp_rx={} arp_tx={} udp={} tcp={}",
                            progress.rx.frames,
                            progress.tx.frames,
                            progress.rx.arp,
                            progress.tx.arp,
                            service.udp,
                            service.tcp
                        );
                        report = progress.now;
                    }
                }
            } else if (progress.now - report).total_millis() >= 10_000 {
                defmt::info!(
                    "IPv4: {} rx={} tx={} arp_rx={} arp_tx={}",
                    defmt::Debug2Format(&state),
                    progress.rx.frames,
                    progress.tx.frames,
                    progress.rx.arp,
                    progress.tx.arp
                );
                report = progress.now;
            }
        },
    )
    .await;
    if !matches!(
        exit,
        Exit::Link(Error::Disconnected(_) | Error::ConnectionLost(_) | Error::Transport(_))
    ) && let Err(e) = device.0.disconnect().await
    {
        defmt::error!("AIC: disconnect failed: {}", defmt::Debug2Format(&e));
        return (Exit::Link(e), stable);
    }
    (exit, stable)
}
