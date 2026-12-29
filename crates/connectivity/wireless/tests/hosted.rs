use wireless::hosted::rpc::Fields;
use wireless::hosted::scan::{AccessPoint, Security};
use wireless::hosted::{self, Error, Frame, HCI, HEADER, Init, MAX, PRIVATE, SERIAL, STA};

fn checksum(frame: &[u8]) -> u16 {
    frame[..6]
        .iter()
        .chain(&frame[8..])
        .fold(0u16, |sum, &byte| sum.wrapping_add(byte as u16))
}

fn build(interface: u8, seq: u16, kind: u8, payload: &[u8], checked: bool) -> Vec<u8> {
    let mut frame = vec![0u8; HEADER + payload.len()];
    frame[0] = interface;
    frame[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    frame[4] = HEADER as u8;
    frame[8..10].copy_from_slice(&seq.to_le_bytes());
    frame[11] = kind;
    frame[HEADER..].copy_from_slice(payload);
    if checked {
        let sum = checksum(&frame);
        frame[6..8].copy_from_slice(&sum.to_le_bytes());
    }
    frame
}

fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, value.len() as u8];
    out.extend_from_slice(value);
    out
}

fn init_payload(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for entry in entries {
        body.extend_from_slice(entry);
    }
    let mut out = vec![0x22, body.len() as u8];
    out.extend_from_slice(&body);
    out
}

fn init_frame(entries: &[Vec<u8>]) -> Vec<u8> {
    build(PRIVATE, 0, 0, &init_payload(entries), true)
}

fn parse_payload(payload: &[u8]) -> Result<Init, Error> {
    Init::parse(Frame {
        interface: PRIVATE,
        payload,
    })
}

#[test]
fn framing_constants_and_independent_v1_frame() {
    assert_eq!(STA, 1);
    assert_eq!(SERIAL, 3);
    assert_eq!(HCI, 4);
    assert_eq!(PRIVATE, 5);
    assert_eq!(HEADER, 12);
    assert_eq!(MAX, 1536);
    assert_eq!(hosted::END, 0x1f800);

    let raw = build(STA, 0x1234, 7, &[0xaa, 0xbb, 0xcc], true);
    assert_eq!(raw[0], STA);
    assert_eq!(raw[1], 0);
    assert_eq!(&raw[2..4], &3u16.to_le_bytes());
    assert_eq!(&raw[4..6], &[12, 0]);
    assert_eq!(&raw[6..8], &checksum(&raw).to_le_bytes());
    assert_eq!(&raw[8..10], &0x1234u16.to_le_bytes());
    assert_eq!(raw[11], 7);
    assert_eq!(&raw[HEADER..], &[0xaa, 0xbb, 0xcc]);

    for checked in [false, true] {
        let parsed = Frame::parse(&raw, checked).unwrap();
        assert_eq!(parsed.interface, STA);
        assert_eq!(parsed.payload, &[0xaa, 0xbb, 0xcc]);
    }

    // SDIO block padding after the declared frame is ignored.
    let mut padded = raw.clone();
    padded.resize(512, 0);
    let parsed = Frame::parse(&padded, true).unwrap();
    assert_eq!(parsed.interface, STA);
    assert_eq!(parsed.payload, &[0xaa, 0xbb, 0xcc]);
}

