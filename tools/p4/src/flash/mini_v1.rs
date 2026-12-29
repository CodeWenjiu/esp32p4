//! The early Mini is not an esp-hal target. Package only its application;
//! never feed this image or espflash's default partition table to v3 preflight.
use std::{io, time::Duration};

use espflash::{
    cli::monitor::parser::serial::Serial,
    flasher::{
        DeviceInfo, FlashData, FlashFrequency, FlashMode, FlashSettings, FlashSize, Flasher,
    },
    image_format::{Segment, idf::IdfBootloaderFormat},
    target::{Chip, XtalFrequency},
};
use miette::{Context, IntoDiagnostic, Result, ensure, miette};
use object::{
    LittleEndian, elf,
    read::elf::{ElfFile32, FileHeader, ProgramHeader, SectionHeader},
};
use sha2::{Digest, Sha256};

use crate::{
    capture,
    cli::{Action, FlashMode as Loader, Request, Resolved},
    devices,
    diagnostics::heartbeat,
    ram::{BASE, MAX_PAYLOAD},
    workspace::board::{Console, Test},
};

#[cfg(unix)]
#[path = "mini_v1_local.rs"]
mod local;
#[path = "mini_ext.rs"]
mod mini_ext;
#[path = "mini_v1_update.rs"]
mod update;

#[cfg(test)]
#[path = "mini_v1_tests.rs"]
mod tests;

// The Mini ships with a smaller factory partition than espflash's default.
const FACTORY: u32 = 0x1_0000;
const FACTORY_SIZE: u32 = 0xf0_0000;
const REV: u16 = 103;
const DESC: u32 = 0x4000_0020;
const ENTRY: u32 = 0x4001_0020;
const MARKER: &[u8] = b".p4.v1_3.entry";
const UI_MARKER: &[u8] = b".p4.v1_3.ui";
const PAGE: usize = 0x10000;

pub(crate) struct Image<'a> {
    pub(crate) app: Segment<'a>,
    pub(crate) ram: Option<Vec<u8>>,
}

struct LocalSetup {
    mac: [u8; 6],
    #[cfg(unix)]
    replace_account: Option<settings::course::Credentials>,
}

