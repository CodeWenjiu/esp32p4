//! Single-owner SDIO routing for an already verified combo controller.
//! No DMA operation is raced against a client future. A client delay, in
//! contrast, must never hold the physical bus or stall its sibling.
use super::{
    BLOCK_SIZE, MAX_RX_BLOCKS, control,
    data::{self, Packet},
    fullmac::Transport,
    hci::{self, Mailbox},
    sta::DataTransport,
};
use core::{
    cell::{Cell, RefCell},
    future::poll_fn,
    pin::pin,
    task::{Poll, Waker},
};
use zeroize::Zeroize;

const TX: usize = 3 * BLOCK_SIZE as usize;
const WIFI_RX: usize = MAX_RX_BLOCKS as usize * BLOCK_SIZE as usize;
const BT_RX: usize = 12 * 1024;
/// Per client: one TX slot and two RX banks. The delivered bank must remain
/// stable across sends while the other client can cause new FIFO reads.
pub const WORKSPACE_BYTES: usize = 2 * (TX + WIFI_RX + BT_RX);

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Storage,
    Bus(E),
    Frame(control::Error),
    Overflow,
    UnexpectedConfirmation,
    MissingConfirmation,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PortError {
    Abandoned,
    InvalidFrame,
}

#[derive(Clone, Copy)]
enum Op {
    Send(usize),
    Receive,
    Credits,
}

struct Bank<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

// A management frame may contain a key. Wipe even if the driver is
// dropped with a queued frame or while awaiting a physical transfer.
#[derive(Default)]
struct Tx<'a>(&'a mut [u8]);

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

struct Lane<'a> {
    tx: Cell<Tx<'a>>,
    inbox: RefCell<Bank<'a>>,
    request: Cell<Option<Op>>,
    reply: Cell<Option<u8>>,
    waiter: Cell<Option<Waker>>,
}

impl<'a> Lane<'a> {
    fn new(storage: &'a mut [u8]) -> (Self, &'a mut [u8]) {
        let (tx, banks) = storage.split_at_mut(TX);
        let (bytes, rx) = banks.split_at_mut(banks.len() / 2);
        (
            Self {
                tx: Cell::new(Tx(tx)),
                inbox: RefCell::new(Bank { bytes, len: 0 }),
                request: Cell::new(None),
                reply: Cell::new(None),
                waiter: Cell::new(None),
            },
            rx,
        )
    }

    async fn request(&self, op: Op) -> Result<u8, PortError> {
        // Cancellation must never let a later request collect an old reply.
        if self.request.get().is_some() || self.reply.get().is_some() {
            return Err(PortError::Abandoned);
        }
        self.request.set(Some(op));
        poll_fn(|cx| {
            if let Some(value) = self.reply.take() {
                return Poll::Ready(Ok(value));
            }
            self.waiter.set(Some(cx.waker().clone()));
            Poll::Pending
        })
        .await
    }
}

/// Borrowed, single-client port. Only the Wi-Fi port escapes the HCI wrapper.
pub struct Port<'p, 's, F> {
    lane: &'p Lane<'s>,
    rx: &'s mut [u8],
    delay: fn(u32) -> F,
    mac: Option<[u8; 6]>,
    bluetooth: bool,
}

impl<F: Future<Output = ()>> Transport for Port<'_, '_, F> {
    type Error = PortError;

    fn fallback_mac(&self) -> Option<[u8; 6]> {
        self.mac
    }