#[test]
fn frame_parse_rejects_bad_length_magic_and_fragment() {
    assert_eq!(Frame::parse(&[], false).err(), Some(Error::Length));
    assert_eq!(Frame::parse(&[0u8; 11], false).err(), Some(Error::Length));

    let empty = build(STA, 0, 0, &[], false);
    assert_eq!(Frame::parse(&empty, false).err(), Some(Error::Length));

    let mut frame = build(STA, 1, 0, &[1, 2, 3], false);
    frame[4] = 11;
    assert_eq!(Frame::parse(&frame, false).err(), Some(Error::Length));
    frame[4] = 12;
    frame[5] = 1;
    assert_eq!(Frame::parse(&frame, false).err(), Some(Error::Length));
    frame[5] = 0;
    assert!(Frame::parse(&frame, false).is_ok());

    let mut truncated = build(STA, 1, 0, &[1, 2, 3], false);
    truncated.pop();
    assert_eq!(Frame::parse(&truncated, false).err(), Some(Error::Length));

    let over = build(STA, 1, 0, &vec![0u8; MAX - HEADER + 1], false);
    assert_eq!(Frame::parse(&over, false).err(), Some(Error::Length));

    let max = build(STA, 1, 0, &vec![0x5a; MAX - HEADER], true);
    assert_eq!(max.len(), MAX);
    let parsed = Frame::parse(&max, true).unwrap();
    assert_eq!(parsed.payload.len(), MAX - HEADER);
    assert!(parsed.payload.iter().all(|&b| b == 0x5a));

    let mut fragmented = build(STA, 2, 0, &[1, 2], false);
    fragmented[1] = 1;
    assert_eq!(
        Frame::parse(&fragmented, false).err(),
        Some(Error::Fragment)
    );
    let sum = checksum(&fragmented);
    fragmented[6..8].copy_from_slice(&sum.to_le_bytes());
    assert_eq!(Frame::parse(&fragmented, true).err(), Some(Error::Fragment));
}

#[test]
fn frame_parse_checksum_is_checked_only_when_requested() {
    let mut corrupted_payload = build(STA, 0x1234, 3, b"payload", true);
    corrupted_payload[HEADER] ^= 1;
    assert_eq!(
        Frame::parse(&corrupted_payload, true).err(),
        Some(Error::Checksum)
    );
    let parsed = Frame::parse(&corrupted_payload, false).unwrap();
    assert_eq!(parsed.payload[0], b'p' ^ 1);

    let mut corrupted_check = build(STA, 0x1234, 3, b"payload", true);
    corrupted_check[7] ^= 0x40;
    assert_eq!(
        Frame::parse(&corrupted_check, true).err(),
        Some(Error::Checksum)
    );
    assert_eq!(
        Frame::parse(&corrupted_check, false).unwrap().payload,
        b"payload"
    );

    // Fragmentation flag byte is part of the checksummed region.
    let good = build(STA, 9, 0, b"abc", true);
    assert_eq!(u16::from_le_bytes([good[6], good[7]]), checksum(&good));
}

#[test]
fn encode_matches_independent_v1_layout_and_bounds() {
    let mut buffer = [0xee; MAX];
    let len = hosted::encode(&mut buffer, STA, 9, 0x1234, b"abc", true).unwrap();
    assert_eq!(len, HEADER + 3);
    assert_eq!(&buffer[..len], &build(STA, 0x1234, 9, b"abc", true)[..]);
    assert!(buffer[len..].iter().all(|&b| b == 0));
    let parsed = Frame::parse(&buffer[..len], true).unwrap();
    assert_eq!(parsed.interface, STA);
    assert_eq!(parsed.payload, b"abc");

    // Unchecked encoding clears any stale checksum bytes in a reused buffer.
    let mut reused = [0xff; MAX];
    let len = hosted::encode(&mut reused, STA, 0, 0x0001, b"abc", false).unwrap();
    assert_eq!(reused[6..8], [0, 0]);
    assert_eq!(&reused[..len], &build(STA, 0x0001, 0, b"abc", false)[..]);
    assert_ne!(checksum(&reused[..len]), 0);
    assert_eq!(
        Frame::parse(&reused[..len], true).err(),
        Some(Error::Checksum)
    );

    assert_eq!(
        hosted::encode(&mut buffer, STA, 0, 0, &[], true),
        Err(Error::Length)
    );
    let over = vec![0u8; MAX - HEADER + 1];
    assert_eq!(
        hosted::encode(&mut buffer, STA, 0, 0, &over, true),
        Err(Error::Length)
    );

    let max_payload = vec![0x5a; MAX - HEADER];
    assert_eq!(
        hosted::encode(&mut buffer, STA, 0, 0xffff, &max_payload, true),
        Ok(MAX)
    );
    let payload_len = (MAX - HEADER) as u16;
    assert_eq!(
        &buffer[..4],
        &[STA, 0, payload_len as u8, (payload_len >> 8) as u8]
    );
    assert_eq!(&buffer[HEADER..], &max_payload[..]);
    let parsed = Frame::parse(&buffer, true).unwrap();
    assert_eq!(parsed.payload, &max_payload[..]);
}

