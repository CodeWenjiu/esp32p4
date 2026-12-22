use wireless::aic8800::hci::{PARAM_BYTES, decode, encode};

fn prefixed(h4: &[u8]) -> Vec<u8> {
    [&(h4.len() as u32).to_le_bytes()[..], h4].concat()
}

fn slot(h4: &[u8]) -> [u8; PARAM_BYTES] {
    let mut out = [0xee; PARAM_BYTES];
    out[..4].copy_from_slice(&(h4.len() as u32).to_le_bytes());
    out[4..4 + h4.len()].copy_from_slice(h4);
    out
}

#[test]
fn encode_writes_prefix_and_zeroes_tail() {
    assert_eq!(PARAM_BYTES, 1028);
    let command = [0x01, 0x03, 0x0c, 0x00];
    let acl = [0x02, 0x01, 0x20, 0x03, 0x00, 0xaa, 0xbb, 0xcc];
    for (h4, len) in [(&command[..], 4u32), (&acl[..], 8)] {
        let mut out = [0xff; PARAM_BYTES];
        encode(&mut out, h4).unwrap();
        assert_eq!(&out[..4], &len.to_le_bytes()[..]);
        assert_eq!(&out[4..4 + h4.len()], h4);
        assert!(out[4 + h4.len()..].iter().all(|&b| b == 0));
    }
    let mut max_acl = vec![0x02, 0x01, 0x20, 0xfb, 0x03];
    max_acl.resize(1024, 0x5a);
    let mut out = [0u8; PARAM_BYTES];
    encode(&mut out, &max_acl).unwrap();
    assert_eq!(&out[4..], &max_acl[..]);
    for h4 in [&[][..], &[0x03][..], &[0x04, 0x0e, 0x00][..]] {
        assert!(encode(&mut out, h4).is_err());
    }
    assert!(encode(&mut out, &[0x01, 0x03, 0x0c, 0x01]).is_err());
    assert!(encode(&mut out, &[0x01, 0x03, 0x0c, 0x00, 0x00]).is_err());
    // Self-consistent 1025-byte ACL (1 type + 4 header + 1020 data).
    max_acl[3..5].copy_from_slice(&1020u16.to_le_bytes());
    max_acl.push(0);
    assert!(encode(&mut out, &max_acl).is_err());
    assert!(decode(&prefixed(&max_acl)).is_err());
}

#[test]
fn decode_accepts_compact_and_nonzero_tail_slot() {
    let event = [0x04, 0x0e, 0x04, 0x01, 0x03, 0x0c, 0x00];
    assert_eq!(decode(&prefixed(&event)).unwrap(), &event[..]);
    assert_eq!(decode(&slot(&event)).unwrap(), &event[..]);
    let acl = [0x02, 0x01, 0x20, 0x03, 0x00, 0xaa, 0xbb, 0xcc];
    assert_eq!(decode(&prefixed(&acl)).unwrap(), &acl[..]);
    assert_eq!(decode(&slot(&acl)).unwrap(), &acl[..]);
    let mut max_event = vec![0x04, 0x0e, 0xff];
    max_event.resize(258, 0x33);
    assert_eq!(decode(&prefixed(&max_event)).unwrap(), max_event.as_slice());
    let mut max_acl = vec![0x02, 0x01, 0x20, 0xfb, 0x03];
    max_acl.resize(1024, 0x44);
    assert_eq!(decode(&prefixed(&max_acl)).unwrap(), max_acl.as_slice());
}

#[test]
fn decode_rejects_bad_lengths_direction_and_internal_mismatch() {
    let event = [0x04, 0x0e, 0x00];
    assert!(decode(&[0u8; 3]).is_err());
    let mut extra = prefixed(&event);
    extra.push(0);
    assert!(decode(&extra).is_err());
    let mut short = prefixed(&event);
    short.pop();
    assert!(decode(&short).is_err());
    let mut over = prefixed(&event);
    over.resize(PARAM_BYTES + 1, 0);
    assert!(decode(&over).is_err());
    let mut short_slot = vec![0u8; PARAM_BYTES - 1];
    short_slot[..4].copy_from_slice(&1024u32.to_le_bytes());
    assert!(decode(&short_slot).is_err());
    assert!(decode(&prefixed(&[0x01, 0x03, 0x0c, 0x00])).is_err());
    assert!(decode(&slot(&[0x01, 0x03, 0x0c, 0x00])).is_err());
    for len in [0u32, 2, 1025, u32::MAX] {
        let mut params = slot(&event);
        params[..4].copy_from_slice(&len.to_le_bytes());
        assert!(decode(&params).is_err());
    }
    let event = [0x04, 0x0e, 0x01, 0x7f];
    assert_eq!(decode(&prefixed(&event)).unwrap(), &event[..]);
    assert!(decode(&prefixed(&[0x04, 0x0e, 0x01])).is_err());
    assert!(decode(&prefixed(&[0x04, 0x0e, 0x01, 0x7f, 0x00])).is_err());
    assert!(decode(&prefixed(&[0x04, 0x0e, 0x02, 0x7f])).is_err());
    for len in [3u32, 5] {
        let mut params = slot(&event);
        params[..4].copy_from_slice(&len.to_le_bytes());
        assert!(decode(&params).is_err());
    }
    let acl = [0x02, 0x01, 0x20, 0x02, 0x00, 0xaa, 0xbb];
    assert_eq!(decode(&prefixed(&acl)).unwrap(), &acl[..]);
    assert!(decode(&prefixed(&[0x02, 0x01, 0x20, 0x02, 0x00])).is_err());
    assert!(decode(&prefixed(&[0x02, 0x01, 0x20, 0x02, 0x00, 0xaa, 0xbb, 0x00])).is_err());
    assert!(decode(&prefixed(&[0x02, 0x01, 0x20, 0x05, 0x00, 0xaa, 0xbb])).is_err());
}
