//! System monitor and Pulse / 08, a silent visual sequencer.
//!
//! Pass [`create`] to the Slint backend and call [`App::tick`] from its sole
//! foreground UI task. Producers send input and telemetry through [`Mailbox`].
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod bluetooth;
mod events;
mod home;
mod input;
pub mod wifi;

use embassy_sync::blocking_mutex::raw::RawMutex;
pub use events::{Contact, Event, Mailbox, Sample, TaskLoad};
use slint::{ComponentHandle, Model, VecModel};
use slint_backend::{Slide, Ui, Update};

slint::include_modules!();

/// System-wide memory values supplied by the firmware that owns allocation.
#[derive(Clone, Copy)]
pub struct SystemMemory {
    /// Linker-visible SRAM, excluding cache and ROM reservations.
    pub sram_capacity_bytes: usize,
    /// Sampled stack usage and reservation, in bytes. The stack grows down.
    pub stack_usage: fn() -> (usize, usize),
    /// Current usage of the global application heap, including all its clients.
    pub heap_used_bytes: fn() -> usize,
    pub heap_capacity_bytes: usize,
    /// Physical capacity, including space the HAL has already claimed.
    pub psram_capacity_bytes: usize,
    /// Final boot reservations across all clients, not a dynamic allocation count.
    pub psram_reserved_bytes: usize,
}

/// Board-provided information for the System page.
pub struct Config {
    pub chip: &'static str,
    pub core_id: u8,
    /// Restored backlight brightness percentage; invalid values fall back to 60.
    pub brightness: u8,
    /// System-wide memory counters supplied by the firmware.
    pub memory: SystemMemory,
}

// The launcher sits to the left of the overview. Apps push onto either
// page from the right; Wi-Fi's internal connection states aren't new pages.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Page {
    Apps,
    Overview,
    Application,
}

impl Page {
    fn current(ui: &Demo) -> Self {
        if ui.get_pulse_open()
            || ui.global::<Wifi>().get_opened()
            || ui.global::<Bluetooth>().get_opened()
        {
            Self::Application
        } else if ui.get_apps_open() {
            Self::Apps
        } else {
            Self::Overview
        }
    }
}

pub struct App {
    page: Page,
    startup: Option<(&'static str, u8)>,
    brightness: u8,
    memory: SystemMemory,
    home: home::Home,
    input: input::Input,
    clock: Clock,
    latest: Sample,
    list: wifi::ListCache,
}

impl App {
    pub fn new(config: Config, initial: Sample) -> Self {
        Self {
            page: Page::Overview,
            startup: Some((config.chip, config.core_id)),
            brightness: if (5..=100).contains(&config.brightness) {
                config.brightness
            } else {
                60
            },
            memory: config.memory,
            home: home::Home::default(),
            input: input::Input::default(),
            clock: Clock::default(),
            latest: initial,
            list: wifi::ListCache::default(),
        }
    }

    pub const STRIP_BYTES: usize = wifi::STRIP_BYTES;

    /// After dispatch, before the scene is prepared. Other screens use normal Slint damage.
    pub fn paint_strip(&mut self, view: &Ui<Demo>, strip: &mut slint_backend::Strip) {
        self.list.update(view, strip);
    }

    pub fn is_drawing(&self) -> bool {
        self.input.is_drawing()
    }

