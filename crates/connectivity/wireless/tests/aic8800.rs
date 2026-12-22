#![forbid(unsafe_code)]

use wireless::{
    aic8800::{
        D40LN, Error, Info, Status, finish_interrupted_transfer, init, inspect_selected_rom,
        poll_rx_status, read_data_credits, read_status, reset_function, reset_sdio,
        resume_selected,
    },
    sdio::{
        Card, CardId,
        Command::{self, *},
        CommandBus, CommandError, ProbeError,
    },
};

mod common;
use common::ready;
#[path = "common/pending.rs"]
mod pending;
use pending::{drive_until_ready, yield_once};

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
    cmd5_fails_after_reset: bool,
    cis_after_reset: Option<Vec<u8>>,
    reset_done: bool,
    status: Status,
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
            cmd5_fails_after_reset: false,
            cis_after_reset: None,
            reset_done: false,
            status: Status {
                pending: 0,
                q1: 0,
                misc: 0,
            },
        }
    }

    fn handle(&mut self, cmd: Command, arg: u32) -> Result<u32, ()> {
        match cmd {
            Cmd0 => return Ok(0),
            Cmd3 => return Ok(0x1234_0500),
            Cmd5 if self.cmd5_fails_after_reset && self.reset_done => return Err(()),
            Cmd5 => return Ok(self.ocr),
            Cmd7 => return Ok(0x700),
            Cmd52 => {}
        }
        let function = (arg >> 28) & 7;
        let (write, addr, value) = (arg >> 31 != 0, (arg >> 9) & 0x1ffff, arg as u8);
        assert!(function <= 1);
        assert_eq!((arg >> 26) & 3, 0);
        if write {
            assert_eq!(function, 0);
        }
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
            if addr == 0x06 && value == 0x08 {
                self.reset_done = true;
                self.regs[0x02] = 0;
                self.regs[0x110..=0x111].fill(0);
                if let Some(cis) = self.cis_after_reset.take() {
                    self.cis = cis;
                }
            }
            return Ok(0x1000);
        }
        let byte = if function == 1 {
            match addr {
                0x01 => self.status.pending,
                0x03 => self.status.q1,
                0x04 => self.status.misc,
                _ => panic!("unexpected F1 read {addr:#x}"),
            }
        } else {
            match addr {
                9..=11 => (CIS_PTR >> ((addr - 9) * 8)) as u8,
                0x03 if self.not_ready == 0 => 2,
                0x03 => {
                    self.not_ready -= 1;
                    0
                }
                0x111 if self.corrupt_high_byte => self.regs[0x111] ^ 1,
                CIS_PTR.. => *self.cis.get((addr - CIS_PTR) as usize).unwrap_or(&0),
                _ => self.regs[addr as usize],
            }
        };
        Ok(0x1000 | u32::from(byte))
    }
}

impl CommandBus for Sim {
    type Error = ();
    async fn command(&mut self, cmd: Command, arg: u32) -> Result<u32, Self::Error> {
        self.handle(cmd, arg)
    }
}

fn active_sim() -> Sim {
    let mut sim = Sim::new();
    sim.regs[0x02] = 0x03;
    sim.regs[0x111] = 2;
    sim.status.pending = 0x10;
    sim
}

fn inspect(sim: &mut Sim) -> (Result<Info, Error<()>>, usize) {
    let mut command = async |cmd: Command, arg: u32| -> Result<u32, ()> {
        yield_once().await;
        assert_eq!(cmd, Cmd52);
        sim.handle(cmd, arg)
    };
    drive_until_ready(inspect_selected_rom(&mut command))
}

fn resume(sim: &mut Sim) -> Result<Info, Error<()>> {
    ready(resume_selected(sim))
}

fn reset(sim: &mut Sim) -> (Result<Info, Error<()>>, Vec<u32>) {
    let mut delays = Vec::new();
    let result = ready(reset_sdio(sim, async |ms: u32| delays.push(ms)));
    (result, delays)
}