#[test]
fn encode_hci_tx_places_h4_type_in_header_byte() {
    let mut buffer = [0xee; MAX];
    let command = [0x03, 0x0c, 0x00];
    let len = hosted::encode(&mut buffer, HCI, 0x01, 0x0000, &command, true).unwrap();
    assert_eq!(len, HEADER + command.len());
    assert_eq!(buffer[0], HCI);
    assert_eq!(buffer[11], 0x01);
    assert_eq!(&buffer[2..4], &3u16.to_le_bytes());
    assert_eq!(
        &buffer[..len],
        &build(HCI, 0x0000, 0x01, &command, true)[..]
    );
    assert!(buffer[len..].iter().all(|&b| b == 0));
    let parsed = Frame::parse(&buffer[..len], true).unwrap();
    assert_eq!(parsed.interface, HCI);
    assert_eq!(parsed.payload, &command[..]);

    let mut acl = vec![0x20u8; 400];
    acl[0] = 0x02;
    let mut buffer = [0xee; MAX];
    let len = hosted::encode(&mut buffer, HCI, 0x02, 0xffff, &acl, true).unwrap();
    assert_eq!(len, HEADER + acl.len());
    assert_eq!(buffer[11], 0x02);
    assert_eq!(&buffer[2..4], &(acl.len() as u16).to_le_bytes());
    assert_eq!(&buffer[..len], &build(HCI, 0xffff, 0x02, &acl, true)[..]);
    assert!(buffer[len..].iter().all(|&b| b == 0));
    let parsed = Frame::parse(&buffer[..len], true).unwrap();
    assert_eq!(parsed.interface, HCI);
    assert_eq!(parsed.payload, &acl[..]);

    let mut buffer = [0xee; MAX];
    let len = hosted::encode(&mut buffer, HCI, 0x01, 0x0001, &command, false).unwrap();
    assert_eq!(
        &buffer[..len],
        &build(HCI, 0x0001, 0x01, &command, false)[..]
    );

    assert_eq!(
        hosted::encode(&mut buffer, HCI, 0x01, 0, &[], true),
        Err(Error::Length)
    );
    let oversize = vec![0u8; MAX - HEADER + 1];
    assert_eq!(
        hosted::encode(&mut buffer, HCI, 0x02, 0, &oversize, true),
        Err(Error::Length)
    );
}

#[test]
fn init_parses_tlv_and_reports_capability_flags() {
    let entries = vec![
        tlv(0x99, &[0xaa, 0xbb]),
        tlv(0x12, &[0x0d]),
        tlv(0x18, &[1]),
        tlv(0x11, &[0x85]),
        tlv(0x16, &0x1122_3344u32.to_le_bytes()),
        tlv(0x17, &0x0102_0304u32.to_le_bytes()),
        tlv(0x7f, &[]),
    ];
    let frame = init_frame(&entries);
    let init = Init::parse(Frame::parse(&frame, true).unwrap()).unwrap();
    assert_eq!(
        init,
        Init {
            caps: 0x85,
            extended: 0x1122_3344,
            version: 0x0102_0304,
            streaming: true,
        }
    );
    assert!(init.checked());
    assert!(init.ble());
    assert!(init.wifi());

    // Optional extended/version fields default to zero.
    let minimal = init_frame(&[tlv(0x12, &[0x0d]), tlv(0x11, &[0x80])]);
    let init = Init::parse(Frame::parse(&minimal, true).unwrap()).unwrap();
    assert_eq!(
        init,
        Init {
            caps: 0x80,
            extended: 0,
            version: 0,
            streaming: false,
        }
    );
    assert!(init.checked());
    assert!(!init.ble());
    assert!(!init.wifi());

    for (caps, checked, ble, wifi) in [
        (0x00, false, false, false),
        (0x80, true, false, false),
        (0x04, false, true, false),
        (0x01, false, false, true),
        (0x85, true, true, true),
    ] {
        let frame = init_frame(&[tlv(0x11, &[caps]), tlv(0x12, &[0x0d])]);
        let init = Init::parse(Frame::parse(&frame, true).unwrap()).unwrap();
        assert_eq!(init.caps, caps);
        assert_eq!(
            (init.checked(), init.ble(), init.wifi()),
            (checked, ble, wifi)
        );
    }
}

