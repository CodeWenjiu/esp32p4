#![forbid(unsafe_code)]

mod common;
#[path = "common/pending.rs"]
mod pending;

use std::{
    cell::RefCell,
    collections::VecDeque,
    future::{Future, ready},
    rc::Rc,
};

use pending::{drive_until_ready, yield_once};

use aes_kw::KekAes128;
use common::ready as ready_now;
use core::net::Ipv4Addr;
use hmac::{Hmac, Mac};
use network::{Buffers, Config, Instant, Ipv4Cidr, Slots, Stack};
use sha1::Sha1;
use wireless::{
    aic8800::{
        boot::{ImageError, Stage, U02c},
        control::{Error as FrameError, Identity, IdentityWord},
        fullmac::{Error, Info, Radio, Transport, VersionStage},
        sta::{AccessPoint, Association, DataTransport, Station},
    },
    station::State as StationState,
};

const CINIT: &[u8] = wireless::include_u02c!("cinit");
const PATCH: &[u8] = wireless::include_u02c!("patch");
const TABLE: &[u8] = wireless::include_u02c!("patch_tbl");
const CALIB: &[u8] = wireless::include_u02c!("calib");

const CINIT_ADDR: u32 = 0x0013_3000;
const PATCH_ADDR: u32 = 0x0018_8000;
const CALIB_ADDR: u32 = 0x0013_8000;
const FMAC_ADDR: u32 = 0x0012_0000;
const CHIP_FLAGS: u32 = 0x4050_0184;
const CALIB_FLAGS: u32 = PATCH_ADDR + 8;
const PATCH_PRESENT: u32 = 0x5244_4850;
const COMBO_WORD: u32 = 0x0001_0170;
const PATTERN: u32 = 0x1234_5678;

const BOOT_STATUS: u32 = 0x5a5a_1234;
const MAC: [u8; 6] = [0x02, 0x00, 0x5e, 0x10, 0x20, 0x30];
const LMAC: u32 = 0x0102_0304;
const FEATURES: u32 = 0xa1b2_c3d4;
const MAX_STATIONS: u16 = 8;
const MAX_INTERFACES: u8 = 3;

const VIF: u8 = 2;
const PEER: u8 = 3;
const AP_BSSID: [u8; 6] = [0x02, 0x30, 0x31, 0x32, 0x33, 0x34];
const AP_FREQ: u16 = 2412;
const AP_RSSI: i8 = -40;

const IDENTITY_CHIP: u32 = IdentityWord::Chip as u32;
const IDENTITY_SUB: u32 = IdentityWord::Sub as u32;
const IDENTITY: Identity = Identity {
    chip_word: 0x6703_8819,
    sub_word: 0x8819_0002,
};

// Synthetic fixed WPA2 vectors (no real network or credential).
// PMK/SNonce/ANonce/GTK are repeated filler bytes. PTK is the PRF-SHA1
// expansion via Python hmac/hashlib; M3 uses RFC 3394 key wrap built from
// OpenSSL aes-128-ecb blocks and a KCK/HMAC-SHA1-128 MIC. M3 carries replay 2,
// RSC 0x42 and group index 2.
const WPA2_SSID: &[u8] = b"FixedLab";
const WPA2_PMK: [u8; 32] = [0x1a; 32];
const WPA2_SNONCE: [u8; 32] = [0x3b; 32];
const WPA2_GTK: [u8; 16] = [0x4d; 16];
const WPA2_PTK: [u8; 48] = [
    0x50, 0xaa, 0x3b, 0xb2, 0x70, 0x17, 0x13, 0x49, 0xa5, 0x5f, 0x87, 0x44, 0xd8, 0x7b, 0x66, 0xd1,
    0x4c, 0xff, 0x43, 0xc6, 0x01, 0x67, 0x06, 0xe0, 0xc9, 0x8d, 0xc4, 0x6c, 0x1e, 0x31, 0xb8, 0xd6,
    0x94, 0x1a, 0x20, 0x51, 0x75, 0xf3, 0x6a, 0x74, 0xbf, 0xc5, 0x90, 0x9b, 0x71, 0x40, 0x64, 0x4a,
];
const WPA2_M1: [u8; 99] = [
    0x02, 0x03, 0x00, 0x5f, 0x02, 0x00, 0x8a, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c,
    0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c,
    0x2c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00,
];
const WPA2_M3: [u8; 155] = [
    0x02, 0x03, 0x00, 0x97, 0x02, 0x13, 0xca, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c,
    0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c,
    0x2c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x4a, 0x35, 0x2a, 0xd3, 0x1e, 0x55, 0xdd, 0x3c, 0x57, 0xe2, 0xf6, 0x6e, 0xa6, 0xe3, 0xa4,
    0xb8, 0x00, 0x38, 0x54, 0xa8, 0x3b, 0x04, 0xc5, 0x0c, 0x1d, 0x67, 0x56, 0xb4, 0x14, 0x21, 0x03,
    0x50, 0xe8, 0xfb, 0x77, 0x6e, 0x26, 0xba, 0x61, 0x29, 0x21, 0xd5, 0xcd, 0x7f, 0x2a, 0x11, 0xe2,
    0xb6, 0xd1, 0x8c, 0xe3, 0x20, 0xfb, 0x8f, 0xab, 0x36, 0xc6, 0xb7, 0x0c, 0xc9, 0x57, 0x6c, 0x54,
    0x7f, 0xd2, 0xb6, 0xd4, 0x51, 0xbf, 0x4e, 0x19, 0x28, 0xb7, 0x39,
];

struct State {
    identity: Identity,
    mac: [u8; 6],
    boot_status: u32,
    patch_word: u32,
    complete: bool,
    chip_flags: u32,
    calib_flags: u32,
    combo_word: u32,
    wrong_echo: Option<(u32, u32)>,
    read_tail: Option<(u32, Vec<u8>)>,
    drop_read_reply: Option<u32>,
    fail_upload: Option<(u32, u32)>,
    fail_send: bool,
    fail_receive: bool,
    credits: u8,
    scan_results: Vec<Vec<u8>>,
    scan_status: u8,
    domain: Option<Vec<u8>>,
    scan: Option<Vec<u8>>,
    connect: Option<Vec<u8>>,
    handshake: Vec<Vec<u8>>,
    keys: Vec<Vec<u8>>,
    ports: Vec<Vec<u8>>,
    disconnects: usize,
    fail_key: Option<(usize, u16)>,
    key_reply_len: usize,
    reply_prefix: Option<(u16, Vec<u8>)>,
    connect_mid: Vec<u8>,
    drop_coex_reply: bool,
    requests: Vec<u16>,
    reads: Vec<u32>,
    uploads: Vec<(u32, Vec<u8>)>,
    data_frames: Vec<Vec<u8>>,
    table_writes: Vec<(u32, u32)>,
    starts: Vec<(u32, u32)>,
    delays: Vec<u32>,
    zero_lmac_version_after_reset: bool,
    drop_version_reply: Option<usize>,
    version_tail: Option<Vec<u8>>,
    before_reply: Option<(u16, Vec<u8>)>,
    replies: VecDeque<Vec<u8>>,
}

impl State {
    fn new() -> Self {
        Self {
            identity: IDENTITY,
            mac: MAC,
            boot_status: BOOT_STATUS,
            patch_word: 0,
            complete: true,
            chip_flags: 0,
            calib_flags: 0,
            combo_word: 0,
            wrong_echo: None,
            read_tail: None,
            drop_read_reply: None,
            fail_upload: None,
            fail_send: false,
            fail_receive: false,
            credits: 4,
            scan_results: Vec::new(),
            scan_status: 0,
            domain: None,
            scan: None,
            connect: None,
            handshake: Vec::new(),
            keys: Vec::new(),
            ports: Vec::new(),
            disconnects: 0,
            fail_key: None,
            key_reply_len: 2,
            reply_prefix: None,
            connect_mid: Vec::new(),
            drop_coex_reply: false,
            requests: Vec::new(),
            reads: Vec::new(),
            uploads: Vec::new(),
            data_frames: Vec::new(),
            table_writes: Vec::new(),
            starts: Vec::new(),
            delays: Vec::new(),
            zero_lmac_version_after_reset: false,
            drop_version_reply: None,
            version_tail: None,
            before_reply: None,
            replies: VecDeque::new(),
        }
    }
}

struct Sim {
    state: Rc<RefCell<State>>,
    rx: Vec<u8>,
    yield_on_io: bool,
}

