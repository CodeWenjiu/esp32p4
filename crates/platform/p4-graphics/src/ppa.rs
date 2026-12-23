//! P4 BLEND engine and DMA2D window copies. See Espressif esp_driver_ppa/src/ppa_{fill,blend}.c,
//! esp_driver_dma/src/async_color_convert_dma2d.c and esp_hal_dma/dma2d_hal.c.

use crate::{
    Accelerator, Mask,
    layout::{self, Layout, Tile},
};
use core::ops::Range;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embedded_hal_async::delay::DelayNs;
use esp_hal::{
    Blocking,
    dma::aligned::{DmaAlignedMut, DmaAlignedRef, InternalMemory},
    interrupt::bind_handler,
    peripherals::{DMA2D, DMA2D_RX_CH0, DMA2D_TX_CH0, DMA2D_TX_CH1, Interrupt, PPA},
    ppa::srm::Srm,
    time::Instant,
};
use ram_hot::ram_hot;

const RX: usize = 0;
const BG: usize = 0;
const FG: usize = 1;
const RGB565: u8 = 2;
const A8: u8 = 6;
const RX_EVENTS: u32 = 0x3fff;
const TX_EVENTS: u32 = 0x1fff;
// DONE and SUC_EOF (and TOTAL_EOF for TX) are the only normal events.
const RX_ERRORS: u32 = RX_EVENTS & !0b11;
const TX_ERRORS: u32 = TX_EVENTS & !0b1011;

// Only the singleton RX0/TX0 pair uses this doorbell. Keep the raw status
// latched for the owner to inspect; masking the sources deasserts the IRQ.
static COPY_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

// Expand before esp-hal checks its interrupt attribute allowlist.
#[ram_hot]
#[esp_hal::handler]
fn copy_done() {
    let dma = DMA2D::regs();
    if dma.in_int_st_ch(RX).read().bits() != 0 || dma.out_int_st_ch(BG).read().bits() != 0 {
        dma.in_int_ena_ch(RX).reset();
        dma.out_int_ena_ch(BG).reset();
        COPY_DONE.signal(());
    }
}

fn dma_fence() {
    // SAFETY: only a barrier, ordering cacheable RAM and MMIO in both directions.
    unsafe { core::arch::asm!("fence iorw, iorw", options(nostack)) };
}

/// Two idle RGB565 buffers for the destructive startup probes.
pub struct Probe<'a> {
    pub layout: Layout,
    pub buffers: [&'a mut [u16]; 2],
}

/// Exclusive destination moved into an asynchronous DMA2D transfer.
///
/// # Safety
/// The returned region must stay at a stable address and remain exclusively
/// owned until the transfer returns or drains on cancellation. Leaking the
/// owner must not permit another user or peripheral to reclaim the region.
pub unsafe trait Destination: 'static {
    fn pixels(&mut self) -> &mut [u16];
}

// SAFETY: the static exclusive borrow is consumed with the transfer.
unsafe impl Destination for &'static mut [u16] {
    fn pixels(&mut self) -> &mut [u16] {
        self
    }
}

pub struct Graphics {
    pub ppa: PPA<'static>,
    pub background: DMA2D_TX_CH0<'static>,
    pub foreground: DMA2D_TX_CH1<'static>,
    pub rx: DMA2D_RX_CH0<'static>,
}

#[derive(Clone, Copy, Debug)]
pub enum PpaError {
    Unsupported,
    Bounds,
    Rx(u32),
    Tx(usize, u32),
    Parameter,
    Timeout,
    Readback,
}

pub struct Ppa<'a> {
    engine: Engine,
    layout: Layout,
    scratch: &'a mut [u8],
    blend_error: Option<PpaError>,
    copy_error: Option<PpaError>,
}

impl<'a> Ppa<'a> {
    pub const SCRATCH_BYTES: usize = layout::SCRATCH_BYTES;

