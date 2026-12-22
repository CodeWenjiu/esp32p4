mod common;

use core::{
    future::poll_fn,
    net::Ipv4Addr,
    pin::pin,
    task::{Context, Poll, Waker},
};
use network::{
    Buffers, Config, Counters, Device, Error, Exit, Instant, Ipv4Cidr, Progress, Session, Stack,
    State, run,
};
use smoltcp::wire::{
    ArpOperation, ArpPacket, EthernetAddress, EthernetFrame, EthernetProtocol, IpAddress,
};
use std::{cell::Cell, collections::VecDeque, rc::Rc};

const LOCAL: EthernetAddress = EthernetAddress([2, 0, 0, 0, 0, 1]);
const PEER: EthernetAddress = EthernetAddress([2, 0, 0, 0, 0, 2]);
const IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const PEER_IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkError {
    Rx,
    Tx,
}

enum Rx {
    Frame(Vec<u8>),
    Length(usize),
    Idle,
}

#[derive(Default)]
struct Mock {
    clock: Rc<Cell<i64>>,
    rx: VecDeque<Rx>,
    credits: VecDeque<Result<bool, LinkError>>,
    attempts: Vec<Vec<u8>>,
    idle_ms: i64,
    wait_ms: i64,
    close: Rc<Cell<CloseLog>>,
    close_fails: bool,
    close_pending: bool,
}

impl Device for Mock {
    type Error = LinkError;

    fn mac(&self) -> [u8; 6] {
        LOCAL.0
    }

    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Self::Error> {
        // A finite script also bounds the number of idle polls.
        match self.rx.pop_front().ok_or(LinkError::Rx)? {
            Rx::Frame(frame) => {
                out[..frame.len()].copy_from_slice(&frame);
                Ok(Some(frame.len()))
            }
            Rx::Length(n) => Ok(Some(n)),
            Rx::Idle => {
                self.clock.set(self.clock.get() + self.idle_ms);
                Ok(None)
            }
        }
    }

    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Self::Error> {
        self.attempts.push(frame.to_vec());
        self.credits.pop_front().expect("unexpected TX")
    }

    async fn wait_ms(&mut self, ms: u32) {
        assert_eq!(ms, 1);
        self.clock.set(self.clock.get() + self.wait_ms);
    }
}

