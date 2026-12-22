#[path = "common/pending.rs"]
mod pending;

use core::ops::ControlFlow;
use pending::{drive_until_ready, yield_once};
use std::collections::VecDeque;
use wireless::aic8800::{
    fullmac::{self, Transport, VersionStage},
    hci::{self, Error},
};

fn message(id: u16, params: &[u8]) -> Vec<u8> {
    let mut frame = vec![0; 16 + params.len().next_multiple_of(4)];
    frame[..2].copy_from_slice(&(12 + params.len() as u16).to_le_bytes());
    frame[2] = 0x11;
    frame[4..6].copy_from_slice(&id.to_le_bytes());
    frame[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
    frame[16..16 + params.len()].copy_from_slice(params);
    frame
}

fn version() -> Vec<u8> {
    let mut data = [0; 28];
    data[0] = 1;
    data[26] = 1;
    message(5, &data)
}

fn event(opcode: u16, credits: u8, status: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0xaa; 1028];
    p[..4].copy_from_slice(&(7 + data.len() as u32).to_le_bytes());
    let [lo, hi] = opcode.to_le_bytes();
    p[4..11].copy_from_slice(&[4, 0x0e, 4 + data.len() as u8, credits, lo, hi, status]);
    p[11..11 + data.len()].copy_from_slice(data);
    message(0x0c12, &p)
}

fn le_features() -> [u8; 8] {
    let mut features = [0; 8];
    features[4] = 0x40;
    features
}

fn ok(opcode: u16, payload: &[u8]) -> Vec<u8> {
    [event(opcode, 1, 0, payload), message(0x0c11, &[1])].concat()
}

fn receive_h4(h4: &[u8]) -> Vec<u8> {
    let mut p = vec![0xaa; 1028];
    p[..4].copy_from_slice(&(h4.len() as u32).to_le_bytes());
    p[4..4 + h4.len()].copy_from_slice(h4);
    message(0x0c12, &p)
}

fn command(opcode: u16) -> Vec<u8> {
    let [lo, hi] = opcode.to_le_bytes();
    vec![0x01, lo, hi, 0]
}

struct Sim<'a> {
    sent: &'a mut Vec<u16>,
    queue: VecDeque<Vec<u8>>,
    rx: Vec<u8>,
}

