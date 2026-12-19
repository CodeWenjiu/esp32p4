//! Adapt a live AIC8800 association without coupling either protocol crate to the other.
use network::{Device, Session};
use wireless::aic8800::{
    fullmac::Error,
    sta::{Association, DataTransport},
};

pub struct SessionAdapter<'a, T>(Association<'a, T>);

impl<'a, T: DataTransport> SessionAdapter<'a, T> {
    pub fn new(association: Association<'a, T>) -> Self {
        Self(association)
    }
}

impl<T: DataTransport> Device for SessionAdapter<'_, T> {
    type Error = Error<T::Error>;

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

impl<T: DataTransport> Session for SessionAdapter<'_, T> {
    async fn close(self, cause: Option<&Self::Error>) -> Result<(), Self::Error> {
        self.0.disconnect_after(cause).await
    }
}
