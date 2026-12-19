//! Run one IPv4 application on an already authorized FullMAC association.
use espp4_a::sdio::{Channel, TransferError};
use network::{Config, Device, Network, Progress, Resources, Stack};
use wireless::aic8800::{fullmac::Error, sta::Association};

pub type Exit = network::Exit<Error<TransferError>>;

pub struct Wifi<'a, 'b> {
    link: Association<'a, Channel<'b>>,
    config: Config,
}

impl<'a, 'b> Wifi<'a, 'b> {
    pub fn new(link: Association<'a, Channel<'b>>) -> Self {
        Self {
            link,
            config: Config::Dhcp,
        }
    }

    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    /// Use a fresh random seed per association. The application owns no device
    /// resources and cannot carry streams or queries across a reconnect.
    pub async fn run<R, const TCP: usize, const UDP: usize, const TCP_RX: usize>(
        mut self,
        seed: u64,
        storage: &mut Resources<TCP, UDP, TCP_RX>,
        app: impl AsyncFnOnce(&Network<'_>) -> R,
    ) -> Result<R, Exit> {
        let config = self.config;
        let result = network::run_with(&mut self, seed, config, storage, now, app).await;
        self.finish(result).await
    }

    /// Low-level responder path for applications which need direct socket access.
    pub async fn run_raw<const TCP_RX: usize>(
        mut self,
        seed: u64,
        storage: &mut Resources<1, 1, TCP_RX>,
        on_poll: impl FnMut(&mut Stack<'_>, &Progress),
    ) -> Exit {
        let config = self.config;
        let exit = network::run(&mut self, seed, config, storage, now, on_poll).await;
        match self.finish::<core::convert::Infallible>(Err(exit)).await {
            Err(exit) => exit,
            Ok(never) => match never {},
        }
    }

    async fn finish<R>(self, result: Result<R, Exit>) -> Result<R, Exit> {
        // Only issue a command when the bus is still usable and the peer has
        // not already ended this association. A cleanup failure forbids reuse.
        if !matches!(
            result,
            Err(Exit::Link(
                Error::Disconnected(_) | Error::ConnectionLost(_) | Error::Transport(_)
            ))
        ) {
            self.link.disconnect().await.map_err(Exit::Link)?;
        }
        result
    }
}

fn now() -> network::Instant {
    network::Instant::from_millis(
        esp_hal::time::Instant::now()
            .duration_since_epoch()
            .as_millis() as i64,
    )
}

impl Device for Wifi<'_, '_> {
    type Error = Error<TransferError>;

    fn mac(&self) -> [u8; 6] {
        self.link.mac()
    }
    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Self::Error> {
        self.link.receive(out).await
    }
    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Self::Error> {
        self.link.transmit(frame).await
    }
    async fn wait_ms(&mut self, ms: u32) {
        self.link.wait_ms(ms).await;
    }
}
