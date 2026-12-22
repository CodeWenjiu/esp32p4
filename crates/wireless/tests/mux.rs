#[path = "common/pending.rs"]
mod pending;

use core::{
    future::{Future, poll_fn},
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
};
use pending::{drive_until_ready, yield_once};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};
use wireless::aic8800::{MAX_RX_BLOCKS, control, fullmac::Transport, hci, mux, sta::DataTransport};

async fn delay(_: u32) {
    yield_once().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fault;

#[derive(Default)]
struct Faults {
    send: Cell<bool>,
    receive: Cell<bool>,
    credits: Cell<bool>,
}

struct Sim<'a> {
    sent: &'a RefCell<Vec<Vec<u8>>>,
    faults: &'a Faults,
    queue: VecDeque<Vec<u8>>,
    rx: Vec<u8>,
    credits: u8,
    fallback: Option<[u8; 6]>,
}

impl<'a> Transport for Sim<'a> {
    type Error = Fault;

    async fn send(&mut self, frame: &[u8]) -> Result<(), Fault> {
        yield_once().await;
        if self.faults.send.get() {
            return Err(Fault);
        }
        self.sent.borrow_mut().push(frame.to_vec());
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, Fault> {
        yield_once().await;
        if self.faults.receive.get() {
            return Err(Fault);
        }
        self.rx = self.queue.pop_front().unwrap_or_default();
        Ok(self.rx.len())
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }

    async fn wait_ms(&mut self, _: u32) {
        yield_once().await;
    }

    fn fallback_mac(&self) -> Option<[u8; 6]> {
        self.fallback
    }
}

impl<'a> DataTransport for Sim<'a> {
    async fn credits(&mut self) -> Result<u8, Fault> {
        yield_once().await;
        if self.faults.credits.get() {
            Err(Fault)
        } else {
            Ok(self.credits)
        }
    }
}

fn open_mailbox<'a>(
    extra: Vec<Vec<u8>>,
    credits: u8,
    fallback: Option<[u8; 6]>,
    sent: &'a RefCell<Vec<Vec<u8>>>,
    faults: &'a Faults,
) -> hci::Mailbox<Sim<'a>> {
    let mut queue = VecDeque::from([event(0x1001, 1, 0, &[0; 8]), Vec::new(), Vec::new()]);
    queue.extend([version(), ok(0x1001, &[0; 8]), ok(0x1003, &[0; 8])]);
    queue.extend(extra);
    let sim = Sim {
        sent,
        faults,
        queue,
        rx: Vec::new(),
        credits,
        fallback,
    };
    let (result, pending) = drive_until_ready(hci::Mailbox::open(sim));
    assert!(pending > 0);
    let mailbox = match result {
        Ok(mailbox) => mailbox,
        Err(_) => panic!("mailbox open failed"),
    };
    sent.borrow_mut().clear();
    mailbox
}

macro_rules! run_session {
    ($extra:expr, $credits:expr, $fallback:expr, $app:expr) => {
        run_session!($extra, $credits, $fallback, |_: &Faults| {}, $app)
    };
    ($extra:expr, $credits:expr, $fallback:expr, $configure:expr, $app:expr) => {{
        let sent = RefCell::new(Vec::new());
        let faults = Faults::default();
        let mailbox = open_mailbox($extra, $credits, $fallback, &sent, &faults);
        let configure: fn(&Faults) = $configure;
        configure(&faults);
        let mut storage = vec![0; mux::WORKSPACE_BYTES];
        let (result, pending) = drive_until_ready(mux::run(mailbox, &mut storage, delay, $app));
        assert!(pending > 0);
        (result, sent)
    }};
}

macro_rules! bus_error {
    ($configure:expr, $app:expr) => {{
        let (result, _) = run_session!(vec![], 1, None, $configure, $app);
        assert_eq!(result, Err(mux::Error::Bus(Fault)));
    }};
}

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

fn wifi_data(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= u16::MAX as usize);
    let mut packet = vec![0; 60 + payload.len().next_multiple_of(4)];
    packet[..2].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    packet[2] = 0x01;
    packet[60..60 + payload.len()].copy_from_slice(payload);
    packet
}

