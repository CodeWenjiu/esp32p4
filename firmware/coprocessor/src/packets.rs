use crate::{CAPABILITIES, READY, Service};
use coprocessor::{
    CAP_PACKETS, CAP_SURVEY, Error, SessionError,
    packet::{BulkLink, Command, DEPTH, Descriptor, MTU, Response, SURVEY_PORT, Window},
};

/// A bounded packet transform. A handler must finish using the borrowed slots
/// before returning. A zero or oversized result terminates the session.
pub trait Processor {
    const SURVEY: bool = false;
    fn process(
        &mut self,
        port: u8,
        input: &[u8],
        output: &mut [u8; MTU],
    ) -> impl Future<Output = usize>;
}

pub struct Echo;
impl Processor for Echo {
    async fn process(&mut self, _: u8, input: &[u8], output: &mut [u8; MTU]) -> usize {
        output[..input.len()].copy_from_slice(input);
        input.len()
    }
}

#[repr(align(4))]
struct Slot([u8; MTU]);

/// Storage only. Queue metadata belongs to the boot session, not these reusable bytes.
pub struct Buffers {
    rx: [Slot; DEPTH as usize],
    tx: [Slot; DEPTH as usize],
}

impl Buffers {
    pub const fn new() -> Self {
        Self {
            rx: [const { Slot([0; MTU]) }; DEPTH as usize],
            tx: [const { Slot([0; MTU]) }; DEPTH as usize],
        }
    }
}

impl Default for Buffers {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Default)]
struct Queue {
    head: u8,
    used: u8,
    packets: [Option<Descriptor>; DEPTH as usize],
}

impl Queue {
    fn tail(&self) -> usize {
        usize::from((self.head + self.used) % DEPTH)
    }
    fn front(&self) -> Option<Descriptor> {
        self.packets[usize::from(self.head)]
    }
    fn push(&mut self, packet: Descriptor) {
        debug_assert!(self.used < DEPTH);
        self.packets[self.tail()] = Some(packet);
        self.used += 1;
    }
    fn pop(&mut self) {
        debug_assert!(self.used > 0);
        self.packets[usize::from(self.head)] = None;
        self.head = (self.head + 1) % DEPTH;
        self.used -= 1;
    }
}

#[derive(Default)]
struct Queues {
    rx: Queue,
    tx: Queue,
}
impl Queues {
    fn window(&self) -> Window {
        Window {
            credits: DEPTH - self.rx.used,
            queued: self.tx.used,
        }
    }

    // Each offer adds at most one packet; each pull frees at most one slot.
    async fn pump(
        &mut self,
        storage: &mut Buffers,
        processor: &mut impl Processor,
    ) -> Result<(), Error> {
        let Some(packet) = self.rx.front() else {
            return Ok(());
        };
        if self.tx.used == DEPTH {
            return Ok(());
        }
        let input = &storage.rx[usize::from(self.rx.head)].0[..packet.size()];
        let output = &mut storage.tx[self.tx.tail()].0;
        output.fill(0);
        let n = processor.process(packet.port, input, output).await;
        let data = output.get(..n).ok_or(Error::Length)?;
        self.tx.push(Descriptor::new(packet.port, data)?);
        self.rx.pop();
        Ok(())
    }
}

/// A grant reserves one ingress slot until the exact body is received. Never
/// publish corrupt data or consume a TX slot before the link finishes with it.
pub async fn serve_packets<L: BulkLink, P: Processor>(
    mut link: L,
    mut uptime_ms: impl FnMut() -> u64,
    storage: &mut Buffers,
    mut processor: P,
) -> Result<(), SessionError<L::Error>> {
    use SessionError::{Link, Protocol};
    let mut service = Service::default();
    let mut queues = Queues::default();
    let caps = CAPABILITIES | CAP_PACKETS | if P::SURVEY { CAP_SURVEY } else { 0 };
    link.send(&READY.encode()).await.map_err(Link)?;
    loop {
        let frame = link.receive().await.map_err(Link)?;
        let Some((seq, command)) = Command::decode(&frame).map_err(Protocol)? else {
            let reply = service
                .control(&frame, uptime_ms(), caps)
                .map_err(Protocol)?;
            link.send(&reply).await.map_err(Link)?;
            continue;
        };
        service.check_sequence(seq).map_err(Protocol)?;
        let required = service.required.ok_or(Protocol(Error::NotOpen))?;
        match command {
            Command::Window => link
                .send(&Response::Window(queues.window()).encode(seq))
                .await
                .map_err(Link)?,
            Command::Offer(packet) => {
                if packet.port == SURVEY_PORT && required & CAP_SURVEY == 0 {
                    return Err(Protocol(Error::NotOpen));
                }
                let window = queues.window();
                link.send(&Response::Grant(window).encode(seq))
                    .await
                    .map_err(Link)?;
                if window.credits != 0 {
                    let bytes = &mut storage.rx[queues.rx.tail()].0[..packet.size()];
                    link.receive_data(bytes).await.map_err(Link)?;
                    packet.verify(bytes).map_err(Protocol)?;
                    queues.rx.push(packet);
                    queues
                        .pump(storage, &mut processor)
                        .await
                        .map_err(Protocol)?;
                    link.send(&Response::Published(queues.window()).encode(seq))
                        .await
                        .map_err(Link)?;
                }
            }
            Command::Pull => {
                let packet = queues.tx.front();
                link.send(&Response::Packet(packet).encode(seq))
                    .await
                    .map_err(Link)?;
                if let Some(packet) = packet {
                    let bytes = &storage.tx[usize::from(queues.tx.head)].0[..packet.size()];
                    link.send_data(bytes).await.map_err(Link)?;
                    queues.tx.pop();
                    queues
                        .pump(storage, &mut processor)
                        .await
                        .map_err(Protocol)?;
                }
            }
        }
        service.requests += 1;
    }
}
