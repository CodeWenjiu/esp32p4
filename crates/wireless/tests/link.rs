#![forbid(unsafe_code)]

use wireless::sdio::{
    Command::{self, Cmd52},
    CommandBus,
    link::{Bus, Config, Event, Speed, negotiate},
};

mod common;
use common::ready;

const WIDTH: u32 = 0x07;
const CAPS: u32 = 0x08;
const SPEED: u32 = 0x13;
const CIS_PTR: u32 = 0x1000;
const FUNCE_DATA: u32 = CIS_PTR + 2;
const SMB: u8 = 2;
const LSC: u8 = 0x40;

const fn cfg(four_bit: bool, hz: u32) -> Config {
    Config { four_bit, hz }
}
const BASE: Config = cfg(false, 400_000);
const F400: Config = cfg(true, 400_000);
const F10: Config = cfg(true, 10_000_000);
const F20: Config = cfg(true, 20_000_000);
const F40: Config = cfg(true, 40_000_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    BadWrite(u32),
    Reject(u32),
    Corrupt(u32, u32),
    CisErr(u32),
    R5(u32),
}

struct Sim {
    rev: u8,
    width: u8,
    caps: u8,
    speed: u8,
    cis: Vec<u8>,
    configs: Vec<Config>,
    ops: Vec<(bool, u32, u8)>,
    reads: Vec<(Config, u32, usize)>,
    fault: Option<Fault>,
}

impl Sim {
    fn new(rev: u8, caps: u8, speed: u8) -> Self {
        Self {
            rev,
            width: 0,
            caps,
            speed,
            cis: vec![0x22, 4, 0, 0, 2, 0x32, 0xff], // 512-byte block LE, 0x32 rate
            configs: Vec::new(),
            ops: Vec::new(),
            reads: Vec::new(),
            fault: None,
        }
    }

    fn cis_byte(&self, addr: u32) -> u8 {
        let i = addr.wrapping_sub(CIS_PTR) as usize;
        self.cis.get(i).copied().unwrap_or(0)
    }
}

impl CommandBus for Sim {
    type Error = ();
    async fn command(&mut self, cmd: Command, arg: u32) -> Result<u32, Self::Error> {
        assert_eq!(cmd, Cmd52);
        assert_eq!((arg >> 28) & 7, 0, "only Function 0 is accessed");
        let write = arg & (1 << 31) != 0;
        let addr = (arg >> 9) & 0x1ffff;
        let value = arg as u8;
        self.ops.push((write, addr, value));
        if self.fault == Some(Fault::R5(addr)) {
            return Ok(0x0800);
        }
        if write {
            if self.fault != Some(Fault::BadWrite(addr)) {
                match addr {
                    WIDTH => self.width = value,
                    SPEED => self.speed = value,
                    _ => panic!("unexpected write to {addr:#x}"),
                }
            }
            return Ok(0x1000);
        }
        let byte = match addr {
            0 => self.rev,
            WIDTH => self.width,
            CAPS => self.caps,
            9..=11 => (CIS_PTR >> (8 * (addr - 9))) as u8,
            SPEED => self.speed,
            _ => self.cis_byte(addr),
        };
        Ok(0x1000 | u32::from(byte))
    }
}

impl Bus for Sim {
    fn set_bus(&mut self, config: Config) -> Result<(), Self::Error> {
        assert_eq!(self.width & 3, if config.four_bit { 2 } else { 0 });
        if config == F40 {
            assert_eq!(self.speed & 0x0f, 3);
        }
        if self.fault == Some(Fault::Reject(config.hz)) {
            return Err(());
        }
        self.configs.push(config);
        Ok(())
    }

    async fn read_cis(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        let current = self.configs.last().copied().unwrap_or(BASE);
        self.reads.push((current, addr, buf.len()));
        if self.fault == Some(Fault::CisErr(current.hz)) {
            return Err(());
        }
        for (i, byte) in buf.iter_mut().enumerate() {
            *byte = self.cis_byte(addr + i as u32);
        }
        if let Some(Fault::Corrupt(hz, offset)) = self.fault {
            let bad = FUNCE_DATA + offset;
            if hz == current.hz && addr <= bad && bad < addr + buf.len() as u32 {
                buf[(bad - addr) as usize] ^= 1;
            }
        }
        Ok(())
    }
}