impl Session for Mock {
    async fn close(self, cause: Option<&Self::Error>) -> Result<(), Self::Error> {
        let (calls, _) = self.close.get();
        self.close.set((calls + 1, cause.copied()));
        if self.close_pending {
            let mut first = true;
            poll_fn(|cx| {
                let pending = core::mem::replace(&mut first, false);
                if pending {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        if self.close_fails {
            Err(LinkError::Tx)
        } else {
            Ok(())
        }
    }
}

impl Mock {
    fn run(
        &mut self,
        config: Config,
        on_poll: impl FnMut(&mut Stack<'_>, &Progress),
    ) -> Exit<LinkError> {
        let mut buffers = Buffers::new();
        let clock = self.clock.clone();
        let mut task = pin!(run(
            self,
            1,
            config,
            &mut buffers,
            || Instant::from_millis(clock.get()),
            on_poll
        ));
        let Poll::Ready(exit) = task.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("scripted device should not suspend")
        };
        exit
    }

    fn send_udp(&mut self) -> (Exit<LinkError>, Counters, Counters) {
        let config = Config::Static {
            address: Ipv4Cidr::new(IP, 24),
            gateway: None,
            dns: None,
        };
        let mut rx = Counters::default();
        let mut tx = Counters::default();
        let exit = self.run(config, |stack, progress| {
            assert_eq!(stack.state(), State::Online(IP));
            rx = progress.rx;
            tx = progress.tx;
            let udp = stack.udp();
            if !udp.is_open() {
                udp.bind(40_000).unwrap();
                udp.send_slice(b"ping", (IpAddress::Ipv4(PEER_IP), 40_001))
                    .unwrap();
            }
        });
        (exit, rx, tx)
    }
}

#[test]
fn async_udp_waits_for_device_acceptance_even_for_empty_datagrams() {
    for payload in [&b"hello"[..], &[]] {
        let reply = common::arp_reply((PEER, PEER_IP), (LOCAL, IP));
        let mut device = Mock {
            rx: [
                Rx::Idle,
                Rx::Idle,
                Rx::Frame(reply),
                Rx::Idle,
                Rx::Idle,
                Rx::Idle,
            ]
            .into(),
            credits: [Ok(true), Ok(false), Ok(true)].into(),
            wait_ms: 1,
            ..Mock::default()
        };
        let mut buffers = Buffers::new();
        let clock = device.clock.clone();
        let config = Config::Static {
            address: Ipv4Cidr::new(IP, 24),
            gateway: None,
            dns: None,
        };
        {
            let task = pin!(network::run_with(
                &mut device,
                1,
                config,
                &mut buffers,
                || Instant::from_millis(clock.get()),
                async |net| {
                    let mut udp = net.udp_bind(40000).unwrap();
                    udp.send_to(payload, (PEER_IP, 40001)).await.unwrap();
                    net.progress().tx
                }
            ));
            assert_eq!(
                task.poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Ok(Counters { frames: 2, arp: 1 }))
            );
        }
        assert_eq!(device.attempts.len(), 3);
        assert_eq!(device.attempts[1], device.attempts[2]);
        assert_eq!(&device.attempts[2][42..], payload);
    }
}

#[test]
fn tx_retry_preserves_both_frames_and_counts_only_accepted_tx() {
    let reply = common::arp_reply((PEER, PEER_IP), (LOCAL, IP));
    let mut mock = Mock {
        rx: [Rx::Idle, Rx::Idle, Rx::Frame(reply), Rx::Idle, Rx::Idle].into(),
        credits: [Ok(false), Ok(true), Ok(true)].into(),
        wait_ms: 1,
        ..Mock::default()
    };
    let (exit, rx, tx) = mock.send_udp();
    assert_eq!(exit, Exit::Link(LinkError::Rx));
    assert_eq!(mock.clock.get(), 1);
    assert_eq!(mock.attempts.len(), 3);
    assert_eq!(mock.attempts[0], mock.attempts[1]);
    let eth = EthernetFrame::new_checked(&mock.attempts[0][..]).unwrap();
    assert_eq!(eth.ethertype(), EthernetProtocol::Arp);
    assert_eq!(
        ArpPacket::new_checked(eth.payload()).unwrap().operation(),
        ArpOperation::Request
    );
    assert_eq!(mock.attempts[2][..6], PEER.0);
    assert_eq!(mock.attempts[2][12..14], [0x08, 0x00]);
    assert_eq!(rx, Counters { frames: 1, arp: 1 });
    assert_eq!(tx, Counters { frames: 2, arp: 1 });
}

#[test]
fn tx_backpressure_times_out_only_after_one_second() {
    let mut mock = Mock {
        rx: [Rx::Idle, Rx::Idle, Rx::Idle, Rx::Idle].into(),
        credits: [Ok(false), Ok(false), Ok(false)].into(),
        wait_ms: 1000,
        ..Mock::default()
    };
    assert_eq!(mock.send_udp().0, Exit::TxBlocked);
    assert_eq!(mock.clock.get(), 2000);
    assert_eq!(mock.attempts.len(), 3);
    assert!(mock.attempts.iter().all(|frame| frame == &mock.attempts[0]));
}

#[test]
fn dhcp_times_out_after_60s_without_address() {
    let mut mock = Mock {
        rx: (0..6).map(|_| Rx::Idle).collect(),
        credits: (0..6).map(|_| Ok(true)).collect(),
        idle_ms: 10_000,
        ..Mock::default()
    };
    let mut last = 0;
    let exit = mock.run(Config::Dhcp, |stack, progress| {
        assert_eq!(stack.state(), State::Configuring);
        last = progress.state_for_ms;
    });
    assert_eq!(exit, Exit::DhcpTimeout);
    assert_eq!(mock.clock.get(), 60_000);
    assert_eq!(last, 50_000);
}

#[test]
fn invalid_lengths_are_rejected_before_slicing() {
    for n in [0, 13, 1515, 65535] {
        let mut mock = Mock::default();
        mock.rx.push_back(Rx::Length(n));
        assert_eq!(
            mock.run(Config::Dhcp, |_, _| panic!()),
            Exit::Stack(Error::InvalidFrame)
        );
    }
}

#[test]
fn link_errors_end_the_session_without_retry() {
    let mut mock = Mock::default();
    assert_eq!(
        mock.run(Config::Dhcp, |_, _| panic!()),
        Exit::Link(LinkError::Rx)
    );
    mock.rx.extend([Rx::Idle, Rx::Idle]);
    mock.credits.push_back(Err(LinkError::Tx));
    assert_eq!(mock.send_udp().0, Exit::Link(LinkError::Tx));
    assert_eq!(mock.attempts.len(), 1);
}

type CloseLog = (u32, Option<LinkError>);

fn finish<R>(
    mock: Mock,
    result: Result<R, Exit<LinkError>>,
) -> (Result<R, Exit<LinkError>>, CloseLog) {
    let log = mock.close.clone();
    let mut task = pin!(mock.finish(result));
    let Poll::Ready(out) = task.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("close must not suspend")
    };
    (out, log.get())
}

#[test]
fn finish_maps_results_and_close_cause() {
    let (out, log) = finish(Mock::default(), Ok(7));
    assert_eq!((out, log), (Ok(7), (1, None)));
    let (out, log) = finish::<()>(Mock::default(), Err(Exit::Stack(Error::InvalidFrame)));
    assert_eq!(
        (out, log),
        (Err(Exit::Stack(Error::InvalidFrame)), (1, None))
    );
    for error in [LinkError::Rx, LinkError::Tx] {
        let (out, log) = finish::<()>(Mock::default(), Err(Exit::Link(error)));
        assert_eq!((out, log), (Err(Exit::Link(error)), (1, Some(error))));
    }
}

#[test]
fn finish_replaces_result_with_close_error() {
    let (out, log) = finish(
        Mock {
            close_fails: true,
            ..Mock::default()
        },
        Ok(7),
    );
    assert_eq!((out, log), (Err(Exit::Link(LinkError::Tx)), (1, None)));
    let (out, log) = finish::<()>(
        Mock {
            close_fails: true,
            ..Mock::default()
        },
        Err(Exit::Link(LinkError::Rx)),
    );
    assert_eq!(
        (out, log),
        (Err(Exit::Link(LinkError::Tx)), (1, Some(LinkError::Rx)))
    );
}

#[test]
fn finish_polls_close_after_one_pending() {
    let mock = Mock {
        close_pending: true,
        ..Mock::default()
    };
    let log = mock.close.clone();
    let mut task = pin!(mock.finish(Ok(7)));
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(task.as_mut().poll(&mut cx), Poll::Pending);
    assert_eq!(log.get(), (1, None));
    assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(Ok(7)));
    assert_eq!(log.get(), (1, None));
}