    async fn wait_ms(&mut self, ms: u32) {
        (self.delay)(ms).await
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), Self::Error> {
        let hci =
            frame.get(2) == Some(&0x11) && frame.get(8..10) == Some(&hci::SEND_REQ.to_le_bytes());
        if frame.is_empty()
            || frame.len() > TX
            || !frame.len().is_multiple_of(BLOCK_SIZE.into())
            || self.bluetooth != hci
        {
            return Err(PortError::InvalidFrame);
        }
        if self.lane.request.get().is_some() || self.lane.reply.get().is_some() {
            return Err(PortError::Abandoned);
        }
        let slot = self.lane.tx.take();
        slot.0[..frame.len()].copy_from_slice(frame);
        self.lane.tx.set(slot);
        self.lane.request(Op::Send(frame.len())).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, Self::Error> {
        self.lane.request(Op::Receive).await?;
        let mut inbox = self.lane.inbox.borrow_mut();
        core::mem::swap(&mut self.rx, &mut inbox.bytes);
        Ok(core::mem::take(&mut inbox.len))
    }

    fn rx_buffer(&mut self) -> &[u8] {
        self.rx
    }
}

impl<F: Future<Output = ()>> DataTransport for Port<'_, '_, F> {
    async fn credits(&mut self) -> Result<u8, Self::Error> {
        self.lane.request(Op::Credits).await
    }
}

fn dispatch<E>(
    mut bytes: &[u8],
    lanes: &[Lane<'_>; 2],
    outstanding: &mut bool,
) -> Result<(), Error<E>> {
    while !bytes.is_empty() && !bytes.starts_with(&[0, 0]) {
        let (packet, n) = data::split(bytes).map_err(Error::Frame)?;
        let bt = match packet {
            Packet::Message(msg) if msg.id == hci::SEND_CFM => {
                if !*outstanding || msg.params.len() != 1 {
                    return Err(Error::UnexpectedConfirmation);
                }
                *outstanding = false;
                true
            }
            Packet::Message(msg) => msg.id == hci::RECV_IND,
            Packet::Data(_) | Packet::Other => false,
        };
        let mut bank = lanes[usize::from(bt)].inbox.borrow_mut();
        let end = bank.len + n;
        let start = bank.len;
        bank.bytes
            .get_mut(start..end)
            .ok_or(Error::Overflow)?
            .copy_from_slice(&bytes[..n]);
        bank.len = end;
        bytes = &bytes[n..];
    }
    if bytes.iter().any(|&b| b != 0) {
        return Err(Error::Frame(control::Error::InvalidLength(0)));
    }
    Ok(())
}

/// Poll both protocols in `app` on this task. Each gets at most one operation
/// ahead of a waiting sibling. Physical errors terminate both ports; neither
/// a failed nor a cancelled session can give the underlying FIFO back.
pub async fn run<'s, T: DataTransport, F: Future<Output = ()>, R>(
    mailbox: Mailbox<T>,
    storage: &'s mut [u8],
    delay: fn(u32) -> F,
    app: impl for<'p> AsyncFnOnce(Port<'p, 's, F>, Mailbox<Port<'p, 's, F>>) -> R,
) -> Result<R, Error<T::Error>> {
    let storage = storage.get_mut(..WORKSPACE_BYTES).ok_or(Error::Storage)?;
    let (wifi, bt) = storage.split_at_mut(TX + 2 * WIFI_RX);
    let (wifi, wifi_rx) = Lane::new(wifi);
    let (bt, bt_rx) = Lane::new(bt);
    let lanes = [wifi, bt];
    let (mut io, info) = mailbox.into_parts();
    let wifi = Port {
        lane: &lanes[0],
        rx: wifi_rx,
        delay,
        mac: io.fallback_mac(),
        bluetooth: false,
    };
    let bt = Port {
        lane: &lanes[1],
        rx: bt_rx,
        delay,
        mac: None,
        bluetooth: true,
    };
    let mut clients = pin!(app(wifi, Mailbox::from_port(bt, info)));
    let mut first = 1;
    let mut outstanding = false;
    loop {
        let next = poll_fn(|cx| {
            if let Poll::Ready(done) = clients.as_mut().poll(cx) {
                return Poll::Ready(Err(done));
            }
            for index in [first, 1 - first] {
                if let Some(op) = lanes[index].request.take() {
                    return Poll::Ready(Ok((index, op)));
                }
            }
            Poll::Pending
        })
        .await;
        let (index, op) = match next {
            Ok(next) => next,
            Err(_) if outstanding => return Err(Error::MissingConfirmation),
            Err(done) => return Ok(done),
        };
        first = 1 - index;
        let lane = &lanes[index];
        let reply = match op {
            Op::Credits => io.credits().await.map_err(Error::Bus)?,
            Op::Send(n) => {
                let frame = lane.tx.take();
                let result = io.send(&frame.0[..n]).await;
                frame.0[..n].zeroize();
                lane.tx.set(frame);
                result.map_err(Error::Bus)?;
                outstanding |= index == 1;
                0
            }
            Op::Receive => {
                if lane.inbox.borrow().len == 0 {
                    let n = io.receive().await.map_err(Error::Bus)?;
                    let bytes = io
                        .rx_buffer()
                        .get(..n)
                        .ok_or(Error::Frame(control::Error::Truncated))?;
                    dispatch(bytes, &lanes, &mut outstanding)?;
                }
                0
            }
        };
        lane.reply.set(Some(reply));
        if let Some(waker) = lane.waiter.take() {
            waker.wake();
        }
    }
}
