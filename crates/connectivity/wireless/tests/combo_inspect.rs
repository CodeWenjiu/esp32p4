#[path = "common/pending.rs"]
mod pending;

use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use pending::{drive_until_ready, yield_once};
use wireless::aic8800::{
    boot::combo::{Route, Running, inspect, route, wifi_only},
    control::Identity,
    fullmac::{Error, Transport, VersionStage},
    hci,
};

const MM_VERSION: u16 = 4;
const MM_VERSION_CFM: u16 = 5;
const DBG_READ: u16 = 0x400;
const DBG_READ_CFM: u16 = 0x401;
const LAYOUT: u32 = 0x0011_0178;
const SDIO_COEX: u32 = 0x0200_0101;
const READS: [u32; 4] = [0x4050_0000, 0x20, 0x0001_0170, 0x0011_01c4];
const SEND_REQ: u16 = 0x0c10;
const IDENTITY: Identity = Identity {
    chip_word: 0x6703_8819,
    sub_word: 0x8819_0002,
};

#[derive(Default)]
struct Log {
    sent: Vec<u32>,
    receives: usize,
}

struct Sim {
    log: Rc<RefCell<Log>>,
    queue: VecDeque<Vec<u8>>,
    rx: Vec<u8>,
}

impl Sim {
    fn new(replies: Vec<Vec<u8>>) -> (Self, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        let queue = [vec![], vec![]].into_iter().chain(replies).collect();
        (
            Self {
                log: Rc::clone(&log),
                queue,
                rx: vec![],
            },
            log,
        )
    }
}

impl Transport for Sim {
    type Error = ();

