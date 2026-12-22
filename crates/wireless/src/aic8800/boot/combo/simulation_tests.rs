extern crate std;

use super::super::{
    bt_table,
    tests::{put_pair, valid_table},
};
use super::{Images, Peer, SDIO_REFERENCE, SETTINGS, SdioConfig, Stats};
use crate::aic8800::{fullmac::Error, hci};
use std::vec::Vec;

#[path = "../../../../tests/common/pending.rs"]
mod pending;

const MODE_READBACK: [u32; 9] = [
    0x0010_1bac,
    0x0010_1bb0,
    0x0010_1ba8,
    0x0010_1b98,
    0x0010_1b90,
    0x0010_1b9c,
    0x0010_1ba0,
    0x0010_1b94,
    0x0010_1bb8,
];
const CHIP_FLAGS: u32 = 0x4050_0184;
const CALIB_FLAGS: u32 = 0x0018_8008;
const CINIT_START: (u16, u32, u32) = (0x40d, 0x0013_3009, 4);
const CALIB_START: (u16, u32, u32) = (0x40d, 0x0013_8009, 4);

#[derive(Default, Clone, Copy)]
enum Fault {
    #[default]
    None,
    Upload,
    Tail,
    Echo,
    Version,
    Settings,
    Coex,
    Mode(usize),
    NoCredit,
    Pending,
    DelayedDone,
    CalibStalled,
}

#[derive(Default)]
pub(super) struct Trace {
    fault: Fault,
    pub(super) sent: Vec<(u16, u32, u32)>,
    waits: Vec<(usize, u32)>,
}

impl Trace {
    pub(super) fn wait(&mut self, ms: u32) {
        if ms >= 50 {
            self.waits.push((self.sent.len(), ms));
        }
    }

    pub(super) async fn receive(&self, rx: &mut [u8], len: &mut usize) {
        pending::yield_once().await;
        match (self.fault, self.sent.last().copied().unwrap()) {
            (Fault::Upload, (0x40b, 0x4061_d800, _)) => rx[16] = 7,
            (Fault::Tail, (0x402, 0x4050_6004, _)) => {
                rx[*len] = 1;
                *len += 1;
            }
            (Fault::Echo, (0x402, 0x4050_9000, _)) => rx[20] ^= 1,
            (Fault::Version, (4, _, _)) => rx[16..20].fill(0),
            (Fault::Coex, (0x400, 0x8000_004c, _)) => rx[20] ^= 1,
            (Fault::Mode(index), (0x400, addr, _)) if MODE_READBACK.get(index) == Some(&addr) => {
                rx[20] ^= 1;
            }
            (Fault::NoCredit, (0xc10, 4, 0x0020_0201)) => {
                // Skip SEND_CFM, then the RECV_IND header and H4 length.
                let event = &mut rx[20 + 16 + 4..*len];
                assert_eq!(&event[..6], &[4, 0x0e, 7, 1, 2, 0x20]);
                event[3] = 0;
            }
            (Fault::Pending, (0xc10, 4, 0x0020_0201)) => {
                rx[*len..*len + 2].copy_from_slice(&[1, 0]);
                *len += 2;
            }
            // The start confirmation arrived, but only BEGIN is visible yet.
            (Fault::DelayedDone, read @ (0x400, CHIP_FLAGS, 0))
                if self.sent.ends_with(&[CINIT_START, read]) =>
            {
                rx[20..24].copy_from_slice(&(1u32 << 12).to_le_bytes());
            }
            (Fault::DelayedDone, read @ (0x400, CALIB_FLAGS, 0))
                if self.sent.ends_with(&[CALIB_START, read]) =>
            {
                rx[20] = 1;
            }
            (Fault::CalibStalled, (0x400, CALIB_FLAGS, 0)) => rx[20] &= !2,
            _ => (),
        }
    }
}

