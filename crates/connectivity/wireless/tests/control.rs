use wireless::aic8800::{
    BLOCK_SIZE,
    control::{Error, IdentityWord, decode, encode},
};

const BLOCK: usize = BLOCK_SIZE as usize;
const PATTERN: u32 = 0x1234_5678;

fn response(id: u16, size: u16, pattern: u32, params: &[u8]) -> Vec<u8> {
    let len = 12 + params.len();
    let mut frame = vec![0u8; 4 + len];
    frame[..2].copy_from_slice(&(len as u16).to_le_bytes());
    frame[2] = 0x11;
    frame[3] = 0x5a;
    frame[4..6].copy_from_slice(&id.to_le_bytes());
    frame[10..12].copy_from_slice(&size.to_le_bytes());
    frame[12..16].copy_from_slice(&pattern.to_le_bytes());
    frame[16..].copy_from_slice(params);
    frame
}

fn block(frame: &[u8]) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..frame.len()].copy_from_slice(frame);
    block
}

#[test]
fn identity_requests_match_fixed_crc_vectors_and_zero_padding() {
    // CRC-8/0x07 (MSB-first, init=0) of header [0x10, 0x00, 0x11] is 0xd5.
    let cases = [
        (
            IdentityWord::Chip,
            [
                0x10, 0x00, 0x11, 0xd5, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x01, 0x00, 0x64, 0x00,
                0x04, 0x00, 0x00, 0x00, 0x50, 0x40,
            ],
        ),
        (
            IdentityWord::Sub,
            [
                0x10, 0x00, 0x11, 0xd5, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x01, 0x00, 0x64, 0x00,
                0x04, 0x00, 0x20, 0x00, 0x00, 0x00,
            ],
        ),
    ];
    for (word, expected) in cases {
        let mut block = [0xff; BLOCK];
        assert_eq!(word.request(&mut block), Ok(()));
        assert_eq!(&block[..20], &expected[..]);
        assert!(block[20..].iter().all(|&byte| byte == 0));
    }
}

#[test]
fn encode_enforces_parameter_and_output_limits() {
    let mut full = [0xa5; 1536];
    let params = [0x3c; 1520];
    assert_eq!(encode(&mut full, 0x1234, 0x5678, &params), Ok(1536));
    assert_eq!(&full[16..], &params[..]);
    assert_eq!(encode(&mut full, 0, 0, &[0; 1521]), Err(Error::TooLong));

    // Non-aligned transfers carry a four-byte zero tail before rounding.
    assert_eq!(encode(&mut full, 0, 0, &[1; 492]), Ok(1024));
    assert_eq!(encode(&mut full, 0, 0, &[1; 496]), Ok(512));
    let mut short = [0u8; 511];
    assert_eq!(encode(&mut short, 0, 0, &[0; 4]), Err(Error::Truncated));
    let mut short = [0u8; 1535];
    assert_eq!(encode(&mut short, 0, 0, &params), Err(Error::Truncated));
}

#[test]
fn decodes_pattern_response_and_aligned_multiple_frames() {
    let params = [0x00, 0x00, 0x50, 0x40, 0xcd, 0xab, 0x34, 0x12];
    let first = response(0x0401, 8, PATTERN, &params);
    assert_eq!(first.len(), 24);
    let second = response(0x0402, 4, 0x8765_4321, &[1, 2, 3, 4]);

    let mut joined = first.clone();
    joined.extend_from_slice(&second);
    let (first_reply, rest) = decode(&joined).unwrap();
    assert_eq!(first_reply.id, 0x0401);
    assert_eq!(first_reply.params, &params[..]);
    assert_eq!(rest, second.as_slice());

    let mut padded = response(0x0403, 5, 0, &[1, 2, 3, 4, 5]);
    assert_eq!(padded.len(), 21);
    padded.resize(24, 0);
    padded.extend_from_slice(&second);
    let (response, rest) = decode(&padded).unwrap();
    assert_eq!(response.params, &[1, 2, 3, 4, 5][..]);
    assert_eq!(rest, second.as_slice());
}