fn message(id: u16, params: &[u8]) -> Vec<u8> {
    let len = 12 + params.len();
    let mut frame = vec![0u8; 4 + len.next_multiple_of(4)];
    frame[..2].copy_from_slice(&(len as u16).to_le_bytes());
    frame[2] = 0x11;
    frame[3] = 0x5a;
    frame[4..6].copy_from_slice(&id.to_le_bytes());
    frame[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
    frame[12..16].copy_from_slice(&PATTERN.to_le_bytes());
    frame[16..16 + params.len()].copy_from_slice(params);
    frame
}

fn response(id: u16, params: &[u8]) -> Vec<u8> {
    message(id + 1, params)
}

fn scan_result(ssid: &[u8], encrypted: bool) -> Vec<u8> {
    let mut frame = vec![0u8; 36];
    frame[0] = 0x80;
    frame[16..22].copy_from_slice(&AP_BSSID);
    frame[34] = 1;
    if encrypted {
        frame[34] |= 0x10;
    }
    frame.extend_from_slice(&[0, ssid.len() as u8]);
    frame.extend_from_slice(ssid);
    if encrypted {
        frame.extend_from_slice(&[
            48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
        ]);
    }
    let mut params = vec![0u8; 12 + frame.len()];
    params[..2].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    params[4..6].copy_from_slice(&AP_FREQ.to_le_bytes());
    params[8] = VIF;
    params[9] = AP_RSSI as u8;
    params[12..].copy_from_slice(&frame);
    params
}

fn scan_notification() -> Vec<u8> {
    let mut params = scan_result(WPA2_SSID, false);
    params.resize(264, 0);
    message(0x1004, &params)
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn version() -> Vec<u8> {
    let mut params = vec![0u8; 28];
    params[..4].copy_from_slice(&LMAC.to_le_bytes());
    params[20..24].copy_from_slice(&FEATURES.to_le_bytes());
    params[24..26].copy_from_slice(&MAX_STATIONS.to_le_bytes());
    params[26] = MAX_INTERFACES;
    params
}

impl Sim {
    fn new(state: Rc<RefCell<State>>) -> Self {
        Self {
            state,
            rx: Vec::new(),
            yield_on_io: false,
        }
    }

    fn yielding(mut self) -> Self {
        self.yield_on_io = true;
        self
    }

    fn send_now(&mut self, frame: &[u8]) -> Result<(), ()> {
        if core::mem::take(&mut self.state.borrow_mut().fail_send) {
            return Err(());
        }
        if frame.get(2) == Some(&1) {
            self.state.borrow_mut().data_frames.push(frame.to_vec());
            return Ok(());
        }
        assert!(frame.len() >= 16);
        assert_eq!(frame[2], 0x11);
        let end = usize::from(u16::from_le_bytes([frame[0], frame[1]])) + 4;
        let id = u16::from_le_bytes([frame[8], frame[9]]);
        let params_len = usize::from(u16::from_le_bytes([frame[14], frame[15]]));
        assert_eq!(end, 16 + params_len);
        let params = &frame[16..16 + params_len];

        let mut state = self.state.borrow_mut();
        state.requests.push(id);
        if let Some((_, frame)) = state.before_reply.take_if(|(request, _)| *request == id) {
            state.replies.push_back(frame);
        }
        let mut prefix = state
            .reply_prefix
            .take_if(|(request, _)| *request == id)
            .map_or_else(Vec::new, |(_, bytes)| bytes);
        if id == 0x1000 {
            assert_eq!(params.len(), 376);
            state.scan = Some(params.to_vec());
            prefix.extend(message(0x1009, &[]));
            for result in &state.scan_results {
                prefix.extend(message(0x1004, result));
            }
            prefix.extend(message(0x1001, &[VIF, state.scan_status, 0]));
            state.replies.push_back(prefix);
            return Ok(());
        }
        if id == 0x1800 {
            assert_eq!(params.len(), 320);
            state.connect = Some(params.to_vec());
            let mut ind = vec![0u8; 852];
            ind[2..8].copy_from_slice(&AP_BSSID);
            ind[9] = VIF;
            ind[10] = PEER;
            ind[824..826].copy_from_slice(&AP_FREQ.to_le_bytes());
            prefix.extend(response(id, &[0]));
            prefix.extend(core::mem::take(&mut state.connect_mid));
            prefix.extend(message(0x1802, &ind));
            for frame in state.handshake.drain(..) {
                prefix.extend(frame);
            }
            state.replies.push_back(prefix);
            return Ok(());
        }
        let reply = match id {
            0x400 => {
                assert_eq!(params.len(), 4);
                let addr = word(params);
                state.reads.push(addr);
                if state.drop_read_reply == Some(addr) {
                    return Ok(());
                }
                let value = match addr {
                    IDENTITY_CHIP => state.identity.chip_word,
                    IDENTITY_SUB => state.identity.sub_word,
                    PATCH_ADDR => state.patch_word,
                    CHIP_FLAGS => state.chip_flags,
                    CALIB_FLAGS => state.calib_flags,
                    COMBO_WORD => state.combo_word,
                    _ => 0,
                };
                let echo = state
                    .wrong_echo
                    .filter(|&(requested, _)| requested == addr)
                    .map_or(addr, |(_, echoed)| echoed);
                let mut reply = Vec::with_capacity(8);
                reply.extend_from_slice(&echo.to_le_bytes());
                reply.extend_from_slice(&value.to_le_bytes());
                reply
            }
            0x40b => {
                assert_eq!(params.len(), 1032);
                let addr = word(params);
                let len = word(&params[4..]) as usize;
                assert!(len <= 1024);
                state.uploads.push((addr, params[8..8 + len].to_vec()));
                let status = state
                    .fail_upload
                    .filter(|&(fail_addr, _)| fail_addr == addr)
                    .map_or(0, |(_, status)| status);
                status.to_le_bytes().to_vec()
            }
            0x402 => {
                assert_eq!(params.len(), 8);
                state.table_writes.push((word(params), word(&params[4..])));
                params.to_vec()
            }
            0x24 => {
                assert_eq!(params.len(), 44);
                let index = state.keys.len();
                state.keys.push(params.to_vec());
                let status = state
                    .fail_key
                    .filter(|&(at, _)| at == index)
                    .map_or(0, |(_, status)| status);
                let mut reply = vec![status as u8, (index + 1) as u8];
                reply.resize(state.key_reply_len, 0);
                reply
            }
            0x1404 => {
                assert_eq!(params.len(), 2);
                state.ports.push(params.to_vec());
                Vec::new()
            }
            0x1803 => {
                assert_eq!(params, [3, 0, VIF, 0]);
                state.disconnects += 1;
                Vec::new()
            }
            0x40d => {
                assert_eq!(params.len(), 8);
                let (addr, mode) = (word(params), word(&params[4..]));
                state.starts.push((addr, mode));
                if state.complete {
                    match addr {
                        a if a == CINIT_ADDR + 9 => state.chip_flags = (1 << 12) | (1 << 13),
                        a if a == CALIB_ADDR + 9 => state.calib_flags = 1 | 2,
                        _ => {}
                    }
                }
                state.boot_status.to_le_bytes().to_vec()
            }
            0x7b => {
                assert_eq!(params, [1, 0, 0x20, 0]);
                vec![0, 0]
            }
            0x73 => {
                assert_eq!(params, 1u32.to_le_bytes());
                state.mac.to_vec()
            }
            0x0 => {
                assert!(params.is_empty());
                Vec::new()
            }
            0x4 => {
                assert!(params.is_empty());
                let mut reply = version();
                if state.zero_lmac_version_after_reset
                    && state.requests[..state.requests.len() - 1].contains(&0)
                {
                    reply[..4].fill(0);
                }
                let query = state.requests.iter().filter(|&&id| id == 4).count() - 1;
                if state.drop_version_reply == Some(query) {
                    return Ok(());
                }
                reply
            }
            6 => {
                assert_eq!(params.len(), 10);
                assert_eq!(&params[2..8], &MAC);
                vec![0, VIF]
            }
            0x65 => {
                assert_eq!(params, [1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                if core::mem::take(&mut state.drop_coex_reply) {
                    return Ok(());
                }
                Vec::new()
            }
            2 => {
                assert_eq!(params.len(), 72);
                assert_eq!(u16::from_le_bytes([params[68], params[69]]), 20);
                Vec::new()
            }
            0x1400 => {
                assert_eq!(params.len(), 112);
                assert_eq!(u16::from_le_bytes([params[100], params[101]]), 1000);
                Vec::new()
            }
            0x1402 => {
                assert_eq!(params.len(), 254);
                state.domain = Some(params.to_vec());
                Vec::new()
            }
            _ => panic!("unexpected request id {id:#x}"),
        };
        prefix.extend(response(id, &reply));
        if id == 4
            && let Some(tail) = state.version_tail.take()
        {
            prefix.extend(tail);
        }
        if id == 0x400 {
            let addr = word(params);
            if let Some((_, tail)) = state.read_tail.take_if(|(target, _)| *target == addr) {
                prefix.extend(tail);
            }
            if (addr == IDENTITY_CHIP || addr == IDENTITY_SUB) && prefix.len() < 512 {
                prefix.resize(512, 0);
            }
        }
        state.replies.push_back(prefix);
        Ok(())
    }

    fn receive_now(&mut self) -> Result<usize, ()> {
        let mut state = self.state.borrow_mut();
        if state.replies.is_empty() && core::mem::take(&mut state.fail_receive) {
            return Err(());
        }
        self.rx = state.replies.pop_front().unwrap_or_default();
        Ok(self.rx.len())
    }
}

impl Transport for Sim {
    type Error = ();
    fn fallback_mac(&self) -> Option<[u8; 6]> {
        Some([2, 1, 2, 3, 4, 5])
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), Self::Error> {
        if self.yield_on_io {
            yield_once().await;
        }
        self.send_now(frame)
    }

    async fn receive(&mut self) -> Result<usize, Self::Error> {
        if self.yield_on_io {
            yield_once().await;
        }
        self.receive_now()
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }

    async fn wait_ms(&mut self, ms: u32) {
        if self.yield_on_io {
            yield_once().await;
        }
        self.state.borrow_mut().delays.push(ms);
    }
}

impl DataTransport for Sim {
    fn credits(&mut self) -> impl Future<Output = Result<u8, Self::Error>> {
        let credits = self.state.borrow().credits;
        ready(Ok(credits))
    }
}

fn images() -> U02c<'static> {
    wireless::include_u02c!().unwrap()
}

fn boot_radio(state: &Rc<RefCell<State>>) -> Radio<Sim> {
    let (radio, _) = ready_now(Radio::boot(
        Sim::new(state.clone()),
        IDENTITY,
        images(),
        |_| {},
    ))
    .unwrap();
    radio
}

fn scan_one(radio: &mut Radio<Sim>) -> (Station<'_, Sim>, AccessPoint) {
    let mut found: Vec<AccessPoint> = Vec::new();
    let station = ready_now(radio.scan(|ap| found.push(ap))).unwrap();
    assert_eq!(found.len(), 1);
    (station, found[0])
}

fn connect_open(radio: &mut Radio<Sim>) -> Association<'_, Sim> {
    let (station, ap) = scan_one(radio);
    ready_now(station.connect_open(&ap)).unwrap()
}

fn connect_wpa2(radio: &mut Radio<Sim>) -> Association<'_, Sim> {
    let (station, ap) = scan_one(radio);
    ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).unwrap()
}

fn assert_no_ir(params: &[u8]) {
    for (i, chan) in params.as_chunks::<6>().0.iter().take(11).enumerate() {
        assert_eq!(u16::from_le_bytes([chan[0], chan[1]]), 2412 + 5 * i as u16);
        assert_eq!(chan[3], 1, "CHAN_NO_IR at channel {}", i + 1);
    }
}

