use core::ops::Range;
use display::{
    Accelerator, Mask,
    p4::{Frame, Ppa, PpaError},
};
use embedded_hal_async::delay::DelayNs;
use esp_hal::time::Instant;

use crate::{RenderCache, scene::Windows};

const SAMPLE_FRAMES: u64 = 120;

pub(super) struct Timings {
    start: Instant,
    count: u64,
    wait: u64,
    draw: u64,
    peak: u64,
    submit: u64,
    slow: u32,
    last_ready: Option<Instant>,
    peak_gap: u64,
    long_gaps: u32,
    report: Option<Report>,
}

// Spread the snapshot across iterations to avoid bursts on a bounded log sink.
struct Report {
    line: u8,
    rate: u64,
    slow: u32,
    long_gaps: u32,
    peak_gap: u64,
    raster: Operations,
    corner_hits: u32,
    corner_lookups: u32,
    glyph_hits: u32,
    glyph_lookups: u32,
}

impl Timings {
    pub(super) fn new() -> Self {
        Self {
            start: Instant::now(),
            count: 0,
            wait: 0,
            draw: 0,
            peak: 0,
            submit: 0,
            slow: 0,
            last_ready: None,
            peak_gap: 0,
            long_gaps: 0,
            report: None,
        }
    }

    pub(super) fn record(
        &mut self,
        wait: u64,
        ready: Instant,
        draw: u64,
        submit: u64,
        raster: &mut Raster<'_>,
        cache: &mut RenderCache<'_>,
    ) {
        if let Some(last) = self.last_ready.replace(ready) {
            let gap = (ready - last).as_micros();
            self.peak_gap = self.peak_gap.max(gap);
            self.long_gaps += u32::from(gap > 25_000);
        }
        self.slow += u32::from(draw > 16_667);
        self.count += 1;
        self.wait += wait;
        self.draw += draw;
        self.peak = self.peak.max(draw);
        self.submit += submit;
        if self.count == SAMPLE_FRAMES {
            let end = Instant::now();
            let elapsed = (end - self.start).as_micros().max(1);
            let rate = SAMPLE_FRAMES * 10_000_000 / elapsed;
            defmt::info!(
                "UI: {} frames (us): avg wait {}, draw {}, submit {}; peak draw {}",
                SAMPLE_FRAMES,
                self.wait / SAMPLE_FRAMES,
                self.draw / SAMPLE_FRAMES,
                self.submit / SAMPLE_FRAMES,
                self.peak
            );
            let report = Report {
                line: 0,
                rate,
                slow: self.slow,
                long_gaps: self.long_gaps,
                peak_gap: self.peak_gap,
                raster: core::mem::take(&mut raster.ops),
                corner_hits: cache.corner_hits,
                corner_lookups: cache.corner_lookups,
                glyph_hits: cache.glyph_hits,
                glyph_lookups: cache.glyph_lookups,
            };
            cache.clear_counts();
            *self = Self {
                start: end,
                last_ready: Some(ready),
                report: Some(report),
                ..Self::new()
            };
        }
    }

