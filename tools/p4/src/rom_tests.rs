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
const FLASH_MD5: u8 = 0x13;
const FLASH_BEGIN: u8 = 0x02;
const FLASH_DATA: u8 = 0x03;
const FLASH_DEFL_BEGIN: u8 = 0x10;
const FLASH_DEFL_DATA: u8 = 0x11;
const FLASH_DEFL_END: u8 = 0x12;
const BLOCK: usize = 1024;
const STUB_BLOCK: usize = 0x4000;
// 16 bytes containing both SLIP escape bytes.
const BAD_DIGEST: u128 = 0xc0db_c0db_c0db_c0db_c0db_c0db_c0db_c0db;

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

    fn checksum(&mut self, len: usize, digest: u128) {
        let reply = if self.stub {
            digest.to_be_bytes().to_vec()
        } else {
            format!("{digest:032x}").into_bytes()
        };
        let body = self.exchange(FLASH_MD5, &reply);
        assert_eq!(&body[..4], &FACTORY.to_le_bytes());
        assert_eq!(&body[4..8], &(len as u32).to_le_bytes());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Update,
    Unchanged,
    Corrupt,
}

fn pair() -> (Connection, TTYPort) {
    let (client, mut server) = TTYPort::pair().unwrap();
    server.set_timeout(Duration::from_secs(2)).unwrap();
    let connection = Connection::new(
        client,
        UsbPortInfo {
            vid: 0x1a86,
            pid: 0x7523,
            serial_number: None,
            manufacturer: None,
            product: None,
        },
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::DefaultReset,
        921_600,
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
    let (mut connection, server) = pair();
    let app: Vec<_> = (0..95_696).map(|i| i as u8).collect();
    thread::scope(|scope| {
        let data = &app;
        let peer = scope.spawn(move || {
            let mut rom = Rom {
                port: BufReader::new(server),
                stub: use_stub,
            };
            let digest = u128::from_be_bytes(Md5::digest(data).into());
            let attach = rom.exchange(SPI_ATTACH, &[]);
            assert_eq!(attach.len(), if use_stub { 4 } else { 8 });
            assert!(attach.iter().all(|&byte| byte == 0));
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
                let expected = [24 * 4096, 94, BLOCK as u32, FACTORY, 0];
                assert_eq!(begin, expected.map(u32::to_le_bytes).as_flattened());
                for (index, chunk) in data.chunks(BLOCK).enumerate() {
                    let body = rom.exchange(FLASH_DATA, &[]);
                    assert_eq!(&body[4..8], &(index as u32).to_le_bytes());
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
                assert_eq!(end, 1u32.to_le_bytes());
            }
            rom
        });
        let result = write_app(
            &mut connection,
            Segment::new(FACTORY, &app),
            use_stub,
            &mut Progress::new(),
        );
        // Keep the PTY open until the last response is consumed. No further
        // end or other command is permitted after the peer finishes.
        let rom = peer.join().unwrap();
        assert!(rom.port.buffer().is_empty());
        assert_eq!(rom.port.get_ref().bytes_to_read().unwrap(), 0);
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
