use coprocessor::{
    Error, Frame,
    packet::{Command, Descriptor, MTU, Response},
};

fn offer(length: u16) -> Frame {
    let mut frame = [0; 64];
    frame[..9].copy_from_slice(&[b'C', b'P', 1, 5, 0x34, 0x12, 7, 0, 3]);
    frame[9..11].copy_from_slice(&length.to_le_bytes());
    frame[11..15].copy_from_slice(&0xcbf4_3926u32.to_le_bytes());
    let mut crc = crc32fast::Hasher::new();
    crc.update(&frame[..60]);
    frame[60..].copy_from_slice(&crc.finalize().to_le_bytes());
    frame
}

#[test]
fn descriptor_covers_the_entire_body_independently_of_the_header() {
    let data = b"123456789";
    let packet = Descriptor::new(3, data).unwrap();
    let request = offer(9);
    assert_eq!(
        Command::decode(&request),
        Ok(Some((0x1234, Command::Offer(packet))))
    );
    let reply = Response::Packet(Some(packet)).encode(0x1234);
    assert_eq!(reply[3], 0x86);
    assert_eq!(&reply[4..60], &request[4..60]);
    assert_eq!(packet.verify(data), Ok(()));
    assert_eq!(packet.verify(&data[..8]), Err(Error::Length));
    assert_eq!(packet.verify(b"123456780"), Err(Error::Integrity));
}

#[test]
fn reject_bad_length_before_receiving_any_body() {
    for length in [0, MTU as u16 + 1, u16::MAX] {
        assert_eq!(Command::decode(&offer(length)), Err(Error::Length));
    }
    let mut corrupted = offer(9);
    corrupted[8] ^= 1;
    assert_eq!(Command::decode(&corrupted), Err(Error::Integrity));
}
