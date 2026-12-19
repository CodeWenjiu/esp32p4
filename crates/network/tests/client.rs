use core::{
    cell::Cell,
    future::Future,
    net::Ipv4Addr,
    pin::pin,
    task::{Context, Poll, Waker},
};
use network::{
    Buffers, Config, Device, Exit, Instant, IoError, Ipv4Cidr, Network, Resources, run_with,
};
use std::rc::Rc;

const MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 1];
const IP: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const PEER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);
const STEP_MS: i64 = 10;
const ROLLOVER_MS: i64 = 1 << 32;

#[derive(Debug, PartialEq, Eq)]
enum LinkError {
    Rx,
}

struct Mock {
    clock: Rc<Cell<i64>>,
    fail_rx_when: Option<Rc<Cell<bool>>>,
    steps: usize,
}

impl Mock {
    fn new(fail_rx_when: Option<Rc<Cell<bool>>>) -> Self {
        Self {
            clock: Rc::new(Cell::new(0)),
            fail_rx_when,
            steps: 0,
        }
    }

    fn at(clock_ms: i64) -> Self {
        let mock = Self::new(None);
        mock.clock.set(clock_ms);
        mock
    }
}

impl Device for Mock {
    type Error = LinkError;

    fn mac(&self) -> [u8; 6] {
        MAC
    }

