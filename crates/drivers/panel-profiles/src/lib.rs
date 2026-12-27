//! Panel profiles independent of the host controller, driver and wiring.
#![no_std]

pub mod st7701;

/// Command, parameter bytes and post-command delay in milliseconds.
pub type Command = (u8, &'static [u8], u32);

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub sync: u16,
    pub back_porch: u16,
    pub front_porch: u16,
}

/// MIPI DSI panel data, independent of the host controller and wiring.
pub struct Profile {
    pub width: usize,
    pub height: usize,
    pub lanes: u8,
    pub lane_mbps: u16,
    pub pixel_clock_mhz: u16,
    pub horizontal: Timing,
    pub vertical: Timing,
    pub low_power_vact: bool,
    /// Request a bus turnaround for acknowledgement of DCS initialization writes.
    pub command_ack: bool,
    /// Before, during, and after the active-low reset pulse.
    pub reset_ms: [u32; 3],
    pub init: &'static [Command],
}
