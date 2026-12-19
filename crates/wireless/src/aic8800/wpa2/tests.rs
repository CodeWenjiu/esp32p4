use super::*;
use aes_kw::KekAes128;
use hmac::{Hmac, Mac};
use sha1::Sha1;

const STA: [u8; 6] = [2, 0, 0, 0, 0, 1];
const AP: [u8; 6] = [2, 0, 0, 0, 0, 2];
static PMK: [u8; 32] = [0x11; 32];
static SNONCE: [u8; 32] = [0x22; 32];
static ANONCE: [u8; 32] = [0x33; 32];
static GTK: [u8; 16] = [0x44; 16];
static ADVERTISED: [u8; 20] = [
    1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0,
];
static PTK: [u8; 48] = [
    0x24, 0x1c, 0x37, 0xa1, 0x8c, 0x64, 0x8b, 0xe0, 0x3f, 0xed, 0xd1, 0xa1, 0x0c, 0xd0, 0xa0, 0x34,
    0xb6, 0xbe, 0x15, 0x62, 0xfd, 0x03, 0x1d, 0x5b, 0x23, 0x90, 0x73, 0x33, 0x90, 0x31, 0x15, 0xc4,
    0xbf, 0x48, 0x62, 0x78, 0x28, 0xe4, 0x00, 0xa4, 0x8e, 0x06, 0xa6, 0x92, 0xb8, 0xc3, 0x43, 0xfc,
];

fn tag(kck: &[u8], pkt: &[u8]) -> [u8; 16] {
    let mut h = Hmac::<Sha1>::new_from_slice(kck).unwrap();
    h.update(&pkt[..MIC.start]);
    h.update(&[0; 16]);
    h.update(&pkt[MIC.end..]);
    let mut out = [0u8; 16];
    out.copy_from_slice(&h.finalize().into_bytes()[..16]);
    out
}

fn sign(pkt: &mut [u8], kck: &[u8]) {
    let t = tag(kck, pkt);
    pkt[MIC].copy_from_slice(&t);
}

fn packet(
    info: u16,
    nonce: &[u8; 32],
    replay: u64,
    rsc: u64,
    key_data: &[u8],
) -> ([u8; 384], usize) {
    let len = FIXED + key_data.len();
    assert!(len <= 384);
    let mut f = [0u8; 384];
    f[0] = 2;
    f[1] = 3;
    f[2..4].copy_from_slice(&u16::try_from(len - 4).unwrap().to_be_bytes());
    f[4] = 2;
    f[5..7].copy_from_slice(&info.to_be_bytes());
    f[7..9].copy_from_slice(&[0, 16]);
    f[9..17].copy_from_slice(&replay.to_be_bytes());
    f[17..49].copy_from_slice(nonce);
    f[65..73].copy_from_slice(&rsc.to_le_bytes());
    f[97..99].copy_from_slice(&u16::try_from(key_data.len()).unwrap().to_be_bytes());
    f[FIXED..len].copy_from_slice(key_data);
    (f, len)
}

fn msg1(replay: u64) -> ([u8; 384], usize) {
    packet(0x008a, &ANONCE, replay, 0, &[])
}

fn gtk_plain(index_flags: u8, reserved: u8) -> [u8; 48] {
    let mut p = [0u8; 48];
    p[0] = 48;
    p[1] = 20;
    p[2..22].copy_from_slice(&ADVERTISED);
    p[22] = 221;
    p[23] = 22;
    p[24..28].copy_from_slice(&[0, 15, 172, 1]);
    p[28] = index_flags;
    p[29] = reserved;
    p[30..46].copy_from_slice(&GTK);
    p[46..48].copy_from_slice(&[0xdd, 0]);
    p
}

fn wrap(plain: &[u8], kek: &[u8], out: &mut [u8]) -> usize {
    let n = plain.len() + 8;
    KekAes128::try_from(kek)
        .unwrap()
        .wrap(plain, &mut out[..n])
        .unwrap();
    n
}

