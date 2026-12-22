//! Exercise ROM and stub writes over a pseudo-terminal, without a board.
use std::{
    io::{BufRead, BufReader, Write},
    thread,
    time::Duration,
};

use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use serialport::{SerialPort, TTYPort, UsbPortInfo};

use super::*;

const SPI_ATTACH: u8 = 0x0d;
const WRITE_REG: u8 = 0x09;
const FLASH_MD5: u8 = 0x13;
const FLASH_BEGIN: u8 = 0x02;
const FLASH_DATA: u8 = 0x03;
const FLASH_DEFL_BEGIN: u8 = 0x10;
const FLASH_DEFL_DATA: u8 = 0x11;
const FLASH_DEFL_END: u8 = 0x12;
const BLOCK: usize = 1024;
const STUB_BLOCK: usize = 0x4000;
const RAM_BEGIN: u8 = 0x05;
const RAM_END: u8 = 0x06;
const RAM_DATA: u8 = 0x07;
const RAM_BLOCK: usize = 0x1800;
const RAM_BASE: u32 = 0x4ff1_0000;
const P4_V1_3: u32 = 0x13;
const P4_V3_2: u32 = 0x32;
const P4_MAC: [u32; 2] = [0xbbcc_dd01, 0x02aa];
// 16 bytes containing both SLIP escape bytes.
const BAD_DIGEST: u128 = 0xc0db_c0db_c0db_c0db_c0db_c0db_c0db_c0db;
const BOOTLOADER_MD5: u128 = 0xe1d7370a_4eb42d08_00f7fe48_9fae40fa;
const TABLE_MD5: u128 = 0x4a3fd6d4_4b5af604_bf3a4aa5_88ffbc7e;
const FACTORY_MD5: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
const MINI_FACTORY_SIZE: usize = 0xf0_0000;
const P4_LP_WDT_WPROTECT: u32 = 0x5011_6018;
const P4_LP_WDT_CONFIG0: u32 = 0x5011_6000;
const WDT_WKEY: u32 = 0x50d8_3aa1;
const UART_USB: (u16, u16) = (0x1a86, 0x7523);
const NATIVE_USB: (u16, u16) = (0x303a, 0x1001);

struct Rom {
    port: BufReader<TTYPort>,
    stub: bool,
}

impl Rom {
    fn exchange(&mut self, command: u8, reply: &[u8]) -> Vec<u8> {
        self.exchange_value(command, reply, 0)
    }

    fn exchange_value(&mut self, command: u8, reply: &[u8], value: u32) -> Vec<u8> {
        let mut frame = Vec::new();
        assert_eq!(self.port.read_until(0xc0, &mut frame).unwrap(), 1);
        frame.clear();
        self.port.read_until(0xc0, &mut frame).unwrap();
        assert_eq!(frame.pop(), Some(0xc0));
        let mut bytes = frame.into_iter();
        let mut packet = Vec::new();
        while let Some(byte) = bytes.next() {
            packet.push(match byte {
                0xdb => match bytes.next() {
                    Some(0xdc) => 0xc0,
                    Some(0xdd) => 0xdb,
                    _ => panic!("invalid SLIP escape"),
                },
                _ => byte,
            });
        }
        assert_eq!(&packet[..2], &[0, command]);
        assert_eq!(
            u16::from_le_bytes([packet[2], packet[3]]) as usize,
            packet.len() - 8
        );

        // Stub responses carry 2 status bytes; ROM carries 4.
        let status_len = if self.stub { 2 } else { 4 };
        let mut response = vec![1, command, (reply.len() + status_len) as u8, 0];
        response.extend_from_slice(&value.to_le_bytes());
        response.extend_from_slice(reply);
        response.resize(response.len() + status_len, 0);
        let mut wire = vec![0xc0];
        for byte in response {
            match byte {
                0xc0 => wire.extend([0xdb, 0xdc]),
                0xdb => wire.extend([0xdb, 0xdd]),
                _ => wire.push(byte),
            }
        }
        wire.push(0xc0);
        self.port.get_mut().write_all(&wire).unwrap();
        packet.split_off(8)
    }

