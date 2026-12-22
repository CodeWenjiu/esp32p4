use super::super::control;
use super::*;

const VIF: u8 = 2;
const PEER: u8 = 3;
const BSSID: [u8; 6] = [0x02, 0x30, 0x31, 0x32, 0x33, 0x34];
const MAC: [u8; 6] = [0x02, 0x20, 0x21, 0x22, 0x23, 0x24];
const SA: [u8; 6] = [0x02, 0x40, 0x41, 0x42, 0x43, 0x44];

fn link(qos: bool) -> Link {
    Link {
        vif: VIF,
        peer: PEER,
        qos,
        bssid: BSSID,
        mac: MAC,
    }
}

fn split_error(bytes: &[u8]) -> Error {
    match split(bytes) {
        Err(err) => err,
        Ok(_) => panic!("split unexpectedly succeeded"),
    }
}

fn build_frame(buf: &mut [u8; 1600], msdu: &[u8], qos: bool, ht: bool) -> usize {
    buf.fill(0);
    buf[48] = 0x40;
    buf[49] = VIF;
    buf[50] = PEER;

    let m = 60;
    buf[m] = if qos { 0x88 } else { 0x08 };
    buf[m + 1] = if ht { 0x82 } else { 0x02 };
    buf[m + 4..m + 10].copy_from_slice(&MAC);
    buf[m + 10..m + 16].copy_from_slice(&BSSID);
    buf[m + 16..m + 22].copy_from_slice(&SA);
    buf[m + 22] = 0x30;

    let mut offset = 24;
    if qos {
        buf[m + offset] = 0x07;
        offset += 2;
    }
    if ht {
        offset += 4;
    }
    buf[m + offset..m + offset + 6].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    offset += 6;
    buf[m + offset..m + offset + msdu.len()].copy_from_slice(msdu);
    m + offset + msdu.len()
}

fn assert_rejected(base: &[u8; 1600], len: usize, patch: impl FnOnce(&mut [u8; 1600])) {
    let mut framed = *base;
    patch(&mut framed);
    let mut out = [0u8; 1514];
    assert_eq!(link(false).ethernet(&framed[..len], &mut out), None);
}

#[test]
fn split_reads_data_and_aggregate_frames() {
    let mut buf = [0u8; 132];
    let payload = [1u8, 2, 3, 4, 5];
    buf[..2].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    buf[2] = 0x01;
    buf[3] = 0x77;
    buf[60..65].copy_from_slice(&payload);

    let second = 68;
    buf[second..second + 2].copy_from_slice(&4u16.to_le_bytes());
    buf[second + 2] = 0x02;
    buf[second + 3] = 0x88;
    buf[second + 60..second + 64].copy_from_slice(&[9, 8, 7, 6]);

    let (packet, consumed) = split(&buf).unwrap();
    assert_eq!(consumed, 68);
    match packet {
        Packet::Data(data) => assert_eq!(data, &buf[..65]),
        _ => panic!("expected data"),
    }

    let (packet, consumed) = split(&buf[68..]).unwrap();
    assert_eq!(consumed, 64);
    match packet {
        Packet::Data(data) => assert_eq!(data, &buf[68..132]),
        _ => panic!("expected data"),
    }
}

