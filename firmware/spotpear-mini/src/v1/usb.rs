//! Single short CDC packet per sample. A disconnected host must never block WFI.
use core::{
    fmt::{self, Write},
    sync::atomic::{AtomicU32, Ordering},
};
use firmware_spotpear_mini::telemetry::decimal;
use p4_v1::Usb;

static DROPPED: AtomicU32 = AtomicU32::new(0);

pub fn dropped() -> u32 {
    DROPPED.load(Ordering::Relaxed)
}

struct Line {
    data: [u8; 63],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        self.data
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

pub fn report(port: &Usb, fields: fmt::Arguments<'_>) {
    let mut line = Line {
        data: [0; 63],
        len: 0,
    };
    if write!(line, "p4-sys {fields}\r\n").is_ok() {
        send(port, &line.data[..line.len]);
    } else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn send(port: &Usb, packet: &[u8]) {
    if !port.try_send(packet) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

pub extern "C" fn fault(cause: u32, pc: u32) -> ! {
    if p4_v1::current_hart() == p4_runtime::Hart::Worker {
        // Only the boot hart owns USB. A missing worker tick fails its self-test.
        loop {
            core::hint::spin_loop();
        }
    }
    let mut packet = *b"p4-v1 fault cause=0000000000 pc=0000000000\r\n";
    decimal(&mut packet[18..28], cause);
    decimal(&mut packet[32..42], pc);
    // SAFETY: fatal path only; the interrupted foreground will never resume.
    unsafe { Usb::halt(&packet) }
}
