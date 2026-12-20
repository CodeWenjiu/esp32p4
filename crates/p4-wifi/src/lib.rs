//! ESP32-P4 SDIO transport and IPv4 session adapters. Pin selection belongs
//! to the board; scanning, credentials and reconnection policy to firmware.
#![no_std]
#![forbid(unsafe_code)]
use network::{Config, Exit, Network, Progress, Resources, Session, Stack};

pub mod aic8800;
pub mod sdio;

pub struct Wifi<S> {
    link: S,
    config: Config,
}

impl<S: Session> Wifi<S> {
    pub fn new(link: S) -> Self {
        Self {
            link,
            config: Config::Dhcp,
        }
    }

    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    pub fn mac(&self) -> [u8; 6] {
        self.link.mac()
    }

    /// Use a fresh seed per session. Dropping this future also discards the link.
    pub async fn run<R, const TCP: usize, const UDP: usize, const TCP_RX: usize>(
        mut self,
        seed: u64,
        storage: &mut Resources<TCP, UDP, TCP_RX>,
        app: impl AsyncFnOnce(&Network<'_>) -> R,
    ) -> Result<R, Exit<S::Error>> {
        let result = network::run_with(&mut self.link, seed, self.config, storage, now, app).await;
        self.link.finish(result).await
    }

    /// Low-level responder path for applications which need direct socket access.
    pub async fn run_raw<const TCP_RX: usize>(
        mut self,
        seed: u64,
        storage: &mut Resources<1, 1, TCP_RX>,
        on_poll: impl FnMut(&mut Stack<'_>, &Progress),
    ) -> Exit<S::Error> {
        let exit = network::run(&mut self.link, seed, self.config, storage, now, on_poll).await;
        match self
            .link
            .finish::<core::convert::Infallible>(Err(exit))
            .await
        {
            Err(exit) => exit,
            Ok(never) => match never {},
        }
    }
}

fn now() -> network::Instant {
    network::Instant::from_millis(
        esp_hal::time::Instant::now()
            .duration_since_epoch()
            .as_millis() as i64,
    )
}