impl Image<'_> {
    pub(crate) fn describe(&self) {
        if let Some(ram) = &self.ram {
            println!(
                "ESP32-P4 v1.3 only: {} bytes at {FACTORY:#x} (app only, 16 MiB header on 32 MiB Flash), {} bytes at {BASE:#x} in SRAM",
                self.app.size(),
                ram.len()
            );
        } else {
            println!(
                "ESP32-P4 v1.3 only: {} bytes at {FACTORY:#x} (Flash-XIP app only, 16 MiB header on 32 MiB Flash)",
                self.app.size()
            );
        }
    }

    pub(crate) fn execute(
        mut self,
        request: &Request,
        port: Option<&str>,
        resolved: &Resolved,
        elf: &[u8],
    ) -> Result<()> {
        if request.local_setup {
            #[cfg(unix)]
            return local::install(self, request, port, resolved, elf);
            #[cfg(not(unix))]
            miette::bail!("--local-setup needs a Unix terminal");
        }
        self.execute_verified(request, port, resolved, None)
    }

    fn execute_verified(
        &mut self,
        request: &Request,
        port: Option<&str>,
        resolved: &Resolved,
        setup: Option<LocalSetup>,
    ) -> Result<()> {
        let binding_path = resolved.binding.as_deref();
        let hardware = resolved.hardware;
        // The v1.3 ROM aliases Flash addresses above 16 MiB. Only the
        // revision-specific RAM stub can check the entire 32 MiB backup.
        ensure!(
            request.mode != Loader::Rom,
            "mini-v1 updates require the v1.3 RAM stub to verify all 32 MiB of Flash"
        );
        let ext = mini_ext::prepare(request)?;
        ensure!(
            binding_path.is_none()
                || (hardware.console == Console::UsbSerialJtag && hardware.flash_mib == 32),
            "mini-v1 requires a 32 MiB USB Serial/JTAG board"
        );
        self.describe();
        if request.action == Action::Check {
            println!("flash transport: revision-specific RAM stub (32 MiB readback)");
            return Ok(());
        }
        ensure!(
            request.source.is_workspace_build("spotpear-mini"),
            "for hardware use 'spotpear-mini mini-v1' from the workspace, not --elf"
        );
        let file = binding_path.ok_or_else(|| miette!("missing Mini binding path"))?;
        let binding = devices::Binding::load(Some(file))?;
        if ext.is_some() || setup.is_some() {
            ensure!(
                binding.is_some(),
                "this Mini operation requires an existing verified USB binding"
            );
        }
        let heartbeat = || match resolved.test.as_ref() {
            Some(Test::Heartbeat { irqs_per_second }) => Ok(*irqs_per_second),
            _ => Err(miette!(
                "missing heartbeat test in package.metadata.board.tests"
            )),
        };
        if request.action == Action::Ram {
            let ram = self
                .ram
                .as_deref()
                .ok_or_else(|| miette!("this v1.3 image is Flash-XIP only; use flash or run"))?;
            return crate::ram::run(ram, port, binding.as_ref(), heartbeat()?);
        }
        let test = (request.action == Action::Test)
            .then(heartbeat)
            .transpose()?;
        let duration = request
            .duration
            .or_else(|| (request.action == Action::Run).then_some(Duration::from_secs(10)));
        let capture_text = |serial: &mut dyn serialport::SerialPort| {
            capture::run(
                serial,
                &mut Serial,
                duration.ok_or_else(|| miette!("missing capture duration"))?,
                request.expect.as_deref(),
                io::stdout().lock(),
            )
        };
        if request.action == Action::Monitor {
            let mut serial = devices::listen_usb(port, binding.as_ref())?;
            return capture_text(&mut serial);
        }

        let mut progress = super::Progress::new();
        let updating = request.action.updates();
        let (mut device, update) = devices::checked_usb_flash(
            port,
            binding.as_ref(),
            updating,
            |device, serial, adapter| {
                super::check_device(device)?;
                check_mini(&device.device_info()?, serial)?;
                #[cfg(unix)]
                if let Some(setup) = &setup {
                    devices::mini_setup::verify_target(serial, setup.mac, device.connection())?;
                }
                progress.log(format_args!(
                    "ESP32-P4 v1.3 MAC {serial}, 32 MiB Flash; checking original Mini layout"
                ));
                let factory = read_layout(device, updating)?;
                progress.log(format_args!("original Mini bootloader and partition table verified; factory MD5 {factory:032x}"));
                if test.is_some() || ext.is_some() {
                    super::verify_installed(device, &self.app)?;
                }
                let update = if updating {
                    #[cfg(unix)]
                    if let Some(setup) = setup
                        && (request.keep_setup || request.keep_wifi)
                    {
                        update::verify_receipt(file, serial, factory)?;
                        local::reuse_setup(
                            device.connection(),
                            self.app.data_mut(),
                            setup.mac,
                            setup.replace_account.as_ref(),
                        )?;
                        let kept = if request.keep_setup {
                            "Wi-Fi and course account"
                        } else {
                            "Wi-Fi"
                        };
                        progress.log(format_args!(
                            "verified local setup; keeping {kept} on the same Mini"
                        ));
                    }
                    let update = update::Update::prepare(&self.app, file, serial, factory)?;
                    update.check_preserved(|addr, size| Ok(device.checksum_md5(addr, size)?))?;
                    Some(update)
                } else {
                    None
                };
                super::check_device(device)?;
                let (revision, mac) = devices::read_revision_and_mac(device.connection())?;
                ensure!(
                    revision == (1, 3) && mac.eq_ignore_ascii_case(serial),
                    "device changed during Mini preflight"
                );
                if update.is_some() {
                    devices::remember(file, binding.as_ref(), mac, Some(adapter))?;
                }
                Ok(update)
            },
        )?;
        if let Some(update) = update {
            update
                .write(&mut device, &mut progress)
                .wrap_err("Mini application update failed; not requesting a boot")?;
        }
        progress.log("resetting to normal Flash boot");
        let mut rom = device.into_connection();
        rom.set_timeout(Duration::from_millis(50))?;
        rom.reset()?;
        let mut serial = rom.into_serial();
        if let Some(irqs) = test {
            heartbeat::check(&mut serial, heartbeat::APP, irqs)?;
            progress.log("Mini Flash boot passed: 10 SYSTIMER / IRQ / WFI intervals");
        } else if let Some(job) = ext {
            return mini_ext::run(&mut serial, job);
        } else if duration.is_some() {
            return capture_text(&mut serial);
        }
        Ok(())
    }
}