fn third(p: &[u8; 48], replay: u64, rsc: u64, plain: &[u8]) -> ([u8; 384], usize) {
    let mut kd = [0u8; 264];
    let n = wrap(plain, &p[16..32], &mut kd);
    let (mut f, len) = packet(0x13ca, &ANONCE, replay, rsc, &kd[..n]);
    sign(&mut f[..len], &p[..16]);
    (f, len)
}

fn handshake() -> Handshake<'static> {
    Handshake::new(&PMK, &SNONCE, STA, AP, &ADVERTISED)
}

fn after_first() -> (Handshake<'static>, [u8; 48]) {
    let mut h = handshake();
    let mut out = [0u8; 121];
    let (f, n) = msg1(1);
    assert!(matches!(h.handle(&f[..n], &mut out), Ok(Reply::Second)));
    (h, PTK)
}

#[test]
fn full_handshake_succeeds() {
    let p = PTK;
    let mut h = handshake();
    assert_eq!(&h.derive(&ANONCE).unwrap()[..], &p[..]);

    let mut out = [0u8; 121];
    let (f, n) = msg1(1);
    assert!(matches!(h.handle(&f[..n], &mut out), Ok(Reply::Second)));
    assert_eq!(&out[..2], &[2, 3][..]);
    assert_eq!(&out[2..4], &117u16.to_be_bytes()[..]);
    assert_eq!(&out[5..7], &0x010au16.to_be_bytes()[..]);
    assert_eq!(&out[9..17], &1u64.to_be_bytes()[..]);
    assert_eq!(&out[17..49], &SNONCE[..]);
    assert_eq!(&out[97..99], &22u16.to_be_bytes()[..]);
    assert_eq!(&out[99..121], &RSNE[..]);
    assert_eq!(&out[81..97], &tag(&p[..16], &out[..121]));

    let (f, n) = third(&p, 2, 7, &gtk_plain(1, 0));
    let Reply::Fourth(keys) = h.handle(&f[..n], &mut out).unwrap() else {
        panic!("expected fourth message");
    };
    assert_eq!(&keys.pairwise[..], &p[32..48]);
    assert_eq!(&keys.group[..], &GTK[..]);
    assert_eq!(keys.index, 1);
    assert_eq!(keys.rsc, 7);
    assert_eq!(&out[2..4], &95u16.to_be_bytes()[..]);
    assert_eq!(&out[5..7], &0x030au16.to_be_bytes()[..]);
    assert_eq!(&out[81..97], &tag(&p[..16], &out[..99]));
}

#[test]
fn rejects_bad_mic() {
    let (mut h, p) = after_first();
    let mut out = [0u8; 121];
    let (mut f, n) = third(&p, 2, 0, &gtk_plain(1, 0));
    f[81] ^= 1;
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Mic));
}