fn data_frame(len: u16) -> Vec<u8> {
    let mut frame = vec![0u8; 60 + usize::from(len).next_multiple_of(4)];
    frame[..2].copy_from_slice(&len.to_le_bytes());
    frame[2] = 0x01;
    frame
}

fn inject_data(state: &Rc<RefCell<State>>, id: u16, inline: bool, bytes: &[u8]) {
    let mut state = state.borrow_mut();
    if inline {
        state.reply_prefix = Some((id, bytes.to_vec()));
    } else {
        state.before_reply = Some((id, bytes.to_vec()));
    }
}

fn eapol_frame(eapol: &[u8]) -> Vec<u8> {
    let mut mpdu = vec![0u8; 24 + 6 + 2 + eapol.len()];
    mpdu[0] = 0x08;
    mpdu[1] = 0x02;
    mpdu[4..10].copy_from_slice(&MAC);
    mpdu[10..16].copy_from_slice(&AP_BSSID);
    mpdu[16..22].copy_from_slice(&AP_BSSID);
    mpdu[24..30].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    mpdu[30..32].copy_from_slice(&[0x88, 0x8e]);
    mpdu[32..].copy_from_slice(eapol);
    let mut rx = vec![0u8; 60 + mpdu.len().next_multiple_of(4)];
    rx[..2].copy_from_slice(&(mpdu.len() as u16).to_le_bytes());
    rx[2] = 0x01;
    rx[48] = 0x40;
    rx[49] = VIF;
    rx[50] = PEER;
    rx[60..60 + mpdu.len()].copy_from_slice(&mpdu);
    rx
}

fn open_state() -> Rc<RefCell<State>> {
    let state = Rc::new(RefCell::new(State::new()));
    state
        .borrow_mut()
        .scan_results
        .push(scan_result(b"OpenLab", false));
    state
}

fn wpa2_handshake() -> Vec<Vec<u8>> {
    vec![eapol_frame(&WPA2_M1), eapol_frame(&WPA2_M3)]
}

fn wpa2_state() -> Rc<RefCell<State>> {
    let state = Rc::new(RefCell::new(State::new()));
    {
        let mut state = state.borrow_mut();
        state.scan_results.push(scan_result(WPA2_SSID, true));
        state.handshake = wpa2_handshake();
    }
    state
}

fn uplink_frame() -> [u8; 14 + 5] {
    let mut eth = [0u8; 14 + 5];
    eth[..6].copy_from_slice(&[0x02, 0x50, 0x51, 0x52, 0x53, 0x54]);
    eth[6..12].copy_from_slice(&MAC);
    eth[12..14].copy_from_slice(&[0x08, 0x00]);
    eth[14..].copy_from_slice(b"hello");
    eth
}

// Synthetic G1 key data: KDE index 1 with a distinct filler GTK, wrapped with
// WPA2_PTK's KEK and authenticated with its KCK.
const GROUP_REKEY_KEY: [u8; 16] = [0x57; 16];
const GROUP_REKEY_RSC: u64 = 0x43;

fn g1_frame(replay: u64, index: u8, key: &[u8; 16]) -> Vec<u8> {
    let mut plain = [0u8; 24];
    plain[..2].copy_from_slice(&[221, 22]);
    plain[2..6].copy_from_slice(&[0, 15, 172, 1]);
    plain[6] = index;
    plain[8..24].copy_from_slice(key);
    let mut wrapped = [0u8; 32];
    KekAes128::try_from(&WPA2_PTK[16..32])
        .unwrap()
        .wrap(&plain, &mut wrapped)
        .unwrap();
    let len = 99 + wrapped.len();
    let mut frame = vec![0u8; len];
    frame[..2].copy_from_slice(&[2, 3]);
    frame[2..4].copy_from_slice(&((len - 4) as u16).to_be_bytes());
    frame[4] = 2;
    frame[5..7].copy_from_slice(&0x1382u16.to_be_bytes());
    frame[7..9].copy_from_slice(&[0, 16]);
    frame[9..17].copy_from_slice(&replay.to_be_bytes());
    frame[65..73].copy_from_slice(&GROUP_REKEY_RSC.to_le_bytes());
    frame[97..99].copy_from_slice(&(wrapped.len() as u16).to_be_bytes());
    frame[99..].copy_from_slice(&wrapped);
    let mut mic = Hmac::<Sha1>::new_from_slice(&WPA2_PTK[..16]).unwrap();
    mic.update(&frame[..81]);
    mic.update(&[0; 16]);
    mic.update(&frame[97..]);
    frame[81..97].copy_from_slice(&mic.finalize().into_bytes()[..16]);
    frame
}

fn protected_eapol_rx(pn: u64, eapol: &[u8]) -> Vec<u8> {
    let mut mpdu = vec![0u8; 40 + eapol.len()];
    mpdu[0] = 0x08;
    mpdu[1] = 0x42;
    mpdu[4..10].copy_from_slice(&MAC);
    mpdu[10..16].copy_from_slice(&AP_BSSID);
    mpdu[16..22].copy_from_slice(&AP_BSSID);
    let mut iv = [0u8; 8];
    iv[0] = pn as u8;
    iv[1] = (pn >> 8) as u8;
    iv[3] = 0x20; // unicast, TID 0
    iv[4] = (pn >> 16) as u8;
    iv[5] = (pn >> 24) as u8;
    iv[6] = (pn >> 32) as u8;
    iv[7] = (pn >> 40) as u8;
    mpdu[24..32].copy_from_slice(&iv);
    mpdu[32..38].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    mpdu[38..40].copy_from_slice(&[0x88, 0x8e]);
    mpdu[40..].copy_from_slice(eapol);
    let mut rx = vec![0u8; 60 + mpdu.len().next_multiple_of(4)];
    rx[..2].copy_from_slice(&(mpdu.len() as u16).to_le_bytes());
    rx[2] = 0x01;
    rx[36] = 3 << 2; // FullMAC reports successful CCMP decryption.
    rx[37] = 0x20;
    rx[48] = 0x40;
    rx[49] = VIF;
    rx[50] = PEER;
    rx[60..60 + mpdu.len()].copy_from_slice(&mpdu);
    rx
}

fn assert_g2(frame: &[u8], replay: u64) {
    assert_eq!(frame.len(), 512);
    assert_eq!(u16::from_le_bytes([frame[4], frame[5]]), 99);
    assert_eq!(&frame[12..18], &AP_BSSID);
    assert_eq!(&frame[18..24], &MAC);
    assert_eq!(&frame[24..26], &[0x88, 0x8e]);
    let eapol = &frame[32..131];
    assert_eq!(&eapol[..7], &[2, 3, 0, 95, 2, 3, 2]);
    assert_eq!(&eapol[7..9], &[0, 0]);
    assert_eq!(&eapol[9..17], &replay.to_be_bytes());
    assert_eq!(&eapol[97..99], &[0, 0]);
}

#[test]
fn boots_u02c_and_initializes_management() {
    let state = Rc::new(RefCell::new(State::new()));
    let sim = Sim::new(state.clone());
    let mut stages = Vec::new();
    let (_, info) = ready_now(Radio::boot(sim, IDENTITY, images(), |stage| {
        stages.push(stage)
    }))
    .unwrap();

    assert_eq!(
        stages,
        [
            Stage::Cinit,
            Stage::Patch,
            Stage::Table,
            Stage::Calib,
            Stage::Start,
            Stage::Management,
        ]
    );
    assert_eq!(
        info,
        Info {
            mac: MAC,
            lmac: LMAC,
            features: FEATURES,
            max_stations: MAX_STATIONS,
            max_interfaces: MAX_INTERFACES,
            boot_status: Some(BOOT_STATUS),
            stale_rx: 0,
            stale_bytes: 0,
        }
    );

    let state = state.borrow();
    let mut uploads = state.uploads.iter();
    for (base, bytes, chunk) in [
        (CINIT_ADDR, CINIT, 1024),
        (PATCH_ADDR, PATCH, 512),
        (CALIB_ADDR, CALIB, 1024),
    ] {
        let mut offset = 0;
        while offset < bytes.len() {
            let (addr, data) = uploads.next().unwrap();
            let end = (offset + chunk).min(bytes.len());
            assert_eq!(*addr, base + offset as u32);
            assert_eq!(data, &bytes[offset..end]);
            offset = end;
        }
    }
    assert!(uploads.next().is_none());
    assert_eq!(state.uploads.len(), 109);

    assert_eq!(state.table_writes.len(), 54);
    for (index, (addr, value)) in state.table_writes.iter().enumerate() {
        let entry = &TABLE[index * 8..(index + 1) * 8];
        assert_eq!(*addr, word(entry));
        assert_eq!(*value, word(&entry[4..]));
    }

    assert_eq!(
        state.starts,
        [(CINIT_ADDR + 9, 4), (CALIB_ADDR + 9, 4), (FMAC_ADDR, 5),]
    );
    assert_eq!(
        &state.requests[state.requests.len() - 4..],
        &[0x7b, 0x73, 0, 4]
    );
    assert_eq!(state.delays.iter().filter(|&&ms| ms == 50).count(), 1);
}

#[test]
fn only_a_blank_mac_uses_the_board_fallback() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().mac = [0; 6];
    let (_, info) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
    assert_eq!(info.mac, [2, 1, 2, 3, 4, 5]);
    state.borrow_mut().mac = [0xff; 6];
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state))).err(),
        Some(Error::InvalidMac([0xff; 6]))
    );
}

#[test]
fn coexistence_configures_station_between_start_and_add_if() {
    let state = Rc::new(RefCell::new(State::new()));
    let (result, pending) = drive_until_ready(Radio::attach_with_coexistence(
        Sim::new(state.clone()).yielding(),
    ));
    assert!(pending > 0);
    let (mut radio, _) = result.unwrap();
    let (result, pending) = drive_until_ready(radio.scan(|_| {}));
    assert!(pending > 0);
    let station = result.unwrap();
    let sequence = [4, 0x7b, 0x73, 0, 4, 0x1400, 0x1402, 2, 0x65, 6, 0x1000];
    assert_eq!(state.borrow().requests, sequence);
    drive_until_ready(station.rescan(1, |_| {})).0.unwrap();
    assert_eq!(&state.borrow().requests[sequence.len()..], &[0x1000]);
    let before = state.borrow().requests.len();
    let mut radio = drive_until_ready(radio.restart()).0.unwrap();
    drive_until_ready(radio.scan(|_| {})).0.unwrap();
    assert_eq!(&state.borrow().requests[before..], &sequence);
}