fn reset_f1(sim: &mut Sim) -> (Result<Info, Error<()>>, Vec<u32>) {
    let mut delays = Vec::new();
    let result = ready(reset_function(
        &mut async |cmd: Command, arg: u32| -> Result<u32, ()> {
            assert_eq!(cmd, Cmd52);
            sim.handle(cmd, arg)
        },
        async |ms: u32| delays.push(ms),
    ));
    (result, delays)
}

fn drive(sim: &mut Sim) -> (Result<Info, Error<()>>, Vec<u32>, usize) {
    let mut delays = Vec::new();
    let mut command = async |cmd: Command, arg: u32| -> Result<u32, ()> {
        yield_once().await;
        sim.handle(cmd, arg)
    };
    let (result, pending) = drive_until_ready(init(&mut command, async |ms: u32| delays.push(ms)));
    (result, delays, pending)
}

type RecoveryTrace = (Result<(), Error<()>>, Vec<(Command, u32)>, Vec<u32>);

fn finish(responses: &[u32]) -> RecoveryTrace {
    let mut calls = Vec::new();
    let mut delays = Vec::new();
    let mut responses = responses.iter();
    let result = ready(finish_interrupted_transfer(
        &mut async |cmd: Command, arg: u32| -> Result<u32, ()> {
            calls.push((cmd, arg));
            responses.next().copied().ok_or(())
        },
        async |ms: u32| delays.push(ms),
    ));
    (result, calls, delays)
}

#[test]
fn reads_status_registers_in_f1_order() {
    let mut calls = Vec::new();
    let result = {
        let mut command = async |cmd: Command, arg: u32| -> Result<u32, !> {
            calls.push((cmd, arg));
            Ok(match arg {
                0x1000_0200 => 0x1000 | 0x01,
                0x1000_0600 => 0x1000 | 0x03,
                0x1000_0800 => 0x1000 | 0x80,
                _ => panic!("unexpected arg {arg:#x}"),
            })
        };
        ready(read_status(&mut command))
    };
    let status = result.unwrap();
    assert_eq!(
        calls,
        [
            (Cmd52, 0x1000_0200),
            (Cmd52, 0x1000_0600),
            (Cmd52, 0x1000_0800),
        ]
    );
    assert_eq!(
        status,
        Status {
            pending: 0x01,
            q1: 0x03,
            misc: 0x80,
        }
    );
    assert!(status.is_soft_irq_pending());
    assert!(status.has_other_irq());
    assert_eq!(status.data_credits(), 1);
}

#[test]
fn status_r5_error_stops_remaining_reads() {
    let mut calls = Vec::new();
    let result = {
        let mut command = async |cmd: Command, arg: u32| -> Result<u32, !> {
            calls.push((cmd, arg));
            Ok(match arg {
                0x1000_0200 => 0x1000,
                0x1000_0600 => 0x0800,
                _ => panic!("unexpected arg {arg:#x}"),
            })
        };
        ready(read_status(&mut command))
    };
    assert_eq!(
        result,
        Err(CommandError::Status {
            cmd: Cmd52,
            arg: 0x1000_0600,
            response: 0x0800,
        })
    );
    assert_eq!(calls, [(Cmd52, 0x1000_0200), (Cmd52, 0x1000_0600)]);
}

#[test]
fn status_host_error_stops_remaining_reads() {
    let mut calls = Vec::new();
    let result: Result<Status, CommandError<()>> = {
        let mut command = async |cmd: Command, arg: u32| -> Result<u32, ()> {
            calls.push((cmd, arg));
            match arg {
                0x1000_0200 => Ok(0x1000),
                0x1000_0600 => Err(()),
                _ => panic!("unexpected arg {arg:#x}"),
            }
        };
        ready(read_status(&mut command))
    };
    assert_eq!(
        result,
        Err(CommandError::Host {
            cmd: Cmd52,
            arg: 0x1000_0600,
            source: (),
        })
    );
    assert_eq!(calls, [(Cmd52, 0x1000_0200), (Cmd52, 0x1000_0600)]);
}

fn f1(addr: u32) -> u32 {
    (1 << 28) | (addr << 9)
}

fn r5(addr: u32) -> CommandError<!> {
    CommandError::Status {
        cmd: Cmd52,
        arg: f1(addr),
        response: 0x0800,
    }
}

