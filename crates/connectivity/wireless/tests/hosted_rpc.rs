use wireless::hosted::Error;
use wireless::hosted::rpc::{
    Bluetooth, CONFIG, DISCONNECTED, FEATURE, Fields, GET_MAC, INIT, Message, Packet, Station,
    bluetooth, configure, request,
};
use wireless::hosted::{
    Frame, HCI, SERIAL, STA,
    coexist::{Action, Failure, Scanner, Wifi},
};

fn varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 128 {
        out.push(value as u8 | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn nested(out: &mut Vec<u8>, tag: u32, body: &[u8]) {
    varint(out, tag << 3 | 2);
    varint(out, body.len() as u32);
    out.extend_from_slice(body);
}

fn message(kind: u32, id: u32, uid: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![1, 6, 0];
    out.extend_from_slice(if kind == 2 { b"RPCRsp" } else { b"RPCEvt" });
    out.extend_from_slice(&[2, 0, 0]);
    out.push(8);
    varint(&mut out, kind);
    out.push(16);
    varint(&mut out, id);
    out.push(24);
    varint(&mut out, uid);
    nested(&mut out, id, body);
    let len = (out.len() - 12) as u16;
    out[10..12].copy_from_slice(&len.to_le_bytes());
    out
}

fn request_fields(packet: &Packet, len: usize) -> Fields<'_> {
    assert_eq!(&packet[..3], &[1, 6, 0]);
    assert_eq!(&packet[3..9], b"RPCRsp");
    assert_eq!(packet[9], 2);
    assert_eq!(
        usize::from(u16::from_le_bytes([packet[10], packet[11]])),
        len - 12
    );
    Fields(&packet[12..len])
}

#[test]
fn handwritten_response_and_event() {
    let mut body = Vec::new();
    nested(&mut body, 1, &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
    let raw = message(2, GET_MAC + 0x100, 0x123456, &body);
    let msg = Message::parse(&raw).unwrap();
    assert_eq!((msg.id, msg.uid), (GET_MAC + 0x100, 0x123456));
    assert_eq!(
        msg.fields.bytes(1).unwrap(),
        &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]
    );

    let mut event = vec![8];
    varint(&mut event, 7);
    let raw = message(3, DISCONNECTED, 0, &event);
    let msg = Message::parse(&raw).unwrap();
    assert_eq!((msg.id, msg.uid), (DISCONNECTED, 0));
    assert_eq!(msg.fields.number(1).unwrap(), 7);
}

#[test]
fn truncated_and_bad_length_messages() {
    let mut raw = message(2, GET_MAC + 0x100, 9, &[0x0a, 6, 1, 2, 3, 4, 5, 6]);
    let len = (raw.len() - 13) as u16;
    raw[10..12].copy_from_slice(&len.to_le_bytes());
    assert_eq!(Message::parse(&raw).err(), Some(Error::Rpc));

    let raw = message(2, GET_MAC + 0x100, 9, &[0x0a, 6, 1, 2]);
    assert_eq!(
        Message::parse(&raw).unwrap().fields.bytes(1).err(),
        Some(Error::Rpc)
    );
}

#[test]
fn requests_encode_tlv_uid_commands_and_fictional_config() {
    let mut packet = Packet::new([0; 192]);
    let uid = 0x7f00_1234;
    let n = request(&mut packet, INIT, uid, None).unwrap();
    let root = request_fields(&packet, n);
    assert_eq!(root.number(2).unwrap(), INIT);
    assert_eq!(root.number(3).unwrap(), uid);
    let init = Fields(Fields(root.bytes(INIT).unwrap()).bytes(1).unwrap());
    assert_eq!(init.number(15).unwrap(), 752);

    assert_eq!(request(&mut packet, CONFIG, uid, None), Err(Error::Rpc));
    let ssid = b"test-ssid";
    let pmk = [0x5a; 32];
    let n = request(&mut packet, CONFIG, uid, Some((ssid, &pmk))).unwrap();
    let root = request_fields(&packet, n);
    assert_eq!(root.number(2).unwrap(), CONFIG);
    assert_eq!(root.number(3).unwrap(), uid);
    let profile = Fields(
        Fields(Fields(root.bytes(CONFIG).unwrap()).bytes(2).unwrap())
            .bytes(2)
            .unwrap(),
    );
    assert_eq!(profile.bytes(1).unwrap(), ssid);
    assert_eq!(profile.bytes(2).unwrap(), &b"5a".repeat(32)[..]);
    assert_eq!(
        request(&mut packet, 0x7ff, uid, None).err(),
        Some(Error::Unsupported)
    );
}

#[test]
fn bluetooth_wire_values_and_feature_id() {
    let mut packet = Packet::new([0; 192]);
    let uid = 0x7f00_1234;
    for (command, value) in [
        (Bluetooth::Init, 1),
        (Bluetooth::Deinit, 2),
        (Bluetooth::Enable, 3),
        (Bluetooth::Disable, 4),
    ] {
        let n = bluetooth(&mut packet, uid, command).unwrap();
        let root = request_fields(&packet, n);
        assert_eq!(root.number(1).unwrap(), 1);
        assert_eq!(root.number(2).unwrap(), FEATURE);
        assert_eq!(FEATURE, 0x183);
        assert_eq!(root.number(3).unwrap(), uid);
        let body = Fields(root.bytes(FEATURE).unwrap());
        assert_eq!(body.number(1).unwrap(), 1);
        assert_eq!(body.number(2).unwrap(), value);
    }
    assert_eq!(
        request(&mut packet, FEATURE, uid, None).err(),
        Some(Error::Rpc)
    );
}

fn configure_profile(packet: &Packet, len: usize) -> Fields<'_> {
    let root = request_fields(packet, len);
    let config = Fields(root.bytes(CONFIG).unwrap());
    Fields(Fields(config.bytes(2).unwrap()).bytes(2).unwrap())
}