    fn write_reg(&mut self, address: u32, value: u32) {
        let body = self.exchange(WRITE_REG, &[]);
        let expected = [address, value, u32::MAX, 0];
        assert_eq!(body, expected.map(u32::to_le_bytes).as_flattened());
    }

    // espflash disables the LP_WDT on native USB Serial/JTAG before ROM or stub writes.
    fn disable_lp_wdt(&mut self) {
        self.write_reg(P4_LP_WDT_WPROTECT, WDT_WKEY);
        self.write_reg(P4_LP_WDT_CONFIG0, 0);
        self.write_reg(P4_LP_WDT_WPROTECT, 0);
    }

    fn checksum(&mut self, len: usize, digest: u128) {
        self.checksum_at(FACTORY, len, digest);
    }

    fn checksum_at(&mut self, addr: u32, len: usize, digest: u128) {
        let reply = if self.stub {
            digest.to_be_bytes().to_vec()
        } else {
            format!("{digest:032x}").into_bytes()
        };
        let body = self.exchange(FLASH_MD5, &reply);
        assert_eq!(body.len(), 16);
        assert_eq!(&body[..4], &addr.to_le_bytes());
        assert_eq!(&body[4..8], &(len as u32).to_le_bytes());
        assert_eq!(&body[8..], &[0; 8]);
    }

    fn revision(&mut self, version_word: u32) {
        let mut info = [0; 20];
        info[12..16].copy_from_slice(&u32::from(Chip::Esp32p4.id()).to_le_bytes());
        assert!(self.exchange(0x14, &info).is_empty());
        // Major/minor version fields share the efuse word.
        for _ in 0..3 {
            assert_eq!(self.exchange_value(0x0a, &[], version_word).len(), 4);
        }
    }

    fn identity(&mut self, version_word: u32, mac: [u32; 2]) {
        self.revision(version_word);
        // Then the two MAC words.
        for word in mac {
            assert_eq!(self.exchange_value(0x0a, &[], word).len(), 4);
        }
    }
}

fn assert_no_extra_requests(rom: &Rom) {
    assert!(rom.port.buffer().is_empty());
    assert_eq!(rom.port.get_ref().bytes_to_read().unwrap(), 0);
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Update,
    Unchanged,
    Corrupt,
}

fn pair() -> (Connection, TTYPort) {
    pair_usb(UART_USB)
}

fn pair_usb(usb: (u16, u16)) -> (Connection, TTYPort) {
    pair_with(usb, ResetBeforeOperation::DefaultReset, 921_600)
}

fn pair_rom() -> (Connection, TTYPort) {
    pair_with(NATIVE_USB, ResetBeforeOperation::NoResetNoSync, 115_200)
}

fn pair_with(
    (vid, pid): (u16, u16),
    before_operation: ResetBeforeOperation,
    baud: u32,
) -> (Connection, TTYPort) {
    let (client, mut server) = TTYPort::pair().unwrap();
    server.set_timeout(Duration::from_secs(2)).unwrap();
    let connection = Connection::new(
        client,
        UsbPortInfo {
            vid,
            pid,
            serial_number: None,
            manufacturer: None,
            product: None,
        },
        ResetAfterOperation::HardReset,
        before_operation,
        baud,
    );
    (connection, server)
}