#[test]
fn rejects_replay_and_out_of_order_messages() {
    let p = PTK;
    let mut out = [0u8; 121];
    let mut fresh = handshake();
    let (f, n) = third(&p, 1, 0, &gtk_plain(1, 0));
    assert_eq!(
        fresh.handle(&f[..n], &mut out).err(),
        Some(Failure::Sequence)
    );

    let mut h = handshake();
    let (f, n) = msg1(10);
    assert!(matches!(h.handle(&f[..n], &mut out), Ok(Reply::Second)));
    let (f, n) = msg1(9);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = packet(0x008a, &[0x34; 32], 11, 0, &[]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = third(&p, 10, 0, &gtk_plain(1, 0));
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
}

#[test]
fn rejects_reinstall_after_completion() {
    let (mut h, p) = after_first();
    let mut out = [0u8; 121];
    let plain = gtk_plain(1, 0);
    let (f, n) = third(&p, 2, 0, &plain);
    assert!(matches!(h.handle(&f[..n], &mut out), Ok(Reply::Fourth(_))));

    let (f, n) = msg1(3);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = third(&p, 4, 0, &plain);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
}

#[test]
fn rejects_rsn_gtk_and_wrapped_key_data_anomalies() {
    let p48 = gtk_plain(1, 0);
    let (i, k) = gtk(&p48, &ADVERTISED).unwrap();
    assert_eq!(i, 1);
    assert_eq!(&k[..], &GTK[..]);

    let mut bad = p48;
    bad[21] ^= 1;
    assert_eq!(
        gtk(&bad, &ADVERTISED).err(),
        Some(Failure::SecurityMismatch)
    );
    assert_eq!(
        gtk(&p48[22..46], &ADVERTISED).err(),
        Some(Failure::SecurityMismatch)
    );
    let mut dup = [0u8; 70];
    dup[..22].copy_from_slice(&p48[..22]);
    dup[22..].copy_from_slice(&p48);
    assert_eq!(
        gtk(&dup, &ADVERTISED).err(),
        Some(Failure::SecurityMismatch)
    );
    assert_eq!(gtk(&p48[..22], &ADVERTISED).err(), Some(Failure::KeyData));

    let mut flags = p48;
    flags[28] = 0x09;
    assert_eq!(gtk(&flags, &ADVERTISED).err(), Some(Failure::KeyData));
    let mut reserved = p48;
    reserved[29] = 1;
    assert_eq!(gtk(&reserved, &ADVERTISED).err(), Some(Failure::KeyData));
    let mut short_gtk = p48;
    short_gtk[23] = 21;
    assert_eq!(gtk(&short_gtk, &ADVERTISED).err(), Some(Failure::KeyData));
    let mut dup_gtk = [0u8; 70];
    dup_gtk[..46].copy_from_slice(&p48[..46]);
    dup_gtk[46..].copy_from_slice(&p48[22..46]);
    assert_eq!(gtk(&dup_gtk, &ADVERTISED).err(), Some(Failure::KeyData));
    assert_eq!(gtk(&[48], &ADVERTISED).err(), Some(Failure::KeyData));

    let plain = gtk_plain(1, 0);
    let mut out = [0u8; 121];
    let (mut h, p) = after_first();
    let (f, n) = packet(0x13ca, &ANONCE, 2, 0, &[0u8; 16]);
    let mut bad_len = f;
    sign(&mut bad_len[..n], &p[..16]);
    assert_eq!(
        h.handle(&bad_len[..n], &mut out).err(),
        Some(Failure::KeyData)
    );

    let (mut h, p) = after_first();
    let (mut f, n) = third(&p, 2, 0, &plain);
    f[FIXED] ^= 1;
    sign(&mut f[..n], &p[..16]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::KeyData));

    let mut wrong_rsn = plain;
    wrong_rsn[21] ^= 1;
    let (mut h, p) = after_first();
    let (f, n) = third(&p, 2, 0, &wrong_rsn);
    assert_eq!(
        h.handle(&f[..n], &mut out).err(),
        Some(Failure::SecurityMismatch)
    );

    let (mut h, p) = after_first();
    let (f, n) = third(&p, 2, 0, &plain[..24]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::KeyData));

    let (mut h, p) = after_first();
    let (f, n) = third(&p, 2, 1u64 << 48, &plain);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::KeyData));
}