fn check_mini(info: &DeviceInfo, serial: &str) -> Result<()> {
    ensure!(
        info.chip == Chip::Esp32p4 && info.revision == Some((1, 3)),
        "expected ESP32-P4 v1.3, found {} revision {:?}",
        info.chip,
        info.revision
    );
    ensure!(
        info.flash_size == FlashSize::_32Mb && info.crystal_frequency == XtalFrequency::_40Mhz,
        "expected 32 MiB Flash and a 40 MHz crystal"
    );
    ensure!(
        info.mac_address
            .as_deref()
            .is_some_and(|mac| mac.eq_ignore_ascii_case(serial)),
        "ROM MAC does not match native USB serial {serial}"
    );
    Ok(())
}

pub(crate) fn read_layout(device: &mut Flasher, use_stub: bool) -> Result<u128> {
    // After a USB reset from the app, the ROM can inherit an active LP_WDT.
    // The 15 MiB MD5 takes ~23 s, longer than its timeout. The rev1 stub
    // handles this itself. Both probe exit paths reset back to normal boot.
    if !use_stub {
        device
            .disable_watchdog()
            .wrap_err("disable Mini ROM watchdog before Flash checks")?;
    }
    probe_layout(|addr, size| {
        device
            .checksum_md5(addr, size)
            .wrap_err_with(|| format!("Mini Flash MD5 at {addr:#x}..{:#x}", addr + size))
    })
}

fn probe_layout(mut checksum: impl FnMut(u32, u32) -> Result<u128>) -> Result<u128> {
    // Full regions, including padding, from the verified v1.3 factory dump.
    // The application is replaceable: report its digest for backup comparison.
    for (name, addr, size, expected) in [
        (
            "bootloader",
            0x2000,
            0x6000,
            0xe1d7370a_4eb42d08_00f7fe48_9fae40fau128,
        ),
        (
            "partition table",
            0x8000,
            0x1000,
            0x4a3fd6d4_4b5af604_bf3a4aa5_88ffbc7e,
        ),
    ] {
        let actual = checksum(addr, size)?;
        ensure!(
            actual == expected,
            "unrecognized Mini {name}: MD5 {actual:032x}"
        );
    }
    checksum(FACTORY, FACTORY_SIZE)
}