    /// Probe before drawing; reserves and clears the first six rows of both
    /// idle frames. Failure of either optional probe leaves FILL available.
    pub fn new<'b>(
        parts: Graphics,
        probe: impl Into<Probe<'b>>,
        scratch: &'a mut [u8],
    ) -> Result<Self, PpaError> {
        let Probe {
            layout,
            buffers: [source, pixels],
        } = probe.into();
        let len = layout.frame_bytes() / 2;
        if pixels.len() != len || source.len() != len {
            return Err(PpaError::Bounds);
        }
        if esp_hal::efuse::flash_encryption()
            || layout.width < 76
            || layout.height < 6
            || !layout.width.is_multiple_of(2)
        {
            return Err(PpaError::Unsupported);
        }
        let mut ppa = Self {
            engine: Engine {
                _owner: Srm::new(parts.ppa, parts.background, parts.rx),
                _foreground: parts.foreground,
            },
            layout,
            scratch,
            blend_error: None,
            copy_error: None,
        };
        ppa.engine.stop(&[])?;

        let n = layout.width * 6;
        pixels[..n].fill(0x1234);
        let result = ppa.fill(pixels, 12..76, 1..5, 0xe359);
        let valid = pixels[..n].iter().enumerate().all(|(i, &p)| {
            let inside =
                (12..76).contains(&(i % layout.width)) && (1..5).contains(&(i / layout.width));
            p == if inside { 0xe359 } else { 0x1234 }
        });
        pixels[..n].fill(0);
        result?;
        if !valid {
            return Err(PpaError::Readback);
        }
        ppa.blend_error = ppa.probe_blend(pixels).err();
        ppa.copy_error = ppa.probe_copy(source, pixels).err();
        if ppa.copy_error.is_none() {
            bind_handler(Interrupt::DMA2D_IN_CH0, copy_done);
            bind_handler(Interrupt::DMA2D_OUT_CH0, copy_done);
        }
        source[..n].fill(0);
        pixels[..n].fill(0);
        Ok(ppa)
    }

    pub fn blend_error(&self) -> Option<PpaError> {
        self.blend_error
    }

    pub fn copy_error(&self) -> Option<PpaError> {
        self.copy_error
    }

    /// Move all three owners into the future: forgetting it can leak the
    /// resources but cannot make a DMA range or either channel reusable.
    pub async fn copy_to_frame<D: Destination>(
        self,
        frame: D,
        source: &'static mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        timer: &mut impl DelayNs,
    ) -> (Self, D, &'static mut [u16], Result<(), PpaError>) {
        self.copy_rows_to_frame(frame, source, x, y.start, y, timer)
            .await
    }

    /// Copy a vertical slice of a same-stride image, possibly taller than the destination.
    pub async fn copy_rows_to_frame<D: Destination>(
        self,
        frame: D,
        source: &'static mut [u16],
        x: Range<usize>,
        source_top: usize,
        y: Range<usize>,
        timer: &mut impl DelayNs,
    ) -> (Self, D, &'static mut [u16], Result<(), PpaError>) {
        self.copy_rect_to_frame(frame, source, (x.start, source_top), x, y, timer)
            .await
    }

    /// Copy a same-stride rectangle from a distinct source origin. Both
    /// horizontal origins and the width must be aligned to pixel pairs.
    pub async fn copy_rect_to_frame<D: Destination>(
        mut self,
        mut frame: D,
        source: &'static mut [u16],
        origin: (usize, usize),
        x: Range<usize>,
        y: Range<usize>,
        timer: &mut impl DelayNs,
    ) -> (Self, D, &'static mut [u16], Result<(), PpaError>) {
        let result = self
            .copy_window(frame.pixels(), source, x, origin, y, timer)
            .await;
        (self, frame, source, result)
    }

    async fn copy_window(
        &mut self,
        frame: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        origin: (usize, usize),
        y: Range<usize>,
        timer: &mut impl DelayNs,
    ) -> Result<(), PpaError> {
        if let Some(err) = self.copy_error {
            return Err(err);
        }
        let window = CopyWindow::new(self.layout, frame, source, &x, origin, &y)?;
        let mut descriptors = Descriptors::new();
        COPY_DONE.reset();
        // SAFETY: the outer future owns both pixel ranges. The descriptor
        // storage is pinned across the wait; Active drains before either drops.
        let transfer = unsafe {
            self.engine.start(
                &mut descriptors,
                window.output,
                x.len(),
                y.len(),
                Operation::Copy(window.input),
            )
        };
        let result = transfer.wait_irq(timer).await;
        drop(transfer);
        if let Err(err) = result {
            self.copy_error = Some(err);
        }
        result
    }

    #[ram_hot]
    fn copy_rect(
        &mut self,
        frame: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        origin: (usize, usize),
        y: Range<usize>,
    ) -> Result<(), PpaError> {
        if let Some(err) = self.copy_error {
            return Err(err);
        }
        let window = CopyWindow::new(self.layout, frame, source, &x, origin, &y)?;
        // SAFETY: equal checked extents, disjoint DMA-aligned bands. Both
        // borrows survive the synchronous TX0/RX0 drain.
        let result = unsafe {
            self.engine.run(
                window.output,
                x.len(),
                y.len(),
                Operation::Copy(window.input),
            )
        };
        if let Err(err) = result {
            self.copy_error = Some(err);
        }
        result
    }

    fn probe_copy(&mut self, source: &mut [u16], frame: &mut [u16]) -> Result<(), PpaError> {
        self.engine.stop(&[BG])?;
        let stride = self.layout.width;
        let n = stride * 6;
        for (i, pixel) in source[..n].iter_mut().enumerate() {
            *pixel = (i as u16).wrapping_mul(0x9e37);
        }
        frame[..n].fill(0x1234);
        // Different source/destination parity exercises both cache bands and
        // descriptor offsets used by vertical scrolling.
        self.copy_rect(frame, source, 14..60, (20, 0), 1..5)?;
        for (i, &pixel) in frame[..n].iter().enumerate() {
            let inside = (14..60).contains(&(i % stride)) && (1..5).contains(&(i / stride));
            let expected = (i as u16).wrapping_mul(0x9e37);
            let output = if inside {
                ((i - stride + 6) as u16).wrapping_mul(0x9e37)
            } else {
                0x1234
            };
            if pixel != output || source[i] != expected {
                return Err(PpaError::Readback);
            }
        }
        Ok(())
    }

    fn probe_blend(&mut self, frame: &mut [u16]) -> Result<(), PpaError> {
        if self.scratch.len() < Self::SCRATCH_BYTES {
            return Err(PpaError::Unsupported);
        }
        self.engine.stop(&[BG, FG])?;
        // Transparent, opaque and half-alpha red over blue. Allow a one-level
        // quantization difference in RGB565 at the partially covered edge.
        let width = self.layout.width;
        let alpha = core::array::from_fn::<_, 128, _>(|i| [0, 255, 128, 0][i % 4]);
        frame[..6 * width].fill(0x001f);
        self.blend(
            frame,
            3..35,
            1..5,
            Mask {
                data: &alpha,
                stride: 32,
                rgb: [255, 0, 0],
            },
        )?;
        for (i, &pixel) in frame[..6 * width].iter().enumerate() {
            let col = i % width;
            let valid = if (3..35).contains(&col) && (1..5).contains(&(i / width)) {
                match (col - 3) % 4 {
                    1 => pixel == 0xf800,
                    2 => {
                        (15..=16).contains(&(pixel >> 11))
                            && (14..=16).contains(&(pixel & 31))
                            && pixel & 0x7e0 == 0
                    }
                    _ => pixel == 0x001f,
                }
            } else {
                pixel == 0x001f
            };
            if !valid {
                return Err(PpaError::Readback);
            }
        }
        Ok(())
    }
}