#[test]
fn rom_identity_only_reads_p4_revision_and_mac_after_matching_chip_id() {
    for chip in [Chip::Esp32p4, Chip::Esp32c6] {
        let (mut host, server) = pair();
        let peer = thread::spawn(move || {
            let mut rom = Rom {
                port: BufReader::new(server),
                stub: false,
            };
            let mut info = [0; 20];
            info[12..16].copy_from_slice(&u32::from(chip.id()).to_le_bytes());
            assert!(rom.exchange(0x14, &info).is_empty());
            if chip == Chip::Esp32p4 {
                // WAFER_VERSION (three fields), then the two MAC words.
                for word in [0x32, 0x32, 0x32, 0xbbcc_dd01, 0x02aa] {
                    assert_eq!(rom.exchange_value(0x0a, &[], word).len(), 4);
                }
            }
            rom
        });
        let result = devices::read_identity(&mut host);
        let rom = peer.join().unwrap();
        assert_eq!(rom.port.get_ref().bytes_to_read().unwrap(), 0);
        if chip == Chip::Esp32p4 {
            assert_eq!(result.unwrap(), ((3, 2), "02:aa:bb:cc:dd:01".into()));
        } else {
            assert!(result.unwrap_err().to_string().contains("chip ID"));
        }
    }
}

fn simulate(case: Case, use_stub: bool) -> Result<()> {
    let app: Vec<_> = (0..95_696).map(|i| i as u8).collect();
    simulate_with(case, use_stub, UART_USB, &app)
}

fn mini_app() -> Vec<u8> {
    // The Mini application is 0x10050 bytes; it is padded to 17 sectors.
    let mut app: Vec<_> = (0..0x10050).map(|i| i as u8).collect();
    app.resize(0x11000, 0xff);
    assert_eq!(app.len(), 0x11000);
    assert!(app[0x10050..].iter().all(|&byte| byte == 0xff));
    app
}

fn simulate_with(case: Case, use_stub: bool, usb: (u16, u16), app: &[u8]) -> Result<()> {
    let (mut connection, server) = pair_usb(usb);
    thread::scope(|scope| {
        let data = app;
        let peer = scope.spawn(move || {
            let mut rom = Rom {
                port: BufReader::new(server),
                stub: use_stub,
            };
            let digest = u128::from_be_bytes(Md5::digest(data).into());
            let attach = rom.exchange(SPI_ATTACH, &[]);
            assert_eq!(attach.len(), if use_stub { 4 } else { 8 });
            assert!(attach.iter().all(|&byte| byte == 0));
            if usb == NATIVE_USB {
                rom.disable_lp_wdt();
            }
            if case == Case::Unchanged {
                rom.checksum(data.len(), digest);
                return rom;
            }
            rom.checksum(data.len(), BAD_DIGEST);
            if use_stub {
                let begin = rom.exchange(FLASH_DEFL_BEGIN, &[]);
                assert_eq!(
                    begin,
                    [data.len() as u32, 1, STUB_BLOCK as u32, FACTORY]
                        .map(u32::to_le_bytes)
                        .as_flattened()
                );
                let body = rom.exchange(FLASH_DEFL_DATA, &[]);
                assert_eq!(&body[4..8], &0u32.to_le_bytes());
                assert_eq!(&body[8..16], &[0; 8]);
                let size = u32::from_le_bytes(body[..4].try_into().unwrap()) as usize;
                assert_eq!(body.len(), 16 + size);
                assert!(size < data.len());
                assert_eq!(body[16], 0x78);
            } else {
                let begin = rom.exchange(FLASH_BEGIN, &[]);
                let erase_size = data.len().div_ceil(4096) * 4096;
                let blocks = data.len().div_ceil(BLOCK);
                let expected = [erase_size as u32, blocks as u32, BLOCK as u32, FACTORY, 0];
                assert_eq!(begin, expected.map(u32::to_le_bytes).as_flattened());
                for (index, chunk) in data.chunks(BLOCK).enumerate() {
                    let body = rom.exchange(FLASH_DATA, &[]);
                    assert_eq!(&body[..4], &(BLOCK as u32).to_le_bytes());
                    assert_eq!(&body[4..8], &(index as u32).to_le_bytes());
                    assert_eq!(&body[8..16], &[0; 8]);
                    assert_eq!(body.len(), 16 + BLOCK);
                    assert_eq!(&body[16..16 + chunk.len()], chunk);
                    assert!(body[16 + chunk.len()..].iter().all(|&b| b == 0xff));
                }
            }
            rom.checksum(
                data.len(),
                if case == Case::Corrupt {
                    BAD_DIGEST
                } else {
                    digest
                },
            );
            if use_stub && case == Case::Update {
                let end = rom.exchange(FLASH_DEFL_END, &[]);
                assert_eq!(end, 1u32.to_le_bytes(), "stub must not request a reboot");
            }
            rom
        });
        let result = write_app(
            &mut connection,
            Segment::new(FACTORY, data),
            use_stub,
            &mut Progress::new(),
        );
        // Keep the PTY open until the last response is consumed. No further
        // end or other command is permitted after the peer finishes.
        let rom = peer.join().unwrap();
        assert_no_extra_requests(&rom);
        result
    })
}