#[test]
fn init_accepts_explicit_packet_mode_and_rejects_ambiguous_sdio_modes() {
    let mut entries = vec![tlv(0x12, &[0x0d]), tlv(0x11, &[1]), tlv(0x18, &[0])];
    assert!(!parse_payload(&init_payload(&entries)).unwrap().streaming);
    for mode in [0, 1] {
        entries.push(tlv(0x18, &[mode]));
        assert_eq!(parse_payload(&init_payload(&entries)), Err(Error::Init));
        entries.pop();
    }
}

#[test]
fn init_rejects_malformed_tlv_lengths_and_prefix() {
    assert_eq!(parse_payload(&[]), Err(Error::Init));
    assert_eq!(parse_payload(&[0x22]), Err(Error::Init));
    assert_eq!(parse_payload(&[0x23, 0]), Err(Error::Init));
    assert_eq!(parse_payload(&[0x22, 1, 0x99, 0x00]), Err(Error::Init));
    assert_eq!(parse_payload(&[0x22, 3, 0x99, 0x00]), Err(Error::Init));

    assert_eq!(parse_payload(&[0x22, 1, 0x99]), Err(Error::Length));
    assert_eq!(parse_payload(&[0x22, 3, 0x99, 2, 0xaa]), Err(Error::Length));
    assert_eq!(parse_payload(&[0x22, 2, 0x99, 0xff]), Err(Error::Length));

    // A well-formed but empty TLV body has no chip id.
    assert_eq!(parse_payload(&[0x22, 0]), Err(Error::Unsupported));

    let entries = [tlv(0x11, &[0x01]), tlv(0x12, &[0x0d])];
    let payload = init_payload(&entries);
    for interface in [STA, SERIAL, HCI] {
        let frame = build(interface, 0, 0, &payload, true);
        assert_eq!(
            Init::parse(Frame::parse(&frame, true).unwrap()),
            Err(Error::Init)
        );
    }
}