impl Accelerator for Ppa<'_> {
    type Error = PpaError;

    #[ram_hot]
    fn fill(
        &mut self,
        frame: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        color: u16,
    ) -> Result<(), PpaError> {
        if !self.layout.contains(frame.len(), &x, &y) || (x.start | x.end) & 1 != 0 {
            return Err(PpaError::Bounds);
        }
        let rows = self.layout.band(&y);
        let stride = self.layout.width;
        let mut band = DmaAlignedMut::new(&mut frame[rows.start * stride..rows.end * stride])
            .map_err(|_| PpaError::Unsupported)?;
        band.writeback();
        let desc = descriptor(
            band.as_mut_ptr() as u32,
            stride,
            rows.len(),
            x.start,
            y.start - rows.start,
            3,
        );
        // SAFETY: layout and ranges bound the only output; it remains exclusively
        // borrowed, clean and stationary until the DMA master drains.
        let result = unsafe {
            self.engine
                .run(desc, x.len(), y.len(), Operation::Fill(color))
        };
        band.invalidate();
        result
    }

    #[ram_hot]
    fn copy(
        &mut self,
        frame: &mut [u16],
        source: &[u16],
        x: Range<usize>,
        y: Range<usize>,
    ) -> Result<(), PpaError> {
        if source.len() != frame.len() {
            return Err(PpaError::Bounds);
        }
        self.copy_rect(frame, source, x.clone(), (x.start, y.start), y)
    }

    #[ram_hot]
    fn blend(
        &mut self,
        frame: &mut [u16],
        x: Range<usize>,
        y: Range<usize>,
        mask: Mask<'_>,
    ) -> Result<(), PpaError> {
        if let Some(err) = self.blend_error {
            return Err(err);
        }
        let tile =
            Tile::stage(self.scratch, frame, self.layout, &x, &y, mask).ok_or(PpaError::Bounds)?;
        let mut bg =
            DmaAlignedMut::new(&mut *tile.background).map_err(|_| PpaError::Unsupported)?;
        let mut fg = DmaAlignedMut::new(&mut *tile.alpha).map_err(|_| PpaError::Unsupported)?;
        bg.writeback();
        fg.writeback();
        let output = descriptor(bg.as_mut_ptr() as u32, tile.pitch, y.len(), 0, 0, 3);
        let alpha = descriptor(fg.as_mut_ptr() as u32, tile.pitch, y.len(), 0, 0, 1);
        // SAFETY: the PPA permits identical BG and output geometry. Their single
        // exclusive borrow and the disjoint alpha input outlive all three channels.
        let result = unsafe {
            self.engine.run(
                output,
                tile.pitch,
                y.len(),
                Operation::Blend {
                    alpha,
                    rgb: mask.rgb,
                },
            )
        };
        bg.invalidate();
        if let Err(err) = result {
            self.blend_error = Some(err);
            return Err(err);
        }
        tile.commit(frame, self.layout.width, x, y);
        Ok(())
    }
}