fn hci_send_req(frame: &[u8]) -> bool {
    let id = 0x0c10u16.to_le_bytes();
    frame.len() == 1536 && frame.get(8..10) == Some(&id[..])
}

// Poll both application futures in one future without adding an executor dependency.
async fn join<A, B>(a: impl Future<Output = A>, b: impl Future<Output = B>) -> (A, B) {
    let mut a = pin!(a);
    let mut b = pin!(b);
    let mut a_out = None;
    let mut b_out = None;
    poll_fn(|cx| {
        if a_out.is_none()
            && let Poll::Ready(value) = a.as_mut().poll(cx)
        {
            a_out = Some(value);
        }
        if b_out.is_none()
            && let Poll::Ready(value) = b.as_mut().poll(cx)
        {
            b_out = Some(value);
        }
        if let (Some(_), Some(_)) = (&a_out, &b_out) {
            Poll::Ready((a_out.take().unwrap(), b_out.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}

#[test]
fn mixed_rx_splits_keeps_order_and_stable_wifi_rx_buffer() {
    let wifi_a = wifi_data(b"alpha123");
    let wifi_b = wifi_data(b"bravo123");
    let wifi_c = message(0x0010, &[1, 2, 3]);
    let wifi_tx = wifi_data(&[0x55; 452]);
    let expected_tx = wifi_tx.clone();
    let event1 = vec![0x04, 0x0e, 0x04, 0x01, 0x03, 0x0c, 0x00];
    let acl = vec![0x02, 0x01, 0x20, 0x03, 0x00, 0xaa, 0xbb, 0xcc];
    let event2 = vec![0x04, 0x3e, 0x03, 0xaa, 0xbb, 0xcc];
    let mixed = [
        wifi_a.clone(),
        receive_h4(&event1),
        receive_h4(&acl),
        wifi_b.clone(),
        message(0x0c11, &[7]),
        receive_h4(&event2),
        wifi_c.clone(),
    ]
    .concat();
    let (result, sent) = run_session!(vec![mixed], 1, None, async move |mut wifi, mailbox| {
        let hci = async move {
            let mut calls = 0usize;
            let mut events = Vec::new();
            let outcome = mailbox
                .run(
                    || {
                        calls += 1;
                        match calls {
                            1 => ControlFlow::Continue(Some(command(0x1001))),
                            2 => ControlFlow::Continue(None::<Vec<u8>>),
                            _ => ControlFlow::Break(()),
                        }
                    },
                    |frame| {
                        events.push(frame.to_vec());
                        true
                    },
                )
                .await;
            assert!(outcome.is_ok());
            assert_eq!(calls, 3);
            events
        };
        let wifi_run = async move {
            let expected = [wifi_a, wifi_b, wifi_c].concat();
            let n = wifi.receive().await.unwrap();
            assert_eq!(&wifi.rx_buffer()[..n], &expected);
            wifi.send(&wifi_tx).await.unwrap();
            assert_eq!(&wifi.rx_buffer()[..n], &expected);
        };
        let (events, _) = join(hci, wifi_run).await;
        assert_eq!(events, vec![event1, acl, event2]);
    });
    assert_eq!(result, Ok(()));
    let sends = sent.borrow();
    assert_eq!(sends.len(), 2);
    assert!(sends.iter().any(|frame| frame == &expected_tx));
    let hci_send = sends
        .iter()
        .find(|frame| hci_send_req(frame))
        .expect("missing HCI SEND_REQ");
    let param_len = 1028u16.to_le_bytes();
    assert_eq!(hci_send.get(14..16), Some(&param_len[..]));
    let h4_len = 4u32.to_le_bytes();
    assert_eq!(hci_send.get(16..20), Some(&h4_len[..]));
    let h4 = command(0x1001);
    assert_eq!(hci_send.get(20..24), Some(&h4[..]));
}

#[test]
fn credits_and_fallback_mac_pass_through() {
    const MAC: [u8; 6] = [0x02, 0x42, 0x00, 0x00, 0x00, 0x01];
    let (result, _) = run_session!(vec![], 17, Some(MAC), async move |mut wifi, _mailbox| {
        assert_eq!(wifi.fallback_mac(), Some(MAC));
        assert_eq!(wifi.credits().await.unwrap(), 17);
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn alternating_service_makes_both_ports_progress() {
    const ROUNDS: usize = 16;
    let mut extra = Vec::with_capacity(ROUNDS);
    let mut wifi_expected = Vec::with_capacity(ROUNDS);
    let mut event_expected = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let wifi = wifi_data(&(round as u64).to_le_bytes());
        let event = vec![0x04, 0x0e, 0x04, 0x01, round as u8, 0x0c, 0x00];
        extra.push(
            [
                wifi.clone(),
                receive_h4(&event),
                message(0x0c11, &[round as u8]),
            ]
            .concat(),
        );
        wifi_expected.push(wifi);
        event_expected.push(event);
    }
    let (result, sent) = run_session!(extra, 3, None, async move |mut wifi, mailbox| {
        let hci = async move {
            let mut sent = 0usize;
            let mut events = Vec::new();
            let outcome = mailbox
                .run(
                    || {
                        if sent < ROUNDS {
                            sent += 1;
                            ControlFlow::Continue(Some(command(0x1001)))
                        } else {
                            ControlFlow::Break(())
                        }
                    },
                    |frame| {
                        events.push(frame.to_vec());
                        true
                    },
                )
                .await;
            assert!(outcome.is_ok());
            assert_eq!(sent, ROUNDS);
            events
        };
        let wifi_run = async move {
            for expected in wifi_expected {
                assert_eq!(wifi.credits().await.unwrap(), 3);
                let n = wifi.receive().await.unwrap();
                assert_eq!(&wifi.rx_buffer()[..n], &expected[..]);
            }
        };
        let (events, _) = join(hci, wifi_run).await;
        assert_eq!(events.len(), ROUNDS);
        for (got, expected) in events.iter().zip(&event_expected) {
            assert_eq!(got, expected);
        }
    });
    assert_eq!(result, Ok(()));
    let sends = sent.borrow();
    assert_eq!(sends.len(), ROUNDS);
    assert!(sends.iter().all(|frame| hci_send_req(frame)));
}

#[test]
fn malformed_rx_packet_returns_err() {
    let cases = [
        (
            vec![0x00, 0x00, 0x01, 0x00],
            control::Error::InvalidLength(0),
        ),
        (
            vec![0x10, 0x00, 0x01, 0x00],
            control::Error::InvalidLength(16),
        ),
        (
            vec![0x0c, 0x00, 0x11, 0x00],
            control::Error::InvalidLength(12),
        ),
    ];
    for (malformed, expected) in cases {
        let (result, _) = run_session!(vec![malformed], 1, None, async |mut wifi, _mailbox| {
            let _ = wifi.receive().await;
        });
        assert_eq!(result, Err(mux::Error::Frame(expected)));
    }
}

#[test]
fn physical_errors_return_err() {
    bus_error!(|f| f.receive.set(true), async |mut wifi, _mailbox| {
        let _ = wifi.receive().await;
    });
    let tx = wifi_data(&[0x11; 452]);
    bus_error!(|f| f.send.set(true), async move |mut wifi, _mailbox| {
        let _ = wifi.send(&tx).await;
    });
    bus_error!(|f| f.send.set(true), async |_wifi, mailbox| {
        let _ = mailbox
            .run(|| ControlFlow::Continue(Some(command(0x1001))), |_| true)
            .await;
    });
    bus_error!(|f| f.credits.set(true), async |mut wifi, _mailbox| {
        let _ = wifi.credits().await;
    });
}

#[test]
fn unsolicited_confirmation_returns_err() {
    let (result, _) = run_session!(
        vec![message(0x0c11, &[9])],
        1,
        None,
        async |_wifi, mailbox| {
            let _ = mailbox
                .run(|| ControlFlow::Continue(None::<Vec<u8>>), |_| true)
                .await;
        }
    );
    assert_eq!(result, Err(mux::Error::UnexpectedConfirmation));
}

#[test]
fn missing_confirmation_expires_even_when_wifi_keeps_progressing() {
    let (result, sent) = run_session!(vec![], 3, None, async |mut wifi, mailbox| {
        let ble = mailbox.run(|| ControlFlow::Continue(Some(command(0x1001))), |_| true);
        let station = async {
            for _ in 0..32 {
                assert_eq!(wifi.credits().await, Ok(3));
            }
        };
        let (end, ()) = join(ble, station).await;
        assert_eq!(end, Err(hci::Error::ConfirmationTimeout));
    });
    assert_eq!(result, Err(mux::Error::MissingConfirmation));
    assert_eq!(sent.borrow().len(), 1);
}

#[test]
fn duplicate_confirmation_cannot_acknowledge_the_next_request() {
    let cfm = message(0x0c11, &[1]);
    let (result, sent) = run_session!(
        vec![[cfm.clone(), cfm].concat()],
        1,
        None,
        async |_wifi, mailbox| {
            let _ = mailbox
                .run(|| ControlFlow::Continue(Some(command(0x1001))), |_| true)
                .await;
        }
    );
    assert_eq!(result, Err(mux::Error::UnexpectedConfirmation));
    assert_eq!(sent.borrow().len(), 1);
}

#[test]
fn wifi_cannot_inject_a_mailbox_send() {
    let (result, sent) = run_session!(vec![], 1, None, async |mut wifi, _mailbox| {
        let mut request = [0; 1536];
        let n = control::encode(&mut request, 0x0c10, 3, &[0; hci::PARAM_BYTES]).unwrap();
        for invalid in [&request[..n], &[], &[1; 511], &[1; 2048]] {
            assert_eq!(wifi.send(invalid).await, Err(mux::PortError::InvalidFrame));
        }
        assert_eq!(wifi.credits().await, Ok(1));
    });
    assert_eq!(result, Ok(()));
    assert!(sent.borrow().is_empty());
}

#[test]
fn undersized_workspace_returns_err() {
    let sent = RefCell::new(Vec::new());
    let faults = Faults::default();
    let mailbox = open_mailbox(vec![wifi_data(b"data")], 1, None, &sent, &faults);
    let mut storage = vec![0; mux::WORKSPACE_BYTES.saturating_sub(1)];
    let (result, _) = drive_until_ready(mux::run(
        mailbox,
        &mut storage,
        delay,
        async |mut wifi, _mailbox| {
            let _ = wifi.receive().await;
        },
    ));
    assert_eq!(result, Err(mux::Error::Storage));
}

#[test]
fn backlog_overflow_returns_err() {
    let rounds = usize::from(MAX_RX_BLOCKS) + 1;
    let event = [0x04, 0x0e, 0x04, 0x01, 0x02, 0x0c, 0x00];
    let aggregate = [wifi_data(&[0x5a; 452]), receive_h4(&event)].concat();
    let (result, _) = run_session!(vec![aggregate; rounds], 1, None, async |_wifi, mailbox| {
        let _ = mailbox
            .run(|| ControlFlow::Continue(None::<Vec<u8>>), |_| true)
            .await;
    });
    assert_eq!(result, Err(mux::Error::Overflow));
}

#[test]
fn cancelled_queued_tx_cannot_be_reused() {
    let first = wifi_data(&[0x11; 452]);
    let second = wifi_data(&[0x22; 452]);
    let third = wifi_data(&[0x33; 452]);
    let (result, sent) = run_session!(vec![], 1, None, async |mut wifi, _mailbox| {
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut queued = pin!(wifi.send(&first));
            assert!(queued.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(wifi.send(&second).await, Err(mux::PortError::Abandoned));
        yield_once().await;
        assert_eq!(wifi.send(&third).await, Err(mux::PortError::Abandoned));
    });
    assert_eq!(result, Ok(()));
    let sends = sent.borrow();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0], first);
}