fn assert_chunks(sim: &Sim, config: Config, start: u32, max_block: usize) {
    let reads: Vec<_> = sim
        .reads
        .iter()
        .filter(|&&(c, _, _)| c == config)
        .map(|&(_, a, len)| (a, len))
        .collect();
    let mut at = 0;
    for _ in 0..3 {
        let mut done = 0;
        while done < 4 {
            let (addr, len) = reads[at];
            assert_eq!(len, max_block.min(4 - done));
            assert_eq!(addr, start + done as u32);
            done += len;
            at += 1;
        }
    }
    assert_eq!(at, reads.len());
}

fn d40ln(speed: u8) -> Sim {
    let mut sim = Sim::new(3, SMB, speed);
    sim.cis = vec![0x22, 4, 0, 1, 0, 0x5a, 0xff];
    sim
}

fn wrote(sim: &Sim, addrs: &[u32]) -> bool {
    sim.ops.iter().any(|&(w, a, _)| w && addrs.contains(&a))
}

fn max_hz(sim: &Sim) -> u32 {
    sim.configs.iter().map(|c| c.hz).max().unwrap_or(0)
}

#[test]
fn recovery_keeps_one_bit_and_initial_clock_on_warm_card() {
    let mut sim = d40ln(3);
    sim.width = 0x82;
    let link = ready(negotiate(&mut sim, Speed::Initial, |_| {})).unwrap();
    assert_eq!(link.config, BASE);
    assert!(link.multi_block);
    assert_eq!(sim.configs, [BASE]);
    assert_eq!((sim.width, sim.speed), (0x80, 1));
    assert_chunks(&sim, BASE, FUNCE_DATA, 1);
}

#[test]
fn negotiates_four_bit_forty_mhz() {
    let mut sim = Sim::new(3, SMB, 0x81);
    sim.width = 0x80;
    let mut verified = Vec::new();
    let link = ready(negotiate(&mut sim, Speed::High, |event| {
        if let Event::Verified(config) = event {
            verified.push(config);
        }
    }))
    .unwrap();
    assert_eq!(link.config, F40);
    assert!(link.multi_block);
    assert_eq!(sim.configs, [BASE, F400, F10, F20, F40]);
    assert_eq!(sim.width, 0x82);
    assert_eq!(sim.speed, 0x83);
    assert_eq!(verified, sim.configs);
    for config in verified {
        assert_chunks(&sim, config, FUNCE_DATA, 512);
    }
}

#[test]
fn restores_one_bit_after_host_reset_and_respects_cis_rate() {
    let mut sim = Sim::new(3, SMB, 1);
    sim.width = 0x82;
    sim.cis[5] = 0x0a; // 10 MHz
    sim.cis.splice(..0, [0x20, 4, 0xa1, 0xc8, 0x85, 0x90]);
    let link = ready(negotiate(&mut sim, Speed::High, |_| {})).unwrap();
    assert_eq!(link.config, F10);
    assert_eq!(sim.configs, [BASE, F400, F10]);
    for &config in &sim.configs {
        assert_chunks(&sim, config, FUNCE_DATA + 6, 512);
    }
    assert!(!wrote(&sim, &[SPEED]));
}

#[test]
fn chunks_reads_by_funce_block_size_and_checks_later_bytes() {
    for block in [2, 3, 4] {
        let mut sim = Sim::new(2, SMB, 0);
        sim.cis[3] = block;
        sim.cis[4] = 0;
        let link = ready(negotiate(&mut sim, Speed::High, |_: Event| {})).unwrap();
        assert_eq!(link.config, F20);
        for &config in &sim.configs {
            assert_chunks(&sim, config, FUNCE_DATA, block as usize);
        }
        let mut sim = Sim::new(2, SMB, 0);
        sim.cis[3] = block;
        sim.cis[4] = 0;
        sim.fault = Some(Fault::Corrupt(F10.hz, 3));
        assert!(ready(negotiate(&mut sim, Speed::High, |_: Event| {})).is_err());
        assert_eq!(max_hz(&sim), F10.hz);
    }
}

#[test]
fn one_byte_funce_allows_forty_mhz_when_high_speed_is_supported() {
    let mut sim = d40ln(0x81);
    let mut rate = None;
    let link = ready(negotiate(&mut sim, Speed::High, |event| {
        if let Event::Capabilities { max_hz, .. } = event {
            rate = Some(max_hz);
        }
    }))
    .unwrap();
    assert_eq!(rate, Some(50_000_000));
    assert_eq!(link.config, F40);
    assert_eq!(sim.configs, [BASE, F400, F10, F20, F40]);
    assert_eq!(sim.width & 3, 2);
    assert_eq!(sim.speed & 0x0f, 3);
    for &config in &sim.configs {
        assert_chunks(&sim, config, FUNCE_DATA, 1);
    }
    let mut sim = d40ln(0x81);
    sim.fault = Some(Fault::Corrupt(F10.hz, 1));
    assert!(ready(negotiate(&mut sim, Speed::High, |_: Event| {})).is_err());
    assert_eq!(max_hz(&sim), F10.hz);
}

