//! Spotpear Mini on ESP32-P4 v1.3. The Flash and ROM-download paths join
//! before any Rust code. This image deliberately does not link the v3 HAL.
#![cfg_attr(not(test), no_std, no_main)]

#[cfg(not(test))]
mod app;
#[cfg(not(test))]
mod dma_probe;
mod glow;
mod telemetry;
mod ticks;
#[cfg(not(test))]
mod usb;
