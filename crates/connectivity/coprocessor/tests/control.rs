use coprocessor::{CAP_CHECKSUM, CAP_STATUS, Denial, Error, Ready, Reply, Request, Status};

fn with_crc(mut frame: coprocessor::Frame) -> coprocessor::Frame {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&frame[..60]);
    frame[60..].copy_from_slice(&hasher.finalize().to_le_bytes());
    frame
}

#[test]
fn ready_roundtrip_and_fixed_sequence() {
    let firmware = [0x1122, 0x3344, 0x5566];
    let frame = Ready { firmware }.encode();
    assert_eq!(&frame[4..6], &[0, 0]);
    assert_eq!(Ready::decode(&frame), Ok(Ready { firmware }));

    let mut wrong_sequence = frame;
    wrong_sequence[4..6].copy_from_slice(&7u16.to_le_bytes());
    assert_eq!(
        Ready::decode(&with_crc(wrong_sequence)),
        Err(Error::Sequence)
    );
}

#[test]
fn ready_rejects_wrong_direction_and_corruption() {
    let frame = Ready {
        firmware: [1, 2, 3],
    }
    .encode();

    let mut wrong_direction = frame;
    wrong_direction[3] |= 0x80;
    assert_eq!(
        Ready::decode(&with_crc(wrong_direction)),
        Err(Error::Opcode(0xc0))
    );

    let mut corrupt = frame;
    corrupt[8] ^= 1;
    assert_eq!(Ready::decode(&corrupt), Err(Error::Integrity));
}

#[test]
fn open_roundtrip_and_opened_reply() {
    let request = Request::Open {
        min: 1,
        max: 2,
        required: CAP_STATUS,
    };
    let frame = request.encode(5).unwrap();
    assert_eq!(Request::decode(&frame), Ok((5, request)));

    let reply_frame = Reply::Opened {
        revision: 2,
        capabilities: CAP_STATUS | CAP_CHECKSUM,
    }
    .encode(5);
    assert_eq!(
        request.reply(5, &reply_frame),
        Ok(Reply::Opened {
            revision: 2,
            capabilities: CAP_STATUS | CAP_CHECKSUM,
        })
    );
}

#[test]
fn open_denial_roundtrip_only_matches_open() {
    let request = Request::Open {
        min: 1,
        max: 2,
        required: CAP_STATUS,
    };
    let revision = Reply::Denied(Denial::Revision).encode(9);
    assert_eq!(
        request.reply(9, &revision),
        Ok(Reply::Denied(Denial::Revision))
    );
    let capabilities = Reply::Denied(Denial::Capabilities).encode(9);
    assert_eq!(
        request.reply(9, &capabilities),
        Ok(Reply::Denied(Denial::Capabilities))
    );
    assert!(Request::Status.reply(9, &revision).is_err());

    let mut tail = capabilities;
    tail[13] = 0x7f;
    assert_eq!(request.reply(9, &with_crc(tail)), Err(Error::Negotiation));
}

#[test]
fn open_rejects_out_of_range_revision_and_missing_required() {
    let request = Request::Open {
        min: 2,
        max: 4,
        required: CAP_STATUS | CAP_CHECKSUM,
    };

    for revision in [1, 5] {
        let frame = Reply::Opened {
            revision,
            capabilities: CAP_STATUS | CAP_CHECKSUM,
        }
        .encode(7);
        assert!(request.reply(7, &frame).is_err());
    }

    let frame = Reply::Opened {
        revision: 3,
        capabilities: CAP_STATUS,
    }
    .encode(7);
    assert!(request.reply(7, &frame).is_err());
}

#[test]
fn open_rejects_wrong_reply_length() {
    let request = Request::Open {
        min: 1,
        max: 2,
        required: CAP_STATUS,
    };
    let mut frame = Reply::Opened {
        revision: 1,
        capabilities: CAP_STATUS,
    }
    .encode(3);
    frame[6..8].copy_from_slice(&0u16.to_le_bytes());
    frame[8..60].fill(0);
    assert_eq!(request.reply(3, &with_crc(frame)), Err(Error::Length));
}

#[test]
fn status_roundtrip_with_asymmetric_bytes() {
    let request = Request::Status;
    let frame = request.encode(0x1234).unwrap();
    assert_eq!(Request::decode(&frame), Ok((0x1234, Request::Status)));

    let status = Status {
        uptime_ms: 0x0102_0304_0506_0708,
        requests: 0x1122_3344,
        checksum_bytes: 0x5566_7788,
    };
    let reply_frame = Reply::Status(status).encode(0x1234);
    assert_eq!(
        request.reply(0x1234, &reply_frame),
        Ok(Reply::Status(status))
    );
}