// HAL guard owns the PPA and exact TX0/RX0 singletons. SRM is never run.
struct Engine {
    _owner: Srm<'static, Blocking>,
    _foreground: DMA2D_TX_CH1<'static>,
}

type Descriptor = [u32; 6];

struct CopyWindow<'a> {
    _src: DmaAlignedRef<'a, [u16]>,
    dst: DmaAlignedMut<'a, [u16]>,
    input: Descriptor,
    output: Descriptor,
}

impl<'a> CopyWindow<'a> {
    #[ram_hot]
    fn new(
        layout: Layout,
        frame: &'a mut [u16],
        source: &'a [u16],
        x: &Range<usize>,
        (source_left, source_top): (usize, usize),
        y: &Range<usize>,
    ) -> Result<Self, PpaError> {
        let stride = layout.width;
        let [rows, input_rows] = layout
            .copy_bands(frame.len(), source.len(), x, (source_left, source_top), y)
            .ok_or(PpaError::Bounds)?;
        let pixels = rows.start * stride..rows.end * stride;
        let src = DmaAlignedRef::new(&source[input_rows.start * stride..input_rows.end * stride])
            .map_err(|_| PpaError::Unsupported)?;
        let mut dst = DmaAlignedMut::new(&mut frame[pixels]).map_err(|_| PpaError::Unsupported)?;
        src.writeback();
        dst.writeback();
        let input = descriptor(
            src.as_ptr() as u32,
            stride,
            input_rows.len(),
            source_left,
            source_top - input_rows.start,
            3,
        );
        let output = descriptor(
            dst.as_mut_ptr() as u32,
            stride,
            rows.len(),
            x.start,
            y.start - rows.start,
            3,
        );
        Ok(Self {
            _src: src,
            dst,
            input,
            output,
        })
    }
}

impl Drop for CopyWindow<'_> {
    #[ram_hot]
    fn drop(&mut self) {
        self.dst.invalidate();
    }
}