#[test]
fn confirms_identity_words_with_pattern() {
    for (word, address, value) in [
        (IdentityWord::Chip, 0x4050_0000u32, 0x1234_abcdu32),
        (IdentityWord::Sub, 0x0000_0020u32, 0x5678_ef01u32),
    ] {
        let mut params = [0u8; 8];
        params[..4].copy_from_slice(&address.to_le_bytes());
        params[4..].copy_from_slice(&value.to_le_bytes());
        let block = block(&response(0x0401, 8, PATTERN, &params));
        assert_eq!(word.confirm(&block), Ok(value));
    }
}

#[test]
fn confirm_rejects_wrong_address_id_and_parameter_length() {
    let params = [0x20, 0x00, 0x00, 0x00, 0x11, 0x22, 0x33, 0x44];
    let wrong_addr = block(&response(0x0401, 8, PATTERN, &params));
    assert_eq!(
        IdentityWord::Chip.confirm(&wrong_addr),
        Err(Error::WrongAddress(0x20))
    );

    let wrong_id = block(&response(0x0400, 8, PATTERN, &params));
    assert_eq!(
        IdentityWord::Chip.confirm(&wrong_id),
        Err(Error::UnexpectedId(0x0400))
    );

    for len in [4usize, 9] {
        let params = [0u8; 9];
        let block = block(&response(0x0401, len as u16, PATTERN, &params[..len]));
        assert_eq!(
            IdentityWord::Chip.confirm(&block),
            Err(Error::InvalidLength(len))
        );
    }
}

#[test]
fn decode_rejects_truncated_overlong_and_wrong_type_frames() {
    assert_eq!(decode(&[0x14, 0x00, 0x11]).unwrap_err(), Error::Truncated);

    let frame = response(0x0401, 8, PATTERN, &[0; 8]);
    assert_eq!(decode(&frame[..23]).unwrap_err(), Error::Truncated);

    let frame = response(0x0401, 5, PATTERN, &[1, 2, 3, 4, 5]);
    assert_eq!(decode(&frame).unwrap_err(), Error::Truncated);

    assert_eq!(
        decode(&[0x14, 0x00, 0x12, 0x5a]).unwrap_err(),
        Error::UnexpectedHeader([0x14, 0x00, 0x12, 0x5a])
    );

    for len in [11u16, 0x1000] {
        let frame = [len as u8, (len >> 8) as u8, 0x11, 0];
        assert_eq!(
            decode(&frame).unwrap_err(),
            Error::InvalidLength(len as usize)
        );
    }

    let frame = response(0x0401, 12, PATTERN, &[0; 8]);
    assert_eq!(decode(&frame).unwrap_err(), Error::InvalidLength(12));

    let frame = response(0x0401, 1025, PATTERN, &[0; 1028]);
    assert_eq!(decode(&frame).unwrap_err(), Error::InvalidLength(1025));
}

#[test]
fn allows_1028_parameters_only_for_message_0c12() {
    let params: Vec<u8> = (0..1028).map(|i| i as u8).collect();
    let frame = response(0x0c12, 1028, PATTERN, &params);
    let (reply, rest) = decode(&frame).unwrap();
    assert_eq!(reply.id, 0x0c12);
    assert_eq!(reply.params, &params[..]);
    assert!(rest.is_empty());

    let frame = response(0x0c12, 1024, PATTERN, &params[..1024]);
    assert_eq!(decode(&frame).unwrap().0.params, &params[..1024]);

    // Enough payload exists, but 0x0c12 still stops at 1028.
    let wide = vec![0x44; 1032];
    let frame = response(0x0c12, 1029, PATTERN, &wide);
    assert_eq!(decode(&frame).unwrap_err(), Error::InvalidLength(1029));

    // Every other message keeps the 1024-byte parameter ceiling.
    for id in [0x0401u16, 0x0c11, 0x0c13] {
        let frame = response(id, 1025, PATTERN, &params);
        assert_eq!(decode(&frame).unwrap_err(), Error::InvalidLength(1025));
    }
}