    async fn receive(&mut self, _out: &mut [u8; 1514]) -> Result<Option<usize>, Self::Error> {
        // Like an idle radio, suspend once and request another executor poll.
        let mut waiting = false;
        core::future::poll_fn(|cx| {
            if waiting {
                return Poll::Ready(());
            }
            waiting = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
        self.steps += 1;
        assert!(self.steps <= 2000, "mock receive exceeded 2000 steps");
        if self.fail_rx_when.as_ref().is_some_and(|flag| flag.get()) {
            return Err(LinkError::Rx);
        }
        self.clock.set(self.clock.get() + STEP_MS);
        Ok(None)
    }

    async fn transmit(&mut self, _frame: &[u8]) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn wait_ms(&mut self, ms: u32) {
        self.clock.set(self.clock.get() + i64::from(ms.max(1)));
    }
}

fn static_config(dns: Option<Ipv4Addr>) -> Config {
    Config::Static {
        address: Ipv4Cidr::new(IP, 24),
        gateway: None,
        dns,
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100_000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
    panic!("client future did not finish");
}

fn run_mock<R>(
    mock: &mut Mock,
    config: Config,
    app: impl AsyncFnOnce(&Network<'_>) -> R,
) -> Result<R, Exit<LinkError>> {
    let mut buffers = Buffers::new();
    let clock = mock.clock.clone();
    block_on(run_with(
        mock,
        1,
        config,
        &mut buffers,
        || Instant::from_millis(clock.get()),
        app,
    ))
}

fn run_mock_resources<R>(
    mock: &mut Mock,
    config: Config,
    app: impl AsyncFnOnce(&Network<'_>) -> R,
) -> Result<R, Exit<LinkError>> {
    let mut resources = Resources::<2, 2>::new();
    let clock = mock.clock.clone();
    block_on(run_with(
        mock,
        1,
        config,
        &mut resources,
        || Instant::from_millis(clock.get()),
        app,
    ))
}

#[test]
fn static_config_waits_online() {
    let mut mock = Mock::new(None);
    let ip = run_mock(&mut mock, static_config(None), async |net| {
        net.wait_online().await
    });
    assert_eq!(ip, Ok(IP));
}

#[test]
fn resolve_without_dns_reports_no_dns() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        net.resolve("a.test").await
    });
    assert!(matches!(result, Ok(Err(IoError::NoDns))));
}

#[test]
fn silent_dns_reuses_cancelled_query_slots() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(Some(PEER)), async |net| {
        for _ in 0..4 {
            let result = net.timeout(100, net.resolve("a.test")).await;
            assert!(matches!(result, Err(IoError::Timeout)));
        }
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn silent_tcp_connect_times_out_without_busy() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        for _ in 0..3 {
            let result = net.timeout(100, net.tcp_connect(PEER, 80)).await;
            assert!(matches!(result, Err(IoError::Timeout)));
        }
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn link_error_aborts_pending_client_operation() {
    let started = Rc::new(Cell::new(false));
    let mut mock = Mock::new(Some(started.clone()));
    let result = run_mock(&mut mock, static_config(Some(PEER)), async |net| {
        let ip = net.wait_online().await;
        assert_eq!(ip, IP);
        started.set(true);
        net.resolve("a.test").await
    });
    assert!(started.get());
    assert!(matches!(result, Err(Exit::Link(LinkError::Rx))));
}

#[test]
fn udp_bind_is_exclusive_until_dropped() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        let socket = net.udp_bind(0).expect("first bind");
        assert!(matches!(net.udp_bind(0), Err(IoError::Busy)));
        drop(socket);
        let _again = net.udp_bind(0).expect("bind after drop");
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn resources_bound_udp_ports_and_reuse_slots() {
    let mut mock = Mock::new(None);
    let result = run_mock_resources(&mut mock, static_config(None), async |net| {
        let first = net.udp_bind(4000).expect("first bind");
        assert!(matches!(net.udp_bind(4000), Err(IoError::Busy)));
        let second = net.udp_bind(4001).expect("second bind");
        assert!(matches!(net.udp_bind(4002), Err(IoError::Busy)));
        drop(first);
        let _reused = net.udp_bind(4000).expect("reuse after drop");
        drop(second);
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn tcp_listeners_share_pool_and_release_on_drop() {
    let mut mock = Mock::new(None);
    let result = run_mock_resources(&mut mock, static_config(None), async |net| {
        let first = net.tcp_listen(5000).expect("first listener");
        assert!(matches!(net.tcp_listen(5000), Err(IoError::Busy)));
        let second = net.tcp_listen(5001).expect("second listener");
        assert!(matches!(net.tcp_listen(5002), Err(IoError::Busy)));
        assert!(matches!(
            net.tcp_connect(PEER, 80).await,
            Err(IoError::Busy)
        ));
        drop(second);
        let third = net.tcp_listen(5001).expect("reuse after drop");
        drop(first);
        drop(third);
        let _again = net.tcp_listen(5000).expect("reuse first port");
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn timeout_accept_releases_listener_slot_and_port() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        let listener = net.tcp_listen(6000).expect("listener");
        assert!(matches!(
            net.timeout(100, listener.accept()).await,
            Err(IoError::Timeout)
        ));
        let _again = net.tcp_listen(6000).expect("listener after timeout");
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn udp_send_to_rejects_oversized_datagram() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        let mut socket = net.udp_bind(0).expect("bind");
        let result = socket.send_to(&[0; 2048], (PEER, 9)).await;
        assert_eq!(result, Err(IoError::Truncated));
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn udp_recv_from_can_retry_after_timeout() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        let mut socket = net.udp_bind(0).expect("bind");
        let mut buf = [0u8; 16];
        for _ in 0..2 {
            let result = net.timeout(100, socket.recv_from(&mut buf)).await;
            assert!(matches!(result, Err(IoError::Timeout)));
        }
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn periodic_monitor_keeps_polling_across_idle_wakeups() {
    let mut mock = Mock::new(None);
    let result = run_mock(&mut mock, static_config(None), async |net| {
        net.wait_online().await;
        let start = net.progress().now;
        net.wait_for_update(10_000).await;
        assert_eq!((net.progress().now - start).total_millis(), 10_000);
    });
    assert_eq!(result, Ok(()));
    assert_eq!(mock.steps, 1001);
}

#[test]
fn timeout_works_across_32bit_millisecond_rollover() {
    let mut mock = Mock::at(ROLLOVER_MS - 20);
    let result = run_mock(&mut mock, static_config(Some(PEER)), async |net| {
        let start = net.progress().now.total_millis();
        assert!(start < ROLLOVER_MS);
        let result = net.timeout(100, net.resolve("a.test")).await;
        let end = net.progress().now.total_millis();
        assert!(matches!(result, Err(IoError::Timeout)));
        assert!(end > ROLLOVER_MS);
        assert!(end - start >= 100);
    });
    assert_eq!(result, Ok(()));
}
