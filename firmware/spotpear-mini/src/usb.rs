//! Single short CDC packet per sample. A disconnected host must never block WFI.
use esp32p4::usb_device::RegisterBlock;

fn send(port: &RegisterBlock, packet: &[u8]) {
    if !port.ep1_conf().read().serial_in_ep_data_free().bit() {
        // Re-submit a packet left pending by the ROM; drop this whole sample.
        port.ep1_conf().write(|w| w.wr_done().set_bit());
        return;
    }
    for &byte in packet {
        // SAFETY: EP1 accepts the full 8-bit data range.
        port.ep1().write(|w| unsafe { w.rdwr_byte().bits(byte) });
    }
    port.ep1_conf().write(|w| w.wr_done().set_bit());
}

fn decimal(field: &mut [u8], mut value: u32) {
    for byte in field.iter_mut().rev() {
        *byte = b'0' + (value % 10) as u8;
        value /= 10;
    }
}

pub fn sample(port: &RegisterBlock, flash: bool, us: u32, irqs: u32, idle: u32, mhz: u32) {
    let mut packet = *b"p4-v1 RAM us=0000000000 irq=0000000000 idle=0000000 MHz=000\r\n";
    if flash {
        packet[6..9].copy_from_slice(b"APP");
    }
    decimal(&mut packet[13..23], us);
    decimal(&mut packet[28..38], irqs);
    decimal(&mut packet[44..51], idle);
    decimal(&mut packet[56..59], mhz);
    send(port, &packet);
}

pub extern "C" fn fault(cause: u32, pc: u32) -> ! {
    let mut packet = *b"p4-v1 fault cause=0000000000 pc=0000000000\r\n";
    decimal(&mut packet[18..28], cause);
    decimal(&mut packet[32..42], pc);
    // SAFETY: fatal path only; the interrupted foreground will never resume.
    let port = unsafe { &*esp32p4::USB_DEVICE::PTR };
    loop {
        send(port, &packet);
        riscv::asm::wfi();
    }
}
