//! Run early P4 firmware directly from SRAM, without a flasher stub.
use espflash::{command::Command, connection::Connection, target::Chip};
use miette::{Context, Result, ensure};

use crate::{devices, diagnostics::heartbeat};

// mini.x reserves 16 KiB boot and 4 KiB worker stacks at the top of 0x4ff1_0000..0x4ff2_8000,
// below the ROM's download buffers at 0x4ff2_96b8.
pub(super) const BASE: u32 = 0x4ff1_0000;
pub(super) const MAX_PAYLOAD: u32 = 76 * 1024;

pub(super) fn download(
    ram: &[u8],
    rom: &mut Connection,
    binding: Option<&devices::Binding>,
) -> Result<()> {
    let ((major, minor), mac) = devices::read_identity(rom)?;
    ensure!(
        (major, minor) == (1, 3),
        "SRAM firmware requires ESP32-P4 v1.3, got v{major}.{minor}"
    );
    if let Some(binding) = binding {
        binding.verify(&mac)?;
    }
    eprintln!("ESP32-P4 v{major}.{minor} MAC {mac}: downloading to SRAM");
    // Count actual blocks: espflash 4.7's RamTarget includes an extra word
    // in its block count even when the segment is already aligned.
    let block = Chip::Esp32p4.max_ram_block_size();
    let chunks = ram.chunks(block);
    rom.command(Command::MemBegin {
        size: ram.len() as u32,
        blocks: chunks.len() as u32,
        block_size: block as u32,
        offset: BASE,
        supports_encryption: false,
    })
    .wrap_err("RAM download begin")?;
    for (sequence, data) in chunks.enumerate() {
        rom.command(Command::MemData {
            data,
            sequence: sequence as u32,
            pad_to: 4,
            pad_byte: 0,
        })
        .wrap_err("RAM download data")?;
    }
    ensure!(
        devices::read_identity(rom)? == ((major, minor), mac),
        "device changed before RAM execution"
    );
    rom.command(Command::MemEnd {
        no_entry: false,
        entry: BASE,
    })
    .wrap_err("start RAM firmware")?;
    Ok(())
}

pub(super) fn run(
    ram: &[u8],
    port: Option<&str>,
    binding: Option<&devices::Binding>,
    irqs: std::num::NonZeroU32,
) -> Result<()> {
    devices::with_usb_rom(port, binding, |rom, reader| {
        download(ram, rom, binding)?;
        heartbeat::check(reader, heartbeat::RAM, irqs)
    })?;
    println!("SRAM test passed; reset requested");
    Ok(())
}
