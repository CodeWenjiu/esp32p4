//! Slint screens and application logic for the ESPP4-A examples.
#![no_std]

extern crate alloc;

#[cfg(target_os = "none")]
pub mod device;

use core::fmt::Write;
use slint::SharedString;

slint::include_modules!();

impl Dashboard {
    pub fn update_clock(&self, seconds: u64) {
        let mut text = SharedString::new();
        write!(
            text,
            "{:02}:{:02}:{:02}",
            seconds / 3600 % 24,
            seconds / 60 % 60,
            seconds % 60
        )
        .unwrap();
        self.set_days((seconds / 86400) as i32);
        self.set_uptime(text);
        self.set_second((seconds % 60) as i32);
    }
}

#[cfg(test)]
mod tests;
