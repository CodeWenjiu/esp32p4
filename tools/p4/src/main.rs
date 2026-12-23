//! ESP32-P4 development tool. Updates never install a bootloader or partition table.
use clap::Parser;

mod capture;
mod cli;
mod deploy;
mod devices;
mod diagnostics;
mod flash;
mod ram;
#[cfg(test)]
mod tests;
mod workspace;

fn main() -> miette::Result<()> {
    cli::Cli::parse().run()
}