    /// Drain ordered input before deciding which page and frame to present.
    pub fn tick<M: RawMutex>(
        &mut self,
        mailbox: &Mailbox<M>,
        view: &Ui<Demo>,
        now_ms: u64,
    ) -> Update {
        let ui = &view.component;
        if let Some((chip, core_id)) = self.startup.take() {
            ui.set_chip(chip.into());
            ui.set_core_id(core_id.into());
            ui.set_brightness(self.brightness.into());
            ui.set_heap_capacity_kib(self.memory.heap_capacity_bytes.div_ceil(1024) as i32);
            ui.set_psram_reserved_kib(self.memory.psram_reserved_bytes.div_ceil(1024) as i32);
            ui.set_psram_capacity_mib((self.memory.psram_capacity_bytes / (1024 * 1024)) as i32);
        }
        if let Some(sample) = events::dispatch(mailbox, view, &mut self.input) {
            self.latest = sample;
        }
        if self
            .home
            .update(ui, self.latest.at_ms, self.latest.cpu_percent)
        {
            ui.set_mhz(self.latest.mhz as i32);
            ui.set_temperature(home::temperature(self.latest.celsius));
            let (stack, capacity) = (self.memory.stack_usage)();
            let sram = self.memory.sram_capacity_bytes;
            ui.set_sram_capacity_kib(sram.div_ceil(1024) as i32);
            ui.set_sram_static_kib(sram.saturating_sub(capacity).div_ceil(1024) as i32);
            ui.set_stack_used_kib(stack.div_ceil(1024) as i32);
            ui.set_stack_capacity_kib(capacity.div_ceil(1024) as i32);
            ui.set_heap_used_kib((self.memory.heap_used_bytes)().div_ceil(1024) as i32);
            ui.set_task_load(
                self.latest
                    .tasks
                    .map_or([-1; 6], |t| t.0.map(i32::from))
                    .into(),
            );
        }
        let page = Page::current(ui);
        let slide = match page.cmp(&self.page) {
            core::cmp::Ordering::Less => Some(Slide::Right),
            core::cmp::Ordering::Greater => Some(Slide::Left),
            core::cmp::Ordering::Equal => None,
        };
        self.page = page;
        Update {
            slide,
            delay_ms: self.clock.tick(ui, now_ms),
            brightness: ui.get_brightness() as u8,
        }
    }
}

// One byte per track, left to right from the most significant bit.
const BANKS: [[u8; 4]; 3] = [
    [0b10101010, 0b00100010, 0b01010101, 0b10010100],
    [0b10011010, 0b00100011, 0b11101110, 0b01001001],
    [0b10010010, 0b00001001, 0b10110101, 0b01001100],
];

fn preset(index: usize) -> bool {
    BANKS[index / 32][index / 8 % 4] & (0x80 >> (index % 8)) != 0
}

pub fn create() -> Result<Demo, slint::PlatformError> {
    let ui = Demo::new()?;
    let pads = VecModel::from_slice(&core::array::from_fn::<_, 96, _>(preset));
    ui.set_pads(pads.clone());
    ui.set_muted([false; 4].into());
    ui.set_current_columns(VecModel::from_slice(&core::array::from_fn::<_, 8, _>(
        |i| i == 0,
    )));

    ui.on_reset_bank(move |bank, restore| {
        let start = bank as usize * 32;
        for index in start..start + 32 {
            pads.set_row_data(index, restore && preset(index));
        }
    });
    Ok(ui)
}

#[derive(Default)]
struct Clock {
    last_ms: Option<u64>,
    rate: u64,
    phase: u64,
}

impl Clock {
    // An eighth note takes 30,000 / BPM milliseconds. Preserve the fractional
    // phase and charge elapsed time at the old rate, including across pauses.
    fn advance(&mut self, now_ms: u64, bpm: i32, playing: bool) {
        if let Some(last) = self.last_ms.replace(now_ms) {
            self.phase = (self.phase + (now_ms - last) * self.rate) % (8 * 30_000);
        }
        self.rate = if playing { bpm as u64 } else { 0 };
    }

    fn tick(&mut self, ui: &Demo, now_ms: u64) -> u32 {
        if !ui.get_pulse_open() {
            // Keep the fractional step, but never charge time spent on Home.
            self.last_ms = None;
            return 1000;
        }
        self.advance(now_ms, ui.get_bpm(), ui.get_playing());
        let step = (self.phase / 30_000) as i32;
        let previous = ui.get_step();
        if step != previous {
            // Only dirty the two affected columns, not all 32 pads and eight labels.
            let columns = ui.get_current_columns();
            columns.set_row_data(previous as usize, false);
            columns.set_row_data(step as usize, true);
            ui.set_step(step);
        }
        ui.set_phase((self.phase % 30_000) as f32 / 30_000.0);
        // Pace playback by VDMA rather than the touch polling interval.
        if ui.get_playing() { 0 } else { 1000 }
    }
}

#[cfg(test)]
mod tests;