    async fn send(&mut self, frame: &[u8]) -> Result<(), ()> {
        yield_once().await;
        let id = u16::from_le_bytes([frame[8], frame[9]]);
        let len = usize::from(u16::from_le_bytes([frame[14], frame[15]]));
        let entry = match (id, &frame[16..16 + len]) {
            (MM_VERSION, []) => u32::from(id),
            (DBG_READ, [a, b, c, d]) => u32::from_le_bytes([*a, *b, *c, *d]),
            (SEND_REQ, [a, b, c, d, 1, lo, hi, 0, rest @ ..]) => {
                assert_eq!(frame.len(), 1536);
                assert_eq!(u32::from_le_bytes([*a, *b, *c, *d]), 4);
                assert!(rest.iter().all(|&byte| byte == 0));
                u32::from(u16::from_le_bytes([*lo, *hi]))
            }
            _ => panic!("unexpected command {id:#x}"),
        };
        self.log.borrow_mut().sent.push(entry);
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, ()> {
        yield_once().await;
        self.log.borrow_mut().receives += 1;
        self.rx = self.queue.pop_front().unwrap_or_default();
        Ok(self.rx.len())
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }

    async fn wait_ms(&mut self, _: u32) {
        yield_once().await;
    }
}

fn message(id: u16, params: &[u8]) -> Vec<u8> {
    let len = 12 + params.len();
    let mut frame = vec![0u8; 4 + len.next_multiple_of(4)];
    frame[..2].copy_from_slice(&(len as u16).to_le_bytes());
    frame[2] = 0x11;
    frame[4..6].copy_from_slice(&id.to_le_bytes());
    frame[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
    frame[16..16 + params.len()].copy_from_slice(params);
    frame
}

fn read(addr: u32, value: u32) -> Vec<u8> {
    let mut params = [0u8; 8];
    params[..4].copy_from_slice(&addr.to_le_bytes());
    params[4..].copy_from_slice(&value.to_le_bytes());
    message(DBG_READ_CFM, &params)
}

fn combo(settings: u32, coex: u32) -> Vec<Vec<u8>> {
    let mut version = [0u8; 28];
    version[0] = 1;
    version[26] = 1;
    vec![
        message(MM_VERSION_CFM, &version),
        read(READS[0], IDENTITY.chip_word),
        read(READS[1], IDENTITY.sub_word),
        read(READS[2], settings),
        read(READS[3], coex),
    ]
}

fn run(replies: Vec<Vec<u8>>, reads: &[u32]) -> Result<Running, Error<()>> {
    let (sim, log) = Sim::new(replies);
    let (result, pending) = drive_until_ready(inspect(sim));
    assert!(pending > 0);
    let log = log.borrow();
    assert_eq!(log.sent[0], u32::from(MM_VERSION));
    assert_eq!(&log.sent[1..], reads);
    result
}

fn event(opcode: u16, credits: u8, status: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0xaa; 1028];
    p[..4].copy_from_slice(&(7 + data.len() as u32).to_le_bytes());
    let [lo, hi] = opcode.to_le_bytes();
    p[4..11].copy_from_slice(&[4, 0x0e, 4 + data.len() as u8, credits, lo, hi, status]);
    p[11..11 + data.len()].copy_from_slice(data);
    message(0x0c12, &p)
}

fn ok(opcode: u16, payload: &[u8]) -> Vec<u8> {
    [event(opcode, 1, 0, payload), message(0x0c11, &[1])].concat()
}

fn route_run(replies: Vec<Vec<u8>>) -> (Result<Route<Sim>, hci::Error<()>>, Vec<u32>, usize) {
    let (sim, log) = Sim::new(replies);
    let (result, pending) = drive_until_ready(route(sim));
    assert!(pending > 0);
    let log = log.borrow();
    (result, log.sent.clone(), log.receives)
}

#[test]
fn inspect_reads_running_combo_and_reports_matches_sdio() {
    for (coex, matches) in [(SDIO_COEX, true), (0, false), (0x0200_0100, false)] {
        let running = run(combo(LAYOUT, coex), &READS).unwrap();
        assert_eq!(
            running,
            Running {
                settings_base: LAYOUT,
                coex: Some(coex)
            }
        );
        assert_eq!(running.matches_sdio(), matches);
    }
    let mut r = combo(LAYOUT, SDIO_COEX);
    for reply in &mut r[..2] {
        reply.resize(512, 0);
    }
    assert!(run(r, &READS).unwrap().matches_sdio());
}

#[test]
fn inspect_stops_after_bad_identity_or_layout() {
    for (chip, sub) in [
        (0x6703_8818, IDENTITY.sub_word),
        (IDENTITY.chip_word, 0x8819_0001),
    ] {
        let mut r = combo(LAYOUT, SDIO_COEX);
        r[1][20..24].copy_from_slice(&chip.to_le_bytes());
        r[2][20..24].copy_from_slice(&sub.to_le_bytes());
        let id = Identity {
            chip_word: chip,
            sub_word: sub,
        };
        assert_eq!(run(r, &READS[..2]), Err(Error::Unsupported(id)));
    }
    for base in [0, 0x0011_017c, 0xffff_ffff] {
        let running = run(combo(base, SDIO_COEX), &READS[..3]).unwrap();
        assert_eq!(
            running,
            Running {
                settings_base: base,
                coex: None
            }
        );
        assert!(!running.matches_sdio());
    }
}

#[test]
fn inspect_rejects_bad_reply_without_continuing() {
    for (i, &target) in READS.iter().enumerate() {
        let mut r = combo(LAYOUT, SDIO_COEX);
        r[i + 1][16..20].copy_from_slice(&(target + 4).to_le_bytes());
        assert_eq!(run(r, &READS[..=i]), Err(Error::Readback(target)));
        for tail in [vec![1u8], message(DBG_READ_CFM, &[0; 8])] {
            let mut r = combo(LAYOUT, SDIO_COEX);
            r[i + 1].extend(tail);
            assert_eq!(run(r, &READS[..=i]), Err(Error::RxNotIdle));
        }
    }
}

#[test]
fn inspect_stops_on_version_failure_before_reads() {
    assert_eq!(
        run(vec![], &[]),
        Err(Error::VersionTimeout(VersionStage::Attach))
    );
    for offset in [16, 42] {
        let mut r = combo(LAYOUT, SDIO_COEX);
        r[0][offset] = 0;
        assert_eq!(run(r, &[]), Err(Error::InvalidReply(MM_VERSION_CFM, 28)));
    }
    let mut r = combo(LAYOUT, SDIO_COEX);
    r[0].push(1);
    assert_eq!(run(r, &[]), Err(Error::RxNotIdle));
}

#[test]
fn wifi_only_handoff_never_probes_physical_hci() {
    for (base, word, expected) in [
        (LAYOUT, 0x0200_0001, true),
        (LAYOUT, SDIO_COEX, false),
        (LAYOUT, 0, false),
        (LAYOUT + 4, 0x0200_0001, false),
    ] {
        let (sim, log) = Sim::new(combo(base, word));
        let (result, pending) = drive_until_ready(wifi_only(sim));
        assert!(pending > 0);
        assert_eq!(result.is_ok(), expected);
        if !expected {
            assert_eq!(
                result.err(),
                Some(hci::Error::UnsupportedSettings(Running {
                    settings_base: base,
                    coex: (base == LAYOUT).then_some(word),
                }))
            );
        }
        let log = log.borrow();
        assert_eq!(log.sent[0], u32::from(MM_VERSION));
        assert_eq!(&log.sent[1..], &READS[..if base == LAYOUT { 4 } else { 3 }]);
    }
}

#[test]
fn route_wifi_coex_returns_transport_without_hci() {
    let (result, sent, receives) = route_run(combo(LAYOUT, 0x0200_0001));
    assert!(matches!(result, Ok(Route::Wifi(_))));
    let expected = [
        u32::from(MM_VERSION),
        READS[0],
        READS[1],
        READS[2],
        READS[3],
    ];
    assert_eq!(sent.as_slice(), &expected[..]);
    assert_eq!(receives, 7);
}

#[test]
fn route_rejects_unknown_coex_or_layout_without_continuing() {
    for coex in [0, 0x0200_0100, 0x0200_0000, 0x0200_0002] {
        let (result, sent, receives) = route_run(combo(LAYOUT, coex));
        assert_eq!(
            result.err(),
            Some(hci::Error::UnsupportedSettings(Running {
                settings_base: LAYOUT,
                coex: Some(coex),
            }))
        );
        let expected = [
            u32::from(MM_VERSION),
            READS[0],
            READS[1],
            READS[2],
            READS[3],
        ];
        assert_eq!(sent.as_slice(), &expected[..]);
        assert_eq!(receives, 7);
    }
    for base in [0, 0x0011_017c, 0xffff_ffff] {
        let (result, sent, receives) = route_run(combo(base, SDIO_COEX));
        assert_eq!(
            result.err(),
            Some(hci::Error::UnsupportedSettings(Running {
                settings_base: base,
                coex: None,
            }))
        );
        let expected = [u32::from(MM_VERSION), READS[0], READS[1], READS[2]];
        assert_eq!(sent.as_slice(), &expected[..]);
        assert_eq!(receives, 6);
    }
}

#[test]
fn route_sdio_coex_opens_hci_mailbox_without_extra_drain() {
    let version = [12, 1, 2, 11, 3, 4, 5, 6];
    let features = [0; 8];
    let mut replies = combo(LAYOUT, SDIO_COEX);
    replies.push(ok(0x1001, &version));
    replies.push(ok(0x1003, &features));
    let (result, sent, receives) = route_run(replies);
    match result.unwrap() {
        Route::Bluetooth(mailbox) => {
            let info = mailbox.info();
            assert_eq!(info.hci_version, 12);
            assert_eq!(info.hci_revision, 0x0201);
            assert_eq!(info.lmp_version, 11);
            assert_eq!(info.manufacturer, 0x0403);
            assert_eq!(info.lmp_subversion, 0x0605);
            assert_eq!(info.features, features);
            assert!(!info.is_le_supported());
            assert!(info.le.is_none());
            assert_eq!(info.confirmations, [1, 1]);
        }
        _ => panic!("expected Bluetooth route"),
    }
    let expected = [
        u32::from(MM_VERSION),
        READS[0],
        READS[1],
        READS[2],
        READS[3],
        0x1001,
        0x1003,
    ];
    assert_eq!(sent.as_slice(), &expected[..]);
    assert_eq!(receives, 9);
    assert_eq!(
        sent.iter()
            .filter(|&&id| id == u32::from(MM_VERSION))
            .count(),
        1
    );
}

#[test]
fn route_hci_timeout_does_not_fall_back_to_wifi() {
    let (result, sent, _) = route_run(combo(LAYOUT, SDIO_COEX));
    assert_eq!(
        result.err(),
        Some(hci::Error::Timeout {
            opcode: 0x1001,
            confirmation: None,
            completed: false,
        })
    );
    let expected = [
        u32::from(MM_VERSION),
        READS[0],
        READS[1],
        READS[2],
        READS[3],
        0x1001,
    ];
    assert_eq!(sent.as_slice(), &expected[..]);
    assert_eq!(
        sent.iter()
            .filter(|&&id| id == u32::from(MM_VERSION))
            .count(),
        1
    );
}