impl Transport for Sim<'_> {
    type Error = ();

    async fn send(&mut self, frame: &[u8]) -> Result<(), ()> {
        yield_once().await;
        match u16::from_le_bytes([frame[8], frame[9]]) {
            4 => self.sent.push(4),
            0x0c10 => {
                assert_eq!(frame.len(), 1536);
                assert_eq!(&frame[..3], &[0x10, 4, 0x11]);
                assert_eq!(&frame[10..21], &[3, 0, 100, 0, 4, 4, 4, 0, 0, 0, 1]);
                assert!(frame[23..].iter().all(|b| *b == 0));
                self.sent.push(u16::from_le_bytes([frame[21], frame[22]]));
            }
            other => panic!("unexpected command {other:#x}"),
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, ()> {
        yield_once().await;
        self.rx = self.queue.pop_front().unwrap_or_default();
        Ok(self.rx.len())
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }

    async fn wait_ms(&mut self, _: u32) {
        yield_once().await;
    }
}

fn run(responses: Vec<Vec<u8>>, expected: &[u16]) -> Result<hci::Info, Error<()>> {
    let mut sent = Vec::new();
    // The old host left a perfectly valid but stale response before the idle gap.
    let mut queue = VecDeque::from([event(0x1001, 1, 0, &[0; 8]), vec![], vec![]]);
    queue.extend(responses);
    let (result, pending) = drive_until_ready(hci::probe(Sim {
        sent: &mut sent,
        queue,
        rx: vec![],
    }));
    assert!(pending > 0);
    assert_eq!(sent, expected);
    result
}

fn run_le(
    commands: &[u8; 64],
    mut extra: Vec<Vec<u8>>,
    expected_extra: &[u16],
) -> Result<hci::Info, Error<()>> {
    let mut responses = vec![
        version(),
        ok(0x1001, &[0; 8]),
        ok(0x1003, &le_features()),
        ok(0x1002, commands),
    ];
    responses.append(&mut extra);
    let mut expected = vec![4, 0x1001, 0x1003, 0x1002];
    expected.extend_from_slice(expected_extra);
    run(responses, &expected)
}

#[test]
fn distinguishes_confirmations_from_hci_events_in_either_order() {
    let version_event = event(0x1001, 1, 0, &[12, 1, 2, 11, 3, 4, 5, 6]);
    let features = le_features();
    let commands = [0; 64];
    let info = run(
        vec![
            version(),
            [version_event, message(0x0c11, &[1])].concat(),
            message(0x0c11, &[0]),
            vec![],
            event(0x1003, 1, 0, &features),
            [event(0x1002, 1, 0, &commands), message(0x0c11, &[0x42])].concat(),
        ],
        &[4, 0x1001, 0x1003, 0x1002],
    )
    .unwrap();
    assert_eq!(info.hci_version, 12);
    assert_eq!(info.hci_revision, 0x0201);
    assert_eq!(info.lmp_version, 11);
    assert_eq!(info.manufacturer, 0x0403);
    assert_eq!(info.lmp_subversion, 0x0605);
    assert_eq!(info.features, features);
    assert!(info.is_le_supported());
    assert_eq!(info.confirmations, [1, 0]);
    let le = info.le.expect("LE supported");
    assert_eq!(le.commands, commands);
    assert_eq!(le.confirmations, [Some(0x42), None, None, None]);
    assert_eq!(le.features, None);
    assert_eq!(le.buffers, None);
}

#[test]
fn non_le_controller_skips_le_probe() {
    let info = run(
        vec![version(), ok(0x1001, &[0; 8]), ok(0x1003, &[0; 8])],
        &[4, 0x1001, 0x1003],
    )
    .unwrap();
    assert!(info.le.is_none());
}

#[test]
fn le_reads_features_and_dedicated_buffers() {
    let mut commands = [0; 64];
    commands[25] = 0x06;
    commands[26] = 0x1c;
    let info = run_le(
        &commands,
        vec![
            ok(0x2003, &[1, 2, 3, 4, 5, 6, 7, 8]),
            ok(0x2002, &[0x34, 0x12, 7]),
        ],
        &[0x2003, 0x2002],
    )
    .unwrap();
    let le = info.le.expect("LE supported");
    assert_eq!(le.commands, commands);
    assert_eq!(le.features, Some([1, 2, 3, 4, 5, 6, 7, 8]));
    assert_eq!(le.confirmations, [Some(1), Some(1), Some(1), None]);
    assert_eq!(
        le.buffers,
        Some(hci::LeBuffers::Dedicated {
            bytes: 0x1234,
            packets: 7,
        })
    );
    assert!(le.supports_legacy_scan());
    assert!(le.supports_legacy_create_connection());
}

#[test]
fn le_reads_shared_buffers_with_optional_capacity() {
    let cases = [
        (
            0x80,
            vec![
                ok(0x2002, &[0, 0, 0]),
                ok(0x1005, &[0x34, 0x12, 0x99, 0x78, 0x56, 0xaa, 0xbb]),
            ],
            vec![0x2002, 0x1005],
            Some((0x1234u16, 0x5678u16)),
        ),
        (0x00, vec![ok(0x2002, &[0, 0, 0])], vec![0x2002], None),
    ];
    for (ext, responses, sent, capacity) in cases {
        let mut commands = [0; 64];
        commands[14] = ext;
        commands[25] = 0x02;
        commands[26] = 0x0c;
        let info = run_le(&commands, responses, &sent).unwrap();
        let le = info.le.expect("LE supported");
        assert_eq!(le.features, None);
        assert_eq!(le.buffers, Some(hci::LeBuffers::Shared { capacity }));
        assert!(le.supports_legacy_scan());
        assert!(!le.supports_legacy_create_connection());
    }
}

#[test]
fn le_skips_commands_without_capability_bits() {
    let mut commands = [0; 64];
    commands[14] = 0x80;
    commands[25] = 0x04;
    commands[26] = 0x08; // Scan Enable alone is insufficient.
    let info = run_le(&commands, vec![ok(0x2003, &[9; 8])], &[0x2003]).unwrap();
    let le = info.le.expect("LE supported");
    assert_eq!(le.features, Some([9; 8]));
    assert_eq!(le.buffers, None);
    assert!(!le.supports_legacy_scan());
    assert!(!le.supports_legacy_create_connection());
}

#[test]
fn le_errors_stop_before_further_commands() {
    let mut commands = [0; 64];
    commands[25] = 0x02;
    commands[14] = 0x80;
    assert_eq!(
        run_le(&commands, vec![ok(0x2002, &[0, 0])], &[0x2002]),
        Err(Error::ReplyLength {
            opcode: 0x2002,
            expected: 3,
            received: 2
        })
    );
    for bad in [&[0, 0, 1][..], &[27, 0, 0]] {
        assert_eq!(
            run_le(&commands, vec![ok(0x2002, bad)], &[0x2002]),
            Err(Error::UnexpectedPacket)
        );
    }

    let mut commands = [0; 64];
    commands[25] = 0x06;
    let no_credit = [event(0x1002, 0, 0, &commands), message(0x0c11, &[1])].concat();
    assert_eq!(
        run(
            vec![
                version(),
                ok(0x1001, &[0; 8]),
                ok(0x1003, &le_features()),
                no_credit,
            ],
            &[4, 0x1001, 0x1003, 0x1002],
        ),
        Err(Error::NoCommandCredit)
    );
}

#[test]
fn missing_half_times_out_without_retry() {
    for (only, confirmation, completed) in [
        (message(0x0c11, &[7]), Some(7), false),
        (event(0x1001, 1, 0, &[0; 8]), None, true),
    ] {
        assert_eq!(
            run(vec![version(), only], &[4, 0x1001]),
            Err(Error::Timeout {
                opcode: 0x1001,
                confirmation,
                completed
            })
        );
    }
}

#[test]
fn requires_running_mac_and_no_stale_aggregate_tail() {
    assert_eq!(
        run(vec![], &[4]),
        Err(Error::Radio(fullmac::Error::VersionTimeout(
            VersionStage::Attach
        )))
    );
    let stale = [version(), message(0x0c11, &[1])].concat();
    assert_eq!(
        run(vec![stale], &[4]),
        Err(Error::Radio(fullmac::Error::RxNotIdle))
    );
}

fn open_queue(responses: Vec<Vec<u8>>) -> VecDeque<Vec<u8>> {
    let mut queue = VecDeque::from([event(0x1001, 1, 0, &[0; 8]), vec![], vec![]]);
    queue.extend(responses);
    queue
}

fn open_mailbox<'a>(
    responses: Vec<Vec<u8>>,
    sent: &'a mut Vec<u16>,
) -> Result<hci::Mailbox<Sim<'a>>, Error<()>> {
    let (result, pending) = drive_until_ready(hci::Mailbox::open(Sim {
        sent,
        queue: open_queue(responses),
        rx: vec![],
    }));
    assert!(pending > 0);
    result
}

