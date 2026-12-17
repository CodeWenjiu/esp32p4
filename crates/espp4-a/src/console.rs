use esp_hal::{
    Blocking,
    peripherals::{GPIO37, GPIO38, UART0},
    uart::Uart,
};
use static_cell::StaticCell;

// Adapt the stable UART API to esp-log without enabling esp-hal's full
// `unstable` feature set for the TX-only driver.
struct Console(Uart<'static, Blocking>);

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

pub fn init(uart: UART0<'static>, tx: GPIO37<'static>, rx: GPIO38<'static>) {
    static CONSOLE: StaticCell<Console> = StaticCell::new();
    let uart = Uart::new(uart, Default::default())
        .unwrap()
        .with_tx(tx)
        .with_rx(rx);
    esp_log::init(CONSOLE.init(Console(uart)));
}