#[test]
fn ordinary_attach_and_boot_never_configure_coexistence() {
    for boot in [false, true] {
        let state = Rc::new(RefCell::new(State::new()));
        let mut radio = if boot {
            boot_radio(&state)
        } else {
            ready_now(Radio::attach(Sim::new(state.clone()))).unwrap().0
        };
        let before = state.borrow().requests.len();
        let _ = ready_now(radio.scan(|_| {})).unwrap();
        let state = state.borrow();
        assert!(!state.requests[..before].contains(&0x65));
        assert_eq!(&state.requests[before..], &[0x1400, 0x1402, 2, 6, 0x1000]);
    }
}

#[test]
fn coexistence_failure_before_vif_closes_session() {
    for (malformed, expected) in [
        (true, Error::InvalidReply(0x66, 1)),
        (false, Error::Timeout(0x65)),
    ] {
        let state = Rc::new(RefCell::new(State::new()));
        let (mut radio, _) =
            ready_now(Radio::attach_with_coexistence(Sim::new(state.clone()))).unwrap();
        let before = state.borrow().requests.len();
        if malformed {
            state.borrow_mut().before_reply = Some((0x65, response(0x65, &[0])));
        } else {
            state.borrow_mut().drop_coex_reply = true;
        }
        assert_eq!(ready_now(radio.scan(|_| {})).map(|_| ()), Err(expected));
        assert_eq!(
            ready_now(radio.scan(|_| {})).map(|_| ()),
            Err(Error::SessionClosed)
        );
        assert_eq!(
            &state.borrow().requests[before..],
            &[0x1400, 0x1402, 2, 0x65]
        );
    }
}

#[test]
fn warm_attach_requires_a_version_and_never_uploads() {
    let state = Rc::new(RefCell::new(State::new()));
    let (_, info) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
    assert_eq!(info.boot_status, None);
    assert_eq!(info.stale_rx, 0);
    assert_eq!(info.lmac, LMAC);
    assert_eq!(state.borrow().requests, [4, 0x7b, 0x73, 0, 4]);
}

#[test]
fn warm_attach_ignores_interleaved_data() {
    for inline in [true, false] {
        for id in [4, 0x7b, 0x73, 0] {
            let state = Rc::new(RefCell::new(State::new()));
            inject_data(&state, id, inline, &data_frame(114));
            let (_, info) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
            assert_eq!(info.lmac, LMAC, "id={id:#x} inline={inline}");
            assert_eq!(state.borrow().requests, [4, 0x7b, 0x73, 0, 4]);
        }
    }
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().version_tail = Some(data_frame(114));
    let (_, info) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
    assert_eq!(info.lmac, LMAC);
    assert_eq!(state.borrow().requests, [4, 0x7b, 0x73, 0, 4]);
}

#[test]
fn attach_does_not_extend_the_reply_budget_or_accept_truncated_data() {
    for (frame, expected) in [
        (data_frame(114).repeat(250), Error::Timeout(0x7b)),
        (
            data_frame(114)[..60].to_vec(),
            Error::Frame(FrameError::InvalidLength(114)),
        ),
    ] {
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().before_reply = Some((0x7b, frame));
        assert_eq!(
            ready_now(Radio::attach(Sim::new(state.clone()))).err(),
            Some(expected)
        );
        assert_eq!(state.borrow().requests, [4, 0x7b]);
    }
}

#[test]
fn data_before_vif_is_rejected() {
    for inline in [true, false] {
        let state = Rc::new(RefCell::new(State::new()));
        inject_data(&state, 0x7b, inline, &data_frame(114));
        assert_eq!(
            ready_now(Radio::boot(
                Sim::new(state.clone()),
                IDENTITY,
                images(),
                |_| {}
            ))
            .err(),
            Some(Error::InvalidReply(0x7b, 174)),
            "cold boot inline={inline}"
        );
    }
    for id in [0x1400, 0x1402, 2, 6] {
        for inline in [true, false] {
            let state = open_state();
            let (mut radio, _) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
            inject_data(&state, id, inline, &data_frame(114));
            let result = ready_now(radio.scan(|_| {})).map(|_| ());
            assert_eq!(
                result,
                Err(Error::InvalidReply(id, 174)),
                "id={id:#x} inline={inline}"
            );
            assert_eq!(
                state.borrow().requests.last(),
                Some(&id),
                "id={id:#x} inline={inline}"
            );
        }
    }
}

#[test]
fn attach_rejects_wrong_confirmation_length() {
    for len in [1usize, 3] {
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().before_reply = Some((0x7b, response(0x7b, &vec![0; len])));
        assert_eq!(
            ready_now(Radio::attach(Sim::new(state.clone()))).err(),
            Some(Error::InvalidReply(0x7c, len))
        );
        assert_eq!(state.borrow().requests, [4, 0x7b]);
    }
}

#[test]
fn attach_times_out_waiting_for_first_version() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().drop_version_reply = Some(0);
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state.clone()))).err(),
        Some(Error::VersionTimeout(VersionStage::Attach))
    );
    let state = state.borrow();
    assert_eq!(state.requests, [4]);
    assert!(state.uploads.is_empty());
    assert!(state.starts.is_empty());
}

#[test]
fn attach_times_out_waiting_for_version_after_management_reset() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().drop_version_reply = Some(1);
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state.clone()))).err(),
        Some(Error::VersionTimeout(VersionStage::AfterManagementReset))
    );
    assert_eq!(state.borrow().requests, [4, 0x7b, 0x73, 0, 4]);
}

#[test]
fn warm_attach_discards_stale_scan_and_version() {
    let state = Rc::new(RefCell::new(State::new()));
    let mut stale_scan = message(0x1009, &[]);
    for _ in 0..23 {
        stale_scan.extend(message(0x1004, &scan_result(WPA2_SSID, false)));
    }
    stale_scan.extend(message(0x1001, &[VIF, 0, 0]));
    stale_scan.resize(42 * 512, 0);

    let mut stale_version = version();
    stale_version[..4].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    state
        .borrow_mut()
        .replies
        .extend([stale_scan, Vec::new(), response(4, &stale_version)]);

    let (_, info) = ready_now(Radio::attach(Sim::new(state.clone()))).unwrap();
    assert_eq!(info.boot_status, None);
    assert_eq!(info.lmac, LMAC);
    assert_eq!(info.stale_rx, 2);
    assert_eq!(
        info.stale_bytes,
        42 * 512 + response(4, &stale_version).len()
    );
    assert_eq!(state.borrow().requests, [4, 0x7b, 0x73, 0, 4]);
    assert!(state.borrow().replies.is_empty());
}

#[test]
fn attach_rejects_zero_lmac_version_after_reset_without_uploads() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().zero_lmac_version_after_reset = true;
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state.clone()))).err(),
        Some(Error::InvalidReply(5, 28))
    );
    let state = state.borrow();
    assert_eq!(state.requests, [4, 0x7b, 0x73, 0, 4]);
    assert!(state.uploads.is_empty());
    assert!(state.starts.is_empty());
}

#[test]
fn failed_drain_reports_complete_aggregates_and_never_sends_version() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().replies.push_back(vec![0; 512]);
    state.borrow_mut().fail_receive = true;
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state.clone()))).err(),
        Some(Error::Drain {
            stale_rx: 1,
            stale_bytes: 512,
            source: ()
        })
    );
    assert!(state.borrow().requests.is_empty());
}

#[test]
fn warm_attach_rejects_persistent_stale_rx_without_requests() {
    let state = Rc::new(RefCell::new(State::new()));
    for _ in 0..32 {
        state
            .borrow_mut()
            .replies
            .push_back(message(0x1004, &scan_result(WPA2_SSID, false)));
    }
    assert_eq!(
        ready_now(Radio::attach(Sim::new(state.clone()))).err(),
        Some(Error::RxNotIdle)
    );
    assert!(state.borrow().requests.is_empty());
}

#[test]
fn rejects_corrupted_firmware_digest() {
    let mut cinit = CINIT.to_vec();
    cinit[0] ^= 1;
    assert_eq!(
        U02c::new(&cinit, PATCH, TABLE, CALIB).err(),
        Some(ImageError::Digest)
    );
}

#[test]
fn rejects_mismatched_identity_without_transport() {
    for identity in [
        Identity {
            chip_word: 0x6703_8818,
            sub_word: 0x8819_0002,
        },
        Identity {
            chip_word: 0x6703_8819,
            sub_word: 0x8819_0001,
        },
    ] {
        let state = Rc::new(RefCell::new(State::new()));
        let mut stages = Vec::new();
        let result = ready_now(Radio::boot(
            Sim::new(state.clone()),
            identity,
            images(),
            |stage| stages.push(stage),
        ))
        .map(|_| ());
        assert_eq!(result, Err(Error::Unsupported(identity)));
        assert!(stages.is_empty());
        let state = state.borrow();
        assert!(state.requests.is_empty());
        assert!(state.delays.is_empty());
    }
}

#[test]
fn rejects_existing_patch_without_writes() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().patch_word = PATCH_PRESENT;
    let mut stages = Vec::new();
    let result = ready_now(Radio::boot(
        Sim::new(state.clone()),
        IDENTITY,
        images(),
        |stage| stages.push(stage),
    ))
    .map(|_| ());

    assert_eq!(result, Err(Error::PatchPresent));
    assert!(stages.is_empty());
    let state = state.borrow();
    assert_eq!(state.reads, [PATCH_ADDR]);
    assert!(state.uploads.is_empty());
    assert!(state.starts.is_empty());
}

const PREFLIGHT_READS: [u32; 5] = [
    IDENTITY_CHIP,
    IDENTITY_SUB,
    PATCH_ADDR,
    CHIP_FLAGS,
    COMBO_WORD,
];