#[test]
fn partial_sector_is_verified_and_only_stub_is_finalized() {
    for use_stub in [false, true] {
        simulate(Case::Update, use_stub).unwrap();
    }
}

#[test]
fn unchanged_application_skips_erase_and_write() {
    for use_stub in [false, true] {
        simulate(Case::Unchanged, use_stub).unwrap();
    }
}

#[test]
fn bad_final_checksum_fails_update() {
    for use_stub in [false, true] {
        let error = simulate(Case::Corrupt, use_stub).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<espflash::Error>(),
            Some(espflash::Error::VerifyFailed)
        ));
    }
}

#[test]
fn native_usb_rom_write_erases_exact_sectors_and_skips_flash_end() {
    let app = mini_app();
    simulate_with(Case::Update, false, NATIVE_USB, &app).unwrap();
    let error = simulate_with(Case::Corrupt, false, NATIVE_USB, &app).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<espflash::Error>(),
        Some(espflash::Error::VerifyFailed)
    ));
}

#[test]
fn native_usb_stub_write_updates_padded_mini_app_without_reboot() {
    let app = mini_app();
    simulate_with(Case::Update, true, NATIVE_USB, &app).unwrap();
}

#[test]
fn native_usb_stub_write_skips_unchanged_padded_mini_app() {
    let app = mini_app();
    simulate_with(Case::Unchanged, true, NATIVE_USB, &app).unwrap();
}

#[test]
fn native_usb_stub_write_failure_does_not_finalize() {
    let app = mini_app();
    let error = simulate_with(Case::Corrupt, true, NATIVE_USB, &app).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<espflash::Error>(),
        Some(espflash::Error::VerifyFailed)
    ));
}

fn simulate_layout(use_stub: bool) -> u128 {
    let (connection, server) = pair_rom();
    thread::scope(|scope| {
        let peer = scope.spawn(move || {
            let mut rom = Rom {
                port: BufReader::new(server),
                stub: false,
            };
            rom.revision(P4_V1_3);
            if !use_stub {
                let attach = rom.exchange(SPI_ATTACH, &[]);
                assert_eq!(attach.len(), 8);
                assert!(attach.iter().all(|&byte| byte == 0));
                rom.disable_lp_wdt();
            }
            // The stub is loaded before layout checks in production.
            rom.stub = use_stub;
            rom.checksum_at(0x2000, 0x6000, BOOTLOADER_MD5);
            rom.checksum_at(0x8000, 0x1000, TABLE_MD5);
            rom.checksum_at(FACTORY, MINI_FACTORY_SIZE, FACTORY_MD5);
            rom
        });
        let mut device = espflash::flasher::Flasher::try_connect(
            connection,
            use_stub,
            false,
            false,
            Some(Chip::Esp32p4),
            None,
        )
        .unwrap();
        let result = crate::flash::mini_v1::read_layout(&mut device, use_stub).unwrap();
        let rom = peer.join().unwrap();
        assert_no_extra_requests(&rom);
        result
    })
}