#[test]
fn split_decodes_control_messages() {
    let params = [0xaa, 0xbb, 0xcc];
    let len = 12 + params.len();
    let mut buf = [0u8; 20];
    buf[..2].copy_from_slice(&(len as u16).to_le_bytes());
    buf[2] = 0x11;
    buf[3] = 0x42;
    buf[4..6].copy_from_slice(&0x1234u16.to_le_bytes());
    buf[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
    buf[16..19].copy_from_slice(&params);

    let (packet, consumed) = split(&buf).unwrap();
    assert_eq!(consumed, 20);
    match packet {
        Packet::Message(response) => {
            assert_eq!(response.id, 0x1234);
            assert_eq!(response.params, &params[..]);
        }
        _ => panic!("expected message"),
    }

    buf[2] = 0x91;
    assert!(matches!(split(&buf).unwrap().0, Packet::Message(_)));
}

#[test]
fn split_recognizes_other_and_rejects_malformed_frames() {
    let mut buf = [0u8; 8];
    for kind in [0x12u8, 0x13] {
        buf[..2].copy_from_slice(&3u16.to_le_bytes());
        buf[2] = kind;
        buf[3] = 0x55;
        let (packet, consumed) = split(&buf).unwrap();
        assert_eq!(consumed, 8);
        assert!(matches!(packet, Packet::Other));
    }

    assert_eq!(split_error(&[0, 0, 0]), Error::Truncated);
    assert_eq!(split_error(&[0, 0, 0, 0]), Error::InvalidLength(0));
    assert_eq!(split_error(&[5, 0, 1, 0]), Error::InvalidLength(5));
    let mut short = [0u8; 67];
    short[..2].copy_from_slice(&5u16.to_le_bytes());
    short[2] = 0x01;
    assert_eq!(split_error(&short), Error::InvalidLength(5));
    assert_eq!(
        split_error(&[4, 0, 0x14, 0x99, 0, 0, 0, 0]),
        Error::UnexpectedHeader([4, 0, 0x14, 0x99])
    );
    assert_eq!(
        split_error(&[4, 0, 0x11, 0, 0, 0, 0, 0]),
        Error::InvalidLength(4)
    );
}

#[test]
fn encode_builds_hostdesc_and_zeroes_wire_padding() {
    let mut eth = [0u8; 19];
    eth[..6].copy_from_slice(&SA);
    eth[6..12].copy_from_slice(&MAC);
    eth[12..14].copy_from_slice(&[0x08, 0x00]);
    eth[14..].copy_from_slice(b"hello");

    let mut out = [0xaa; 1536];
    let wire = link(false).encode(&eth, &mut out).unwrap();
    assert_eq!(wire, 512);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), 33);
    assert_eq!(out[2], 1);
    assert_eq!(out[3], control::crc8(&out[..3]));
    assert_eq!(u16::from_le_bytes([out[4], out[5]]), 5);
    assert_eq!(&out[12..26], &eth[..14]);
    assert_eq!(&out[26..30], &[1u8, 0xff, VIF, PEER][..]);
    assert_eq!(&out[32..37], &b"hello"[..]);
    assert!(out[30..32].iter().all(|&b| b == 0));
    assert!(out[37..512].iter().all(|&b| b == 0));
    assert!(out[512..].iter().all(|&b| b == 0xaa));
}

#[test]
fn encode_handles_qos_and_sdio_mtu_boundaries() {
    let mut eth = [0u8; 1514];
    eth[..6].copy_from_slice(&SA);
    eth[6..12].copy_from_slice(&MAC);
    eth[12..14].copy_from_slice(&[0x08, 0x00]);
    for (i, b) in eth[14..].iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }

    let mut out = [0u8; 1536];
    let wire = link(true).encode(&eth, &mut out).unwrap();
    assert_eq!(wire, 1536);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), 1528);
    assert_eq!(u16::from_le_bytes([out[4], out[5]]), 1500);
    assert_eq!(&out[26..30], &[1u8, 0, VIF, PEER][..]);
    assert_eq!(&out[32..1532], &eth[14..]);
    assert!(out[30..32].iter().all(|&b| b == 0));
    assert!(out[1532..].iter().all(|&b| b == 0));

    let mut min = [0u8; 14];
    min[6..12].copy_from_slice(&MAC);
    let wire = link(false).encode(&min, &mut out).unwrap();
    assert_eq!(wire, 512);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), 28);
    assert_eq!(u16::from_le_bytes([out[4], out[5]]), 0);
    assert_eq!(&out[12..26], &min[..]);

    let mut middle = [0u8; 14 + 480];
    middle[6..12].copy_from_slice(&MAC);
    assert_eq!(link(false).encode(&middle, &mut out).unwrap(), 512);
    let mut larger = [0u8; 14 + 481];
    larger[6..12].copy_from_slice(&MAC);
    assert_eq!(link(false).encode(&larger, &mut out).unwrap(), 1024);
}