#[test]
fn configure_open_station_with_and_without_bssid() {
    let mut packet = Packet::new([0; 192]);
    let uid = 0x7f00_5678;
    let bssid = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
    let n = configure(
        &mut packet,
        uid,
        Station {
            ssid: b"test-ssid",
            bssid: Some(&bssid),
            pmk: None,
        },
    )
    .unwrap();
    let root = request_fields(&packet, n);
    assert_eq!(root.number(2).unwrap(), CONFIG);
    assert_eq!(root.number(3).unwrap(), uid);
    let profile = configure_profile(&packet, n);
    assert_eq!(profile.bytes(1).unwrap(), b"test-ssid");
    assert_eq!(profile.bytes(2).unwrap(), &b""[..]);
    assert_eq!(profile.number(4).unwrap(), 1);
    assert_eq!(profile.bytes(5).unwrap(), &bssid);
    assert_eq!(profile.bytes(9).err(), Some(Error::Rpc));
    assert_eq!(Fields(profile.bytes(10).unwrap()).number(1).unwrap(), 1);

    let n = configure(
        &mut packet,
        uid,
        Station {
            ssid: b"x",
            bssid: None,
            pmk: None,
        },
    )
    .unwrap();
    let profile = configure_profile(&packet, n);
    assert_eq!(profile.bytes(1).unwrap(), b"x");
    assert_eq!(profile.bytes(2).unwrap(), &b""[..]);
    assert_eq!(profile.number(4).unwrap(), 0);
    assert_eq!(profile.bytes(5).err(), Some(Error::Rpc));
    assert_eq!(profile.bytes(9).err(), Some(Error::Rpc));
}

#[test]
fn configure_wpa2_station_max_profile_and_ssid_limits() {
    let mut packet = Packet::new([0; 192]);
    let uid = 0x7f00_1234;
    let bssid = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
    let mut pmk = [0u8; 32];
    pmk[0] = 0x0f;
    pmk[1] = 0xa5;
    let ssid = [b's'; 32];
    let n = configure(
        &mut packet,
        uid,
        Station {
            ssid: &ssid,
            bssid: Some(&bssid),
            pmk: Some(&pmk),
        },
    )
    .unwrap();
    assert_eq!(n, 148);
    let profile = configure_profile(&packet, n);
    assert_eq!(profile.bytes(1).unwrap(), &ssid);
    let mut hex = String::new();
    for byte in pmk {
        hex.push_str(&format!("{byte:02x}"));
    }
    assert_eq!(profile.bytes(2).unwrap(), hex.as_bytes());
    assert_eq!(profile.number(4).unwrap(), 1);
    assert_eq!(profile.bytes(5).unwrap(), &bssid);
    assert_eq!(Fields(profile.bytes(9).unwrap()).number(2).unwrap(), 3);
    assert_eq!(Fields(profile.bytes(10).unwrap()).number(1).unwrap(), 1);

    for ssid in [&[][..], &[b's'; 33][..], &b"a\0b"[..], &b"ssid\0"[..]] {
        let n = configure(
            &mut packet,
            uid,
            Station {
                ssid,
                bssid: None,
                pmk: None,
            },
        );
        assert_eq!(n.err(), Some(Error::Rpc), "ssid {ssid:?}");
    }
}

