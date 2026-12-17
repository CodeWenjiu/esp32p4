#![forbid(unsafe_code)]

use core::{
    future::{Future, poll_fn},
    pin::pin,
    task::{Context, Poll, Waker},
};
use wireless::{
    aic8800::{Error, Info, init, resume_selected},
    sdio::{
        CardId,
        Command::{self, *},
        CommandError,
    },
};

const OCR: u32 = 0x90ff_ff00;
const CIS_PTR: u32 = 0x1000;

struct Sim {
    ocr: u32,
    cis: Vec<u8>,
    regs: Vec<u8>,
    not_ready: usize,
    reads: Vec<u32>,
    writes: Vec<(u32, u8)>,
    r5_error_at: Option<u32>,
    r5_5000_at: Option<(u32, usize)>,
    corrupt_high_byte: bool,
}

impl Sim {
    fn new() -> Self {
        let regs = (0..0x112).map(|i| u8::from(i == 0x02)).collect();
        Self {
            ocr: OCR,
            cis: vec![0x20, 4, 0xa1, 0xc8, 0x85, 0x90],
            regs,
            not_ready: 0,
            reads: Vec::new(),
            writes: Vec::new(),
            r5_error_at: None,
            r5_5000_at: None,
            corrupt_high_byte: false,
        }
    }

    fn handle(&mut self, cmd: Command, arg: u32) -> Result<u32, ()> {
        match cmd {
            Cmd0 => return Ok(0),
            Cmd3 => return Ok(0x1234_0500),
            Cmd5 => return Ok(self.ocr),
            Cmd7 => return Ok(0x700),
            Cmd52 => {}
        }
        let (write, addr, value) = (arg >> 31 != 0, (arg >> 9) & 0x1ffff, arg as u8);
        assert_eq!(((arg >> 28) & 7, (arg >> 26) & 3), (0, 0));
        if !write {
            self.reads.push(addr);
        }
        if self.r5_error_at == Some(addr) {
            return Ok(0x0800);
        }
        if let Some((error_addr, remaining)) = self.r5_5000_at
            && !write
            && error_addr == addr
        {
            self.r5_5000_at = (remaining > 1).then_some((error_addr, remaining - 1));
            return Ok(0x5000);
        }
        if write {
            self.writes.push((addr, value));
            self.regs[addr as usize] = value;
            return Ok(0x1000);
        }
        let byte = match addr {
            9..=11 => (CIS_PTR >> ((addr - 9) * 8)) as u8,
            0x03 if self.not_ready == 0 => 2,
            0x03 => {
                self.not_ready -= 1;
                0
            }
            0x111 if self.corrupt_high_byte => self.regs[0x111] ^ 1,
            CIS_PTR.. => *self.cis.get((addr - CIS_PTR) as usize).unwrap_or(&0),
            _ => self.regs[addr as usize],
        };
        Ok(0x1000 | u32::from(byte))
    }
}

fn active_sim() -> Sim {
    let mut sim = Sim::new();
    sim.regs[0x02] = 0x03;
    sim.regs[0x111] = 2;
    sim
}

fn resume(sim: &mut Sim) -> Result<Info, Error<()>> {
    let mut future = pin!(resume_selected(async |cmd, arg| sim.handle(cmd, arg)));
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("resume_selected suspended"),
    }
}

