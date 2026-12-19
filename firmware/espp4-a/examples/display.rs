//! ST7102 bring-up: verify PSRAM, then exercise both VDMA frames without a heap.
#![no_std]
#![no_main]

use esp_hal::time::Instant;
use espp4_a::{
    Board,
    display::{Error, HEIGHT, Panel, WIDTH},
};
use espp4_board::Board as _;
use firmware_common::runtime;

#[esp_hal::main]
fn main() -> ! {
    let parts = Board::new(esp_hal::init(Default::default())).into_parts();
    defmt::info!("LCD: starting PSRAM and DSI (2 x 440 Mbps)");
    let mut panel = match Panel::new(parts.onboard.display, parts.onboard.psram) {
        Ok(panel) => panel,
        Err(err) => {
            defmt::error!("LCD: setup failed: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(parts.boot)
        }
    };
    defmt::info!(
        "LCD: PSRAM {=usize} bytes, testing two RGB565 buffers",
        panel.psram_bytes()
    );
    let start = Instant::now();
    if let Err(err) = panel.test_memory() {
        defmt::error!("LCD: memory test failed: {}", defmt::Debug2Format(&err));
        firmware_common::monitor_boot(parts.boot)
    }
    defmt::info!(
        "LCD: PSRAM readback OK in {=u64} ms",
        start.elapsed().as_millis()
    );
    for pixels in panel.frames_mut() {
        pattern(pixels);
    }
    runtime::run(parts.runtime, |spawner, timers| {
        spawner.spawn(show(panel, timers).expect("display task already spawned"));
    })
}

#[embassy_executor::task]
async fn show(panel: Panel, timers: runtime::Timers) {
    if let Err(err) = animate(panel, timers).await {
        defmt::error!("LCD: display failed: {}", defmt::Debug2Format(&err));
    }
}

async fn animate(panel: Panel, timers: runtime::Timers) -> Result<(), Error> {
    let (mut timer, mut pace) = timers.into_one_shots();
    defmt::info!("LCD: initializing ST7102");
    let mut display = panel.start(&mut timer).await?;
    defmt::info!("LCD: ST7102 480x854 RGB565, VSYNC observed, backlight on");
    if let Some(err) = display.take_errors() {
        defmt::error!("LCD: startup: {}", defmt::Debug2Format(&err));
    }
    pace.delay_millis_async(500).await;
    if let Some(err) = display.take_errors() {
        defmt::error!("LCD: static scan: {}", defmt::Debug2Format(&err));
    }

    let mut x = 0;
    loop {
        let start = Instant::now();
        let mut faulty_samples = 0u32;
        for flip in 1..=60 {
            let mut frame = display.next_frame(&mut timer).await?;
            draw_cursor(frame.pixels(), x.min(2 * TRAVEL - x));
            frame.commit();
            x = (x + 4) % (2 * TRAVEL);
            pace.delay_millis_async(16).await;

            // Normally the next frame acquisition confirms the previous flip.
            // Close the window only after VDMA has accepted the last one too.
            if flip == 60 {
                display.wait_for_commit(&mut timer).await?;
            }
            if let Some(err) = display.take_errors() {
                if faulty_samples == 0 {
                    defmt::error!(
                        "LCD: first scan fault at sample {}: {}",
                        flip,
                        defmt::Debug2Format(&err)
                    );
                }
                faulty_samples += 1;
            }
        }
        let elapsed = start.elapsed().as_millis();
        if faulty_samples == 0 {
            defmt::info!("LCD: 60 flips OK in {=u64} ms", elapsed);
        } else {
            defmt::error!(
                "LCD: 60 flips in {=u64} ms, {=u32}/60 faulty samples",
                elapsed,
                faulty_samples
            );
        }
    }
}

const MARGIN: usize = 16;
const INNER: usize = WIDTH - MARGIN * 2;
const TRACK_START: usize = HEIGHT - 48;
const TRACK_END: usize = HEIGHT - MARGIN;
const CURSOR: usize = 32;
const TRAVEL: usize = INNER - CURSOR;

fn draw_cursor(pixels: &mut [u16], offset: usize) {
    let (rows, _) = pixels.as_chunks_mut::<WIDTH>();
    for row in &mut rows[TRACK_START..TRACK_END] {
        let track = &mut row[MARGIN..WIDTH - MARGIN];
        track.fill(0x18e4);
        track[offset..offset + CURSOR].fill(0xffff);
    }
}

fn pattern(pixels: &mut [u16]) {
    const BARS: [u16; 8] = [0xffff, 0xffe0, 0x07ff, 0x07e0, 0xf81f, 0xf800, 0x001f, 0];
    for (y, row) in pixels.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        row.fill(0x0842);
        if !(2..HEIGHT - 2).contains(&y) {
            row.fill(0xffff);
            continue;
        }
        row[..2].fill(0xffff);
        row[WIDTH - 2..].fill(0xffff);
        for (x, pixel) in row[MARGIN..WIDTH - MARGIN].iter_mut().enumerate() {
            let v = (x * 64 / INNER) as u16;
            *pixel = match y {
                16..=319 => BARS[x / (INNER / 8)],
                336..=383 => (v >> 1) << 11,
                384..=431 => v << 5,
                432..=479 => v >> 1,
                480..=559 => ((v >> 1) << 11) | (v << 5) | (v >> 1),
                576..=783 if (x / 16 + y / 16).is_multiple_of(2) => 0xffff,
                576..=783 => 0,
                _ => 0x0842,
            };
        }
    }
}
