//! Exercise the real ROM transport over a pseudo-terminal, without a board.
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
const BLOCK: usize = 1024;

struct Rom(BufReader<TTYPort>);

impl Rom {
    fn exchange(&mut self, command: u8, reply: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        assert_eq!(self.0.read_until(0xc0, &mut frame).unwrap(), 1);
        frame.clear();
        self.0.read_until(0xc0, &mut frame).unwrap();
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

        // Empty success or ASCII MD5: neither needs SLIP escaping.
        let mut response = vec![0xc0, 1, command, (reply.len() + 4) as u8, 0, 0, 0, 0, 0];
        response.extend_from_slice(reply);
        response.extend_from_slice(&[0, 0, 0, 0, 0xc0]);
        self.0.get_mut().write_all(&response).unwrap();
        packet.split_off(8)
    }

    fn checksum(&mut self, len: usize, digest: u128) {
        let body = self.exchange(FLASH_MD5, format!("{digest:032x}").as_bytes());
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

fn simulate(case: Case) -> Result<()> {
    let (client, mut server) = TTYPort::pair().unwrap();
    server.set_timeout(Duration::from_secs(2)).unwrap();
    let mut connection = Connection::new(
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
    let app: Vec<_> = (0..95_696).map(|i| i as u8).collect();
    thread::scope(|scope| {
        let data = &app;
        let peer = scope.spawn(move || {
            let mut rom = Rom(BufReader::new(server));
            let digest = u128::from_be_bytes(Md5::digest(data).into());
            rom.exchange(SPI_ATTACH, &[]);
            if case == Case::Unchanged {
                rom.checksum(data.len(), digest);
                return rom;
            }
            rom.checksum(data.len(), 0);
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
            rom.checksum(data.len(), if case == Case::Corrupt { 0 } else { digest });
            rom
        });
        let result = write_app(
            &mut connection,
            Segment::new(FACTORY, &app),
            &mut Progress(Instant::now()),
        );
        // Keep the PTY open until the last response is consumed. No FLASH_END
        // or other command is permitted after the last checksum.
        let rom = peer.join().unwrap();
        assert!(rom.0.buffer().is_empty());
        assert_eq!(rom.0.get_ref().bytes_to_read().unwrap(), 0);
        result
    })
}

#[test]
fn partial_sector_is_verified_without_flash_end() {
    simulate(Case::Update).unwrap();
}

#[test]
fn unchanged_application_skips_erase_and_write() {
    simulate(Case::Unchanged).unwrap();
}

#[test]
fn bad_final_checksum_fails_update() {
    let error = simulate(Case::Corrupt).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<espflash::Error>(),
        Some(espflash::Error::VerifyFailed)
    ));
}
