//! ESP32-P4 v1.3 (ECO1) bare-metal firmware modules.

pub mod boot;
mod dma_probe;
mod radio;
mod tasks;
pub mod usb;

use firmware_spotpear_mini::pins::{BOOT_BUTTON, RGB_DATA};