fn run_session<P: AsRef<[u8]>>(
    extra: Vec<Vec<u8>>,
    tx: impl FnMut() -> ControlFlow<(), Option<P>>,
    rx: impl FnMut(&[u8]) -> bool,
) -> (Result<(), Error<()>>, Vec<u16>) {
    let mut sent = Vec::new();
    let mut responses = vec![version(), ok(0x1001, &[0; 8]), ok(0x1003, &[0; 8])];
    responses.extend(extra);
    let mailbox = open_mailbox(responses, &mut sent).unwrap();
    let (result, pending) = drive_until_ready(mailbox.run(tx, rx));
    assert!(pending > 0);
    (result, sent)
}

#[test]
fn mailbox_open_accepts_non_le_controller() {
    let mut sent = Vec::new();
    let mailbox = open_mailbox(
        vec![version(), ok(0x1001, &[0; 8]), ok(0x1003, &[0; 8])],
        &mut sent,
    )
    .unwrap();
    {
        let info = mailbox.info();
        assert_eq!(info.hci_version, 0);
        assert_eq!(info.features, [0; 8]);
        assert_eq!(info.confirmations, [1, 1]);
        assert!(info.le.is_none());
        assert!(!info.is_le_supported());
    }
    drop(mailbox);
    assert_eq!(sent, [4, 0x1001, 0x1003]);
}

#[test]
fn mailbox_open_requires_command_credit_at_end() {
    let mut sent = Vec::new();
    let no_credit = [event(0x1003, 0, 0, &[0; 8]), message(0x0c11, &[1])].concat();
    let result = open_mailbox(vec![version(), ok(0x1001, &[0; 8]), no_credit], &mut sent);
    assert_eq!(result.err(), Some(Error::NoCommandCredit));
    assert_eq!(sent, [4, 0x1001, 0x1003]);
}

#[test]
fn mailbox_run_forwards_controller_event_and_acl_before_confirmation() {
    let event_h4 = vec![0x04, 0x0e, 0x04, 0x01, 0x03, 0x0c, 0x00];
    let acl_h4 = vec![0x02, 0x01, 0x20, 0x03, 0x00, 0xaa, 0xbb, 0xcc];
    let response = [
        receive_h4(&event_h4),
        receive_h4(&acl_h4),
        message(0x0c11, &[1]),
    ]
    .concat();
    let mut tx_calls = 0;
    let mut received = Vec::new();
    let (result, sent) = run_session(
        vec![response],
        || {
            tx_calls += 1;
            if tx_calls == 1 {
                ControlFlow::Continue(Some(command(0x1001)))
            } else {
                ControlFlow::Break(())
            }
        },
        |frame| {
            received.push(frame.to_vec());
            true
        },
    );
    assert_eq!(result, Ok(()));
    assert_eq!(received, vec![event_h4, acl_h4]);
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001]);
    assert_eq!(tx_calls, 2);
}