#[test]
fn init_rejects_wrong_tlv_sizes_and_unsupported_chip() {
    for (tag, value) in [
        (0x11u8, &[][..]),
        (0x11, &[0x01, 0x02][..]),
        (0x12, &[][..]),
        (0x12, &[0x0d, 0x00][..]),
        (0x16, &[1, 2, 3][..]),
        (0x16, &[1, 2, 3, 4, 5][..]),
        (0x17, &[1, 2, 3][..]),
        (0x17, &[1, 2, 3, 4, 5, 6][..]),
        (0x18, &[][..]),
        (0x18, &[0, 1][..]),
        (0x18, &[2][..]),
        (0x18, &[0xff][..]),
    ] {
        let payload = init_payload(&[tlv(0x11, &[0x01]), tlv(0x12, &[0x0d]), tlv(tag, value)]);
        assert_eq!(parse_payload(&payload), Err(Error::Init), "tag {tag:#x}");
    }

    let missing_caps = init_payload(&[tlv(0x12, &[0x0d])]);
    assert_eq!(parse_payload(&missing_caps), Err(Error::Init));

    let missing_chip = init_payload(&[tlv(0x11, &[0x01])]);
    assert_eq!(parse_payload(&missing_chip), Err(Error::Unsupported));

    let wrong_chip = init_payload(&[tlv(0x11, &[0x01]), tlv(0x12, &[0x0c])]);
    assert_eq!(parse_payload(&wrong_chip), Err(Error::Unsupported));
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push(value as u8 | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn field_bytes(out: &mut Vec<u8>, tag: u32, value: &[u8]) {
    varint(out, u64::from(tag << 3 | 2));
    varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn field_number(out: &mut Vec<u8>, tag: u32, value: u32) {
    varint(out, u64::from(tag << 3));
    varint(out, u64::from(value));
}

fn ap_record(ssid: &[u8], bssid: &[u8], rssi: Option<u32>, security: Option<u32>) -> Vec<u8> {
    let mut out = Vec::new();
    field_bytes(&mut out, 2, ssid);
    field_bytes(&mut out, 1, bssid);
    if let Some(value) = rssi {
        field_number(&mut out, 5, value);
    }
    if let Some(value) = security {
        field_number(&mut out, 6, value);
    }
    out
}

fn parse_ap(record: &[u8]) -> Result<AccessPoint<'_>, Error> {
    AccessPoint::parse(Fields(record))
}

#[test]
fn access_point_parses_fields_and_boundaries() {
    let bssid = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
    let raw = ap_record(b"test-ap", &bssid, Some((-64i32) as u32), Some(0));
    let ap = parse_ap(&raw).unwrap();
    assert_eq!(ap.ssid, b"test-ap");
    assert_eq!(ap.bssid, bssid);
    assert_eq!(ap.rssi, -64);
    assert_eq!(ap.security, Security::Open);

    // Missing rssi/security fields default to zero.
    let raw = ap_record(b"", &bssid, None, None);
    let ap = parse_ap(&raw).unwrap();
    assert_eq!(ap.ssid, b"");
    assert_eq!(ap.rssi, 0);
    assert_eq!(ap.security, Security::Open);

    // A 32-byte SSID may be followed by one zero pad byte.
    let mut padded = vec![b'a'; 32];
    padded.push(0);
    let raw = ap_record(&padded, &bssid, None, None);
    let ap = parse_ap(&raw).unwrap();
    assert_eq!(ap.ssid, &padded[..32]);

    for value in [-128i8, 127] {
        let raw = ap_record(b"x", &bssid, Some(value as u32), Some(0));
        assert_eq!(parse_ap(&raw).unwrap().rssi, value);
    }
    for value in [128i32, -129] {
        let raw = ap_record(b"x", &bssid, Some(value as u32), Some(0));
        assert_eq!(parse_ap(&raw).err(), Some(Error::Rpc), "rssi {value}");
    }

    let too_long = vec![b'a'; 33];
    let mut over_padded = too_long.clone();
    over_padded.push(0);
    for ssid in [
        too_long,
        over_padded,
        vec![0u8; 34],
        b"a\0b".to_vec(),
        b"\0\x01".to_vec(),
    ] {
        let raw = ap_record(&ssid, &bssid, None, None);
        assert_eq!(parse_ap(&raw).err(), Some(Error::Rpc), "ssid {ssid:?}");
    }

    for bssid in [&[0u8; 5][..], &[0u8; 7][..]] {
        let raw = ap_record(b"x", bssid, None, None);
        assert_eq!(parse_ap(&raw).err(), Some(Error::Rpc));
    }

    let mut missing_ssid = Vec::new();
    field_bytes(&mut missing_ssid, 1, &bssid);
    assert_eq!(parse_ap(&missing_ssid).err(), Some(Error::Rpc));
    let mut missing_bssid = Vec::new();
    field_bytes(&mut missing_bssid, 2, b"x");
    assert_eq!(parse_ap(&missing_bssid).err(), Some(Error::Rpc));
}

#[test]
fn access_point_maps_security_modes() {
    let bssid = [1; 6];
    for (code, expected) in [
        (0, Security::Open),
        (3, Security::Wpa2),
        (4, Security::Wpa2),
        (7, Security::Wpa2),
        (1, Security::Unsupported),
        (2, Security::Unsupported),
        (5, Security::Unsupported),
        (6, Security::Unsupported),
        (255, Security::Unsupported),
    ] {
        let raw = ap_record(b"x", &bssid, None, Some(code));
        assert_eq!(parse_ap(&raw).unwrap().security, expected, "code {code}");
    }
}

fn ad(kind: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![(value.len() + 1) as u8, kind];
    out.extend_from_slice(value);
    out
}

fn advertisement(kind: u8, address: [u8; 6], data: &[u8], rssi: u8) -> Vec<u8> {
    let mut out = vec![0, kind];
    for byte in address.into_iter().rev() {
        out.push(byte);
    }
    out.push(data.len() as u8);
    out.extend_from_slice(data);
    out.push(rssi);
    out
}

fn adv_event(reports: &[Vec<u8>]) -> Vec<u8> {
    let mut params = vec![2, reports.len() as u8];
    for report in reports {
        params.extend_from_slice(report);
    }
    let mut event = vec![62, params.len() as u8];
    event.extend_from_slice(&params);
    event
}

type Found = ([u8; 6], bool, i8, Vec<u8>);

fn found(event: &[u8]) -> Result<(u8, Vec<Found>), Error> {
    let mut reports = Vec::new();
    let count = wireless::hosted::scan::advertisements(event, |report| {
        reports.push((
            report.address,
            report.random,
            report.rssi,
            report.name.to_vec(),
        ));
    })?;
    Ok((count, reports))
}

#[test]
fn advertisements_parse_reports_addresses_and_names() {
    let first_addr = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let second_addr = [0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6];
    let mut mixed = ad(0x01, &[0x06]);
    mixed.extend_from_slice(&ad(0x08, b"Short"));
    mixed.extend_from_slice(&ad(0x09, b"Complete"));
    let first = advertisement(0, first_addr, &mixed, 0xc0);
    let second = advertisement(3, second_addr, &ad(0x09, b"Two"), 0x7f);
    let event = adv_event(&[first, second]);
    let expected = (
        2,
        vec![
            (first_addr, false, -64, b"Complete".to_vec()),
            (second_addr, true, 127, b"Two".to_vec()),
        ],
    );
    assert_eq!(found(&event).unwrap(), expected);
    let mut prefixed = vec![4];
    prefixed.extend_from_slice(&event);
    assert_eq!(found(&prefixed).unwrap(), expected);
}

#[test]
fn advertisements_select_complete_or_short_names() {
    let addr = [1, 2, 3, 4, 5, 6];
    let mut terminated = ad(0x08, b"Short");
    terminated.push(0);
    terminated.extend_from_slice(&ad(0x09, b"Ignored"));
    let mut malformed = ad(0x08, b"Short");
    malformed.extend_from_slice(&[5, 0x09, b'a', b'b']);
    let mut complete_after_short = ad(0x08, b"Short");
    complete_after_short.extend_from_slice(&ad(0x09, b"Complete"));
    let cases = [
        (Vec::new(), Vec::new()),
        (ad(0x08, b"Short"), b"Short".to_vec()),
        (complete_after_short, b"Complete".to_vec()),
        (terminated, b"Short".to_vec()),
        (malformed, b"Short".to_vec()),
        (ad(0x09, &[b'x'; 29]), vec![b'x'; 29]),
    ];
    for (data, expected) in cases {
        let event = adv_event(&[advertisement(0, addr, &data, 0)]);
        let (count, reports) = found(&event).unwrap();
        assert_eq!(count, 1);
        assert_eq!(reports[0].3, expected);
    }
}

#[test]
fn advertisements_reject_bad_lengths_and_count_mismatch() {
    let addr = [1, 2, 3, 4, 5, 6];
    let report = advertisement(0, addr, &ad(0x09, b"x"), 0);

    assert_eq!(found(&[]).unwrap(), (0, Vec::new()));
    assert_eq!(found(&[0x0e, 0x00]).unwrap(), (0, Vec::new()));
    assert_eq!(found(&[62, 2, 2, 0]).unwrap(), (0, Vec::new()));

    assert_eq!(found(&[62, 3, 2, 0]).err(), Some(Error::Length));
    assert_eq!(found(&[62, 2, 2, 0, 0]).err(), Some(Error::Length));

    let mut over_count = adv_event(std::slice::from_ref(&report));
    over_count[3] = 2;
    assert_eq!(found(&over_count).err(), Some(Error::Length));

    let mut extra = adv_event(std::slice::from_ref(&report));
    extra.push(0);
    extra[1] = (extra.len() - 2) as u8;
    assert_eq!(found(&extra).err(), Some(Error::Length));

    let mut short_header = adv_event(std::slice::from_ref(&report));
    short_header.truncate(2 + 2 + 5);
    short_header[1] = (short_header.len() - 2) as u8;
    assert_eq!(found(&short_header).err(), Some(Error::Length));

    let mut cut_data = report.clone();
    cut_data[8] = 5;
    assert_eq!(found(&adv_event(&[cut_data])).err(), Some(Error::Length));

    let mut no_rssi = report.clone();
    no_rssi.pop();
    assert_eq!(found(&adv_event(&[no_rssi])).err(), Some(Error::Length));

    let oversized = advertisement(0, addr, &[0u8; 32], 0);
    assert_eq!(found(&adv_event(&[oversized])).err(), Some(Error::Length));
}
