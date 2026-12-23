//! Warm-cache scalar math on the P4 boot hart. No DFS, heap or display traffic.
#![no_std]
#![no_main]

use board::{Board, smartarduino::P4DevKit};
use core::{arch::asm, f32::consts::TAU, hint::black_box};
use micromath::F32Ext;
use p4_system::clock;

const N: usize = 1024;
type Op = fn(f32) -> f32;

#[esp_hal::main]
fn main() -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(clock::boot_clocks());
    let devices = Board::<P4DevKit>::new(esp_hal::init(config)).devices;
    defmt::info!(
        "math: {} MHz, {} samples, median of 9, raw cycles/op",
        clock::cpu_mhz(),
        N
    );

    let mut inputs = [0.0; N];
    for (i, x) in inputs.iter_mut().enumerate() {
        *x = 2.0 * i as f32 / (N - 1) as f32;
    }
    measure("identity", &inputs, |x| x, |x| x);
    measure("sqrt/libm", &inputs, libm::sqrtf, libm::sqrtf);
    measure("sqrt/micro", &inputs, F32Ext::sqrt, libm::sqrtf);
    measure("sqrt/fpu", &inputs, sqrt, libm::sqrtf);

    // Sample between table entries too, not just at exact multiples of 1/256 turn.
    for (i, x) in inputs.iter_mut().enumerate() {
        *x = TAU * i as f32 / (N - 1) as f32;
    }
    measure("sin/libm", &inputs, libm::sinf, libm::sinf);
    measure("sin/micro", &inputs, F32Ext::sin, libm::sinf);
    measure("sin/q15", &inputs, sin_q15, libm::sinf);

    // Signed subpixel coordinates, including ties and their nearest neighbours.
    for (i, x) in inputs.iter_mut().enumerate() {
        *x = ((i * 7919) % 65536) as f32 / 32.0 - 1024.0;
    }
    inputs[..7].copy_from_slice(&[
        0.0,
        0.5,
        -0.5,
        0.5_f32.next_down(),
        0.5_f32.next_up(),
        (-0.5_f32).next_down(),
        (-0.5_f32).next_up(),
    ]);
    measure("floor/libm", &inputs, libm::floorf, libm::floorf);
    measure("floor/micro", &inputs, F32Ext::floor, libm::floorf);
    measure("floor/fpu", &inputs, floor_coord, libm::floorf);
    measure("round/libm", &inputs, libm::roundf, libm::roundf);
    measure("round/micro", &inputs, F32Ext::round, libm::roundf);
    measure("round/fpu", &inputs, round_coord, libm::roundf);
    defmt::info!("math: done");
    firmware_common::monitor_boot(devices.boot)
}

fn cycles() -> u32 {
    let value;
    // SAFETY: the P4 boot hart runs in machine mode. Read only the low CSR;
    // each batch lasts much less than one wrap. Keep the compiler memory barrier.
    unsafe { asm!("csrr {}, mcycle", out(reg) value, options(nostack)) };
    value
}

#[inline(never)]
fn batch(inputs: &[f32; N], op: Op) -> u32 {
    let op = black_box(op);
    let start = cycles();
    for &x in inputs {
        black_box(op(x));
    }
    cycles().wrapping_sub(start)
}

#[inline(never)]
fn measure(name: &str, inputs: &[f32; N], op: Op, reference: Op) {
    batch(inputs, op);
    let mut runs: [u32; 9] = core::array::from_fn(|_| batch(inputs, op));
    runs.sort_unstable();
    let median = runs[runs.len() / 2];
    assert!(median > 0);

    let mut different = 0u32;
    let mut max_abs = 0.0_f32;
    for &x in inputs {
        let error = (op(x) - reference(x)).abs();
        assert!(error.is_finite());
        different += u32::from(error != 0.0);
        max_abs = max_abs.max(error);
    }
    defmt::info!(
        "math: {=str} cycles={=f32} max_abs={=f32} different={=u32}",
        name,
        median as f32 / N as f32,
        max_abs,
        different
    );
}

fn sqrt(x: f32) -> f32 {
    let y;
    // SAFETY: RV32IMAFC has single-precision square root; use nearest-even.
    unsafe { asm!("fsqrt.s {}, {}, rne", out(freg) y, in(freg) x, options(nomem, nostack)) };
    y
}

// Only for the finite screen coordinates above, not general libm replacements.
fn floor_coord(x: f32) -> f32 {
    let n: i32;
    // SAFETY: F extension, explicit round-down without changing the rounding mode.
    unsafe { asm!("fcvt.w.s {}, {}, rdn", out(reg) n, in(freg) x, options(nomem, nostack)) };
    (n as f32).copysign(x)
}

fn round_coord(x: f32) -> f32 {
    let n: i32;
    // SAFETY: F extension, nearest with ties away from zero (not ties-to-even).
    unsafe { asm!("fcvt.w.s {}, {}, rmm", out(reg) n, in(freg) x, options(nomem, nostack)) };
    (n as f32).copysign(x)
}

// Advance by one 256th of a turn at compile time. No startup math or RAM table.
static SINE: [i16; 256] = {
    let mut table = [0; 256];
    let (sin_step, cos_step) = (0.024541228522912288_f64, 0.9996988186962042_f64);
    let (mut s, mut c) = (0.0, 1.0);
    let mut i = 0;
    while i < table.len() {
        table[i] = (s * 32767.0 + if s < 0.0 { -0.5 } else { 0.5 }) as i16;
        (s, c) = (s * cos_step + c * sin_step, c * cos_step - s * sin_step);
        i += 1;
    }
    table
};

// Input is already in [0, TAU]. Include conversion to fixed phase in the cost.
fn sin_q15(radians: f32) -> f32 {
    let phase = (radians * (16777216.0 / TAU)) as usize;
    let index = phase >> 16;
    let a = i32::from(SINE[index & 255]);
    let b = i32::from(SINE[(index + 1) & 255]);
    let fraction = (phase & 65535) as i32;
    let value = (a << 16) + (b - a) * fraction;
    value as f32 / (32767.0 * 65536.0)
}