fn drive(sim: &mut Sim) -> (Result<Info, Error<()>>, Vec<u32>, usize) {
    let mut delays = Vec::new();
    let (result, pending) = {
        let mut future = pin!(init(
            async |cmd: Command, arg: u32| {
                let mut yielded = false;
                poll_fn(|cx| {
                    if core::mem::replace(&mut yielded, true) {
                        Poll::Ready(())
                    } else {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                })
                .await;
                sim.handle(cmd, arg)
            },
            async |ms: u32| delays.push(ms),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        let mut pending = 0;
        loop {
            assert!(pending < 1024, "init did not complete");
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(result) => break (result, pending),
                Poll::Pending => pending += 1,
            }
        }
    };
    (result, delays, pending)
}

#[test]
fn resumes_active_card_without_writes() {
    let mut sim = active_sim();
    let info = resume(&mut sim).unwrap();
    assert!(info.enumeration.is_none());
    assert_eq!(info.block_size, 0x0200);
    assert!(sim.writes.is_empty());
}

#[test]
fn resume_requires_d40ln_identity() {
    let mut sim = active_sim();
    sim.cis[4] = 0x86;
    assert_eq!(
        resume(&mut sim),
        Err(Error::ResumeIdentity(Some(CardId {
            manufacturer: 0xc8a1,
            product: 0x9086,
        })))
    );
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.cis = vec![0xff];
    assert_eq!(resume(&mut sim), Err(Error::ResumeIdentity(None)));
    assert!(sim.writes.is_empty());
}

#[test]
fn resume_requires_active_function_and_expected_block_size() {
    let mut sim = active_sim();
    sim.regs[0x02] = 1;
    assert_eq!(
        resume(&mut sim),
        Err(Error::InactiveFunction {
            enabled: 1,
            ready: 2,
        })
    );
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.not_ready = 1;
    assert_eq!(
        resume(&mut sim),
        Err(Error::InactiveFunction {
            enabled: 3,
            ready: 0,
        })
    );
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.regs[0x111] = 3;
    assert_eq!(resume(&mut sim), Err(Error::BlockSizeMismatch(0x0300)));
    assert!(sim.writes.is_empty());
}

#[test]
fn resume_retries_first_pointer_r5_5000_only_once() {
    let mut sim = active_sim();
    sim.r5_5000_at = Some((0x09, 1));
    assert!(resume(&mut sim).is_ok());
    assert_eq!(sim.reads.iter().filter(|&&addr| addr == 0x09).count(), 2);
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.r5_5000_at = Some((0x09, 2));
    assert!(resume(&mut sim).is_err());
    assert_eq!(sim.reads.iter().filter(|&&addr| addr == 0x09).count(), 2);
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.r5_error_at = Some(0x09);
    assert!(resume(&mut sim).is_err());
    assert_eq!(sim.reads.iter().filter(|&&addr| addr == 0x09).count(), 1);
    assert!(sim.writes.is_empty());

    sim = active_sim();
    sim.r5_5000_at = Some((0x0a, 1));
    assert!(resume(&mut sim).is_err());
    assert_eq!(sim.reads.iter().filter(|&&addr| addr == 0x0a).count(), 1);
    assert!(sim.writes.is_empty());
}

#[test]
fn initializes_card_and_skips_redundant_enable() {
    let mut sim = Sim::new();
    sim.not_ready = 1;
    let (result, delays, pending) = drive(&mut sim);
    let info = result.unwrap();
    let card = info.enumeration.as_ref().unwrap();
    let id = card.id.unwrap();
    assert_eq!((card.ocr, card.functions, card.rca), (OCR, 1, 0x1234));
    assert_eq!((id.manufacturer, id.product), (0xc8a1, 0x9085));
    assert_eq!(info.block_size, 0x0200);
    assert_eq!(sim.writes, vec![(0x02, 0x03), (0x110, 0), (0x111, 2)]);
    assert_eq!(delays.iter().filter(|&&ms| ms == 2).count(), 1);
    assert!(pending > 0);

    sim = Sim::new();
    sim.regs[0x02] = 0x03;
    let (result, _, _) = drive(&mut sim);
    assert!(result.is_ok());
    assert_eq!(sim.writes, vec![(0x110, 0), (0x111, 2)]);
}

#[test]
fn rejects_invalid_cards_and_unready_timeout_without_block_writes() {
    for (cis, ocr) in [
        (vec![0x20, 4, 0xa1, 0xc8, 0x86, 0x90], OCR),
        (vec![0xff], OCR),
        (vec![0x20, 4, 0xa1, 0xc8, 0x85, 0x90], 0xa0ff_ff00),
    ] {
        let mut sim = Sim::new();
        sim.cis = cis;
        sim.ocr = ocr;
        let (result, _, _) = drive(&mut sim);
        assert!(matches!(result, Err(Error::UnsupportedCard(_))));
        assert!(sim.writes.is_empty());
    }

    let mut sim = Sim::new();
    sim.not_ready = usize::MAX;
    let (result, _, _) = drive(&mut sim);
    assert_eq!(result, Err(Error::FunctionNotReady));
    assert_eq!(sim.not_ready, usize::MAX - 100);
    assert!(sim.writes.iter().all(|&(a, _)| a != 0x110 && a != 0x111));
}

#[test]
fn rejects_readback_mismatch_and_r5_errors() {
    let mut sim = Sim::new();
    sim.corrupt_high_byte = true;
    let (result, _, _) = drive(&mut sim);
    assert_eq!(result, Err(Error::BlockSizeMismatch(0x0300)));

    sim = Sim::new();
    sim.r5_error_at = Some(0x110);
    let (result, _, _) = drive(&mut sim);
    assert_eq!(
        result,
        Err(Error::Command(CommandError::Status {
            cmd: Cmd52,
            arg: (1 << 31) | (0x110 << 9),
            response: 0x0800
        }))
    );
    assert_eq!(sim.writes, [(0x02, 0x03)]);
}
