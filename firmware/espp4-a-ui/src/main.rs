#![no_std]
#![no_main]

use firmware_espp4_a_ui::{Dashboard, device};

#[esp_hal::main]
fn main() -> ! {
    let mut last_second = None;
    device::run(
        Dashboard::new,
        |ui| ui.set_show_display(!ui.get_show_display()),
        move |ui, now_ms, stats| {
            let seconds = now_ms / 1000;
            if last_second != Some(seconds) {
                last_second = Some(seconds);
                ui.update_clock(seconds);
                ui.set_psram_mib(stats.psram_mib);
                ui.set_heap_limit_kib(stats.heap_limit_kib);
                ui.set_heap_kib(stats.heap_kib);
                ui.set_faulty_samples(stats.faulty_samples);
                ui.set_draw_us(stats.draw_us);
            }
            1000 - (now_ms % 1000) as u32
        },
    )
}
