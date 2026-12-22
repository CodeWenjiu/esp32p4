//! A board installs one defmt sink. Only the sink and its refill ISR own TX;
//! the caller retains a polling RX half and must not install a second ISR.
mod usb;

use crate::{log_queue::LogQueue, p4::is_buffered_logging};
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::{
    Blocking,
    peripherals::{GPIO37, GPIO38, UART0},
    uart::{Uart, UartRx, UartTx},
};
use static_cell::StaticCell;
pub use usb::UsbRx;
pub(crate) use usb::usb_serial_jtag;

enum Output {
    Uart(UartTx<'static, Blocking>),
    Usb(usb::Tx),
}

struct Transmitter {
    output: Output,
    queue: LogQueue<512>,
    dropped: u32,
}

static TX: Mutex<RefCell<Option<Transmitter>>> = Mutex::new(RefCell::new(None));

impl Transmitter {
    fn pump(&mut self) {
        match &mut self.output {
            Output::Uart(tx) => pump_uart(tx, &mut self.queue, false),
            Output::Usb(tx) => usb::pump(tx, &mut self.queue),
        }
    }
}

fn pump_uart(tx: &mut UartTx<'static, Blocking>, queue: &mut LogQueue<512>, blocking: bool) {
    let regs = UART0::regs();
    regs.int_clr()
        .write(|w| w.txfifo_empty().clear_bit_by_one());
    let pending = queue.drain(|bytes| {
        if blocking || tx.write_ready() {
            tx.write(bytes).unwrap_or(0)
        } else {
            0
        }
    });
    regs.int_ena().modify(|_, w| w.txfifo_empty().bit(pending));
}

#[esp_hal::handler]
fn refill() {
    critical_section::with(|cs| {
        if let Some(tx) = TX.borrow_ref_mut(cs).as_mut() {
            tx.pump();
        }
    });
}

struct Sink;

impl embedded_io::ErrorType for Sink {
    type Error = embedded_io::ErrorKind;
}

impl embedded_io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        critical_section::with(|cs| {
            let mut state = TX.borrow_ref_mut(cs);
            let tx = state.as_mut().ok_or(Self::Error::Other)?;
            // UART can finish panic reports with interrupts masked. USB must
            // never wait for an absent host while holding the logger lock.
            if let Output::Uart(uart) = &mut tx.output
                && !is_buffered_logging()
            {
                if !tx.queue.front().is_empty() {
                    pump_uart(uart, &mut tx.queue, true);
                }
                return uart.write(bytes).map_err(|_| Self::Error::Other);
            }
            tx.queue.stage(bytes);
            Ok(bytes.len())
        })
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        critical_section::with(|cs| {
            let mut state = TX.borrow_ref_mut(cs);
            let tx = state.as_mut().ok_or(Self::Error::Other)?;
            if let Output::Uart(uart) = &mut tx.output
                && !is_buffered_logging()
            {
                return uart.flush().map_err(|_| Self::Error::Other);
            }
            if !tx.queue.commit() {
                tx.dropped = tx.dropped.saturating_add(1);
            }
            tx.pump();
            Ok(())
        })
    }
}

pub fn dropped_frames() -> u32 {
    critical_section::with(|cs| TX.borrow_ref(cs).as_ref().map_or(0, |tx| tx.dropped))
}

fn install(output: Output) {
    static SINK: StaticCell<Sink> = StaticCell::new();
    let sink = SINK.init(Sink);
    critical_section::with(|cs| {
        TX.replace(
            cs,
            Some(Transmitter {
                output,
                queue: LogQueue::new(),
                dropped: 0,
            }),
        );
    });
    esp_log::init(sink);
}

pub(crate) fn uart(
    uart: UART0<'static>,
    tx: GPIO37<'static>,
    rx: GPIO38<'static>,
) -> UartRx<'static, Blocking> {
    let mut uart = Uart::new(uart, Default::default())
        .expect("UART0 log configuration")
        .with_tx(tx)
        .with_rx(rx);
    uart.set_interrupt_handler(refill);
    let (rx, tx) = uart.split();
    install(Output::Uart(tx));
    rx
}