fn feature_reply(uid: u32, status: u8) -> Vec<u8> {
    message(2, FEATURE + 0x100, uid, &[8, status])
}

fn hci_complete(lo: u8, hi: u8, status: u8) -> Vec<u8> {
    vec![4, 14, 4, 0, lo, hi, status]
}

fn advertising(name: &[u8]) -> Vec<u8> {
    let mut ad = vec![(name.len() + 1) as u8, 9];
    ad.extend_from_slice(name);
    let mut body = vec![2, 1, 0, 1, 1, 2, 3, 4, 5, 6, ad.len() as u8];
    body.extend_from_slice(&ad);
    body.push(0xc4);
    let mut event = vec![4, 62, body.len() as u8];
    event.extend_from_slice(&body);
    event
}

fn feed(s: &mut Scanner, now: u64, uid: &mut u32, interface: u8, payload: &[u8]) -> Action {
    s.step(now, uid, Some(Frame { interface, payload }), |_| {})
        .unwrap()
        .1
}

#[test]
fn coexist_scan_listen_and_restart() {
    let mut s = Scanner::default();
    let mut uid = 0x100u32;
    assert!(!s.active());
    s.start();
    assert!(s.active());
    assert!(matches!(
        s.step(0, &mut uid, None, |_| {}).unwrap().1,
        Action::Feature(Bluetooth::Init)
    ));
    assert_eq!(uid, 0x101);
    let sta = [1u8, 2, 3];
    let (wifi, action) = s
        .step(
            1,
            &mut uid,
            Some(Frame {
                interface: STA,
                payload: &sta,
            }),
            |_| {},
        )
        .unwrap();
    assert!(matches!(wifi, Wifi::Ethernet(p) if p == &sta[..]));
    assert!(matches!(action, Action::Wait));
    assert!(matches!(
        feed(&mut s, 2, &mut uid, SERIAL, &feature_reply(0x9999, 0)),
        Action::Wait
    ));
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 3, &mut uid, SERIAL, &ok),
        Action::Feature(Bluetooth::Enable)
    ));
    assert_eq!(uid, 0x102);
    let ok = feature_reply(uid, 0);
    let mut action = feed(&mut s, 4, &mut uid, SERIAL, &ok);
    let mut now = 5u64;
    for (lo, hi) in [(3u8, 12u8), (1, 12), (1, 32), (11, 32), (12, 32)] {
        let Action::Hci(cmd) = action else {
            panic!("expected setup")
        };
        assert_eq!(cmd[..2], [lo, hi]);
        assert!(matches!(
            feed(&mut s, now, &mut uid, HCI, &hci_complete(0xff, 0xff, 0)),
            Action::Wait
        ));
        now += 1;
        action = feed(&mut s, now, &mut uid, HCI, &hci_complete(lo, hi, 0));
        now += 1;
    }
    assert!(matches!(action, Action::Wait));
    let deadline = now - 1 + 2000;
    let mut seen = 0;
    let report = advertising(b"ab");
    let (wifi, action) = s
        .step(
            now,
            &mut uid,
            Some(Frame {
                interface: HCI,
                payload: &report,
            }),
            |ad| {
                assert_eq!(
                    (ad.address, ad.random, ad.rssi, ad.name),
                    ([6u8, 5, 4, 3, 2, 1], true, -60i8, &b"ab"[..])
                );
                seen += 1;
            },
        )
        .unwrap();
    assert!(matches!(wifi, Wifi::Idle));
    assert!(matches!(action, Action::Wait));
    assert_eq!(seen, 1);
    let disc = message(3, DISCONNECTED, 0, &[]);
    let (wifi, action) = s
        .step(
            now + 1,
            &mut uid,
            Some(Frame {
                interface: SERIAL,
                payload: &disc,
            }),
            |_| {},
        )
        .unwrap();
    assert!(matches!(wifi, Wifi::Disconnected));
    assert!(matches!(action, Action::Wait));
    assert!(matches!(
        s.step(deadline - 1, &mut uid, None, |_| {}).unwrap().1,
        Action::Wait
    ));
    let action = s.step(deadline, &mut uid, None, |_| {}).unwrap().1;
    let Action::Hci(stop) = action else {
        panic!("expected stop")
    };
    assert_eq!(stop, &[12, 32, 2, 0, 0]);
    assert!(matches!(
        feed(
            &mut s,
            deadline + 1,
            &mut uid,
            HCI,
            &hci_complete(12, 32, 0)
        ),
        Action::Feature(Bluetooth::Disable)
    ));
    assert_eq!(uid, 0x103);
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, deadline + 2, &mut uid, SERIAL, &ok),
        Action::Feature(Bluetooth::Deinit)
    ));
    assert_eq!(uid, 0x104);
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, deadline + 3, &mut uid, SERIAL, &ok),
        Action::Complete(Ok(1))
    ));
    assert!(!s.active());
    s.start();
    assert!(s.active());
    assert!(matches!(
        s.step(deadline + 4, &mut uid, None, |_| {}).unwrap().1,
        Action::Feature(Bluetooth::Init)
    ));
    assert_eq!(uid, 0x105);
}

