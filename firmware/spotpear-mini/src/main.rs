//! Spotpear Mini on ESP32-P4 v1.3. The Flash and ROM-download paths join
//! before any Rust code. This image deliberately does not link the v3 HAL.
#![no_std]
#![no_main]

mod radio;
mod v1;

use core::{arch::global_asm, panic::PanicInfo};

global_asm!(
    include_str!("v1/start.S"),
    main = sym main,
    fault = sym v1::usb::fault,
    line = const p4_v1::TIMER_LINE,
);

// esp_app_desc_t, independent of esp-bootloader-esp-idf's v3 HAL dependency.
// espflash supplies the ELF SHA-256 at 0x90 when packaging the application.
#[used]
#[unsafe(link_section = ".flash.appdesc")]
static APP_DESC: [u8; 256] = {
    const fn put(desc: &mut [u8; 256], offset: usize, bytes: &[u8]) {
        assert!(bytes.len() < 32);
        let mut i = 0;
        while i < bytes.len() {
            desc[offset + i] = bytes[i];
            i += 1;
        }
    }
    let mut desc = [0; 256];
    put(&mut desc, 0, &0xabcd5432u32.to_le_bytes());
    put(&mut desc, 16, env!("CARGO_PKG_VERSION").as_bytes());
    put(&mut desc, 48, env!("CARGO_BIN_NAME").as_bytes());
    put(&mut desc, 112, b"Rust");
    put(&mut desc, 178, &u16::MAX.to_le_bytes());
    desc[180] = 16; // log2(64 KiB MMU page)
    desc
};

extern "C" fn main(flash: u32) -> ! {
    v1::boot::run(flash != 0)
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    v1::usb::fault(u32::MAX, 0)
}