struct Descriptors {
    rx: InternalMemory<Descriptor>,
    inputs: InternalMemory<[Descriptor; 2]>,
}

impl Descriptors {
    fn new() -> Self {
        Self {
            rx: InternalMemory::new([0; 6]),
            inputs: InternalMemory::new([[0; 6]; 2]),
        }
    }
}

struct Active<'a> {
    engine: &'a mut Engine,
    rx: DmaAlignedMut<'a, Descriptor>,
    inputs: DmaAlignedMut<'a, [Descriptor; 2]>,
    tx: &'static [usize],
}

// DMA2D single block, null successor. pbyte encodes 16-bit as 3 and 8-bit as 1.
fn descriptor(
    address: u32,
    stride: usize,
    rows: usize,
    x: usize,
    y: usize,
    pbyte: u32,
) -> Descriptor {
    [
        0,
        (pbyte << 28) | ((stride as u32) << 14) | rows as u32,
        ((x as u32) << 14) | y as u32,
        address,
        0,
        0,
    ]
}

enum Operation {
    Fill(u16),
    Copy(Descriptor),
    Blend { alpha: Descriptor, rgb: [u8; 3] },
}

impl Engine {
    // SAFETY: addresses and geometry must refer to clean, live DMA ranges.
    // RX is exclusive until completion; only in-place BLEND may alias TX0.
    #[ram_hot]
    unsafe fn run(
        &mut self,
        output: Descriptor,
        width: usize,
        height: usize,
        op: Operation,
    ) -> Result<(), PpaError> {
        let mut storage = Descriptors::new();
        // SAFETY: same bounds as run; the guard drains before the stack unwinds.
        let transfer = unsafe { self.start(&mut storage, output, width, height, op) };
        transfer.wait()
    }