fn f1_bus<'a>(reads: &'a mut Vec<u32>, replies: &'a [u32]) -> impl CommandBus<Error = !> + 'a {
    async move |cmd: Command, arg: u32| -> Result<u32, !> {
        yield_once().await;
        let addr = (arg >> 9) & 0x1ffff;
        assert_eq!((cmd, arg), (Cmd52, f1(addr)));
        reads.push(addr);
        Ok(replies[reads.len() - 1])
    }
}

#[test]
fn poll_rx_status_misc_gate_and_pending() {
    let mut reads = Vec::new();
    let (result, pending) = drive_until_ready(poll_rx_status(&mut f1_bus(&mut reads, &[0x1000])));
    assert_eq!(result, Ok(None));
    assert_eq!(pending, 1);
    assert_eq!(reads, [0x04]);

    for misc in [52, 0x80] {
        reads.clear();
        let replies = [0x1000 | u32::from(misc), 0x1001, 0x1050];
        let (result, pending) =
            drive_until_ready(poll_rx_status(&mut f1_bus(&mut reads, &replies)));
        assert_eq!(pending, 3);
        assert_eq!(
            result,
            Ok(Some(Status {
                pending: 1,
                q1: 80,
                misc
            }))
        );
        assert_eq!(reads, [0x04, 0x01, 0x03]);
    }
}

#[test]
fn status_reads_propagate_r5_errors() {
    let order = [0x04, 0x01, 0x03];
    for (index, addr) in order.into_iter().enumerate() {
        let mut reads = Vec::new();
        let mut replies = [0x1080, 0x1001, 0x1050];
        replies[index] = 0x0800;
        let (result, _) = drive_until_ready(poll_rx_status(&mut f1_bus(&mut reads, &replies)));
        assert_eq!(result, Err(r5(addr)));
        assert_eq!(reads, order[..=index]);
    }
    let mut reads = Vec::new();
    let (result, _) = drive_until_ready(read_data_credits(&mut f1_bus(&mut reads, &[0x0800])));
    assert_eq!(result, Err(r5(0x03)));
    assert_eq!(reads, [0x03]);
}

#[test]
fn read_data_credits_uses_only_q1() {
    for (q1, credits) in [(0_u8, 0_u8), (2, 0), (5, 3)] {
        let mut reads = Vec::new();
        let reply = [0x1000 | u32::from(q1)];
        let (result, _) = drive_until_ready(read_data_credits(&mut f1_bus(&mut reads, &reply)));
        assert_eq!(result, Ok(credits));
        assert_eq!(reads, [0x03]);
    }
}

#[test]
fn status_data_credits_saturate_without_truncating() {
    for (q1, credits) in [(0_u8, 0_u8), (1, 0), (2, 0), (3, 1), (0x80, 0x7e)] {
        let status = Status {
            pending: 0,
            q1,
            misc: 0,
        };
        assert_eq!(status.data_credits(), credits, "q1={q1:#x}");
    }
}

#[test]
fn status_rx_blocks_decodes_d80n_status_byte() {
    for (misc, blocks) in [
        (0x00, Some(0)),
        (0x2a, Some(42)),
        (0x34, Some(52)),
        (0x70, Some(0x70)),
        (0x71, Some(1)),
        (0x76, Some(6)),
        (0x79, Some(1)),
        (0x7e, Some(6)),
        (0x77, None),
        (0x78, None),
        (0x7f, None),
        (0x80, Some(0)),
        (0x87, Some(7)),
        (0xf3, Some(3)),
        (0xff, Some(7)),
    ] {
        let status = Status {
            pending: 0,
            q1: 0,
            misc,
        };
        assert_eq!(status.rx_blocks(), blocks, "misc={misc:#x}");
    }
}

#[test]
fn status_reports_soft_and_other_interrupt_bits() {
    for (pending, soft, misc, other) in [
        (0x00, false, 0x00, false),
        (0x01, true, 0x80, true),
        (0xfe, false, 0x7f, false),
    ] {
        let status = Status {
            pending,
            q1: 0,
            misc,
        };
        assert_eq!(status.is_soft_irq_pending(), soft);
        assert_eq!(status.has_other_irq(), other);
    }
}

