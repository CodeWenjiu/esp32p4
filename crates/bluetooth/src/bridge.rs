//! One SDIO owner; the host can read events while waiting for command status.
use core::{cell::Cell, convert::Infallible, ops::ControlFlow, pin::pin};

use bt_hci::{
    PacketKind, ReadHciError,
    controller::ExternalController,
    transport::{PacketToController, PacketToHost, Transport, WithIndicator},
};
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, channel::Channel};
use wireless::aic8800::{fullmac, hci};

// H4 indicator plus the 259-byte receive buffer in bt-hci ExternalController.
struct Frame {
    bytes: [u8; 260],
    len: usize,
}

impl AsRef<[u8]> for Frame {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

pub struct Queues {
    tx: Channel<NoopRawMutex, Frame, 2>,
    rx: Channel<NoopRawMutex, Frame, 8>,
}

pub type Controller<'a> = ExternalController<Wire<&'a Queues>, 2>;
pub type Error = ReadHciError<Infallible>;

/// Packet transport for an exclusive external controller. One reader and one
/// writer can progress concurrently. A read must survive cancellation without
/// losing a partial packet. Both directions include the H4 indicator.
pub trait H4 {
    fn receive(&self, buffer: &mut [u8; 260]) -> impl Future<Output = Result<usize, Error>>;
    fn send(&self, packet: &[u8]) -> impl Future<Output = Result<(), Error>>;
}

impl H4 for &Queues {
    async fn receive(&self, buffer: &mut [u8; 260]) -> Result<usize, Error> {
        let frame = self.rx.receive().await;
        *buffer = frame.bytes;
        Ok(frame.len)
    }

    async fn send(&self, packet: &[u8]) -> Result<(), Error> {
        let mut bytes = [0; 260];
        let len = packet.len();
        bytes
            .get_mut(..len)
            .ok_or(Error::BufferTooSmall)?
            .copy_from_slice(packet);
        self.tx.send(Frame { bytes, len }).await;
        Ok(())
    }
}

pub struct Wire<T>(pub(crate) T);

impl<T> embedded_io::ErrorType for Wire<T> {
    type Error = Error;
}

impl<T: H4> Transport for Wire<T> {
    async fn read<'a, P: PacketToHost<'a>>(&self, buf: &'a mut [u8]) -> Result<P, Error> {
        let mut frame = [0; 260];
        let len = self.0.receive(&mut frame).await?;
        let mut data = frame.get(..len).ok_or(Error::BufferTooSmall)?;
        let kind = PacketKind::read(&mut data)?;
        let packet = P::read_hci(kind, &mut data, buf)?;
        if !data.is_empty() {
            return Err(Error::InvalidValue);
        }
        Ok(packet)
    }

    async fn write<P: PacketToController>(&self, packet: &P) -> Result<(), Error> {
        let packet = WithIndicator::new(packet);
        let mut bytes = [0; 260];
        let len = packet.size();
        let mut dest = bytes.get_mut(..len).ok_or(Error::BufferTooSmall)?;
        packet
            .write_hci(&mut dest)
            .map_err(|_| Error::BufferTooSmall)?;
        if !dest.is_empty() {
            return Err(Error::InvalidValue);
        }
        self.0.send(&bytes[..len]).await
    }
}

/// Run an application-defined host for the lifetime of an exclusive mailbox.
/// The controller borrows bounded queues and cannot escape the callback. Its
/// runner and application must progress concurrently on the same executor.
/// Finish all host operations (including disconnect) before returning: only
/// the currently submitted SDIO transfer is drained. Queued requests cause
/// an error rather than being transmitted after their owner has gone away.
pub async fn with_controller<T: fullmac::Transport, R>(
    mailbox: hci::Mailbox<T>,
    host: impl AsyncFnOnce(Controller<'_>) -> R,
) -> Result<R, hci::Error<T::Error>> {
    let queues = Queues {
        tx: Channel::new(),
        rx: Channel::new(),
    };
    let stop = Cell::new(false);
    let mut io = pin!(mailbox.run(
        || if stop.get() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(queues.tx.try_receive().ok())
        },
        |packet| {
            let mut bytes = [0; 260];
            let len = packet.len();
            let Some(dest) = bytes.get_mut(..len) else {
                return false;
            };
            dest.copy_from_slice(packet);
            queues.rx.try_send(Frame { bytes, len }).is_ok()
        },
    ));
    match select(io.as_mut(), host(Controller::new(Wire(&queues)))).await {
        Either::First(result) => {
            result?;
            Err(hci::Error::UnexpectedPacket)
        }
        Either::Second(result) => {
            // Do not cancel a DMA operation or abandon a pending SEND_CFM.
            stop.set(true);
            io.await?;
            if !queues.tx.is_empty() {
                return Err(hci::Error::UnsentPacket);
            }
            Ok(result)
        }
    }
}
