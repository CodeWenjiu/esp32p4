use coprocessor::{Error, Frame, MAX_PAYLOAD, Reply, Request};

fn with_crc(mut frame: Frame) -> Frame {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&frame[..60]);
    frame[60..].copy_from_slice(&hasher.finalize().to_le_bytes());
    frame
}

#[test]
fn info_frame_has_fixed_layout() {
    let frame = Request::Info.encode(0).unwrap();
    let mut expected = [0; 64];
    expected[..8].copy_from_slice(&[b'C', b'P', 1, 1, 0, 0, 0, 0]);
    expected[60..].copy_from_slice(&[0xc2, 0xc0, 0x55, 0x15]);
    assert_eq!(frame, expected);
    assert_eq!(Request::decode(&frame), Ok((0, Request::Info)));
}

#[test]
fn rejects_bad_magic() {
    let mut frame = Request::Info.encode(1).unwrap();
    frame[0] = b'X';
    assert_eq!(Request::decode(&with_crc(frame)), Err(Error::Magic));
}

#[test]
fn rejects_bad_crc() {
    let mut frame = Request::Info.encode(1).unwrap();
    frame[60] ^= 1;
    assert_eq!(Request::decode(&frame), Err(Error::Integrity));
}

#[test]
fn rejects_bad_version_after_crc_is_valid() {
    let mut frame = Request::Info.encode(1).unwrap();
    frame[2] = 2;
    let frame = with_crc(frame);
    assert_eq!(Request::decode(&frame), Err(Error::Version(2)));
}

#[test]
fn rejects_nonzero_padding() {
    let mut frame = Request::Info.encode(1).unwrap();
    frame[8] = 1;
    let frame = with_crc(frame);
    assert_eq!(Request::decode(&frame), Err(Error::Padding));
}

#[test]
fn rejects_oversized_payload() {
    assert_eq!(
        Request::Checksum(&[0; MAX_PAYLOAD + 1]).encode(0),
        Err(Error::Length)
    );
    let mut frame = Request::Checksum(&[]).encode(0).unwrap();
    frame[6..8].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_eq!(Request::decode(&with_crc(frame)), Err(Error::Length));
}

#[test]
fn rejects_operation_length_mismatch() {
    let mut info_with_data = Request::Info.encode(1).unwrap();
    info_with_data[6] = 1;
    info_with_data[8] = 1;
    let info_with_data = with_crc(info_with_data);
    assert_eq!(Request::decode(&info_with_data), Err(Error::Length));

    let info_reply = Reply::Info { max_payload: 52 }.encode(1);
    assert_eq!(
        Request::Info.reply(1, &info_reply),
        Ok(Reply::Info { max_payload: 52 })
    );
    let mut short_reply = info_reply;
    short_reply[6..8].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        Request::Info.reply(1, &with_crc(short_reply)),
        Err(Error::Length)
    );
}

#[test]
fn rejects_direction_and_operation_mismatch() {
    let request_frame = Request::Info.encode(1).unwrap();
    assert_eq!(
        Request::Info.reply(1, &request_frame),
        Err(Error::Opcode(1))
    );

    let checksum_reply = Reply::Checksum(0x1234).encode(1);
    assert_eq!(Request::decode(&checksum_reply), Err(Error::Opcode(0x82)));
    assert_eq!(
        Request::Info.reply(1, &checksum_reply),
        Err(Error::Opcode(0x82))
    );
}