pub(crate) fn image(bytes: &[u8]) -> Result<Option<Image<'_>>> {
    let file = ElfFile32::<LittleEndian>::parse(bytes).into_diagnostic()?;
    let e = file.endian();
    let sections = file.elf_section_table();
    if sections.section_by_name(e, UI_MARKER).is_some() {
        return ui_image(bytes, &file);
    }
    if sections.section_by_name(e, MARKER).is_none() {
        return Ok(None);
    }
    let header = file.elf_header();
    ensure!(
        header.e_machine(e) == elf::EM_RISCV
            && header.e_type(e) == elf::ET_EXEC
            && header.e_entry(e) == ENTRY,
        "expected v1.3 RISC-V executable at {ENTRY:#x}"
    );

    // espflash packages sections, while ROM download uses the load segments.
    // Require both views to describe the same bytes, including the BSS bound.
    let mut loads = file
        .elf_program_headers()
        .iter()
        .filter(|p| p.p_type(e) == elf::PT_LOAD);
    let mut allocated = sections
        .enumerate()
        .map(|(_, s)| s)
        .filter(|s| s.sh_addr(e) != 0 || s.sh_flags(e).contains(elf::SHF_ALLOC));
    let mut load = |name: &[u8], addr, flags| {
        let p = loads
            .next()
            .ok_or_else(|| miette!("missing v1.3 load segment"))?;
        let s = allocated
            .next()
            .ok_or_else(|| miette!("missing v1.3 section"))?;
        let len = p.p_filesz(e);
        ensure!(
            p.p_vaddr(e) == addr
                && p.p_paddr(e) == addr
                && p.p_flags(e) == flags
                && p.p_memsz(e) >= len
                && p.p_memsz(e)
                    <= if addr == ENTRY {
                        512 * 1024 - 32
                    } else {
                        MAX_PAYLOAD
                    }
                && (flags.contains(elf::PF_W) || p.p_memsz(e) == len)
                && len.is_multiple_of(4)
                && sections.section_name(e, s) == Ok(name)
                && s.sh_type(e) == elf::SHT_PROGBITS
                && s.sh_addr(e) == addr
                && s.sh_flags(e).contains(elf::SHF_ALLOC)
                && s.sh_flags(e).contains(elf::SHF_EXECINSTR) == flags.contains(elf::PF_X)
                && (len == 0
                    || s.sh_flags(e).contains(elf::SHF_WRITE) == flags.contains(elf::PF_W))
                && s.file_range(e) == Some(p.file_range(e)),
            "inconsistent v1.3 load segment at {addr:#x}"
        );
        let data = p
            .data(e, bytes)
            .map_err(|_| miette!("truncated v1.3 segment"))?;
        Ok::<_, miette::Report>((data, p.p_memsz(e)))
    };
    let (desc, _) = load(b".flash.appdesc", DESC, elf::PF_R)?;
    let (entry, _) = load(MARKER, ENTRY, elf::PF_R | elf::PF_X)?;
    let (text, code_size) = load(b".text", BASE, elf::PF_R | elf::PF_X)?;
    let (data, writable) = load(b".data", BASE + code_size, elf::PF_R | elf::PF_W)?;
    let bss = allocated
        .next()
        .ok_or_else(|| miette!("missing v1.3 BSS"))?;
    ensure!(
        loads.next().is_none()
            && allocated.next().is_none()
            && sections.section_name(e, bss) == Ok(b".bss")
            && bss.sh_type(e) == elf::SHT_NOBITS
            && bss.sh_flags(e) == (elf::SHF_ALLOC | elf::SHF_WRITE)
            && bss.sh_addr(e) == BASE + code_size + data.len() as u32
            && bss.sh_size(e) == writable - data.len() as u32
            && code_size + writable <= MAX_PAYLOAD,
        "unexpected v1.3 memory layout or stack overlap"
    );
    // start.S disables relaxation and compressed instructions. The Flash tail
    // must land at BASE + 4, skipping only the RAM entry's `li a0, 0`.
    let flash_entry = [0x0010_0513u32, 0x0ff0_0317, 0xfe03_0067].map(u32::to_le_bytes);
    let ram_entry = [0x0000_0513u32, 0x3004_7073].map(u32::to_le_bytes);
    ensure!(
        entry.starts_with(flash_entry.as_flattened()) && text.starts_with(ram_entry.as_flattened()),
        "unexpected v1.3 Flash or SRAM entry"
    );
    ensure!(
        desc.len() == 256
            && desc[..4] == 0xabcd_5432u32.to_le_bytes()
            && desc[48..].starts_with(b"spotpear-mini-v1\0")
            && desc[180] == 16,
        "expected Mini v1 application descriptor and 64 KiB pages"
    );
    let ram = [text, data].concat();
    // The factory bootloader configures a 16 MiB window (DIO, 40 MHz),
    // despite the 32 MiB part. Match both original headers, not the JEDEC size.
    let settings = FlashSettings::new(
        Some(FlashMode::Dio),
        Some(FlashSize::_16Mb),
        Some(FlashFrequency::_40Mhz),
    );
    let config = FlashData::new(settings, REV, None, Chip::Esp32p4, XtalFrequency::_40Mhz);
    let format = IdfBootloaderFormat::new(bytes, &config, None, None, None, None)?;
    let mut apps = format.ota_segments();
    let mut app = apps
        .next()
        .ok_or_else(|| miette!("missing v1.3 application"))?;
    ensure!(
        apps.next().is_none() && app.addr == FACTORY && (56..=FACTORY_SIZE).contains(&app.size()),
        "unexpected Mini factory application layout"
    );

    // espflash 4.7 inherits max_chip_rev_full from the early bootloader (199).
    // Narrow just the app header. Its SHA covers the header; the XOR does not.
    let buf = app.data_mut();
    ensure!(
        buf[17..19] == 199u16.to_le_bytes(),
        "unexpected early bootloader range"
    );
    buf[17..19].copy_from_slice(&REV.to_le_bytes());
    let (body, digest) = buf.split_at_mut(buf.len() - 32);
    digest.copy_from_slice(&Sha256::digest(body));
    let mut packaged_desc = desc.to_vec();
    packaged_desc[0x90..0xb0].copy_from_slice(&Sha256::digest(bytes));
    validate(buf, &packaged_desc, &ram, entry)?;
    Ok(Some(Image {
        app,
        ram: Some(ram),
    }))
}

