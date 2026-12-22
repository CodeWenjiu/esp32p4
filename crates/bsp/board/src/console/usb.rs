use super::{LogQueue, Output, install, refill};
use esp_hal::{
    Blocking,
    peripherals::{GPIO24, GPIO25, USB_DEVICE},
    usb::usb_serial_jtag::{ConfigError, RxError, UsbSerialJtag, UsbSerialJtagRx, UsbSerialJtagTx},
};

pub(super) type Tx = UsbSerialJtagTx<'static, Blocking>;
pub struct UsbRx(UsbSerialJtagRx<'static, Blocking>);

impl crate::Console for UsbRx {
    type Error = RxError;

    fn try_read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.read_buffered(buf)
    }
}

pub(crate) fn usb_serial_jtag(
    device: USB_DEVICE<'static>,
    dp: GPIO25<'static>,
    dm: GPIO24<'static>,
) -> Result<UsbRx, ConfigError> {
    let mut port = UsbSerialJtag::new(device, dp, dm, Default::default())?;
    port.set_interrupt_handler(refill);
    let (rx, tx) = port.split();
    install(Output::Usb(tx));
    Ok(UsbRx(rx))
}

pub(super) fn pump(tx: &mut Tx, queue: &mut LogQueue<512>) {
    let regs = USB_DEVICE::regs();
    // Clear before testing readiness, so a host read racing the test stays pending.
    regs.int_clr()
        .write(|w| w.serial_in_empty().clear_bit_by_one());
    if !tx.write_ready() {
        // Re-submit a packet left by the ROM on cold boot (esp-hal #7044).
        regs.ep1_conf().modify(|_, w| w.wr_done().set_bit());
    }
    let pending = queue.drain(|bytes| {
        if tx.write_ready() {
            tx.write(bytes).unwrap_or(0)
        } else {
            0
        }
    });
    // Short packets need WR_DONE; a full final packet may need a subsequent ZLP.
    let pending = pending || !tx.try_flush();
    regs.int_ena()
        .modify(|_, w| w.serial_in_empty().bit(pending));
}