fn run_preflight(state: &Rc<RefCell<State>>) -> (Result<u32, Error<()>>, usize) {
    drive_until_ready(Radio::preflight_combo(Sim::new(state.clone()).yielding()))
}

fn assert_preflight_io(state: &State, reads: &[u32]) {
    assert_eq!(state.requests, vec![0x400; reads.len()]);
    assert_eq!(state.reads.as_slice(), reads);
    assert!(state.uploads.is_empty());
    assert!(state.table_writes.is_empty());
    assert!(state.starts.is_empty());
}

#[test]
fn preflight_combo_stops_after_mismatched_identity() {
    for identity in [
        Identity {
            chip_word: 0x6703_8818,
            sub_word: 0x8819_0002,
        },
        Identity {
            chip_word: 0x6703_8819,
            sub_word: 0x8819_0001,
        },
    ] {
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().identity = identity;
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Err(Error::Unsupported(identity)));
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..2]);
    }
}

#[test]
fn preflight_combo_reads_in_order_and_returns_raw_word() {
    for value in [0, 0x1234_5679, PATCH_ADDR] {
        let state = Rc::new(RefCell::new(State::new()));
        {
            let mut state = state.borrow_mut();
            state.chip_flags = 0xffff_0fff;
            state.combo_word = value;
        }
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Ok(value));
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS);
    }
}

#[test]
fn preflight_combo_stops_on_existing_patch() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().patch_word = PATCH_PRESENT;
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Err(Error::PatchPresent));
    assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..3]);
}

#[test]
fn preflight_combo_rejects_started_cinit() {
    for flags in [1u32 << 12, 1u32 << 13, (1u32 << 12) | (1u32 << 13)] {
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().chip_flags = flags;
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Err(Error::CinitStarted(flags)));
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..4]);
    }
}

#[test]
fn preflight_combo_rejects_bad_read_echo_without_retry() {
    for index in 0..PREFLIGHT_READS.len() {
        let target = PREFLIGHT_READS[index];
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().wrong_echo = Some((target, target + 4));
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Err(Error::Readback(target)), "target={target:#x}");
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..=index]);
    }
}

#[test]
fn preflight_combo_rejects_stale_same_aggregate_tail() {
    for index in 0..PREFLIGHT_READS.len() {
        let target = PREFLIGHT_READS[index];
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().read_tail = Some((target, response(0x400, &[0; 8])));
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Err(Error::RxNotIdle), "target={target:#x}");
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..=index]);
    }
}

#[test]
fn preflight_combo_timeout_does_not_retry_or_write() {
    for index in 0..PREFLIGHT_READS.len() {
        let target = PREFLIGHT_READS[index];
        let state = Rc::new(RefCell::new(State::new()));
        state.borrow_mut().drop_read_reply = Some(target);
        let (result, pending) = run_preflight(&state);
        assert!(pending > 0);
        assert_eq!(result, Err(Error::Timeout(0x400)), "target={target:#x}");
        assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..=index]);
    }
}

#[test]
fn preflight_combo_rejects_nonzero_tail_and_accepts_zero_padding() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().read_tail = Some((IDENTITY_CHIP, vec![0, 0, 1]));
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Err(Error::RxNotIdle));
    assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..1]);

    let state = Rc::new(RefCell::new(State::new()));
    {
        let mut state = state.borrow_mut();
        state.read_tail = Some((IDENTITY_CHIP, vec![0; 488]));
        state.combo_word = PATTERN;
    }
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Ok(PATTERN));
    assert_preflight_io(&state.borrow(), &PREFLIGHT_READS);
}

#[test]
fn preflight_combo_transport_failure_does_not_retry_or_write() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().fail_send = true;
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Err(Error::Transport(())));
    assert_preflight_io(&state.borrow(), &[]);

    let state = Rc::new(RefCell::new(State::new()));
    {
        let mut sim = state.borrow_mut();
        sim.drop_read_reply = Some(IDENTITY_CHIP);
        sim.fail_receive = true;
    }
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Err(Error::Transport(())));
    assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..1]);
}

#[test]
fn preflight_combo_rejects_control_frame_before_read_reply() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().reply_prefix = Some((0x400, message(68, &[])));
    let (result, pending) = run_preflight(&state);
    assert!(pending > 0);
    assert_eq!(result, Err(Error::Frame(FrameError::UnexpectedId(68))));
    assert_preflight_io(&state.borrow(), &PREFLIGHT_READS[..1]);
}

#[test]
fn write_error_aborts_boot() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().fail_upload = Some((CINIT_ADDR + 1024, 7));
    let mut stages = Vec::new();
    let result = ready_now(Radio::boot(
        Sim::new(state.clone()),
        IDENTITY,
        images(),
        |stage| stages.push(stage),
    ))
    .map(|_| ());

    assert_eq!(result, Err(Error::Write(CINIT_ADDR + 1024, 7)));
    assert_eq!(stages, [Stage::Cinit]);
    let state = state.borrow();
    assert_eq!(state.uploads.len(), 2);
    assert!(state.starts.is_empty());
}

#[test]
fn flag_poll_timeout_stops_boot() {
    let state = Rc::new(RefCell::new(State::new()));
    state.borrow_mut().complete = false;
    let mut stages = Vec::new();
    let result = ready_now(Radio::boot(
        Sim::new(state.clone()),
        IDENTITY,
        images(),
        |stage| stages.push(stage),
    ))
    .map(|_| ());

    assert_eq!(result, Err(Error::NotReady(CHIP_FLAGS)));
    assert_eq!(stages, [Stage::Cinit]);
    let state = state.borrow();
    assert_eq!(state.uploads.len(), 19);
    assert_eq!(state.starts, [(CINIT_ADDR + 9, 4)]);
    assert_eq!(
        state
            .reads
            .iter()
            .filter(|&&addr| addr == CHIP_FLAGS)
            .count(),
        101
    );
    assert_eq!(state.delays.iter().filter(|&&ms| ms == 5).count(), 100);
}

#[test]
fn scan_parses_aggregate_larger_than_4096_bytes() {
    const COUNT: usize = 64;
    let state = Rc::new(RefCell::new(State::new()));
    for _ in 0..COUNT {
        state
            .borrow_mut()
            .scan_results
            .push(scan_result(WPA2_SSID, false));
    }
    let aggregate = message(0x1009, &[]).len()
        + COUNT * message(0x1004, &scan_result(WPA2_SSID, false)).len()
        + message(0x1001, &[VIF, 0, 0]).len();
    assert!(aggregate > 4096);

    let mut radio = boot_radio(&state);
    let mut found: Vec<AccessPoint> = Vec::new();
    let _station = ready_now(radio.scan(|ap| found.push(ap))).unwrap();
    assert_eq!(found.len(), COUNT);
    assert!(found.iter().all(|ap| ap.ssid() == WPA2_SSID));
    assert!(state.borrow().replies.is_empty());
}

#[test]
fn rescan_reuses_the_vif_and_finds_a_wpa2_ap_for_connection() {
    const RESCAN_DELAY_MS: u32 = 250;
    let state = Rc::new(RefCell::new(State::new()));
    let mut radio = boot_radio(&state);
    let boot_len = state.borrow().requests.len();
    let mut found: Vec<AccessPoint> = Vec::new();
    let station = ready_now(radio.scan(|ap| found.push(ap))).unwrap();
    assert!(found.is_empty());
    let scan_len = state.borrow().requests.len();
    assert_eq!(
        &state.borrow().requests[boot_len..],
        &[0x1400, 0x1402, 2, 6, 0x1000]
    );
    let first_scan = state.borrow().scan.clone().unwrap();

    {
        let mut state = state.borrow_mut();
        state.scan_results.push(scan_result(WPA2_SSID, true));
        state.handshake = wpa2_handshake();
        state.delays.clear();
    }
    let station = ready_now(station.rescan(RESCAN_DELAY_MS, |ap| found.push(ap))).unwrap();
    assert_eq!(found.len(), 1);
    let ap = found[0];
    assert_eq!(ap.ssid(), WPA2_SSID);
    assert_eq!(ap.bssid(), AP_BSSID);
    assert_eq!(ap.frequency(), AP_FREQ);
    assert_eq!(ap.rssi(), AP_RSSI);
    assert!(ap.supports_wpa2_psk());
    {
        let state = state.borrow();
        assert_eq!(&state.requests[scan_len..], &[0x1000]);
        assert_eq!(state.scan.as_deref(), Some(first_scan.as_slice()));
        assert_eq!(state.delays, [RESCAN_DELAY_MS, 1]);
    }

    let assoc = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).unwrap();
    assert_eq!(assoc.mac(), MAC);
    assert_eq!(assoc.state(), StationState::Associated);
    assert_eq!(state.borrow().connect.as_ref().unwrap()[61], VIF);
}

#[test]
fn buffered_rescan_delays_only_after_successful_submission() {
    for fail in [false, true] {
        let state = open_state();
        let mut radio = boot_radio(&state);
        let station = ready_now(radio.scan(|_| {})).unwrap();
        state.borrow_mut().delays.clear();
        state.borrow_mut().fail_send = fail;
        let mut found = 0;
        let result = ready_now(station.rescan_buffered(500, |_| found += 1)).map(|_| ());
        if fail {
            assert_eq!(result, Err(Error::Transport(())));
            assert!(state.borrow().delays.is_empty());
            assert_eq!(found, 0);
        } else {
            assert_eq!(result, Ok(()));
            assert_eq!(state.borrow().delays, [500, 1]);
            assert_eq!(found, 1);
        }
    }
}

#[test]
fn failed_rescan_reports_status_without_reconfiguring() {
    const RESCAN_DELAY_MS: u32 = 250;
    let state = Rc::new(RefCell::new(State::new()));
    let mut radio = boot_radio(&state);
    let station = ready_now(radio.scan(|_| {})).unwrap();
    let scan_len = state.borrow().requests.len();
    state.borrow_mut().delays.clear();
    state.borrow_mut().scan_status = 1;

    let mut found: Vec<AccessPoint> = Vec::new();
    let result = ready_now(station.rescan(RESCAN_DELAY_MS, |ap| found.push(ap))).map(|_| ());
    assert_eq!(result, Err(Error::Rejected(0x1001, 1)));
    assert!(found.is_empty());
    let state = state.borrow();
    assert_eq!(&state.requests[scan_len..], &[0x1000]);
    assert_eq!(state.delays, [RESCAN_DELAY_MS, 1]);
}