#[test]
fn low_speed_and_invalid_rate_stay_at_400k() {
    let mut sim = Sim::new(2, LSC, 1);
    let link = ready(negotiate(&mut sim, Speed::High, |_: Event| {})).unwrap();
    assert_eq!(link.config, BASE);
    assert_eq!(sim.configs, [BASE]);
    assert!(!wrote(&sim, &[WIDTH, SPEED]));
    assert!(!link.multi_block);
    let mut sim = Sim::new(2, LSC | 0x80, 1);
    assert_eq!(
        ready(negotiate(&mut sim, Speed::High, |_| {}))
            .unwrap()
            .config,
        F400
    );
    for rate in [0, 0xb2, 0x34] {
        let mut sim = Sim::new(2, SMB, 1);
        sim.cis[5] = rate;
        assert_eq!(
            ready(negotiate(&mut sim, Speed::High, |_| {}))
                .unwrap()
                .config,
            F400
        );
    }
}

#[test]
fn old_cards_or_non_shs_speed_bits_stop_at_twenty_mhz() {
    for (revision, speed) in [(1, 1), (2, 0), (3, 0x04)] {
        let mut sim = Sim::new(revision, SMB, speed);
        let link = ready(negotiate(&mut sim, Speed::High, |_: Event| {})).unwrap();
        assert_eq!(link.config, F20);
        assert_eq!(max_hz(&sim), F20.hz);
        assert!(!wrote(&sim, &[SPEED]));
    }
}

#[test]
fn rejects_bad_funce_and_cmd52_r5_errors() {
    for (cis, r5) in [
        (Some(&[0xff][..]), None),
        (Some(&[0x22, 3, 0, 0, 2, 0xff][..]), None),
        (Some(&[0x22, 4, 1, 0, 2, 0x32, 0xff][..]), None),
        (Some(&[0x22, 4, 0, 0, 0, 0x32, 0xff][..]), None),
        (None, Some(0)),
    ] {
        let mut sim = Sim::new(2, SMB, 1);
        if let Some(cis) = cis {
            sim.cis = cis.to_vec();
        }
        sim.fault = r5.map(Fault::R5);
        assert!(ready(negotiate(&mut sim, Speed::High, |_: Event| {})).is_err());
        assert!(!wrote(&sim, &[WIDTH, SPEED]));
    }
}

#[test]
fn never_advances_after_a_failed_step() {
    let cases = [
        (Fault::Corrupt(BASE.hz, 1), BASE.hz),
        (Fault::Reject(F10.hz), F400.hz),
        (Fault::BadWrite(WIDTH), BASE.hz),
        (Fault::BadWrite(SPEED), F20.hz),
        (Fault::Corrupt(F20.hz, 1), F20.hz),
        (Fault::CisErr(F10.hz), F10.hz),
    ];
    for (fault, max) in cases {
        let mut sim = Sim::new(2, SMB, 1);
        sim.fault = Some(fault);
        assert!(ready(negotiate(&mut sim, Speed::High, |_: Event| {})).is_err());
        assert_eq!(max_hz(&sim), max);
    }
}

#[test]
fn standard_speed_skips_ehs_on_cold_card() {
    let mut sim = d40ln(0x01);
    let link = ready(negotiate(&mut sim, Speed::Standard, |_: Event| {})).unwrap();
    assert_eq!(link.config, F20);
    assert_eq!(sim.configs, [BASE, F400, F10, F20]);
    assert_eq!(sim.speed, 0x01);
    assert!(!wrote(&sim, &[SPEED]));
}

#[test]
fn standard_speed_clears_warm_ehs_and_stops_if_verification_fails() {
    let mut sim = d40ln(0x03);
    let link = ready(negotiate(&mut sim, Speed::Standard, |_: Event| {})).unwrap();
    assert_eq!(link.config, F20);
    assert_eq!(sim.configs, [BASE, F400, F10, F20]);
    assert_eq!(sim.speed, 0x01);
    assert!(wrote(&sim, &[SPEED]));

    let mut sim = d40ln(0x03);
    sim.fault = Some(Fault::BadWrite(SPEED));
    assert!(ready(negotiate(&mut sim, Speed::Standard, |_: Event| {})).is_err());
    assert_eq!(sim.speed, 0x03);
    assert!(sim.reads.is_empty(), "no CMD53 after failed speed readback");
}