#[test]
fn native_usb_read_layout_checks_only_layout_md5s_and_watchdog_once() {
    for use_stub in [false, true] {
        assert_eq!(simulate_layout(use_stub), FACTORY_MD5);
    }
}

#[test]
fn ram_download_enters_v1_3_after_two_blocks() {
    let payload: Vec<_> = (0..2 * RAM_BLOCK).map(|i| (i % 251) as u8).collect();
    let (mut connection, server) = pair();
    thread::scope(|scope| {
        let data = &payload;
        let peer = scope.spawn(move || {
            let mut rom = Rom {
                port: BufReader::new(server),
                stub: false,
            };
            rom.identity(P4_V1_3, P4_MAC);
            let begin = rom.exchange(RAM_BEGIN, &[]);
            assert_eq!(
                begin,
                [data.len() as u32, 2, RAM_BLOCK as u32, RAM_BASE]
                    .map(u32::to_le_bytes)
                    .as_flattened()
            );
            for (sequence, chunk) in data.chunks(RAM_BLOCK).enumerate() {
                let body = rom.exchange(RAM_DATA, &[]);
                assert_eq!(&body[..4], &(RAM_BLOCK as u32).to_le_bytes());
                assert_eq!(&body[4..8], &(sequence as u32).to_le_bytes());
                assert_eq!(&body[8..16], &[0; 8]);
                assert_eq!(body.len(), 16 + RAM_BLOCK);
                assert_eq!(&body[16..], chunk);
            }
            rom.identity(P4_V1_3, P4_MAC);
            let end = rom.exchange(RAM_END, &[]);
            assert_eq!(end, [0, RAM_BASE].map(u32::to_le_bytes).as_flattened());
            rom
        });
        let result = crate::ram::download(&payload, &mut connection, None);
        let rom = peer.join().unwrap();
        assert_no_extra_requests(&rom);
        result.unwrap();
    });
}

#[test]
fn ram_download_rejects_v3_2_before_download() {
    let payload = [0x13, 0, 0, 0];
    let (mut connection, server) = pair();
    let peer = thread::spawn(move || {
        let mut rom = Rom {
            port: BufReader::new(server),
            stub: false,
        };
        rom.identity(P4_V3_2, P4_MAC);
        rom
    });
    let error = crate::ram::download(&payload, &mut connection, None).unwrap_err();
    assert!(error.to_string().contains("v1.3"), "{error}");
    assert_no_extra_requests(&peer.join().unwrap());
}

#[test]
fn ram_download_rejects_changed_mac_before_entry() {
    let payload = [0x13, 0, 0, 0];
    let (mut connection, server) = pair();
    let peer = thread::spawn(move || {
        let mut rom = Rom {
            port: BufReader::new(server),
            stub: false,
        };
        rom.identity(P4_V1_3, P4_MAC);
        let begin = rom.exchange(RAM_BEGIN, &[]);
        assert_eq!(
            begin,
            [payload.len() as u32, 1, RAM_BLOCK as u32, RAM_BASE]
                .map(u32::to_le_bytes)
                .as_flattened()
        );
        let body = rom.exchange(RAM_DATA, &[]);
        assert_eq!(&body[..4], &(payload.len() as u32).to_le_bytes());
        assert_eq!(&body[4..8], &0u32.to_le_bytes());
        assert_eq!(&body[8..16], &[0; 8]);
        assert_eq!(&body[16..], &payload[..]);
        rom.identity(P4_V1_3, [P4_MAC[0], P4_MAC[1] + 1]);
        rom
    });
    let error = crate::ram::download(&payload, &mut connection, None).unwrap_err();
    assert!(error.to_string().contains("device changed"), "{error}");
    assert_no_extra_requests(&peer.join().unwrap());
}