#[test]
fn idle_data_polling_backs_off_until_rx_tx_or_control() {
    let state = open_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_open(&mut radio);
    let mut out = [0; 1514];
    for action in 0..3 {
        state.borrow_mut().delays.clear();
        for _ in 0..17 {
            assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
        }
        assert_eq!(&state.borrow().delays[..16], &[1; 16]);
        assert_eq!(state.borrow().delays[16], 4);
        match action {
            0 => {
                state.borrow_mut().replies.push_back(data_frame(114));
                assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
            }
            1 => {
                state.borrow_mut().credits = 3;
                assert_eq!(ready_now(assoc.transmit(&uplink_frame())), Ok(true));
            }
            _ => {
                ready_now(assoc.disconnect()).unwrap();
                assert_eq!(state.borrow().delays.last(), Some(&1));
                break;
            }
        }
    }
}

#[test]
fn scans_connects_open_and_handles_credits_and_disconnect() {
    let state = open_state();
    let mut radio = boot_radio(&state);
    let (station, ap) = scan_one(&mut radio);

    assert_eq!(ap.ssid(), b"OpenLab");
    assert_eq!(ap.bssid(), AP_BSSID);
    assert_eq!(ap.frequency(), AP_FREQ);
    assert_eq!(ap.rssi(), AP_RSSI);
    assert!(ap.is_open());
    {
        let state = state.borrow();
        let domain = state.domain.as_deref().unwrap();
        let scan = state.scan.as_deref().unwrap();
        assert_no_ir(domain);
        assert_no_ir(scan);
        assert_eq!(domain[252], 11);
        assert!(scan[352..358].iter().all(|&b| b == 0xff));
        assert_eq!(scan[366], VIF);
        assert_eq!(scan[367], 11);
    }

    let mut assoc = ready_now(station.connect_open(&ap)).unwrap();
    assert_eq!(assoc.mac(), MAC);
    assert_eq!(assoc.state(), StationState::Associated);
    {
        let state = state.borrow();
        let req = state.connect.as_ref().unwrap();
        assert_eq!(req[0], 7);
        assert_eq!(&req[1..8], b"OpenLab");
        assert_eq!(&req[34..40], &AP_BSSID);
        assert_eq!(u16::from_le_bytes([req[40], req[41]]), AP_FREQ);
        assert_eq!(req[48], 4);
        assert_eq!(&req[52..54], &[0x88, 0x8e]);
        assert_eq!(req[61], VIF);
    }

    let eth = uplink_frame();

    state.borrow_mut().credits = 0;
    assert_eq!(ready_now(assoc.transmit(&eth)), Ok(false));
    assert!(state.borrow().data_frames.is_empty());

    state.borrow_mut().credits = 3;
    assert_eq!(ready_now(assoc.transmit(&eth)), Ok(true));
    {
        let state = state.borrow();
        assert_eq!(state.data_frames.len(), 1);
        let frame = &state.data_frames[0];
        assert_eq!(frame.len(), 512);
        assert_eq!(u16::from_le_bytes([frame[0], frame[1]]), 33);
        assert_eq!(frame[2], 1);
        assert_eq!(u16::from_le_bytes([frame[4], frame[5]]), 5);
        assert_eq!(&frame[12..26], &eth[..14]);
        assert_eq!(&frame[26..30], &[1, 0xff, VIF, PEER]);
        assert_eq!(&frame[32..37], b"hello");
        assert!(frame[37..].iter().all(|&b| b == 0));
    }

    state
        .borrow_mut()
        .replies
        .push_back(message(0x1805, &8u16.to_le_bytes()));
    let mut out = [0u8; 1514];
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::Disconnected(8))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(
        ready_now(assoc.transmit(&eth)).map(|_| ()),
        Err(Error::SessionClosed)
    );
}

#[test]
fn wpa2_fixed_handshake_installs_keys_then_opens_port() {
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let (station, ap) = scan_one(&mut radio);

    assert_eq!(ap.ssid(), WPA2_SSID);
    assert!(ap.supports_wpa2_psk());
    let assoc = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).unwrap();
    assert_eq!(assoc.mac(), MAC);
    assert_eq!(assoc.state(), StationState::Associated);

    let state = state.borrow();
    assert_eq!(state.disconnects, 0);
    assert_eq!(
        &state.requests[state.requests.len() - 4..],
        &[0x1800, 0x24, 0x24, 0x1404]
    );
    let connect = state.connect.as_ref().unwrap();
    assert_eq!(&connect[48..56], &[9, 0, 0, 0, 0x88, 0x8e, 22, 0]);
    assert_eq!(&connect[64..86], &state.data_frames[0][131..153]);
    assert_eq!(state.keys.len(), 2);
    let pairwise = &state.keys[0];
    assert_eq!(pairwise[0], 0);
    assert_eq!(pairwise[1], PEER);
    assert_eq!(pairwise[4], 16);
    assert_eq!(&pairwise[8..24], &WPA2_PTK[32..]);
    assert_eq!(pairwise[40], 2);
    assert_eq!(pairwise[41], VIF);
    assert_eq!(pairwise[43], 1);
    let group = &state.keys[1];
    assert_eq!(group[0], 2);
    assert_eq!(group[1], 0xff);
    assert_eq!(group[4], 16);
    assert_eq!(&group[8..24], &WPA2_GTK);
    assert_eq!(group[40], 2);
    assert_eq!(group[41], VIF);
    assert_eq!(group[43], 0);
    assert_eq!(state.ports, vec![vec![PEER, 1]]);

    assert_eq!(state.data_frames.len(), 2);
    for (frame, len, info) in [
        (&state.data_frames[0], 121u16, [1, 0x0a]),
        (&state.data_frames[1], 99, [3, 0x0a]),
    ] {
        assert_eq!(frame.len(), 512);
        assert_eq!(u16::from_le_bytes([frame[4], frame[5]]), len);
        assert_eq!(&frame[12..18], &AP_BSSID);
        assert_eq!(&frame[18..24], &MAC);
        assert_eq!(&frame[24..26], &[0x88, 0x8e]);
        assert_eq!(&frame[32..34], &[2, 3]);
        assert_eq!(&frame[37..39], &info);
    }
}

#[test]
fn wpa2_connect_ignores_scan_notifications_and_still_detects_disconnect() {
    let state = wpa2_state();
    {
        let mut state = state.borrow_mut();
        state.connect_mid = scan_notification();
        state.handshake.insert(1, scan_notification());
        state.handshake.push(scan_notification()); // queued before MM_KEY_ADD_CFM
    }
    let mut radio = boot_radio(&state);
    let (station, ap) = scan_one(&mut radio);
    state.borrow_mut().replies.push_back(scan_notification()); // before SM_CONNECT_CFM

    let mut assoc = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).unwrap();
    assert_eq!(assoc.mac(), MAC);
    assert_eq!(assoc.state(), StationState::Associated);
    {
        let state = state.borrow();
        assert_eq!(state.disconnects, 0);
        assert_eq!(state.keys.len(), 2);
        assert_eq!(state.ports, vec![vec![PEER, 1]]);
        assert_eq!(
            &state.requests[state.requests.len() - 4..],
            &[0x1800, 0x24, 0x24, 0x1404]
        );
    }

    state.borrow_mut().replies.push_back(scan_notification());
    let mut out = [0u8; 1514];
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    assert_eq!(assoc.state(), StationState::Associated);

    state
        .borrow_mut()
        .replies
        .push_back(message(0x1805, &8u16.to_le_bytes()));
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::Disconnected(8))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
}

#[test]
fn interleaved_data_is_tolerated_after_vif_exists() {
    for id in [0x1000, 0x1800, 0x24, 0x1404, 0x1803] {
        for inline in [true, false] {
            let state = wpa2_state();
            let mut radio = boot_radio(&state);
            let boot_len = state.borrow().requests.len();
            let noise = data_frame(252);
            inject_data(&state, id, inline, &noise);
            {
                let mut state = state.borrow_mut();
                state.handshake.insert(1, noise.clone());
                state.handshake.push(noise.clone());
                state.connect_mid = noise;
            }
            let (station, ap) = scan_one(&mut radio);
            assert_eq!(ap.ssid(), WPA2_SSID, "id={id:#x} inline={inline}");
            let scan_len = state.borrow().requests.len();
            assert_eq!(
                &state.borrow().requests[boot_len..scan_len],
                &[0x1400, 0x1402, 2, 6, 0x1000],
                "id={id:#x} inline={inline}"
            );
            let assoc = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).unwrap();
            assert_eq!(
                assoc.state(),
                StationState::Associated,
                "id={id:#x} inline={inline}"
            );
            {
                let state = state.borrow();
                assert_eq!(
                    &state.requests[scan_len..],
                    &[0x1800, 0x24, 0x24, 0x1404],
                    "id={id:#x} inline={inline}"
                );
                assert_eq!(state.keys.len(), 2, "id={id:#x} inline={inline}");
                assert_eq!(state.ports, vec![vec![PEER, 1]]);
                assert_eq!(state.data_frames.len(), 2);
                assert_eq!(state.disconnects, 0);
                assert!(state.replies.is_empty(), "id={id:#x} inline={inline}");
            }
            if id == 0x1803 {
                let before = state.borrow().requests.len();
                assert_eq!(ready_now(assoc.disconnect()), Ok(()));
                let state = state.borrow();
                assert_eq!(&state.requests[before..], &[0x1803]);
                assert_eq!(state.disconnects, 1);
                assert!(state.replies.is_empty());
            }
        }
    }
}

