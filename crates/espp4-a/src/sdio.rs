//! One-shot SDIO identification on the module's internal bus.

use esp_hal::{
    delay::Delay,
    peripherals::SDHOST,
    sdmmc::{self, BlockingError, BusWidth, CommandFlags, ResponseLen, SdHostController},
};
use wireless::sdio::{self, Card, Command, ProbeError};

use crate::WirelessPins;

#[derive(Debug)]
pub enum Error {
    Configure(sdmmc::ConfigError),
    Clock(sdmmc::Error),
    InitialClocks(BlockingError),
    Probe(ProbeError<BlockingError>),
}

/// Use the shared SDHOST exclusively for this diagnostic. GPIO54's reset
/// polarity is undocumented; leave it at its board-defined power-on level.
pub fn probe(host: SDHOST<'static>, pins: WirelessPins) -> Result<Card, Error> {
    let controller = SdHostController::new(host, Default::default()).map_err(Error::Configure)?;
    let mut slot = controller
        .slot::<1>(Default::default())
        .map_err(Error::Configure)?
        .with_clk(pins.clk)
        .with_cmd(pins.cmd)
        .with_data0(pins.d0)
        .with_data1(pins.d1)
        .with_data2(pins.d2)
        .with_data3(pins.d3);
    slot.set_bus_low_level(BusWidth::Bit1, 400_000)
        .map_err(Error::Clock)?;
    let delay = Delay::new();
    delay.delay_millis(10);
    slot.send_init_sequence().map_err(Error::InitialClocks)?;

    sdio::probe(
        |cmd, arg| {
            let (response, check_crc) = match cmd {
                Command::Cmd0 => (ResponseLen::None, false),
                Command::Cmd5 => (ResponseLen::Short, false), // R4 has no CRC7.
                _ => (ResponseLen::Short, true),
            };
            let flags = CommandFlags {
                busy: cmd == Command::Cmd7,
                ..Default::default()
            };
            slot.command_blocking(cmd as u8, arg, response, check_crc, flags)
                .map(|words| words[0])
        },
        |ms| delay.delay_millis(ms),
    )
    .map_err(Error::Probe)
}
