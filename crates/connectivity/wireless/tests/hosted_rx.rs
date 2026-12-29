#[path = "common/pending.rs"]
mod pending;

use pending::{drive_until_ready, yield_once};
use std::collections::VecDeque;
use wireless::hosted::{self, END, Error, HEADER, MAX, rx::Receiver};

const PACKET: u32 = 1 << 23;
const BASE: u32 = (1 << 20) - 16;

fn frame(interface: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = [0; MAX];
    let len = hosted::encode(&mut bytes, interface, 0, 0, payload, false).unwrap();
    bytes[..len].to_vec()
}

#[derive(Default)]
struct Peer {
    receiver: Receiver,
    ops: VecDeque<(u32, bool, Vec<u8>)>,
}

impl Peer {
    fn status(&mut self, raw: u32, delta: usize) {
        let mut bytes = vec![0; 20];
        bytes[..4].copy_from_slice(&raw.to_le_bytes());
        bytes[16..].copy_from_slice(&((BASE + delta as u32) & 0xfffff).to_le_bytes());
        self.ops.push_back((0x50, false, bytes));
        if raw != 0 {
            self.ops.push_back((0xd4, true, raw.to_le_bytes().to_vec()));
        }
    }

    fn batch(&mut self, bytes: &[u8]) {
        self.status(0, bytes.len()); // Counter advanced even though the IRQ was lost.
        self.fifo(bytes);
    }

    fn fifo(&mut self, bytes: &[u8]) {
        let mut remaining = bytes.len();
        for chunk in bytes.chunks(MAX) {
            let mut block = chunk.to_vec();
            block.resize(chunk.len().next_multiple_of(512), 0xa5);
            self.ops.push_back((END - remaining as u32, false, block));
            remaining -= chunk.len();
        }
    }

    fn read(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let mut out = [0; MAX];
        let before = self.ops.len();
        let (result, pending) =
            drive_until_ready(self.receiver.read(&mut out, async |addr, write, buf| {
                yield_once().await;
                let (expected, writing, data) =
                    self.ops.pop_front().expect("unexpected bus access");
                assert_eq!((addr, write, buf.len()), (expected, writing, data.len()));
                if write {
                    assert_eq!(buf, data.as_slice());
                } else {
                    buf.copy_from_slice(&data);
                }
                Ok::<_, Error>(())
            }));
        assert_eq!(pending, before - self.ops.len());
        Ok(result?.then(|| {
            let payload = hosted::Frame::parse(&out, false).unwrap().payload;
            out[..HEADER + payload.len()].to_vec()
        }))
    }

    fn started() -> Self {
        let mut peer = Self::default();
        let init = frame(hosted::PRIVATE, &[0x22, 6, 0x12, 1, 0x0d, 0x11, 1, 1]);
        peer.status(0, 0);
        assert_eq!(peer.read(), Ok(None));
        peer.status(PACKET, 0);
        let mut padded = init.clone();
        padded.resize(MAX, 0);
        peer.ops.push_back((END - MAX as u32, false, padded));
        assert_eq!(peer.read(), Ok(Some(init)));
        peer
    }
}

#[test]
fn consecutive_bursts_preserve_full_mtu_packets_and_short_control_frames() {
    let mut peer = Peer::started();
    let mut total = 0;
    for count in [1, 8, 2, 1] {
        let mut packets = Vec::new();
        for i in 0..count {
            packets.push(frame(hosted::STA, &[i; 1514]));
        }
        packets.push(frame(hosted::SERIAL, &[3; 17]));
        let bytes = packets.concat();
        total += bytes.len();
        peer.status(PACKET, total);
        peer.fifo(&bytes);
        for packet in packets {
            assert_eq!(peer.read(), Ok(Some(packet)));
        }
        assert!(peer.ops.is_empty());
    }
    peer.status(0, total);
    assert_eq!(peer.read(), Ok(None));
}

#[test]
fn wrapped_counter_and_split_header_or_payload_deliver_each_frame_once() {
    for split in [6, HEADER + 8] {
        let mut peer = Peer::started();
        let a = frame(hosted::STA, &vec![1; MAX - split - HEADER]);
        let b = frame(hosted::STA, &[2; 64]);
        let c = frame(hosted::STA, &[3; 24]);
        let stream = [a.as_slice(), &b, &c].concat();
        peer.batch(&stream);
        for expected in [a, b, c] {
            assert_eq!(peer.read(), Ok(Some(expected)));
        }
        assert_eq!(peer.receiver.largest_batch(), stream.len());
        assert!(peer.ops.is_empty());
        peer.status(PACKET | 0x40, stream.len());
        assert_eq!(peer.read(), Ok(None));
        assert!(peer.ops.is_empty());
    }
}

#[test]
fn block_padding_cannot_complete_a_truncated_frame() {
    let valid = frame(hosted::STA, &[4; 64]);
    for len in [HEADER - 1, valid.len() - 1] {
        let mut peer = Peer::started();
        peer.status(PACKET, len);
        if len > HEADER {
            peer.fifo(&valid[..len]);
        }
        assert_eq!(peer.read(), Err(Error::Length));
        assert!(peer.ops.is_empty());
    }
}

#[test]
fn invalid_lengths_do_not_trigger_extra_fifo_reads() {
    let mut peer = Peer::started();
    let mut oversized = frame(hosted::STA, &[4; 64]);
    oversized[2..4].copy_from_slice(&u16::MAX.to_le_bytes());
    peer.batch(&oversized);
    assert_eq!(peer.read(), Err(Error::Length));
    assert!(peer.ops.is_empty());

    let mut peer = Peer::started();
    peer.status(PACKET, 64 * 1024 + 1);
    assert_eq!(peer.read(), Err(Error::Length));
    assert!(peer.ops.is_empty());
}