#[test]
fn coexist_failure_teardown_and_timeout() {
    let mut s = Scanner::default();
    let mut uid = 0x200u32;
    s.start();
    assert!(matches!(
        s.step(0, &mut uid, None, |_| {}).unwrap().1,
        Action::Feature(Bluetooth::Init)
    ));
    let sta = [7u8];
    let (wifi, action) = s
        .step(
            2999,
            &mut uid,
            Some(Frame {
                interface: STA,
                payload: &sta,
            }),
            |_| {},
        )
        .unwrap();
    assert!(matches!(wifi, Wifi::Ethernet(p) if p == &sta[..]));
    assert!(matches!(action, Action::Wait));
    assert!(matches!(
        s.step(3000, &mut uid, None, |_| {}).unwrap().1,
        Action::Complete(Err(Failure::Timeout))
    ));
    assert!(!s.active());
    s.start();
    assert!(matches!(
        s.step(4000, &mut uid, None, |_| {}).unwrap().1,
        Action::Feature(Bluetooth::Init)
    ));
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 4001, &mut uid, SERIAL, &ok),
        Action::Feature(Bluetooth::Enable)
    ));
    let fail = feature_reply(uid, 5);
    assert!(matches!(
        feed(&mut s, 4002, &mut uid, SERIAL, &fail),
        Action::Feature(Bluetooth::Deinit)
    ));
    assert_eq!(uid, 0x204);
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 4003, &mut uid, SERIAL, &ok),
        Action::Complete(Err(Failure::Rpc(5)))
    ));
    assert!(!s.active());
    s.start();
    assert!(matches!(
        s.step(5000, &mut uid, None, |_| {}).unwrap().1,
        Action::Feature(Bluetooth::Init)
    ));
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 5001, &mut uid, SERIAL, &ok),
        Action::Feature(Bluetooth::Enable)
    ));
    let ok = feature_reply(uid, 0);
    let Action::Hci(cmd) = feed(&mut s, 5002, &mut uid, SERIAL, &ok) else {
        panic!("expected setup")
    };
    assert_eq!(cmd[..2], [3, 12]);
    let bad = hci_complete(3, 12, 9);
    assert!(matches!(
        feed(&mut s, 5003, &mut uid, HCI, &bad),
        Action::Feature(Bluetooth::Disable)
    ));
    assert_eq!(uid, 0x207);
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 5004, &mut uid, SERIAL, &ok),
        Action::Feature(Bluetooth::Deinit)
    ));
    assert_eq!(uid, 0x208);
    let ok = feature_reply(uid, 0);
    assert!(matches!(
        feed(&mut s, 5005, &mut uid, SERIAL, &ok),
        Action::Complete(Err(Failure::Hci(9)))
    ));
    assert!(!s.active());
}