#[test]
fn identity_requires_idle_f1() {
    for (pending, q1, misc, idle) in [
        (0x10, 0, 0, true),
        (0xfe, 0, 0, true),
        (0x00, 0, 0, false),
        (0x11, 0, 0, false),
        (0x10, 1, 0, false), // Zero data credits, but Q1 is not empty.
        (0x10, 0, 1, false),
    ] {
        let status = Status { pending, q1, misc };
        assert_eq!(status.is_idle_for_identity(), idle, "{status:?}");
    }
}

#[test]
fn rom_reply_allows_pending_irq_only_with_a_single_block() {
    for pending in [0x10, 0x11] {
        for misc in 0..=u8::MAX {
            let status = Status {
                pending,
                q1: 0,
                misc,
            };
            assert_eq!(status.is_identity_reply(), matches!(misc, 1 | 0x71 | 0x79));
            assert_eq!(status.is_idle_for_identity(), pending == 0x10 && misc == 0);
            assert!(!Status { q1: 1, ..status }.is_identity_reply());
            let asleep = Status {
                pending: pending & 1,
                ..status
            };
            assert!(!asleep.is_identity_reply());
        }
    }
}

#[test]
fn finish_interrupted_transfer_only_aborts_trn_transfer() {
    assert_eq!(finish(&[0x1006]), (Ok(()), vec![(Cmd52, 0x0600)], vec![]));
    assert_eq!(
        finish(&[0x2006, 0x1000, 0x1002]),
        (
            Ok(()),
            vec![(Cmd52, 0x0600), (Cmd52, 0x8000_0c01), (Cmd52, 0x0600),],
            vec![1],
        )
    );
}

#[test]
fn finish_interrupted_transfer_rejects_incomplete_cleanup() {
    assert_eq!(
        finish(&[0x2006, 0x1000, 0x2002]),
        (
            Err(Error::TransferStillActive(0x2002)),
            vec![(Cmd52, 0x0600), (Cmd52, 0x8000_0c01), (Cmd52, 0x0600),],
            vec![1],
        )
    );
    assert_eq!(
        finish(&[0x2006, 0x1000, 0x1000]),
        (
            Err(Error::FunctionNotReady),
            vec![(Cmd52, 0x0600), (Cmd52, 0x8000_0c01), (Cmd52, 0x0600),],
            vec![1],
        )
    );
}

#[test]
fn finish_interrupted_transfer_propagates_r5_errors() {
    let cases = [
        (vec![0x0800], vec![(Cmd52, 0x0600)], vec![]),
        (
            vec![0x2006, 0x0800],
            vec![(Cmd52, 0x0600), (Cmd52, 0x8000_0c01)],
            vec![],
        ),
        (
            vec![0x2006, 0x1000, 0x0800],
            vec![(Cmd52, 0x0600), (Cmd52, 0x8000_0c01), (Cmd52, 0x0600)],
            vec![1],
        ),
    ];
    for (responses, calls, delays) in cases {
        let arg = calls.last().unwrap().1;
        assert_eq!(
            finish(&responses),
            (
                Err(Error::Command(CommandError::Status {
                    cmd: Cmd52,
                    arg,
                    response: 0x0800,
                })),
                calls,
                delays,
            )
        );
    }
}

#[test]
fn inspect_selected_rom_accepts_selected_idle_rom_without_writes() {
    let mut sim = active_sim();
    let (result, pending) = inspect(&mut sim);
    assert_eq!(
        result,
        Ok(Info {
            enumeration: None,
            block_size: 0x0200,
        })
    );
    assert!(pending > 0);
    assert!(sim.writes.is_empty());
}

#[test]
fn inspect_selected_rom_rejects_trn_without_abort_or_writes() {
    let mut sim = active_sim();
    let mut command = async |cmd: Command, arg: u32| -> Result<u32, ()> {
        yield_once().await;
        assert_eq!(cmd, Cmd52);
        if arg == 0x03 << 9 {
            return Ok(0x2002);
        }
        sim.handle(cmd, arg)
    };
    let (result, pending) = drive_until_ready(inspect_selected_rom(&mut command));
    assert_eq!(result, Err(Error::TransferStillActive(0x2002)));
    assert!(pending > 0);
    assert!(sim.writes.is_empty());
}