#[test]
fn rejects_malformed_frames_and_nonces() {
    let mut h = handshake();
    let mut out = [0u8; 121];
    let (f, n) = packet(0x008a, &[0; 32], 1, 0, &[]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = packet(0x008a, &SNONCE, 1, 0, &[]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = packet(0x008b, &ANONCE, 1, 0, &[]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    assert_eq!(h.handle(&[0; 98], &mut out).err(), Some(Failure::Malformed));
    let (mut f, n) = msg1(1);
    f[1] = 2;
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Malformed));
    let (mut f, n) = msg1(1);
    f[97..99].copy_from_slice(&[0, 1]);
    assert_eq!(h.handle(&f[..n], &mut out).err(), Some(Failure::Malformed));
}

fn gtk_kde(index: u8, key: &[u8; 16]) -> [u8; 24] {
    let mut p = [0u8; 24];
    p[..2].copy_from_slice(&[221, 22]);
    p[2..6].copy_from_slice(&[0, 15, 172, 1]);
    p[6] = index;
    p[8..].copy_from_slice(key);
    p
}

fn group_first(ptk: &[u8; 48], replay: u64, rsc: u64, plain: &[u8]) -> ([u8; 384], usize) {
    let mut kd = [0u8; 64];
    let n = wrap(plain, &ptk[16..32], &mut kd);
    let (mut f, len) = packet(0x1382, &ANONCE, replay, rsc, &kd[..n]);
    sign(&mut f[..len], &ptk[..16]);
    (f, len)
}

fn group_after_handshake() -> (GroupKeys, [u8; 48]) {
    let (mut h, p) = after_first();
    let mut out = [0u8; 121];
    let (f, n) = third(&p, 2, 0, &gtk_plain(1, 0));
    let Reply::Fourth(keys) = h.handle(&f[..n], &mut out).unwrap() else {
        panic!("expected fourth message");
    };
    (keys.into_group(), p)
}

fn assert_group_reply(out: &[u8; 99], replay: u64, kck: &[u8]) {
    assert_eq!(out[..4], [2, 3, 0, 95]);
    assert_eq!(out[4], 2);
    assert_eq!(out[5..7], 0x0302u16.to_be_bytes());
    assert_eq!(out[7..9], [0, 0]);
    assert_eq!(out[9..17], replay.to_be_bytes());
    assert_eq!(out[81..97], tag(kck, out));
    assert_eq!(out[97..99], [0, 0]);
}

#[test]
fn group_rekey_replies_and_installs_only_new_keys() {
    let (mut g, p) = group_after_handshake();
    let mut out = [0u8; 99];
    let kde = gtk_kde(2, &[0x55; 16]);
    let (f, n) = group_first(&p, 3, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 3, &p[..16]);

    assert_eq!(g.handle(&f[..n], &mut out), Ok(false));
    assert_group_reply(&out, 3, &p[..16]);

    let (f, n) = group_first(&p, 4, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(false));
    assert_group_reply(&out, 4, &p[..16]);

    let next = gtk_kde(3, &[0x66; 16]);
    let (f, n) = group_first(&p, 5, 2, &next);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 5, &p[..16]);
}

#[test]
fn group_rekey_rejections_do_not_advance_state() {
    let mut out = [0u8; 99];
    let kde = gtk_kde(2, &[0x55; 16]);

    let (mut g, p) = group_after_handshake();
    let (f, n) = group_first(&p, 2, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out).err(), Some(Failure::Sequence));
    let (f, n) = group_first(&p, 3, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 3, &p[..16]);

    let (mut g, p) = group_after_handshake();
    let (mut f, n) = group_first(&p, 3, 1, &kde);
    f[81] ^= 1;
    assert_eq!(g.handle(&f[..n], &mut out).err(), Some(Failure::Mic));
    let (f, n) = group_first(&p, 3, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 3, &p[..16]);

    let (mut g, p) = group_after_handshake();
    let mut bad = kde;
    bad[6] = 0x09;
    let (f, n) = group_first(&p, 3, 1, &bad);
    assert_eq!(g.handle(&f[..n], &mut out).err(), Some(Failure::KeyData));
    let (f, n) = group_first(&p, 3, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 3, &p[..16]);

    let (mut g, p) = group_after_handshake();
    let (f, n) = group_first(&p, 3, 1u64 << 48, &kde);
    assert_eq!(g.handle(&f[..n], &mut out).err(), Some(Failure::KeyData));
    let (f, n) = group_first(&p, 3, 1, &kde);
    assert_eq!(g.handle(&f[..n], &mut out), Ok(true));
    assert_group_reply(&out, 3, &p[..16]);
}
