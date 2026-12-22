//! Spotpear Mini on ESP32-P4 v1.3. The Flash and ROM-download paths join
//! before any Rust code. This image deliberately does not link the v3 HAL.
#![no_std]
#![no_main]

mod interrupt;
mod time;
mod usb;

use core::{
    arch::global_asm,
    panic::PanicInfo,
    sync::atomic::{AtomicU32, Ordering},
};

use embassy_time::{Duration, Ticker};
use esp32p4::LP_WDT;

static IRQS: AtomicU32 = AtomicU32::new(0);

global_asm!(
    include_str!("start.S"),
    main = sym run, fault = sym usb::fault, irqs = sym IRQS, line = const interrupt::LINE,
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

extern "C" fn run(flash: u32) -> ! {
    // SAFETY: this is the only entry on the boot hart. The other hart stays
    // parked, and neither the ISR nor the ROM uses these peripherals again.
    let watchdog = unsafe { LP_WDT::steal() };
    let port = unsafe { esp32p4::USB_DEVICE::steal() };
    time::init();
    let mhz = measure_mhz();
    interrupt::init();
    p4_runtime::run(
        |spawner| spawner.spawn(monitor(port, watchdog, flash != 0, mhz).expect("one monitor")),
        time::prepare_sleep,
        riscv::asm::wfi,
        |_| {},
    )
}

fn measure_mhz() -> u32 {
    // Compare active CPU cycles with one XTAL-derived millisecond before WFI.
    let start = time::micros();
    let cycles = riscv::register::mcycle::read();
    while time::micros() - start < 1_000 {}
    let elapsed = riscv::register::mcycle::read().wrapping_sub(cycles);
    ((elapsed + 500) / 1_000) as u32
}

#[embassy_executor::task]
async fn monitor(port: esp32p4::USB_DEVICE, watchdog: LP_WDT, flash: bool, mhz: u32) {
    let mut ticker = Ticker::every(Duration::from_secs(1));
    let mut previous_idle = 0;
    loop {
        // Keep the bootloader watchdog effective even with no USB host.
        if watchdog.config0().read().wdt_en().bit() {
            // SAFETY: the LP watchdog unlock key occupies the full register.
            watchdog
                .wprotect()
                .write(|w| unsafe { w.wdt_wkey().bits(0x50d8_3aa1) });
            watchdog.feed().write(|w| w.feed().set_bit());
            watchdog.wprotect().reset();
        }
        let idle = p4_runtime::idle_micros();
        usb::sample(
            &port,
            flash,
            time::micros() as u32,
            IRQS.load(Ordering::Acquire),
            idle.wrapping_sub(previous_idle),
            mhz,
        );
        previous_idle = idle;
        ticker.next().await;
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    usb::fault(u32::MAX, 0)
}