#[test]
fn inspect_selected_rom_rejects_nonzero_q1() {
    let mut sim = active_sim();
    sim.status.q1 = 1;
    let (result, pending) = inspect(&mut sim);
    assert_eq!(
        result,
        Err(Error::RomNotIdle(Status {
            pending: 0x10,
            q1: 1,
            misc: 0,
        }))
    );
    assert!(pending > 0);
    assert!(sim.writes.is_empty());
}

#[test]
fn inspect_selected_rom_rejects_residual_board_status() {
    let mut sim = active_sim();
    sim.status = Status {
        pending: 0x11,
        q1: 0,
        misc: 1,
    };
    let (result, pending) = inspect(&mut sim);
    assert_eq!(
        result,
        Err(Error::RomNotIdle(Status {
            pending: 0x11,
            q1: 0,
            misc: 1,
        }))
    );
    assert!(pending > 0);
    assert!(sim.writes.is_empty());
}

#[test]
fn inspect_selected_rom_rejects_wrong_identity_without_writes() {
    let mut sim = active_sim();
    sim.cis[4] = 0x86;
    let (result, pending) = inspect(&mut sim);
    assert_eq!(
        result,
        Err(Error::ResumeIdentity(Some(CardId {
            manufacturer: 0xc8a1,
            product: 0x9086,
        })))
    );
    assert!(pending > 0);
    assert!(sim.writes.is_empty());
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
fn reset_sdio_resets_once_and_reenumerates_fresh_card() {
    let mut sim = active_sim();
    let (result, delays) = reset(&mut sim);
    let info = result.unwrap();
    let card = info.enumeration.as_ref().unwrap();
    assert_eq!((card.rca, card.id), (0x1234, Some(D40LN)));
    assert_eq!(info.block_size, 0x0200);
    assert_eq!(
        sim.writes,
        [(0x06, 0x08), (0x02, 2), (0x110, 0), (0x111, 2)]
    );
    assert_eq!(delays, [10, 1]);
}

#[test]
fn stuck_transfer_never_escalates_to_card_reset() {
    let mut sim = active_sim();
    let result = ready(reset_sdio(
        &mut async |cmd: Command, arg: u32| -> Result<u32, ()> {
            if cmd == Cmd52 && arg == 0x03 << 9 {
                return Ok(0x2002);
            }
            sim.handle(cmd, arg)
        },
        async |_| {},
    ));
    assert_eq!(result, Err(Error::TransferStillActive(0x2002)));
    assert_eq!(sim.writes, [(0x06, 1)]);
}

#[test]
fn reset_sdio_rejects_wrong_card_and_block_size_without_writes() {
    let mut sim = active_sim();
    sim.cis[4] = 0x86;
    let (result, delays) = reset(&mut sim);
    assert_eq!(
        result,
        Err(Error::ResumeIdentity(Some(CardId {
            manufacturer: 0xc8a1,
            product: 0x9086,
        })))
    );
    assert!(sim.writes.is_empty());
    assert!(delays.is_empty());

    sim = active_sim();
    sim.regs[0x111] = 3;
    let (result, delays) = reset(&mut sim);
    assert_eq!(result, Err(Error::BlockSizeMismatch(0x0300)));
    assert!(sim.writes.is_empty());
    assert!(delays.is_empty());
}

#[test]
fn reset_sdio_r5_error_does_not_enumerate() {
    let mut sim = active_sim();
    sim.r5_error_at = Some(0x06);
    let (result, delays) = reset(&mut sim);
    assert_eq!(
        result,
        Err(Error::Command(CommandError::Status {
            cmd: Cmd52,
            arg: (1 << 31) | (0x06 << 9) | 0x08,
            response: 0x0800,
        }))
    );
    assert!(sim.writes.is_empty());
    assert!(delays.is_empty());
    assert_eq!(sim.reads.iter().filter(|&&addr| addr == CIS_PTR).count(), 1);
}

#[test]
fn reset_sdio_does_not_fall_back_after_cmd5_failure_or_identity_change() {
    let mut sim = active_sim();
    sim.cmd5_fails_after_reset = true;
    let (result, delays) = reset(&mut sim);
    assert_eq!(
        result,
        Err(Error::Probe(ProbeError::Command(CommandError::Host {
            cmd: Cmd5,
            arg: 0,
            source: (),
        })))
    );
    assert_eq!(sim.writes, [(0x06, 0x08)]);
    assert_eq!(delays, [10, 1]);

    sim = active_sim();
    sim.cis_after_reset = Some(vec![0x20, 4, 0xa1, 0xc8, 0x86, 0x90]);
    let (result, delays) = reset(&mut sim);
    assert_eq!(
        result,
        Err(Error::UnsupportedCard(Card {
            ocr: OCR,
            functions: 1,
            rca: 0x1234,
            id: Some(CardId {
                manufacturer: 0xc8a1,
                product: 0x9086,
            }),
        }))
    );
    assert_eq!(sim.writes, [(0x06, 0x08)]);
    assert_eq!(delays, [10, 1]);
}

#[test]
fn reset_function_restarts_f1_without_reselection() {
    let mut sim = active_sim();
    sim.regs[0x02] = 0x83;
    let (result, delays) = reset_f1(&mut sim);
    assert_eq!(
        result,
        Ok(Info {
            enumeration: None,
            block_size: 0x0200,
        })
    );
    assert_eq!(
        sim.writes,
        [(0x02, 0x81), (0x02, 0x83), (0x110, 0), (0x111, 2)]
    );
    assert_eq!(delays, [2]);
}

#[test]
fn reset_function_finishes_transfer_before_disabling_f1() {
    let mut sim = active_sim();
    let mut ready_reads = 0;
    let mut delays = Vec::new();
    let result = ready(reset_function(
        &mut async |cmd: Command, arg: u32| -> Result<u32, ()> {
            assert_eq!(cmd, Cmd52);
            if arg == 0x03 << 9 {
                ready_reads += 1;
                if ready_reads == 2 {
                    return Ok(0x2002);
                }
            }
            sim.handle(cmd, arg)
        },
        async |ms: u32| delays.push(ms),
    ));
    assert_eq!(
        result,
        Ok(Info {
            enumeration: None,
            block_size: 0x0200,
        })
    );
    assert_eq!(
        sim.writes,
        [(0x06, 1), (0x02, 1), (0x02, 3), (0x110, 0), (0x111, 2)]
    );
    assert_eq!(delays, [1, 2]);
}

#[test]
fn reset_function_rejects_wrong_card_without_writes() {
    let mut sim = active_sim();
    sim.cis[4] = 0x86;
    let (result, delays) = reset_f1(&mut sim);
    assert_eq!(
        result,
        Err(Error::ResumeIdentity(Some(CardId {
            manufacturer: 0xc8a1,
            product: 0x9086,
        })))
    );
    assert!(sim.writes.is_empty());
    assert!(delays.is_empty());
}

#[test]
fn reset_function_stops_when_disable_write_does_not_take_effect() {
    let mut sim = active_sim();
    let mut attempted = Vec::new();
    let mut delays = Vec::new();
    let result = ready(reset_function(
        &mut async |cmd: Command, arg: u32| -> Result<u32, ()> {
            assert_eq!(cmd, Cmd52);
            let write = arg >> 31 != 0;
            let addr = (arg >> 9) & 0x1ffff;
            if write && addr == 0x02 && (arg as u8) & 2 == 0 {
                attempted.push((addr, arg as u8));
                return Ok(0x1000);
            }
            sim.handle(cmd, arg)
        },
        async |ms: u32| delays.push(ms),
    ));
    assert_eq!(result, Err(Error::FunctionStillEnabled(0x03)));
    assert_eq!(attempted, [(0x02, 1)]);
    assert!(sim.writes.is_empty());
    assert_eq!(delays, [2]);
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