#[test]
fn encode_rejects_invalid_lengths_and_source_mac() {
    let l = link(false);
    let mut out = [0u8; 1536];
    assert_eq!(l.encode(&[], &mut out), Err(Error::InvalidLength(0)));
    assert_eq!(
        l.encode(&[0u8; 13], &mut out),
        Err(Error::InvalidLength(13))
    );
    assert_eq!(
        l.encode(&[0u8; 1515], &mut out),
        Err(Error::InvalidLength(1515))
    );
    let mut eth = [0u8; 14];
    eth[6..12].copy_from_slice(&SA);
    assert_eq!(l.encode(&eth, &mut out), Err(Error::InvalidLength(14)));
}

#[test]
fn ethernet_decodes_unprotected_from_ds_msdu() {
    let msdu = [0xde, 0xad, 0xbe, 0xef, 0x01, 0x02];
    let mut framed = [0u8; 1600];
    let len = build_frame(&mut framed, &msdu, false, false);
    let mut out = [0u8; 1514];

    let n = link(false).ethernet(&framed[..len], &mut out).unwrap();
    assert_eq!(n, 12 + msdu.len());
    assert_eq!(&out[..6], &MAC[..]);
    assert_eq!(&out[6..12], &SA[..]);
    assert_eq!(&out[12..n], &msdu[..]);

    framed[60 + 4] = 0x03;
    let n = link(false).ethernet(&framed[..len], &mut out).unwrap();
    assert_eq!(n, 12 + msdu.len());
    assert_eq!(&out[..6], &[0x03u8, 0x20, 0x21, 0x22, 0x23, 0x24][..]);
    assert_eq!(&out[12..n], &msdu[..]);
}

#[test]
fn ethernet_handles_qos_and_ht_control_and_rejects_amsdu() {
    let msdu = [1, 2, 3, 4];
    let mut framed = [0u8; 1600];
    let mut out = [0u8; 1514];

    for (qos, ht) in [(true, false), (false, true), (true, true)] {
        let len = build_frame(&mut framed, &msdu, qos, ht);
        let n = link(false).ethernet(&framed[..len], &mut out).unwrap();
        assert_eq!(n, 12 + msdu.len());
        assert_eq!(&out[12..n], &msdu[..]);
    }

    let len = build_frame(&mut framed, &msdu, true, false);
    framed[60 + 24] |= 0x80;
    assert_eq!(link(false).ethernet(&framed[..len], &mut out), None);
}

#[test]
fn ethernet_rejects_truncated_and_malformed_mpdus() {
    let msdu = [1, 2, 3, 4];
    let mut framed = [0u8; 1600];
    let mut out = [0u8; 1514];
    let l = link(false);

    let len = build_frame(&mut framed, &msdu, false, false);
    assert_eq!(len, 94);
    for end in [59, 60, 83, 84, 89, 90, 91] {
        assert_eq!(l.ethernet(&framed[..end], &mut out), None);
    }
    let len = build_frame(&mut framed, &msdu, false, false);
    framed[60 + 24] = 0xab;
    assert_eq!(l.ethernet(&framed[..len], &mut out), None);

    let len = build_frame(&mut framed, &msdu, true, false);
    for end in [83, 84, 85, 91] {
        assert_eq!(l.ethernet(&framed[..end], &mut out), None);
    }
    assert_eq!(l.ethernet(&framed[..len], &mut out).unwrap(), 16);

    let len = build_frame(&mut framed, &msdu, false, true);
    for end in [60, 83, 87, 88, 93] {
        assert_eq!(l.ethernet(&framed[..end], &mut out), None);
    }
    assert_eq!(l.ethernet(&framed[..len], &mut out).unwrap(), 16);
}