fn ui_image<'a>(bytes: &'a [u8], file: &ElfFile32<'a, LittleEndian>) -> Result<Option<Image<'a>>> {
    let e = file.endian();
    let header = file.elf_header();
    let sections = file.elf_section_table();
    let (_, ui_sec) = sections
        .section_by_name(e, UI_MARKER)
        .ok_or_else(|| miette!("missing .p4.v1_3.ui"))?;
    let entry = header.e_entry(e);
    ensure!(
        header.e_machine(e) == elf::EM_RISCV
            && header.e_type(e) == elf::ET_EXEC
            && entry == ui_sec.sh_addr(e)
            && (DESC + 256..0x40f0_0000).contains(&entry),
        "expected v1.3 UI RISC-V executable in ROM, got entry {entry:#x}"
    );
    let (_, desc_sec) = sections
        .section_by_name(e, b".flash.appdesc")
        .ok_or_else(|| miette!("missing .flash.appdesc"))?;
    let desc = desc_sec.data(e, bytes).into_diagnostic()?;
    ensure!(
        desc_sec.sh_addr(e) == DESC
            && desc.len() == 256
            && desc[..4] == 0xabcd_5432u32.to_le_bytes()
            && desc[48..].starts_with(b"spotpear-mini-ui\0")
            && desc[180] == 16,
        "expected Mini v1 UI application descriptor and 64 KiB pages"
    );
    let settings = FlashSettings::new(
        Some(FlashMode::Dio),
        Some(FlashSize::_16Mb),
        Some(FlashFrequency::_40Mhz),
    );
    let config = FlashData::new(settings, REV, None, Chip::Esp32p4, XtalFrequency::_40Mhz);
    let format = IdfBootloaderFormat::new(bytes, &config, None, None, None, None)?;
    let mut apps = format.ota_segments();
    let mut app = apps
        .next()
        .ok_or_else(|| miette!("missing v1.3 UI application"))?;
    ensure!(
        apps.next().is_none() && app.addr == FACTORY && (56..=FACTORY_SIZE).contains(&app.size()),
        "unexpected Mini UI factory application layout"
    );
    let buf = app.data_mut();
    ensure!(
        buf[17..19] == 199u16.to_le_bytes(),
        "unexpected early bootloader range"
    );
    buf[17..19].copy_from_slice(&REV.to_le_bytes());
    let (body, digest) = buf.split_at_mut(buf.len() - 32);
    digest.copy_from_slice(&Sha256::digest(body));
    Ok(Some(Image { app, ram: None }))
}

// espflash fills the gap between the two MMU mappings with SRAM. A larger
// payload continues immediately after the mapped trampoline, not in a third mapping.
fn validate(app: &[u8], desc: &[u8], ram: &[u8], entry: &[u8]) -> Result<()> {
    let gap = PAGE + 0x20 - (32 + desc.len()) - 16;
    let (first, rest) = ram.split_at(ram.len().min(gap));
    let padding = gap - first.len();
    let count = if padding == 0 && rest.is_empty() {
        3
    } else {
        4
    };
    ensure!(
        app.len() >= 56
            && app[..4] == [0xe9, count, 2, 0x40]
            && app[4..8] == ENTRY.to_le_bytes()
            && app[12..14] == Chip::Esp32p4.id().to_le_bytes()
            && app[15..17] == REV.to_le_bytes()
            && app[17..19] == REV.to_le_bytes()
            && app[23] == 1,
        "invalid Mini v1.3 application header"
    );
    let mut cursor = 24;
    let mut xor = 0xef;
    let segments = [
        (DESC, desc),
        (BASE, first),
        (0, &[][..]),
        (ENTRY, entry),
        (BASE + first.len() as u32, rest),
    ];
    for (addr, expected) in segments {
        if addr == 0 && padding == 0 || addr != 0 && expected.is_empty() {
            continue;
        }
        let len = if addr == 0 {
            padding
                .checked_sub(8)
                .ok_or_else(|| miette!("undersized Mini padding"))?
        } else {
            expected.len()
        };
        let end = cursor + 8 + len;
        ensure!(
            end <= app.len()
                && app[cursor..cursor + 4] == addr.to_le_bytes()
                && app[cursor + 4..cursor + 8] == (len as u32).to_le_bytes(),
            "invalid Mini segment at offset {cursor:#x}"
        );
        let payload = &app[cursor + 8..end];
        if addr == 0 {
            ensure!(payload.iter().all(|&b| b == 0), "nonzero MMU padding");
        } else {
            ensure!(payload == expected, "Mini payload mismatch at {addr:#x}");
        }
        xor = payload.iter().fold(xor, |sum, byte| sum ^ byte);
        cursor = end;
    }
    let end = (cursor + 1).next_multiple_of(16);
    ensure!(
        app.len() == end + 32
            && app[cursor..end - 1].iter().all(|&b| b == 0)
            && app[end - 1] == xor
            && app[end..] == Sha256::digest(&app[..end])[..],
        "invalid Mini application checksum or SHA-256"
    );
    Ok(())
}