    // SAFETY: pixel ranges must remain exclusively reserved for the transfer
    // until Active is dropped. No user code runs between starting RX and arming the guard.
    #[ram_hot]
    unsafe fn start<'a>(
        &'a mut self,
        storage: &'a mut Descriptors,
        mut output: Descriptor,
        width: usize,
        height: usize,
        op: Operation,
    ) -> Active<'a> {
        let ppa = PPA::regs();
        let dma = DMA2D::regs();
        let copy = matches!(op, Operation::Copy(_));
        let tx: &[usize] = match op {
            Operation::Fill(_) => &[],
            Operation::Copy(_) => &[BG],
            Operation::Blend { .. } => &[BG, FG],
        };
        // 2D, last descriptor, DMA owner. All descriptors have the same block size.
        output[0] = (7 << 29) | ((width as u32) << 14) | height as u32;
        let mut rx = storage.rx.get_mut();
        let mut inputs = storage.inputs.get_mut();
        *rx = output;
        *inputs = match op {
            Operation::Fill(_) => [[0; 6]; 2],
            Operation::Copy(mut source) => {
                source[0] = output[0];
                [source, [0; 6]]
            }
            Operation::Blend { mut alpha, .. } => {
                alpha[0] = output[0];
                [output, alpha]
            }
        };
        rx.writeback();
        if !tx.is_empty() {
            inputs.writeback();
        }
        ppa.blend_trans_mode().write(|w| w.blend_rst().set_bit());
        ppa.blend_trans_mode().reset();
        ppa.int_clr().write(|w| {
            w.blend_eof().clear_bit_by_one();
            w.blend_param_cfg_err().clear_bit_by_one()
        });
        dma.in_int_ena_ch(RX).reset();
        dma.in_int_clr_ch(RX)
            .write(|w| unsafe { w.bits(RX_EVENTS) });
        // M2M connects sibling channels with dummy trigger IDs (RX 3..7,
        // TX 4..7 on P4). No PPA transaction or colour conversion is involved.
        dma.in_peri_sel_ch(RX)
            .write(|w| unsafe { w.in_peri_sel_ch().bits(if copy { 3 } else { 2 }) });
        dma.in_conf0_ch(RX).write(|w| unsafe {
            w.in_mem_trans_en_ch().bit(copy);
            w.in_page_bound_en_ch().set_bit();
            w.in_mem_burst_length_ch().bits(4); // 128 bytes
            w.in_macro_block_size_ch().bits(3); // single block, no tiling
            w.indscr_burst_en_ch().set_bit()
        });
        let tx_base = inputs.as_mut_ptr();
        for &ch in tx {
            let trigger = if copy {
                4
            } else if ch == BG {
                2
            } else {
                3
            };
            dma.out_int_ena_ch(ch).reset();
            dma.out_int_clr_ch(ch)
                .write(|w| unsafe { w.bits(TX_EVENTS) });
            dma.out_peri_sel_ch(ch)
                .write(|w| unsafe { w.out_peri_sel_ch().bits(trigger) });
            dma.out_conf0_ch(ch).write(|w| unsafe {
                w.out_page_bound_en_ch().set_bit();
                w.out_mem_burst_length_ch().bits(4);
                w.out_macro_block_size_ch().bits(3);
                w.outdscr_burst_en_ch().set_bit()
            });
            // Each 24-byte descriptor is 8-byte aligned within a single
            // isolated SRAM cache line. Take all addresses before starting TX.
            let address = tx_base.wrapping_add(ch) as u32;
            dma.out_link_addr_ch(ch)
                .write(|w| unsafe { w.outlink_addr_ch().bits(address) });
        }
        let address = rx.as_mut_ptr() as u32;
        dma.in_link_addr_ch(RX)
            .write(|w| unsafe { w.inlink_addr_ch().bits(address) });
        dma_fence();
        if !copy {
            for &ch in tx {
                dma.out_link_conf_ch(ch)
                    .write(|w| w.outlink_start_ch().set_bit());
            }
        }
        dma.in_link_conf_ch(RX).write(|w| {
            w.inlink_auto_ret_ch().clear_bit();
            w.inlink_start_ch().set_bit()
        });
        match op {
            Operation::Copy(_) => {
                // Arm the sink before the memory source starts producing data.
                dma.out_link_conf_ch(BG)
                    .write(|w| w.outlink_start_ch().set_bit());
            }
            Operation::Fill(color) => {
                // Fixed pixel is ARGB8888 even for RGB565 output.
                let c = u32::from(color);
                let argb =
                    0xff00_0000 | ((c & 0xf800) << 8) | ((c & 0x07e0) << 5) | ((c & 0x1f) << 3);
                ppa.blend_fix_pixel()
                    .write(|w| unsafe { w.blend_tx_fix_pixel().bits(argb) });
                ppa.blend_color_mode()
                    .write(|w| unsafe { w.blend_tx_cm().bits(RGB565) });
            }
            Operation::Blend { rgb: [r, g, b], .. } => {
                // Straight alpha, no channel swaps or color keys (low > high).
                ppa.blend_byte_order().reset();
                ppa.blend_fix_alpha().reset();
                ppa.ck_bg_low().reset();
                ppa.ck_bg_high().reset();
                ppa.ck_fg_low().reset();
                ppa.ck_fg_high().reset();
                ppa.ck_default().reset();
                ppa.blend_color_mode().write(|w| unsafe {
                    w.blend0_rx_cm().bits(RGB565);
                    w.blend1_rx_cm().bits(A8);
                    w.blend_tx_cm().bits(RGB565)
                });
                ppa.blend_rgb().write(|w| unsafe {
                    w.blend1_rx_r().bits(r);
                    w.blend1_rx_g().bits(g);
                    w.blend1_rx_b().bits(b)
                });
            }
        }
        if !copy {
            ppa.blend_tx_size().write(|w| unsafe {
                w.blend_hb().bits(width as u16);
                w.blend_vb().bits(height as u16)
            });
            ppa.blend_trans_mode().write(|w| {
                w.blend_fix_pixel_fill_en().bit(tx.is_empty());
                w.blend_en().set_bit()
            });
            ppa.blend_trans_mode().modify(|_, w| w.update().set_bit());
        }
        Active {
            engine: self,
            rx,
            inputs,
            tx,
        }
    }
}

