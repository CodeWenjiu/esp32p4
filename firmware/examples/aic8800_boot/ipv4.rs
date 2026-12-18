//! Adapt the authorized FullMAC link to the generic Ethernet runner.
use esp_hal::time::Instant;
use espp4_a::sdio::{Channel, TransferError};
use network::{Buffers, Config, Device, State};
use wireless::aic8800::{fullmac::Error, sta::Association};

pub type Exit = network::Exit<Error<TransferError>>;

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
) -> (Exit, bool) {
    let mut device = Wifi(link);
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
            if state != previous {
                previous = state;
                defmt::info!("IPv4: {}", defmt::Debug2Format(&state));
            }
            if matches!(state, State::Online(_)) && progress.state_for_ms >= 60_000 {
                stable = true;
            }
            if (progress.now - report).total_millis() >= 10_000 {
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