#[test]
fn mailbox_run_sends_second_command_only_after_confirmation() {
    let commands = [command(0x1001), command(0x1003)];
    let mut next = 0;
    let mut tx_calls = 0;
    let (result, sent) = run_session(
        vec![message(0x0c11, &[1]), message(0x0c11, &[2])],
        || {
            tx_calls += 1;
            match commands.get(next) {
                Some(packet) => {
                    next += 1;
                    ControlFlow::Continue(Some(packet.clone()))
                }
                None => ControlFlow::Break(()),
            }
        },
        |_| true,
    );
    assert_eq!(result, Ok(()));
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001, 0x1003]);
    assert_eq!(tx_calls, 3);
}

#[test]
fn mailbox_run_missing_confirmation_times_out_without_retry() {
    let mut tx_calls = 0;
    let mut received = Vec::new();
    let (result, sent) = run_session(
        vec![],
        || {
            tx_calls += 1;
            let opcode = if tx_calls == 1 { 0x1001 } else { 0x1003 };
            ControlFlow::Continue(Some(command(opcode)))
        },
        |frame| {
            received.push(frame.to_vec());
            true
        },
    );
    assert_eq!(result, Err(Error::ConfirmationTimeout));
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001]);
    assert_eq!(tx_calls, 1);
    assert!(received.is_empty());
}

#[test]
fn mailbox_does_not_reuse_aggregate_tail_as_next_send_confirmation() {
    let (result, sent) = run_session(
        vec![[message(0x0c11, &[1]), message(0x0c11, &[2])].concat()],
        || ControlFlow::Continue(Some(command(0x1001))),
        |_| true,
    );
    assert_eq!(result, Err(Error::UnexpectedMessage(0x0c11)));
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001]);
}

#[test]
fn mailbox_run_rejects_extra_confirmation_when_idle() {
    let mut tx_calls = 0;
    let (result, sent) = run_session(
        vec![message(0x0c11, &[1]), message(0x0c11, &[2])],
        || {
            tx_calls += 1;
            if tx_calls == 1 {
                ControlFlow::Continue(Some(command(0x1001)))
            } else {
                ControlFlow::Continue(None)
            }
        },
        |_| true,
    );
    assert_eq!(result, Err(Error::UnexpectedMessage(0x0c11)));
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001]);
    assert_eq!(tx_calls, 2);
}

#[test]
fn mailbox_run_propagates_receive_overflow() {
    let h4 = vec![0x04, 0x0e, 0x04, 0x01, 0x03, 0x0c, 0x00];
    let mut tx_calls = 0;
    let mut received = Vec::new();
    let (result, sent) = run_session(
        vec![receive_h4(&h4)],
        || {
            tx_calls += 1;
            if tx_calls == 1 {
                ControlFlow::Continue(Some(command(0x1001)))
            } else {
                ControlFlow::Break(())
            }
        },
        |frame| {
            received.push(frame.to_vec());
            false
        },
    );
    assert_eq!(result, Err(Error::ReceiveOverflow));
    assert_eq!(received, vec![h4]);
    assert_eq!(sent, [4, 0x1001, 0x1003, 0x1001]);
    assert_eq!(tx_calls, 1);
}

#[test]
fn no_followup_on_controller_or_protocol_errors() {
    for (reply, expected) in [
        (
            event(0x1003, 1, 0, &[0; 8]),
            Error::WrongOpcode {
                expected: 0x1001,
                received: 0x1003,
            },
        ),
        (
            event(0x1001, 1, 1, &[]),
            Error::Controller {
                opcode: 0x1001,
                status: 1,
            },
        ),
        (
            event(0x1001, 1, 0, &[0; 7]),
            Error::ReplyLength {
                opcode: 0x1001,
                expected: 8,
                received: 7,
            },
        ),
        (
            message(0x0c12, &[4, 0, 0, 0, 4, 0x10, 1, 0]),
            Error::UnexpectedH4 {
                opcode: 0x1001,
                kind: 4,
                event: Some(0x10),
            },
        ),
        (event(0x1001, 0, 0, &[0; 8]), Error::NoCommandCredit),
        (message(0x0c11, &[1]), Error::UnexpectedMessage(0x0c11)),
    ] {
        assert_eq!(
            run(vec![version(), message(0x0c11, &[1]), reply], &[4, 0x1001]),
            Err(expected)
        );
    }
}