fn run(fault: Fault) -> (Result<(), hci::Error<&'static str>>, Stats, Trace) {
    // Only this private unit test bypasses the release digest. Exercise short
    // final blocks and place a nonzero sentinel after the Wi-Fi terminator.
    let mut jumps = [0; 640];
    for i in 0..52 {
        put_pair(&mut jumps, i * 8, 0x6000 + 4 * i as u32, i as u32);
    }
    jumps[64 * 8..].fill(0xff);
    let raw = valid_table();
    let table = bt_table(&raw).unwrap();
    let wifi: [&[u8]; 4] = [&[1; 1028], &[2; 516], &jumps, &[3; 20]];
    let bt: [&[u8]; 4] = [&[4; 8], &[5; 1024], &raw, &[6; 12]];
    let mut peer = Peer::new(wifi, bt);
    peer.trace.fault = fault;
    let expected = if matches!(fault, Fault::Settings) {
        SETTINGS + 4
    } else {
        SETTINGS
    };
    let (result, polls) = pending::drive_until_ready(async {
        let images = Images { wifi, bt, table };
        let config = SdioConfig::new(expected, SDIO_REFERENCE).unwrap();
        let mailbox = images.boot(&mut peer, &config).await?;
        assert!(mailbox.info().le.is_some());
        mailbox
            .run::<&[u8]>(|| core::ops::ControlFlow::Break(()), |_| false)
            .await
    });
    assert!(polls > 0);
    (result, peer.stats, peer.trace)
}

#[test]
fn rehearses_rom_to_hci_without_warm_attach_or_reset() {
    let (result, stats, trace) = run(Fault::None);
    result.unwrap();
    assert_eq!(
        stats,
        Stats {
            blocks: 8,
            bytes: 2608,
            words: 137,
            starts: 3,
            commands: 5
        }
    );
    let sent = &trace.sent;
    let last_mode = sent
        .iter()
        .position(|&(id, addr, value)| (id, addr, value) == (0x402, 0x3020, 8))
        .unwrap();
    let first_power = sent
        .iter()
        .position(|&(id, addr, value)| (id, addr, value) == (0x402, 0x4000, 0))
        .unwrap();
    let reads: Vec<(u16, u32)> = sent[last_mode + 1..first_power]
        .iter()
        .map(|&(id, addr, _)| (id, addr))
        .collect();
    let expected: Vec<(u16, u32)> = MODE_READBACK
        .into_iter()
        .map(|addr| (0x400, addr))
        .collect();
    assert_eq!(reads, expected);
    let words: Vec<_> = sent
        .iter()
        .filter(|e| e.0 == 0x402)
        .map(|&(_, a, v)| (a, v))
        .collect();
    assert_eq!(
        &words[..2],
        &[(0x4050_6004, 0x0433_8000), (0x4050_9000, 0x40000)]
    );
    assert_eq!(
        &words[2..6],
        &[
            (0x10efac, 0x101568),
            (0x10efb0, 0x10a600),
            (0x40500150, 1),
            (0x40500150, 1)
        ]
    );
    assert_eq!(words[6], (0x1000, 0));
    assert_eq!(words[27], (0x2000, 0));
    assert_eq!(
        words[52..61].iter().map(|e| e.1).collect::<Vec<_>>(),
        [1, u32::MAX, 0, 5, 1, 921600, 0, 0, 0x6f2f]
    );
    assert_eq!(words[69], (0x3020, 8));
    assert_eq!(words[84], (0x6000, 0));
    assert_eq!(words[135], (0x60cc, 51));
    assert_eq!(words[136], (SETTINGS + 0x4c, 0x0200_0101));
    let [(power, 100), (start, 50)] = trace.waits[..] else {
        panic!("missing boot delays")
    };
    assert_eq!(sent[power - 1], (0x402, 0x4008, 2));
    assert_eq!(sent[power], (0x402, 0x5000, 0));
    assert_eq!(sent[start - 1], (0x40d, 0x0012_0000, 5));
    assert_eq!(
        sent[start..].iter().map(|e| e.0).collect::<Vec<_>>(),
        [4, 0xc10, 0xc10, 0xc10, 0xc10, 0xc10]
    );
}

