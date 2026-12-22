//! Sequenced UART H4 link to the Bumble peer. No SDIO access here.
use bluetooth::{H4, TransportError};
use board::{Console, Model, smartarduino::P4DevKit};
use core::cell::{Cell, RefCell};
use p4_runtime::time::Timer;
use wireless::provision::virtual_hci::{Direction::*, HEADER, MAX};

struct Reader {
    serial: <P4DevKit as Model>::Console,
    buf: [u8; MAX],
    used: usize,
    sequence: u16,
}

impl Reader {
    // Keep partial reads outside the future: the host may cancel and repoll.
    fn poll(&mut self, out: &mut [u8; 260]) -> Result<Option<usize>, TransportError> {
        let end = if self.used < HEADER {
            HEADER
        } else {
            ToHost
                .size(&self.buf, self.sequence)
                .ok_or(TransportError::InvalidValue)?
        };
        self.used += self
            .serial
            .try_read(&mut self.buf[self.used..end])
            .map_err(|_| TransportError::InvalidValue)?;
        if self.used < end || end == HEADER {
            return Ok(None);
        }
        let packet = ToHost
            .decode(self.sequence, &self.buf[..end])
            .ok_or(TransportError::InvalidValue)?;
        out[..packet.len()].copy_from_slice(packet);
        self.used = 0;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(Some(packet.len()))
    }
}

pub struct Link {
    rx: RefCell<Reader>,
    tx: Cell<u16>,
}

impl H4 for Link {
    async fn receive(&self, out: &mut [u8; 260]) -> Result<usize, TransportError> {
        loop {
            if let Some(n) = self.try_receive(out)? {
                return Ok(n);
            }
            Timer::after_millis(1).await;
        }
    }

    async fn send(&self, packet: &[u8]) -> Result<(), TransportError> {
        let mut buf = [0; MAX];
        let sequence = self.tx.get();
        let frame = ToController
            .encode(sequence, packet, &mut buf)
            .ok_or(TransportError::InvalidValue)?;
        defmt::info!("BV: tx {=[u8]:02x}", frame);
        self.tx.set(sequence.wrapping_add(1));
        Ok(())
    }
}

impl Link {
    pub fn new(serial: <P4DevKit as Model>::Console) -> Self {
        Self {
            rx: RefCell::new(Reader {
                serial,
                buf: [0; MAX],
                used: 0,
                sequence: 0,
            }),
            tx: Cell::new(0),
        }
    }

    pub fn try_receive(&self, out: &mut [u8; 260]) -> Result<Option<usize>, TransportError> {
        self.rx.borrow_mut().poll(out)
    }
}
