//! Hardware-independent wireless protocols for AIC8800 and ESP-Hosted.
#![no_std]
#![forbid(unsafe_code)]

pub mod aic8800;
pub mod hosted;
pub mod provision;
pub mod sdio;
pub mod station;