#[test]
fn cold_handoff_needs_credit_and_no_pending_tail() {
    for (fault, expected) in [
        (Fault::NoCredit, hci::Error::NoCommandCredit),
        (Fault::Pending, hci::Error::Radio(Error::RxNotIdle)),
    ] {
        let (result, stats, _) = run(fault);
        assert_eq!(result, Err(expected));
        assert_eq!(stats.commands, 5);
    }
}

#[test]
fn mode_readback_fault_stops_at_failing_word() {
    for (index, addr) in MODE_READBACK.into_iter().enumerate() {
        let (result, stats, trace) = run(Fault::Mode(index));
        assert_eq!(result, Err(hci::Error::Radio(Error::Readback(addr))));
        assert_eq!(stats.words, 70);
        assert_eq!(stats.blocks, 5);
        assert_eq!(stats.starts, 1);
        assert_eq!(stats.commands, 0);
        assert_eq!(trace.sent.last().copied(), Some((0x400, addr, 0)));
        assert_eq!(
            trace
                .sent
                .iter()
                .filter(|&&(id, a, _)| (id, a) == (0x400, addr))
                .count(),
            1
        );
        assert!(
            trace
                .sent
                .iter()
                .all(|&(id, a, _)| id != 0x402 || !(0x4000..0x400c).contains(&a))
        );
    }
}

#[test]
fn aborts_on_first_failure_without_retry_or_hci_fallback() {
    for (fault, expected, last) in [
        (
            Fault::Upload,
            Error::Write(0x4061_d800, 7),
            (0x40b, 0x4061_d800),
        ),
        (Fault::Tail, Error::RxNotIdle, (0x402, 0x4050_6004)),
        (
            Fault::Echo,
            Error::Readback(0x4050_9000),
            (0x402, 0x4050_9000),
        ),
        (Fault::Settings, Error::Readback(0x10170), (0x400, 0x10170)),
        (
            Fault::Coex,
            Error::Readback(0x8000_004c),
            (0x400, 0x8000_004c),
        ),
        (Fault::Version, Error::InvalidReply(5, 28), (4, 0)),
    ] {
        let (result, stats, trace) = run(fault);
        assert_eq!(result, Err(hci::Error::Radio(expected)));
        assert_eq!(stats.commands, 0);
        let &(id, addr, _) = trace.sent.last().unwrap();
        assert_eq!((id, addr), last);
        let attempts = trace
            .sent
            .iter()
            .filter(|&&(i, a, _)| (i, a) == last)
            .count();
        // The first configuration slot read belongs to the read-only preflight.
        assert_eq!(
            attempts,
            if matches!(fault, Fault::Settings) {
                2
            } else {
                1
            }
        );
    }
}

#[test]
fn phases_wait_for_done_after_begin_without_restarting() {
    let (result, stats, trace) = run(Fault::DelayedDone);
    result.unwrap();
    assert_eq!(stats.starts, 3);
    assert_eq!(stats.commands, 5);
    let sent = &trace.sent;
    for (start, flags, next) in [
        (CINIT_START, CHIP_FLAGS, (0x40b, 0x0010_1568, 8)),
        (CALIB_START, CALIB_FLAGS, (0x400, 0x0012_0000, 0)),
    ] {
        let poll = (0x400, flags, 0);
        assert!(sent.windows(4).any(|w| w == [start, poll, poll, next]));
    }
}

#[test]
fn calib_begin_without_done_stops_before_fmac_or_hci() {
    let (result, stats, trace) = run(Fault::CalibStalled);
    assert_eq!(result, Err(hci::Error::Radio(Error::NotReady(CALIB_FLAGS))));
    assert_eq!(stats.starts, 2);
    assert_eq!(stats.commands, 0);
    let calib = trace.sent.iter().position(|&e| e == CALIB_START).unwrap();
    assert_eq!(&trace.sent[calib + 1..], &[(0x400, CALIB_FLAGS, 0); 100]);
}
