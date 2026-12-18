use esp_hal::{
    Blocking,
    peripherals::{GPIO37, GPIO38, UART0},
    uart::{Uart, UartRx, UartTx},
};
use static_cell::StaticCell;

// Keep the console on the stable UART API independently of the SDMMC driver.
struct Console(UartTx<'static, Blocking>);

impl embedded_io::ErrorType for Console {
    type Error = embedded_io::ErrorKind;
}

impl embedded_io::Write for Console {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        self.0.write(bytes).map_err(|_| Self::Error::Other)
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush().map_err(|_| Self::Error::Other)
    }
}

pub fn init(
    uart: UART0<'static>,
    tx: GPIO37<'static>,
    rx: GPIO38<'static>,
) -> UartRx<'static, Blocking> {
    static CONSOLE: StaticCell<Console> = StaticCell::new();
    let uart = Uart::new(uart, Default::default())
        .unwrap()
        .with_tx(tx)
        .with_rx(rx);
    let (rx, tx) = uart.split();
    esp_log::init(CONSOLE.init(Console(tx)));
    rx
}