#[test]
fn ethernet_rejects_wrong_association_protection_and_fc() {
    let msdu = [1, 2, 3, 4];
    let mut base = [0u8; 1600];
    let len = build_frame(&mut base, &msdu, false, false);
    let mut out = [0u8; 1514];
    assert_eq!(link(false).ethernet(&base[..len], &mut out).unwrap(), 16);

    assert_rejected(&base, len, |buf| buf[37] |= 1);
    assert_rejected(&base, len, |buf| buf[48] = 0x41);
    assert_rejected(&base, len, |buf| buf[49] ^= 1);
    assert_rejected(&base, len, |buf| buf[50] ^= 1);

    assert_rejected(&base, len, |buf| buf[60] = 0x80);
    assert_rejected(&base, len, |buf| buf[60 + 1] = 0x42);
    assert_rejected(&base, len, |buf| buf[60 + 1] = 0x00);
    assert_rejected(&base, len, |buf| buf[60 + 1] = 0x06);
    assert_rejected(&base, len, |buf| buf[60 + 22] |= 1);
    assert_rejected(&base, len, |buf| buf[60 + 10] ^= 1);
    assert_rejected(&base, len, |buf| buf[60 + 4] = 0x04);
}

#[test]
fn ethernet_enforces_msdu_mtu_bounds() {
    let l = link(false);
    let mut framed = [0u8; 1600];
    let mut out = [0u8; 1514];

    let msdu2 = [0x12, 0x34];
    let len = build_frame(&mut framed, &msdu2, false, false);
    assert_eq!(l.ethernet(&framed[..len], &mut out).unwrap(), 14);
    assert_eq!(&out[12..14], &msdu2[..]);

    let mut msdu_max = [0u8; 1502];
    for (i, b) in msdu_max.iter_mut().enumerate() {
        *b = (i % 255) as u8;
    }
    let len = build_frame(&mut framed, &msdu_max, true, true);
    assert_eq!(len, 1598);
    assert_eq!(l.ethernet(&framed[..len], &mut out).unwrap(), 1514);
    assert_eq!(&out[12..], &msdu_max[..]);

    let len = build_frame(&mut framed, &[0x12], false, false);
    assert_eq!(l.ethernet(&framed[..len], &mut out), None);

    let msdu_long = [0u8; 1503];
    let len = build_frame(&mut framed, &msdu_long, true, true);
    assert_eq!(len, 1599);
    assert_eq!(l.ethernet(&framed[..len], &mut out), None);
}

fn build_ccmp_frame(
    buf: &mut [u8; 1600],
    qos: bool,
    tid: u8,
    group: bool,
    key: u8,
    pn: u64,
) -> usize {
    buf.fill(0);
    buf[36] = 3 << 2;
    buf[37] = 0x20;
    buf[48] = 0x40;
    buf[49] = VIF;
    buf[50] = PEER;

    let m = 60;
    buf[m] = if qos { 0x88 } else { 0x08 };
    buf[m + 1] = 0x42;
    if group {
        buf[m + 4] = 0x01;
    } else {
        buf[m + 4..m + 10].copy_from_slice(&MAC);
    }
    buf[m + 10..m + 16].copy_from_slice(&BSSID);
    buf[m + 16..m + 22].copy_from_slice(&SA);

    let mut offset = 24;
    if qos {
        buf[m + offset] = tid;
        offset += 2;
    }
    let iv = [
        pn as u8,
        (pn >> 8) as u8,
        0,
        (key << 6) | 0x20,
        (pn >> 16) as u8,
        (pn >> 24) as u8,
        (pn >> 32) as u8,
        (pn >> 40) as u8,
    ];
    buf[m + offset..m + offset + 8].copy_from_slice(&iv);
    offset += 8;
    buf[m + offset..m + offset + 6].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
    offset += 6;
    buf[m + offset..m + offset + 4].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    m + offset + 4
}