#[test]
fn interleaved_data_does_not_mask_request_errors() {
    let noise = data_frame(252);
    let prefix = |tail: &[u8]| [noise.as_slice(), tail].concat();
    let cases: [(u16, Vec<u8>, Error<()>); 6] = [
        (
            0x1800,
            prefix(&message(0x1234, &[])),
            Error::Frame(FrameError::UnexpectedId(0x1234)),
        ),
        (
            0x1800,
            prefix(&message(0x1801, &[0, 0])),
            Error::InvalidReply(0x1801, 2),
        ),
        (
            0x1800,
            prefix(&message(0x1805, &8u16.to_le_bytes())),
            Error::Disconnected(8),
        ),
        (
            0x24,
            prefix(&message(0x43, &[VIF])),
            Error::ConnectionLost(VIF),
        ),
        (
            0x1800,
            data_frame(114)[..60].to_vec(),
            Error::Frame(FrameError::InvalidLength(114)),
        ),
        (0x1800, noise.repeat(250), Error::Timeout(0x1800)),
    ];
    for (id, frame, expected) in cases {
        let state = wpa2_state();
        let mut radio = boot_radio(&state);
        let (station, ap) = scan_one(&mut radio);
        state.borrow_mut().before_reply = Some((id, frame));
        let result = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).map(|_| ());
        assert_eq!(result, Err(expected), "id={id:#x}");
        let state = state.borrow();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|&&request| request == 0x1800)
                .count(),
            1,
            "id={id:#x}"
        );
        assert_eq!(state.disconnects, 0, "id={id:#x}");
        let key_failure = id == 0x24;
        assert_eq!(
            state.keys.len(),
            if key_failure { 1 } else { 0 },
            "id={id:#x}"
        );
        assert!(state.ports.is_empty(), "id={id:#x}");
        assert_eq!(
            state.data_frames.len(),
            if key_failure { 2 } else { 0 },
            "id={id:#x}"
        );
    }
}

#[test]
fn wpa2_key_install_failure_never_opens_port() {
    for at in 0..2usize {
        let state = wpa2_state();
        state.borrow_mut().fail_key = Some((at, 7));
        let mut radio = boot_radio(&state);
        let (station, ap) = scan_one(&mut radio);
        let result = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).map(|_| ());
        assert_eq!(result, Err(Error::Rejected(0x25, 7)));

        let state = state.borrow();
        assert_eq!(state.disconnects, 1);
        assert_eq!(state.keys.len(), at + 1);
        assert!(state.ports.is_empty());
        assert!(!state.requests.contains(&0x1404));
        assert_eq!(state.data_frames.len(), 2);
    }
}

#[test]
fn wpa2_malformed_key_reply_never_opens_port() {
    for len in [1usize, 4] {
        let state = wpa2_state();
        state.borrow_mut().key_reply_len = len;
        let mut radio = boot_radio(&state);
        let (station, ap) = scan_one(&mut radio);
        let result = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).map(|_| ());
        assert_eq!(result, Err(Error::InvalidReply(0x25, len)));

        let state = state.borrow();
        assert_eq!(state.disconnects, 1);
        assert_eq!(state.keys.len(), 1);
        assert!(state.ports.is_empty());
        assert!(!state.requests.contains(&0x1404));
        assert_eq!(state.data_frames.len(), 2);
    }
}

#[test]
fn wpa2_disconnect_during_handshake_does_not_disconnect_again() {
    let state = wpa2_state();
    state.borrow_mut().handshake = vec![message(0x1805, &8u16.to_le_bytes())];
    let mut radio = boot_radio(&state);
    let (station, ap) = scan_one(&mut radio);
    let result = ready_now(station.connect_wpa2(&ap, &WPA2_PMK, &WPA2_SNONCE)).map(|_| ());
    assert_eq!(result, Err(Error::Disconnected(8)));

    let state = state.borrow();
    assert_eq!(state.disconnects, 0);
    assert!(state.ports.is_empty());
}

// Synthetic fixed M1/M3/PTK vectors only; no real AP or credentials.
#[test]
fn wpa2_associated_late_notifications_connection_lost_and_restart() {
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_wpa2(&mut radio);
    assert_eq!(assoc.state(), StationState::Associated);

    let mut out = [0u8; 1514];
    state.borrow_mut().replies.push_back(message(0x1009, &[]));
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    state
        .borrow_mut()
        .replies
        .push_back(message(0x140b, &[PEER, 0, 1]));
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    assert_eq!(assoc.state(), StationState::Associated);

    let (uploads, starts) = {
        let state = state.borrow();
        (state.uploads.len(), state.starts.len())
    };
    let mut stale_version = version();
    stale_version[..4].fill(0);
    stale_version[26] = 0;
    let stale_cfm = response(4, &stale_version);
    // Leave an unconsumed tail in this aggregate plus one old FIFO aggregate.
    let mut lost = message(0x43, &[VIF]);
    lost.extend_from_slice(&stale_cfm);
    state.borrow_mut().replies.push_back(lost);
    state.borrow_mut().replies.push_back(stale_cfm);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::ConnectionLost(VIF))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(
        ready_now(assoc.transmit(&[0u8; 14])).map(|_| ()),
        Err(Error::SessionClosed)
    );

    state.borrow_mut().handshake = wpa2_handshake();
    let mut radio = ready_now(radio.restart()).unwrap();
    let assoc = connect_wpa2(&mut radio);
    assert_eq!(assoc.state(), StationState::Associated);
    assert_eq!(assoc.mac(), MAC);
    {
        let state = state.borrow();
        assert_eq!(state.keys.len(), 4);
        assert_eq!(state.ports, vec![vec![PEER, 1], vec![PEER, 1]]);
        assert_eq!(state.uploads.len(), uploads);
        assert_eq!(state.starts.len(), starts);
        assert_eq!(state.disconnects, 0);
    }
    assert_eq!(ready_now(assoc.disconnect()), Ok(()));
    let state = state.borrow();
    assert_eq!(state.disconnects, 1);
    assert_eq!(state.requests.last(), Some(&0x1803));
}

// Synthetic fixed M1/M3/PTK vectors only; repeated normal and loss disconnects.
#[test]
fn wpa2_repeated_connect_alternating_disconnected_and_connection_lost() {
    const LOSSES: usize = 32;
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let (uploads, starts) = {
        let state = state.borrow();
        (state.uploads.len(), state.starts.len())
    };
    let mut out = [0u8; 1514];
    for round in 0..LOSSES {
        state.borrow_mut().handshake = wpa2_handshake();
        let mut assoc = connect_wpa2(&mut radio);
        assert_eq!(assoc.state(), StationState::Associated);
        assert_eq!(state.borrow().ports.len(), round + 1);

        let error: Error<()> = if round % 2 == 0 {
            state
                .borrow_mut()
                .replies
                .push_back(message(0x1805, &8u16.to_le_bytes()));
            Error::Disconnected(8)
        } else {
            state.borrow_mut().replies.push_back(message(0x43, &[VIF]));
            Error::ConnectionLost(VIF)
        };
        assert_eq!(ready_now(assoc.receive(&mut out)).map(|_| ()), Err(error));
        assert_eq!(assoc.state(), StationState::Disconnected);
        assert_eq!(
            ready_now(assoc.receive(&mut out)).map(|_| ()),
            Err(Error::SessionClosed)
        );
        assert_eq!(
            ready_now(assoc.transmit(&[0u8; 14])).map(|_| ()),
            Err(Error::SessionClosed)
        );
        radio = ready_now(radio.restart()).unwrap();
    }

    state.borrow_mut().handshake = wpa2_handshake();
    let assoc = connect_wpa2(&mut radio);
    assert_eq!(assoc.state(), StationState::Associated);
    let state = state.borrow();
    assert_eq!(state.keys.len(), 2 * (LOSSES + 1));
    assert_eq!(state.ports.len(), LOSSES + 1);
    assert_eq!(state.uploads.len(), uploads);
    assert_eq!(state.starts.len(), starts);
    assert_eq!(state.disconnects, 0);
}

#[test]
fn restart_rejects_persistent_old_queue_without_new_requests() {
    let state = Rc::new(RefCell::new(State::new()));
    let radio = boot_radio(&state);
    for _ in 0..32 {
        state
            .borrow_mut()
            .replies
            .push_back(message(0x1004, &scan_result(WPA2_SSID, false)));
    }
    let before = state.borrow().requests.len();
    assert_eq!(ready_now(radio.restart()).err(), Some(Error::RxNotIdle));
    assert_eq!(state.borrow().requests.len(), before);
}

#[test]
fn rx_truncated_aggregate_closes_associated_session() {
    let state = open_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_open(&mut radio);
    assert_eq!(assoc.state(), StationState::Associated);

    let mut aggregate = scan_notification();
    // Declared 64-byte data frame with only its four-byte header present.
    aggregate.extend_from_slice(&[0x40, 0, 0x01, 0]);
    state.borrow_mut().replies.push_back(aggregate);

    let mut out = [0u8; 1514];
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    assert_eq!(assoc.state(), StationState::Associated);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::Frame(FrameError::InvalidLength(64)))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(
        ready_now(assoc.transmit(&[0u8; 14])).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
}

#[test]
fn tx_send_failure_preserves_transport_error_and_closes_session() {
    let state = open_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_open(&mut radio);

    let eth = uplink_frame();
    state.borrow_mut().fail_send = true;
    assert_eq!(
        ready_now(assoc.transmit(&eth)).map(|_| ()),
        Err(Error::Transport(()))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    assert!(state.borrow().data_frames.is_empty());
    let mut out = [0u8; 1514];
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(
        ready_now(assoc.transmit(&eth)).map(|_| ()),
        Err(Error::SessionClosed)
    );
}

#[test]
fn rejects_encrypted_access_point() {
    let state = Rc::new(RefCell::new(State::new()));
    state
        .borrow_mut()
        .scan_results
        .push(scan_result(b"LockedLab", true));
    let mut radio = boot_radio(&state);
    let (station, ap) = scan_one(&mut radio);

    assert_eq!(ap.ssid(), b"LockedLab");
    assert!(!ap.is_open());
    let result = ready_now(station.connect_open(&ap)).map(|_| ());
    assert_eq!(result, Err(Error::InvalidNetwork));
    let state = state.borrow();
    assert!(state.connect.is_none());
    assert!(!state.requests.contains(&0x1800));
}

const ARP_PEER_MAC: [u8; 6] = [0x02, 0x60, 0x61, 0x62, 0x63, 0x64];
const ARP_LOCAL_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);
const ARP_PEER_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);

