use super::{AccessPoint, supports_psk_ccmp};

const VIF: u8 = 0;
const SSID_IE: &[u8] = &[0, 4, b'T', b'e', b's', b't'];

// RSNE body: version 1, group CCMP-128, pairwise CCMP-128, AKM PSK.
const PSK_CCMP: &[u8] = &[
    1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2,
];

// PSK + SAE transition AKM list.
const PSK_SAE: &[u8] = &[
    1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 2, 0, 0, 0x0f, 0xac, 2, 0, 0x0f, 0xac, 8,
];

// SAE only.
const WPA3_ONLY: &[u8] = &[
    1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 8,
];

fn packet_with_fields(fields: &[u8], capability: u8) -> ([u8; 256], usize) {
    let frame_len = 36 + fields.len();
    assert!(12 + frame_len <= 256);
    let mut params = [0; 256];
    params[0..2].copy_from_slice(&(frame_len as u16).to_le_bytes());
    params[4..6].copy_from_slice(&2412u16.to_le_bytes());
    params[8] = VIF;
    params[9] = 0x80;
    let frame = &mut params[12..12 + frame_len];
    frame[0] = 0x80;
    frame[16..22].copy_from_slice(&[0x02, 0, 0, 0, 0, 1]);
    frame[34] = 0x01 | capability;
    frame[36..].copy_from_slice(fields);
    (params, 12 + frame_len)
}

fn parse_fields(fields: &[u8], capability: u8) -> Option<AccessPoint> {
    let (params, len) = packet_with_fields(fields, capability);
    AccessPoint::parse(&params[..len], VIF)
}

fn parse_rsn(body: &[u8], capability: u8) -> Option<AccessPoint> {
    let mut fields = [0; 80];
    fields[..SSID_IE.len()].copy_from_slice(SSID_IE);
    let at = SSID_IE.len();
    fields[at] = 48;
    fields[at + 1] = body.len() as u8;
    fields[at + 2..at + 2 + body.len()].copy_from_slice(body);
    parse_fields(&fields[..at + 2 + body.len()], capability)
}

#[test]
fn accepts_wpa2_psk_ccmp() {
    assert_eq!(supports_psk_ccmp(PSK_CCMP), Some(true));
    let ap = parse_rsn(PSK_CCMP, 0x10).unwrap();
    assert_eq!(ap.ssid(), b"Test");
    assert!(!ap.is_open());
    assert!(ap.supports_wpa2_psk());
}

#[test]
fn accepts_psk_sae_transition() {
    assert_eq!(supports_psk_ccmp(PSK_SAE), Some(true));
    assert!(parse_rsn(PSK_SAE, 0x10).unwrap().supports_wpa2_psk());
}

#[test]
fn rejects_pmf_required() {
    let mut body = [0; 20];
    body[..PSK_CCMP.len()].copy_from_slice(PSK_CCMP);
    body[18] = 0xc0;
    assert_eq!(supports_psk_ccmp(&body), Some(false));
    assert!(!parse_rsn(&body, 0x10).unwrap().supports_wpa2_psk());
}

#[test]
fn rejects_wpa3_only() {
    assert_eq!(supports_psk_ccmp(WPA3_ONLY), Some(false));
    assert!(!parse_rsn(WPA3_ONLY, 0x10).unwrap().supports_wpa2_psk());
}

#[test]
fn rejects_tkip_group() {
    let mut body = [0; 18];
    body.copy_from_slice(PSK_CCMP);
    body[5] = 2;
    assert_eq!(supports_psk_ccmp(&body), None);
    assert!(!parse_rsn(&body, 0x10).unwrap().supports_wpa2_psk());
}

#[test]
fn rejects_802_1x() {
    let mut body = [0; 18];
    body.copy_from_slice(PSK_CCMP);
    body[17] = 1;
    assert_eq!(supports_psk_ccmp(&body), Some(false));
    assert!(!parse_rsn(&body, 0x10).unwrap().supports_wpa2_psk());
}

#[test]
fn rejects_truncated_rsne() {
    for len in 0..PSK_CCMP.len() {
        assert_eq!(supports_psk_ccmp(&PSK_CCMP[..len]), None);
    }
    let mut body = [0; 19];
    body[..PSK_CCMP.len()].copy_from_slice(PSK_CCMP);
    body[18] = 0xc0;
    assert_eq!(supports_psk_ccmp(&body), None);

    let mut fields = [0; 32];
    fields[..6].copy_from_slice(SSID_IE);
    fields[6] = 48;
    fields[7] = 18;
    fields[8..12].copy_from_slice(&PSK_CCMP[..4]);
    assert!(parse_fields(&fields[..12], 0x10).is_none());
}

#[test]
fn rejects_duplicate_rsne() {
    let mut fields = [0; 48];
    let mut at = 0;
    fields[at..at + SSID_IE.len()].copy_from_slice(SSID_IE);
    at += SSID_IE.len();
    fields[at] = 48;
    fields[at + 1] = 18;
    fields[at + 2..at + 20].copy_from_slice(PSK_CCMP);
    at += 20;
    fields[at] = 48;
    fields[at + 1] = 18;
    fields[at + 2..at + 20].copy_from_slice(PSK_CCMP);
    at += 20;
    assert!(parse_fields(&fields[..at], 0x10).is_none());
}

#[test]
fn requires_privacy_capability() {
    let ap = parse_rsn(PSK_CCMP, 0).unwrap();
    assert!(!ap.supports_wpa2_psk());
}

#[test]
fn rejects_malicious_lengths() {
    assert!(AccessPoint::parse(&[], VIF).is_none());

    let (mut params, len) = packet_with_fields(&[0, 4, b'T', b'e', b's', b't'], 0x10);
    params[0..2].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(AccessPoint::parse(&params[..len], VIF).is_none());

    let (mut params, len) = packet_with_fields(&[0, 4, b'T', b'e', b's', b't'], 0x10);
    params[0..2].copy_from_slice(&10u16.to_le_bytes());
    assert!(AccessPoint::parse(&params[..len], VIF).is_none());

    // Element length extends past the frame.
    let mut fields = [0; 32];
    fields[..6].copy_from_slice(SSID_IE);
    fields[6] = 48;
    fields[7] = 18;
    fields[8..12].copy_from_slice(&PSK_CCMP[..4]);
    assert!(parse_fields(&fields[..12], 0x10).is_none());

    // Missing element length byte.
    fields[6] = 48;
    assert!(parse_fields(&fields[..7], 0x10).is_none());

    // Empty RSNE.
    fields[6] = 48;
    fields[7] = 0;
    assert!(parse_fields(&fields[..8], 0x10).is_none());

    // RSNE larger than the fixed storage.
    let mut body = [0; 65];
    assert!(parse_rsn(&body, 0x10).is_none());

    // Pairwise suite count runs past the RSNE.
    body[..8].copy_from_slice(&[1, 0, 0, 0x0f, 0xac, 4, 0xff, 0xff]);
    assert_eq!(supports_psk_ccmp(&body[..8]), None);
    assert!(parse_rsn(&body[..8], 0x10).is_some());
}