#[test]
fn ccmp_unicast_pn_is_monotonic_from_zero() {
    let mut ccmp = Ccmp::new(2, 0x10);
    let mut out = [0u8; 1514];
    let mut frame = [0u8; 1600];
    let l = link(false);

    let len = build_ccmp_frame(&mut frame, false, 0, false, 0, 1);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
    assert_eq!(&out[..6], &MAC[..]);
    assert_eq!(&out[6..12], &SA[..]);
    assert_eq!(&out[12..16], &[0xde, 0xad, 0xbe, 0xef][..]);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);

    let len = build_ccmp_frame(&mut frame, false, 0, false, 0, 0);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);

    let pn = (1u64 << 40) | 2;
    let len = build_ccmp_frame(&mut frame, false, 0, false, 0, pn);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
}

#[test]
fn ccmp_group_uses_rsc_and_group_key_id() {
    let rsc = (1u64 << 40) | 5;
    let mut ccmp = Ccmp::new(2, rsc);
    let mut out = [0u8; 1514];
    let mut frame = [0u8; 1600];
    let l = link(true);

    let len = build_ccmp_frame(&mut frame, true, 0, true, 2, rsc);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    let len = build_ccmp_frame(&mut frame, true, 0, true, 2, rsc + 1);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);

    let len = build_ccmp_frame(&mut frame, true, 4, true, 2, rsc);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    let len = build_ccmp_frame(&mut frame, true, 4, true, 2, rsc + 2);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
}

#[test]
fn ccmp_tracks_replay_per_priority() {
    let mut ccmp = Ccmp::new(1, 0);
    let mut out = [0u8; 1514];
    let mut frame = [0u8; 1600];
    let l = link(true);

    let len = build_ccmp_frame(&mut frame, true, 3, false, 0, 10);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);

    let len = build_ccmp_frame(&mut frame, true, 5, false, 0, 1);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );

    let len = build_ccmp_frame(&mut frame, false, 0, false, 0, 5);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
    let len = build_ccmp_frame(&mut frame, true, 0, false, 0, 5);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    let len = build_ccmp_frame(&mut frame, true, 0, false, 0, 6);
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
}

#[test]
fn ccmp_decode_rejects_plaintext_and_decryption_errors() {
    let mut ccmp = Ccmp::new(1, 0);
    let mut out = [0u8; 1514];
    let mut frame = [0u8; 1600];
    let l = link(false);

    let len = build_frame(&mut frame, &[1, 2, 3, 4], false, false);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);

    let len = build_ccmp_frame(&mut frame, false, 0, false, 0, 7);
    assert_eq!(l.decode(&frame[..len], &mut out, None), None);

    for status in [0u8, 2 << 2, 0xe0 | (3 << 2)] {
        frame[36] = status;
        assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    }
    frame[36] = 3 << 2;
    for status in [0u8, 0x21] {
        frame[37] = status;
        assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    }
    frame[37] = 0x20;
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );
}

#[test]
fn ccmp_decode_rejects_extiv_and_key_id_mismatch() {
    let mut ccmp = Ccmp::new(1, 0);
    let mut out = [0u8; 1514];
    let mut frame = [0u8; 1600];
    let l = link(false);
    let iv = 60 + 24;

    let len = build_ccmp_frame(&mut frame, false, 0, true, 1, 4);
    frame[iv + 3] = 1 << 6;
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    frame[iv + 3] = 0x20;
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
    frame[iv + 3] = (1 << 6) | 0x20;
    assert_eq!(
        l.decode(&frame[..len], &mut out, Some(&mut ccmp)).unwrap(),
        16
    );

    let len = build_ccmp_frame(&mut frame, false, 0, false, 1, 1);
    assert_eq!(l.decode(&frame[..len], &mut out, Some(&mut ccmp)), None);
}
