use crate::{log_queue::LogQueue, p4::is_buffered_logging};
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::{
    Blocking,
    peripherals::{GPIO37, GPIO38, UART0},
    uart::{Uart, UartRx, UartTx},
};
use static_cell::StaticCell;

// TX is shared only by the esp-log sink and its FIFO interrupt. The RX half
// stays in blocking mode (try_read); it must not install another UART0 ISR.
struct Transmitter {
    tx: UartTx<'static, Blocking>,
    queue: LogQueue<512>,
    dropped: u32,
}

static TX: Mutex<RefCell<Option<Transmitter>>> = Mutex::new(RefCell::new(None));

impl Transmitter {
    fn pump(&mut self, blocking: bool) {
        let regs = UART0::regs();
        regs.int_clr()
            .write(|w| w.txfifo_empty().clear_bit_by_one());
        while !self.queue.front().is_empty() && (blocking || self.tx.write_ready()) {
            // The HAL writes at most the free FIFO space. No competing writer
            // can take that space between write_ready and write.
            let Ok(n) = self.tx.write(self.queue.front()) else {
                break;
            };
            self.queue.consume(n);
        }
        regs.int_ena()
            .modify(|_, w| w.txfifo_empty().bit(!self.queue.front().is_empty()));
    }
}

#[esp_hal::handler]
fn refill() {
    critical_section::with(|cs| {
        if let Some(tx) = TX.borrow_ref_mut(cs).as_mut() {
            tx.pump(false);
        }
    });
}

struct Console;

impl embedded_io::ErrorType for Console {
    type Error = embedded_io::ErrorKind;
}

impl embedded_io::Write for Console {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        critical_section::with(|cs| {
            let mut state = TX.borrow_ref_mut(cs);
            let tx = state.as_mut().ok_or(Self::Error::Other)?;
            if is_buffered_logging() {
                tx.queue.stage(bytes);
                Ok(bytes.len())
            } else {
                // Panic can interrupt deferred output. Finish committed frames
                // before writing directly without depending on interrupts.
                if !tx.queue.front().is_empty() {
                    tx.pump(true);
                }
                tx.tx.write(bytes).map_err(|_| Self::Error::Other)
            }
        })
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        critical_section::with(|cs| {
            let mut state = TX.borrow_ref_mut(cs);
            let tx = state.as_mut().ok_or(Self::Error::Other)?;
            if !is_buffered_logging() {
                return tx.tx.flush().map_err(|_| Self::Error::Other);
            }
            if !tx.queue.commit() {
                tx.dropped = tx.dropped.saturating_add(1);
            }
            tx.pump(false);
            Ok(())
        })
    }
}

pub fn dropped_frames() -> u32 {
    critical_section::with(|cs| TX.borrow_ref(cs).as_ref().map_or(0, |tx| tx.dropped))
}

pub fn init(
    uart: UART0<'static>,
    tx: GPIO37<'static>,
    rx: GPIO38<'static>,
) -> UartRx<'static, Blocking> {
    static CONSOLE: StaticCell<Console> = StaticCell::new();
    let mut uart = Uart::new(uart, Default::default())
        .unwrap()
        .with_tx(tx)
        .with_rx(rx);
    uart.set_interrupt_handler(refill);
    let (rx, tx) = uart.split();
    critical_section::with(|cs| {
        TX.replace(
            cs,
            Some(Transmitter {
                tx,
                queue: LogQueue::new(),
                dropped: 0,
            }),
        );
    });
    esp_log::init(CONSOLE.init(Console));
    rx
}