impl Active<'_> {
    fn status(&self) -> Result<bool, PpaError> {
        let dma = DMA2D::regs();
        let status = dma.in_int_raw_ch(RX).read();
        if status.bits() & RX_ERRORS != 0 {
            return Err(PpaError::Rx(status.bits()));
        }
        for &ch in self.tx {
            let flags = dma.out_int_raw_ch(ch).read().bits();
            if flags & TX_ERRORS != 0 {
                return Err(PpaError::Tx(ch, flags));
            }
        }
        if PPA::regs().int_raw().read().blend_param_cfg_err().bit() {
            return Err(PpaError::Parameter);
        }
        Ok(status.in_suc_eof_ch_int_raw().bit())
    }

    fn wait(&self) -> Result<(), PpaError> {
        let start = Instant::now();
        loop {
            if self.status()? {
                return Ok(());
            }
            if start.elapsed().as_micros() >= 20_000 {
                return Err(PpaError::Timeout);
            }
        }
    }

    async fn wait_irq(&self, timer: &mut impl DelayNs) -> Result<(), PpaError> {
        // Raw bits latch even before enabling the source. Signal also retains a
        // wake that arrives before the first poll. Never enable TX normal EOF.
        let dma = DMA2D::regs();
        critical_section::with(|_| {
            // SAFETY: only the documented RX0 EOF/errors and TX0 errors.
            dma.in_int_ena_ch(RX)
                .write(|w| unsafe { w.bits(RX_ERRORS | 2) });
            dma.out_int_ena_ch(BG)
                .write(|w| unsafe { w.bits(TX_ERRORS) });
        });
        match select(COPY_DONE.wait(), timer.delay_ms(20)).await {
            Either::First(()) if self.status()? => Ok(()),
            _ => Err(PpaError::Timeout),
        }
    }
}

impl Drop for Active<'_> {
    #[ram_hot]
    fn drop(&mut self) {
        // Even on cancellation, drain AXI before descriptors or pixels can
        // be reused. A stuck bus cannot safely return control to the caller.
        let dma = DMA2D::regs();
        dma.in_int_ena_ch(RX).reset();
        dma.out_int_ena_ch(BG).reset();
        if self.engine.stop(self.tx).is_err() {
            esp_hal::system::software_reset();
        }
        dma_fence();
        self.rx.invalidate();
        if !self.tx.is_empty() {
            self.inputs.invalidate();
        }
    }
}

impl Engine {
    #[ram_hot]
    fn stop(&mut self, tx: &[usize]) -> Result<(), PpaError> {
        let dma = DMA2D::regs();
        for &ch in tx {
            dma.out_link_conf_ch(ch)
                .modify(|_, w| w.outlink_stop_ch().set_bit());
            dma.out_conf0_ch(ch)
                .modify(|_, w| w.out_cmd_disable_ch().set_bit());
        }
        dma.in_link_conf_ch(RX)
            .modify(|_, w| w.inlink_stop_ch().set_bit());
        dma.in_conf0_ch(RX)
            .modify(|_, w| w.in_cmd_disable_ch().set_bit());
        let drain = Instant::now();
        while !dma.in_state_ch(RX).read().in_reset_avail_ch().bit()
            || tx
                .iter()
                .any(|&ch| !dma.out_state_ch(ch).read().out_reset_avail_ch().bit())
        {
            if drain.elapsed().as_micros() >= 1_000 {
                return Err(PpaError::Timeout);
            }
        }
        for &ch in tx {
            dma.out_conf0_ch(ch).modify(|_, w| w.out_rst_ch().set_bit());
            dma.out_conf0_ch(ch)
                .modify(|_, w| w.out_rst_ch().clear_bit());
            dma.out_conf0_ch(ch).reset();
            dma.out_color_convert_ch(ch).reset();
            dma.out_scramble_ch(ch).reset();
            dma.out_peri_sel_ch(ch).reset();
        }
        dma.in_conf0_ch(RX).modify(|_, w| w.in_rst_ch().set_bit());
        dma.in_conf0_ch(RX).modify(|_, w| w.in_rst_ch().clear_bit());
        dma.in_conf0_ch(RX).reset();
        dma.in_color_convert_ch0().reset();
        dma.in_scramble_ch0().reset();
        dma.in_peri_sel_ch(RX).reset();
        Ok(())
    }
}
