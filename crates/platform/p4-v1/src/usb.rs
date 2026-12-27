//! Nonblocking USB Serial/JTAG writes on the foreground hart.
use esp32p4::{USB_DEVICE, usb_device::RegisterBlock};

pub struct Usb(pub(crate) USB_DEVICE);

impl Usb {
    /// Consume one byte from EP1 OUT on the foreground hart.
    pub fn try_read(&self) -> Option<u8> {
        self.0
            .ep1_conf()
            .read()
            .serial_out_ep_data_avail()
            .bit()
            .then(|| self.0.ep1().read().rdwr_byte().bits())
    }

    /// Queue a single short packet, or drop the entire packet on backpressure.
    pub fn try_send(&self, packet: &[u8]) -> bool {
        send(&self.0, packet)
    }

    /// # Safety
    /// Only for a fatal trap on the boot hart with interrupts masked. The
    /// interrupted code must never resume and no other hart may use USB.
    pub unsafe fn halt(packet: &[u8]) -> ! {
        // SAFETY: exclusive fatal path, including traps before Startup::init.
        let port = unsafe { &*USB_DEVICE::PTR };
        loop {
            send(port, packet);
            riscv::asm::wfi();
        }
    }
}

fn send(port: &RegisterBlock, packet: &[u8]) -> bool {
    if packet.len() >= 64 {
        return false;
    }
    if !port.ep1_conf().read().serial_in_ep_data_free().bit() {
        // Re-submit a packet left pending by the ROM.
        port.ep1_conf().write(|w| w.wr_done().set_bit());
        return false;
    }
    for &byte in packet {
        // SAFETY: EP1 accepts the full 8-bit data range.
        port.ep1().write(|w| unsafe { w.rdwr_byte().bits(byte) });
    }
    port.ep1_conf().write(|w| w.wr_done().set_bit());
    true
}