    pub(super) fn log_next(&mut self) {
        let Some(report) = &mut self.report else {
            return;
        };
        let ops = &report.raster;
        report.line += 1;
        match report.line {
            1 => defmt::info!(
                "UI: {}.{} submits/s; draw >16.67 ms {=u32}; PPA {=u32} fills, {=u32} pixels, {=u64} us total",
                report.rate / 10,
                report.rate % 10,
                report.slow,
                ops.fills,
                ops.pixels,
                ops.us
            ),
            2 => defmt::info!(
                "UI: BLEND {} masks in {} us; cache hits: {}/{} corners, {}/{} glyphs",
                ops.blends,
                ops.blend_us,
                report.corner_hits,
                report.corner_lookups,
                report.glyph_hits,
                report.glyph_lookups
            ),
            _ => {
                defmt::info!(
                    "UI: DMA2D {} copies ({} IRQ), {} pixels, {} us total; ready gap >25 ms {}, peak {} us",
                    ops.copies,
                    ops.irq_copies,
                    ops.copy_pixels,
                    ops.copy_us,
                    report.long_gaps,
                    report.peak_gap
                );
                self.report = None;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Raster<'a> {
    engine: Option<Ppa<'a>>,
    ops: Operations,
}

#[derive(Default)]
struct Operations {
    blends: u32,
    blend_us: u64,
    copies: u32,
    irq_copies: u32,
    copy_pixels: u32,
    copy_us: u64,
    fills: u32,
    pixels: u32,
    us: u64,
}

impl<'a> Raster<'a> {
    pub(super) fn new(result: Result<Ppa<'a>, PpaError>) -> Self {
        let engine = match result {
            Ok(engine) => {
                if let Some(err) = engine.blend_error() {
                    defmt::warn!(
                        "UI: BLEND probe failed, keeping FILL: {}",
                        defmt::Debug2Format(&err)
                    );
                }
                if let Some(err) = engine.copy_error() {
                    defmt::warn!("UI: DMA2D copy probe failed: {}", defmt::Debug2Format(&err));
                }
                Some(engine)
            }
            Err(err) => {
                defmt::warn!("UI: PPA probe failed: {}", defmt::Debug2Format(&err));
                None
            }
        };
        Self {
            engine,
            ..Self::default()
        }
    }

    /// Avoid interrupt and scheduler overhead for short copies. For long ones
    /// transfer the actual owners, not temporary borrows of DMA memory.
    pub(super) async fn present(
        &mut self,
        mut frame: Frame,
        canvas: &mut &'static mut [u16],
        windows: &Windows,
        timer: &mut impl DelayNs,
    ) -> Frame {
        const IRQ_PIXELS: usize = 8192;
        for &window in windows.as_slice() {
            let area = window.area();
            if area >= IRQ_PIXELS && window.right.is_multiple_of(2) {
                let region = crate::strip::Viewport {
                    x: window.left..window.right,
                    y: window.top..window.bottom,
                    source_left: window.left,
                    source_top: window.top,
                };
                frame = self
                    .present_region(frame, canvas, &region, windows.stride, timer)
                    .await;
            } else {
                window.copy(frame.pixels(), canvas, windows.stride, self);
            }
        }
        frame
    }

    pub(super) async fn present_region(
        &mut self,
        frame: Frame,
        source: &mut &'static mut [u16],
        region: &crate::strip::Viewport,
        stride: usize,
        timer: &mut impl DelayNs,
    ) -> Frame {
        let (mut frame, copied) = self.copy_irq(frame, source, region, timer).await;
        if !copied {
            region.copy_cpu(source, frame.pixels(), stride);
        }
        frame
    }

    async fn copy_irq(
        &mut self,
        frame: Frame,
        source: &mut &'static mut [u16],
        v: &crate::strip::Viewport,
        timer: &mut impl DelayNs,
    ) -> (Frame, bool) {
        if !self
            .engine
            .as_ref()
            .is_some_and(|e| e.copy_error().is_none())
        {
            return (frame, false);
        }
        let Some(engine) = self.engine.take() else {
            return (frame, false);
        };
        let start = Instant::now();
        let (engine, frame, pixels, result) = engine
            .copy_rect_to_frame(
                frame,
                core::mem::take(source),
                (v.source_left, v.source_top),
                v.x.clone(),
                v.y.clone(),
                timer,
            )
            .await;
        self.engine = Some(engine);
        *source = pixels;
        let copied = self
            .record_copy(start, v.x.len() * v.y.len(), result)
            .is_ok();
        self.ops.irq_copies += u32::from(copied);
        (frame, copied)
    }

    fn record_copy(
        &mut self,
        start: Instant,
        area: usize,
        result: Result<(), PpaError>,
    ) -> Result<(), PpaError> {
        if let Err(err) = result {
            if self
                .engine
                .as_ref()
                .is_some_and(|e| e.copy_error().is_some())
            {
                defmt::warn!("UI: disabling DMA2D copy: {}", defmt::Debug2Format(&err));
            }
            return Err(err);
        }
        self.ops.copy_us += start.elapsed().as_micros();
        self.ops.copies += 1;
        self.ops.copy_pixels += area as u32;
        Ok(())
    }

    pub(super) fn log_first(&mut self) {
        defmt::info!(
            "UI: first frame PPA {} fills in {} us, {} blends in {} us, DMA2D {} copies in {} us",
            self.ops.fills,
            self.ops.us,
            self.ops.blends,
            self.ops.blend_us,
            self.ops.copies,
            self.ops.copy_us
        );
        self.ops = Operations::default();
    }
}

impl Accelerator for Raster<'_> {
    type Error = PpaError;

    fn fill(
        &mut self,
        pixels: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        color: u16,
    ) -> Result<(), Self::Error> {
        let engine = self.engine.as_mut().ok_or(PpaError::Unsupported)?;
        let area = x.len() * y.len();
        let start = Instant::now();
        if let Err(err) = engine.fill(pixels, x, y, color) {
            self.engine = None;
            defmt::warn!("UI: disabling PPA: {}", defmt::Debug2Format(&err));
            return Err(err);
        }
        self.ops.us += start.elapsed().as_micros();
        self.ops.fills += 1;
        self.ops.pixels += area as u32;
        Ok(())
    }

    fn copy(
        &mut self,
        pixels: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        y: Range<usize>,
    ) -> Result<(), Self::Error> {
        let engine = self.engine.as_mut().ok_or(PpaError::Unsupported)?;
        if let Some(err) = engine.copy_error() {
            return Err(err);
        }
        let area = x.len() * y.len();
        let start = Instant::now();
        let result = engine.copy(pixels, source, x, y);
        self.record_copy(start, area, result)
    }

    fn blend(
        &mut self,
        pixels: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        mask: Mask<'_>,
    ) -> Result<(), Self::Error> {
        let engine = self.engine.as_mut().ok_or(PpaError::Unsupported)?;
        if let Some(err) = engine.blend_error() {
            return Err(err);
        }
        let start = Instant::now();
        if let Err(err) = engine.blend(pixels, x, y, mask) {
            if engine.blend_error().is_some() {
                defmt::warn!("UI: disabling BLEND: {}", defmt::Debug2Format(&err));
            }
            return Err(err);
        }
        self.ops.blend_us += start.elapsed().as_micros();
        self.ops.blends += 1;
        Ok(())
    }
}