fn arp_request_payload() -> [u8; 28] {
    let mut arp = [0u8; 28];
    arp[0..2].copy_from_slice(&[0x00, 0x01]);
    arp[2..4].copy_from_slice(&[0x08, 0x00]);
    arp[4] = 6;
    arp[5] = 4;
    arp[6..8].copy_from_slice(&[0x00, 0x01]);
    arp[8..14].copy_from_slice(&ARP_PEER_MAC);
    arp[14..18].copy_from_slice(&ARP_PEER_IP.octets());
    arp[24..28].copy_from_slice(&ARP_LOCAL_IP.octets());
    arp
}

fn arp_request_reply_with_stack(
    assoc: &mut Association<'_, Sim>,
    state: &Rc<RefCell<State>>,
    rx: Vec<u8>,
    dst: [u8; 6],
) {
    state.borrow_mut().replies.push_back(rx);
    let mut eth = [0u8; 1514];
    let n = ready_now(assoc.receive(&mut eth)).unwrap().unwrap();
    assert_eq!(n, 42);
    assert_eq!(&eth[..6], &dst);
    assert_eq!(&eth[6..12], &ARP_PEER_MAC);
    assert_eq!(&eth[12..14], &[0x08, 0x06]);

    let mut buffers = Buffers::new();
    let mut slots = Slots::new();
    let mut stack = Stack::new(
        MAC,
        1,
        Instant::from_millis(0),
        Config::Static {
            address: Ipv4Cidr::new(ARP_LOCAL_IP, 24),
            gateway: None,
            dns: None,
        },
        &mut slots,
        &mut buffers,
    )
    .unwrap();
    stack
        .poll(Instant::from_millis(1_000), Some(&eth[..n]))
        .unwrap();
    let reply = stack.tx().expect("ARP reply").to_vec();
    stack.tx_done();
    assert_eq!(reply.len(), 42);
    assert_eq!(&reply[..6], &ARP_PEER_MAC);
    assert_eq!(&reply[6..12], &MAC);
    assert_eq!(&reply[12..14], &[0x08, 0x06]);
    assert_eq!(u16::from_be_bytes([reply[20], reply[21]]), 2);
    assert_eq!(&reply[22..28], &MAC);
    assert_eq!(reply[28..32], ARP_LOCAL_IP.octets());
    assert_eq!(&reply[32..38], &ARP_PEER_MAC);
    assert_eq!(reply[38..42], ARP_PEER_IP.octets());

    let frames = state.borrow().data_frames.len();
    assert_eq!(ready_now(assoc.transmit(&reply)), Ok(true));
    let state = state.borrow();
    assert_eq!(state.data_frames.len(), frames + 1);
    let sent = state.data_frames.last().unwrap();
    assert_eq!(sent.len(), 512);
    assert_eq!(u16::from_le_bytes([sent[0], sent[1]]), 56);
    assert_eq!(sent[2], 1);
    assert_eq!(u16::from_le_bytes([sent[4], sent[5]]), 28);
    assert_eq!(&sent[12..26], &reply[..14]);
    assert_eq!(&sent[26..30], &[1, 0xff, VIF, PEER]);
    assert!(sent[30..32].iter().all(|&b| b == 0));
    assert_eq!(&sent[32..60], &reply[14..]);
    assert!(sent[60..].iter().all(|&b| b == 0));
}

#[test]
fn arp_request_and_reply_cross_association_and_network_stack() {
    let state = open_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_open(&mut radio);

    let mut mpdu = vec![0u8; 24 + 6 + 2 + 28];
    mpdu[0] = 0x08;
    mpdu[1] = 0x02;
    mpdu[4..10].copy_from_slice(&MAC);
    mpdu[10..16].copy_from_slice(&AP_BSSID);
    mpdu[16..22].copy_from_slice(&ARP_PEER_MAC);
    mpdu[24..30].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    mpdu[30..32].copy_from_slice(&[0x08, 0x06]);
    mpdu[32..].copy_from_slice(&arp_request_payload());
    let mut rx = vec![0u8; 60 + mpdu.len()];
    rx[..2].copy_from_slice(&(mpdu.len() as u16).to_le_bytes());
    rx[2] = 0x01;
    rx[48] = 0x40;
    rx[49] = VIF;
    rx[50] = PEER;
    rx[60..].copy_from_slice(&mpdu);
    arp_request_reply_with_stack(&mut assoc, &state, rx, MAC);
}

#[test]
fn wpa2_protected_broadcast_arp_reply_and_replay_rejected() {
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_wpa2(&mut radio);

    let mut mpdu = vec![0u8; 24 + 8 + 6 + 2 + 28];
    mpdu[0] = 0x08;
    mpdu[1] = 0x42;
    mpdu[4..10].fill(0xff);
    mpdu[10..16].copy_from_slice(&AP_BSSID);
    mpdu[16..22].copy_from_slice(&ARP_PEER_MAC);
    // M3 advertises RSC 0x42 and group key index 2; PN 0x43 is the next valid value.
    let iv = [0x43, 0, 0, (2 << 6) | 0x20, 0, 0, 0, 0];
    mpdu[24..32].copy_from_slice(&iv);
    mpdu[32..38].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    mpdu[38..40].copy_from_slice(&[0x08, 0x06]);
    mpdu[40..].copy_from_slice(&arp_request_payload());
    let mut rx = vec![0u8; 60 + mpdu.len()];
    rx[..2].copy_from_slice(&(mpdu.len() as u16).to_le_bytes());
    rx[2] = 0x01;
    rx[36] = 3 << 2; // FullMAC reports successful CCMP decryption.
    rx[37] = 0x20;
    rx[48] = 0x40;
    rx[49] = VIF;
    rx[50] = PEER;
    rx[60..].copy_from_slice(&mpdu);

    arp_request_reply_with_stack(&mut assoc, &state, rx.clone(), [0xff; 6]);
    let frames = state.borrow().data_frames.len();
    state.borrow_mut().replies.push_back(rx);
    let mut eth = [0u8; 1514];
    assert_eq!(ready_now(assoc.receive(&mut eth)), Ok(None));
    assert_eq!(state.borrow().data_frames.len(), frames);
}

#[test]
fn wpa2_group_rekey_installs_new_gtk_once_and_replies_g2() {
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_wpa2(&mut radio);
    assert_eq!(state.borrow().keys.len(), 2);
    assert_eq!(state.borrow().data_frames.len(), 2);

    let g1 = g1_frame(3, 1, &GROUP_REKEY_KEY);
    state
        .borrow_mut()
        .replies
        .push_back(protected_eapol_rx(1, &g1));
    let mut out = [0u8; 1514];
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    {
        let state = state.borrow();
        assert_eq!(state.keys.len(), 3);
        let group = &state.keys[2];
        assert_eq!(group[0], 1);
        assert_eq!(group[1], 0xff);
        assert_eq!(group[4], 16);
        assert_eq!(&group[8..24], &GROUP_REKEY_KEY);
        assert_eq!(group[40], 2);
        assert_eq!(group[41], VIF);
        assert_eq!(group[43], 0);
        assert_eq!(state.data_frames.len(), 3);
        assert_g2(&state.data_frames[2], 3);
        assert_eq!(state.disconnects, 0);
    }

    // The same G1 with a higher unicast PN must reply G2 without reinstalling.
    state
        .borrow_mut()
        .replies
        .push_back(protected_eapol_rx(2, &g1));
    assert_eq!(ready_now(assoc.receive(&mut out)), Ok(None));
    {
        let state = state.borrow();
        assert_eq!(state.keys.len(), 3);
        assert_eq!(state.data_frames.len(), 4);
        assert_g2(&state.data_frames[3], 3);
        assert_eq!(state.disconnects, 0);
    }
    assert_eq!(assoc.state(), StationState::Associated);
}

#[test]
fn wpa2_group_rekey_install_failure_closes_session_without_g2() {
    let state = wpa2_state();
    let mut radio = boot_radio(&state);
    let mut assoc = connect_wpa2(&mut radio);
    state.borrow_mut().fail_key = Some((2, 7));

    let g1 = g1_frame(3, 1, &GROUP_REKEY_KEY);
    state
        .borrow_mut()
        .replies
        .push_back(protected_eapol_rx(1, &g1));
    let mut out = [0u8; 1514];
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::Rejected(0x25, 7))
    );
    assert_eq!(assoc.state(), StationState::Disconnected);
    {
        let state = state.borrow();
        assert_eq!(state.keys.len(), 3);
        assert_eq!(state.data_frames.len(), 2);
        assert_eq!(state.disconnects, 0);
    }

    let eth = uplink_frame();
    assert_eq!(
        ready_now(assoc.transmit(&eth)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(
        ready_now(assoc.receive(&mut out)).map(|_| ()),
        Err(Error::SessionClosed)
    );
    assert_eq!(state.borrow().data_frames.len(), 2);
}

#[test]
fn disconnect_after_skips_bus_for_lost_or_failed_links() {
    let cases: [(Option<Error<()>>, usize); 8] = [
        (None, 1),
        (Some(Error::Frame(FrameError::InvalidLength(64))), 1),
        (Some(Error::Timeout(0x1800)), 1),
        (Some(Error::Rejected(0x1803, 1)), 1),
        (Some(Error::InvalidReply(0x1800, 0)), 1),
        (Some(Error::Disconnected(8)), 0),
        (Some(Error::ConnectionLost(VIF)), 0),
        (Some(Error::Transport(())), 0),
    ];

    for (cause, expected) in cases {
        let state = open_state();
        let mut radio = boot_radio(&state);
        let assoc = connect_open(&mut radio);
        let before = state.borrow().requests.len();

        assert_eq!(
            ready_now(assoc.disconnect_after(cause.as_ref())),
            Ok(()),
            "cause={cause:?}"
        );
        let state = state.borrow();
        assert_eq!(state.requests.len() - before, expected, "cause={cause:?}");
        assert_eq!(state.disconnects, expected, "cause={cause:?}");
    }
}
