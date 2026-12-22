//! Verify PSRAM and exercise both VDMA frames without a heap.
#![no_std]
#![no_main]

use board::{Board, Display, smartarduino::P4DevKit};
use display::p4::{Error, Panel};
use esp_hal::time::Instant;
use firmware_common::psram::Psram;
use p4_runtime as runtime;

#[esp_hal::main]
fn main() -> ! {
    let Board { soc, devices } = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    defmt::info!("LCD: starting PSRAM and DSI");
    let mut psram = Psram::new(devices.psram, Default::default());
    let mut panel = match devices.display.into_panel(|bytes| psram.reserve(bytes)) {
        Ok(panel) => panel,
        Err(err) => {
            defmt::error!("LCD: setup failed: {}", defmt::Debug2Format(&err));
            firmware_common::monitor_boot(devices.boot)
        }
    };
    defmt::info!(
        "LCD: PSRAM {=usize} bytes, testing two RGB565 buffers",
        psram.capacity_bytes()
    );
    let start = Instant::now();
    if let Err(err) = panel.test_memory() {
        defmt::error!("LCD: memory test failed: {}", defmt::Debug2Format(&err));
        firmware_common::monitor_boot(devices.boot)
    }
    defmt::info!(
        "LCD: PSRAM readback OK in {=u64} ms",
        start.elapsed().as_millis()
    );
    let (width, height) = panel.size();
    if width <= 2 * MARGIN + CURSOR || height < 2 * MARGIN + CURSOR {
        defmt::error!("LCD: panel too small for cursor test");
        firmware_common::monitor_boot(devices.boot)
    }
    for pixels in panel.frames_mut() {
        pattern(pixels, width, height);
    }
    runtime::run(soc.runtime, |spawner, timers| {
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
    let (width, height) = panel.size();
    let mut display = panel.start(&mut timer, 100).await?;
    defmt::info!(
        "LCD: {}x{} RGB565, VSYNC observed, backlight on",
        width,
        height
    );
    if let Some(err) = display.take_errors() {
        defmt::error!("LCD: startup: {}", defmt::Debug2Format(&err));
    }
    pace.delay_millis_async(500).await;
    if let Some(err) = display.take_errors() {
        defmt::error!("LCD: static scan: {}", defmt::Debug2Format(&err));
    }

    let travel = width - 2 * MARGIN - CURSOR;
    let mut x = 0;
    loop {
        let start = Instant::now();
        let mut faulty_samples = 0u32;
        for flip in 1..=60 {
            let mut frame = display.next_frame(&mut timer).await?;
            draw_cursor(frame.pixels(), width, height, x.min(2 * travel - x));
            display = frame.commit();
            x = (x + 4) % (2 * travel);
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
const CURSOR: usize = 32;

fn draw_cursor(pixels: &mut [u16], width: usize, height: usize, offset: usize) {
    let end = (height - MARGIN) * width;
    for row in pixels[end - CURSOR * width..end].chunks_exact_mut(width) {
        let track = &mut row[MARGIN..width - MARGIN];
        track.fill(0x18e4);
        track[offset..offset + CURSOR].fill(0xffff);
    }
}

fn pattern(pixels: &mut [u16], width: usize, height: usize) {
    const BARS: [u16; 8] = [0xffff, 0xffe0, 0x07ff, 0x07e0, 0xf81f, 0xf800, 0x001f, 0];
    let inner = width - MARGIN * 2;
    for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
        row.fill(0x0842);
        if !(2..height - 2).contains(&y) {
            row.fill(0xffff);
            continue;
        }
        row[..2].fill(0xffff);
        row[width - 2..].fill(0xffff);
        for (x, pixel) in row[MARGIN..width - MARGIN].iter_mut().enumerate() {
            let v = (x * 64 / inner) as u16;
            *pixel = match y {
                16..=319 => BARS[x * BARS.len() / inner],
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
