//! Independent BLE controller + remote GATT server; emulate only AIC framing.
use bluetooth::{
    Address, Event,
    interactive::{Command as InteractiveCommand, Update},
};
use embassy_futures::select::{Either, select};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::Future,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    task::{Context, Waker},
    time::{Duration, Instant},
};
use wireless::aic8800::{
    control,
    fullmac::{Radio, Transport},
    hci, mux,
    sta::DataTransport,
};

struct Link {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    queued: VecDeque<Vec<u8>>,
    rx: Vec<u8>,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Link {
    fn new() -> Self {
        Self::start(&[])
    }

    fn start(args: &[&str]) -> Self {
        let mut child = Command::new("python3")
            .arg("tests/peer.py")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut link = Self {
            child,
            input,
            output,
            queued: VecDeque::new(),
            rx: vec![],
        };
        assert_eq!(link.line().trim(), "ready");
        link
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        assert_ne!(
            self.output.read_line(&mut line).unwrap(),
            0,
            "Bumble exited"
        );
        line
    }

    fn message(&mut self, id: u16, params: &[u8]) {
        let mut frame = vec![0; 16 + params.len().next_multiple_of(4)];
        frame[..2].copy_from_slice(&(12 + params.len() as u16).to_le_bytes());
        frame[2] = 0x11;
        frame[4..6].copy_from_slice(&id.to_le_bytes());
        frame[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
        frame[16..16 + params.len()].copy_from_slice(params);
        self.queued.push_back(frame);
    }
}

impl Transport for Link {
    type Error = ();
    async fn wait_ms(&mut self, ms: u32) {
        embassy_time::Timer::after_millis(ms.into()).await;
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), ()> {
        match u16::from_le_bytes([frame[8], frame[9]]) {
            4 => self.message(5, &[1; 28]),
            0 => self.message(1, &[]),
            0x7b => self.message(0x7c, &[0, 0]),
            0x73 => self.message(0x74, &[0x02, 1, 2, 3, 4, 5]),
            0x0c10 => {
                let n = u32::from_le_bytes(frame[16..20].try_into().unwrap()) as usize;
                for b in &frame[20..20 + n] {
                    write!(self.input, "{b:02x}").unwrap();
                }
                writeln!(self.input).unwrap();
                self.message(0x0c11, &[0]);
            }
            other => panic!("unexpected request {other:#x}"),
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, ()> {
        if self.queued.is_empty() {
            writeln!(self.input, "?").unwrap();
            let line = self.line();
            let hex = line.trim();
            if !hex.is_empty() {
                let mut params = ((hex.len() / 2) as u32).to_le_bytes().to_vec();
                for i in (0..hex.len()).step_by(2) {
                    params.push(u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
                }
                self.message(0x0c12, &params);
            }
        }
        self.rx = self.queued.pop_front().unwrap_or_default();
        Ok(self.rx.len())
    }
    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }
}

impl DataTransport for Link {
    async fn credits(&mut self) -> Result<u8, ()> {
        Ok(1)
    }
}

#[test]
#[ignore = "requires python3 with bumble 0.0.236; see docs/wireless.md"]
fn scan_connect_read_name_disconnect() {
    let target = Address::random([0xcd, 0xab, 0x56, 0x34, 0x12, 0xc2]);
    let mut events = vec![];
    let session = async {
        let mailbox = hci::Mailbox::open(Link::new()).await.unwrap();
        let other = Address::new(bluetooth::AddrKind::PUBLIC, target.addr);
        let mut seen = false;
        let result = bluetooth::run(
            mailbox,
            [1, 2, 3, 4, 5, 6],
            Some(other),
            |event| match event {
                Event::Advertisement { address, .. } => seen |= address == target,
                _ => panic!("must not initiate a connection for a different address kind"),
            },
        )
        .await;
        assert!(seen && matches!(result, Err(bluetooth::Error::NotFound)));
        let mailbox = hci::Mailbox::open(Link::new()).await.unwrap();
        bluetooth::run(mailbox, [1, 2, 3, 4, 5, 6], Some(target), |event| {
            eprintln!("{event:?}");
            match event {
                Event::Advertisement {
                    address,
                    connectable: true,
                    ..
                } if address == target => {
                    if events.is_empty() {
                        events.push("found");
                    }
                }
                Event::Connected(address) => {
                    assert_eq!(address, target);
                    events.push("connected");
                }
                Event::DeviceName(bytes) => {
                    assert_eq!(bytes, b"P4 virtual sensor");
                    events.push("name");
                }
                Event::Disconnected => events.push("disconnected"),
                _ => (),
            }
        })
        .await
        .unwrap();

        // Exercise the application callback over the mailbox, not just H4.
        use bluetooth::trouble_host::prelude::Uuid;
        let mailbox = hci::Mailbox::open(Link::new()).await.unwrap();
        let mut disconnected = false;
        let mut samples = vec![];
        bluetooth::with_gatt(
            mailbox,
            [1, 2, 3, 4, 5, 6],
            target,
            embassy_time::Duration::from_secs(4),
            |event| disconnected |= matches!(event, Event::Disconnected),
            async |client| {
                let services = client.services_by_uuid(&Uuid::new_short(0x180f)).await?;
                let level = client
                    .characteristic_by_uuid::<u8>(&services[0], &Uuid::new_short(0x2a19))
                    .await?;
                let mut buf = [0; 2];
                let n = client.read_characteristic(&level, &mut buf).await?;
                samples.extend_from_slice(&buf[..n]);
                let mut listener = client.subscribe(&level, false).await?;
                for _ in 0..2 {
                    let notification = listener.next().await;
                    assert!(!notification.is_indication());
                    samples.extend_from_slice(notification.as_ref());
                }
                client.unsubscribe(&level).await?;
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(disconnected);
        assert_eq!(samples, [73, 72, 71]);

        let mailbox = hci::Mailbox::open(Link::new()).await.unwrap();
        let mut disconnected = false;
        let mut started = false;
        let result = bluetooth::with_gatt(
            mailbox,
            [1, 2, 3, 4, 5, 6],
            target,
            embassy_time::Duration::from_millis(500),
            |event| disconnected |= matches!(event, Event::Disconnected),
            async |_| {
                started = true;
                core::future::pending().await
            },
        )
        .await;
        assert!(started && disconnected && matches!(result, Err(bluetooth::Error::Timeout)));

        let mailbox = hci::Mailbox::open(Link::start(&["--drop"])).await.unwrap();
        let mut waiting = false;
        let mut disconnects = 0;
        let result = bluetooth::with_gatt(
            mailbox,
            [1, 2, 3, 4, 5, 6],
            target,
            embassy_time::Duration::from_secs(4),
            |event| disconnects += usize::from(matches!(event, Event::Disconnected)),
            async |client| {
                let services = client.services_by_uuid(&Uuid::new_short(0x180f)).await?;
                let level = client
                    .characteristic_by_uuid::<u8>(&services[0], &Uuid::new_short(0x2a19))
                    .await?;
                let mut listener = client.subscribe(&level, false).await?;
                waiting = true;
                listener.next().await;
                panic!("the remote should disconnect without notifying");
            },
        )
        .await;
        assert!(
            waiting && disconnects == 1 && matches!(result, Err(bluetooth::Error::Stopped)),
            "{result:?}"
        );
    };
    block_on(session, Duration::from_secs(30));
    assert_eq!(events, ["found", "connected", "name", "disconnected"]);
}

#[test]
#[ignore = "requires python3 with bumble 0.0.236; see docs/wireless.md"]
fn mux_ble_scan_connect_disconnect_with_concurrent_wifi() {
    let session = async {
        let mailbox = hci::Mailbox::open(Link::new()).await.unwrap();
        let mut storage = vec![0; mux::WORKSPACE_BYTES];
        let result = mux::run(
            mailbox,
            &mut storage,
            |ms: u32| embassy_time::Timer::after_millis(ms.into()),
            async |wifi, ble| {
                let mut wifi = wifi;
                let target = Address::random([0xcd, 0xab, 0x56, 0x34, 0x12, 0xc2]);
                let mut events = Vec::new();
                let ble_run = bluetooth::run(ble, [1, 2, 3, 4, 5, 6], Some(target), |event| {
                    eprintln!("{event:?}");
                    match event {
                        Event::Advertisement {
                            address,
                            connectable: true,
                            ..
                        } if address == target => {
                            if events.is_empty() {
                                events.push("found");
                            }
                        }
                        Event::Connected(address) => {
                            assert_eq!(address, target);
                            events.push("connected");
                        }
                        Event::DeviceName(bytes) => {
                            assert_eq!(bytes, b"P4 virtual sensor");
                            events.push("name");
                        }
                        Event::Disconnected => events.push("disconnected"),
                        _ => (),
                    }
                });
                let wifi_run = async {
                    let credits = wifi.credits().await.unwrap();
                    assert!(credits > 0);
                    for _ in 0..3 {
                        let mut request = [0; 1536];
                        let len = control::encode(&mut request, 4, 0, &[]).unwrap();
                        wifi.send(&request[..len]).await.unwrap();
                        // Keep the WiFi reply outstanding while BLE uses the same link.
                        embassy_time::Timer::after_millis(120).await;
                        let n = match select(wifi.receive(), embassy_time::Timer::after_millis(500))
                            .await
                        {
                            Either::First(result) => result.unwrap(),
                            Either::Second(()) => panic!("WiFi response timed out"),
                        };
                        let (reply, _) = control::decode(&wifi.rx_buffer()[..n]).unwrap();
                        assert_eq!(reply.id, 5);
                        assert_eq!(reply.params.len(), 28);
                    }
                    let (radio, info) = Radio::attach(wifi).await.unwrap();
                    assert_eq!(info.mac, [0x02, 1, 2, 3, 4, 5]);
                    assert_eq!(info.stale_rx, 0);
                    radio.restart().await.unwrap();
                };
                let (result, ()) = embassy_futures::join::join(ble_run, wifi_run).await;
                result.unwrap();
                assert_eq!(events, ["found", "connected", "name", "disconnected"]);
            },
        )
        .await;
        assert!(result.is_ok());
    };
    block_on(session, Duration::from_secs(30));
}

fn block_on(future: impl Future<Output = ()>, limit: Duration) {
    let mut future = std::pin::pin!(future);
    let start = Instant::now();
    let mut cx = Context::from_waker(Waker::noop());
    while future.as_mut().poll(&mut cx).is_pending() {
        assert!(start.elapsed() < limit, "future timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Scan1,
    Scanning1,
    Connect1,
    Connecting1,
    Hold1,
    Disconnect1,
    Scan2,
    Scanning2,
    Connect2,
    Connecting2,
    WaitLost2,
    Stop,
}

#[test]
#[ignore = "requires python3 with bumble 0.0.236; see docs/wireless.md"]
fn interactive_two_rounds_disconnect_lost_stop() {
    let target = Address::random([0xcd, 0xab, 0x56, 0x34, 0x12, 0xc2]);
    let phase = Cell::new(Phase::Scan1);
    let found = RefCell::new(Vec::new());
    let connected_at = Cell::new(None::<Instant>);
    let updates = RefCell::new(Vec::new());
    let commands = RefCell::new(Vec::new());
    let session = async {
        let mailbox = hci::Mailbox::open(Link::start(&["--drop-second"]))
            .await
            .unwrap();
        bluetooth::interactive::run::<24, _>(
            mailbox,
            [1, 2, 3, 4, 5, 6],
            async || -> InteractiveCommand {
                let started = Instant::now();
                loop {
                    assert!(
                        started.elapsed() < Duration::from_secs(20),
                        "stuck in {:?}",
                        phase.get()
                    );
                    match phase.get() {
                        Phase::Scan1 => {
                            found.borrow_mut().clear();
                            phase.set(Phase::Scanning1);
                            commands.borrow_mut().push("scan".into());
                            return InteractiveCommand::Scan;
                        }
                        Phase::Scan2 => {
                            found.borrow_mut().clear();
                            phase.set(Phase::Scanning2);
                            commands.borrow_mut().push("scan".into());
                            return InteractiveCommand::Scan;
                        }
                        Phase::Connect1 => {
                            let index = target_index(&found, target);
                            phase.set(Phase::Connecting1);
                            commands.borrow_mut().push(format!("connect({index})"));
                            return InteractiveCommand::Connect(index);
                        }
                        Phase::Connect2 => {
                            let index = target_index(&found, target);
                            phase.set(Phase::Connecting2);
                            commands.borrow_mut().push(format!("connect({index})"));
                            return InteractiveCommand::Connect(index);
                        }
                        Phase::Hold1 => {
                            let at = connected_at.get().expect("connected after Connected");
                            if at.elapsed() >= Duration::from_millis(700) {
                                phase.set(Phase::Disconnect1);
                                commands.borrow_mut().push("disconnect".into());
                                return InteractiveCommand::Disconnect;
                            }
                        }
                        Phase::Stop => {
                            commands.borrow_mut().push("stop".into());
                            return InteractiveCommand::Stop;
                        }
                        Phase::Scanning1
                        | Phase::Connecting1
                        | Phase::Disconnect1
                        | Phase::Scanning2
                        | Phase::Connecting2
                        | Phase::WaitLost2 => (),
                    }
                    embassy_time::Timer::after_millis(5).await;
                }
            },
            async |update: Update| {
                let event = match update {
                    Update::Found(peer) => {
                        assert!(matches!(phase.get(), Phase::Scanning1 | Phase::Scanning2));
                        assert_eq!(peer.address, target);
                        assert!(peer.connectable);
                        found.borrow_mut().push(peer.address);
                        "found"
                    }
                    Update::Complete => {
                        match phase.get() {
                            Phase::Scanning1 => phase.set(Phase::Connect1),
                            Phase::Scanning2 => phase.set(Phase::Connect2),
                            other => panic!("Complete in {other:?}"),
                        }
                        "complete"
                    }
                    Update::Connected => {
                        match phase.get() {
                            Phase::Connecting1 => phase.set(Phase::Hold1),
                            Phase::Connecting2 => phase.set(Phase::WaitLost2),
                            other => panic!("Connected in {other:?}"),
                        }
                        connected_at.set(Some(Instant::now()));
                        "connected"
                    }
                    Update::Disconnected => {
                        assert_eq!(phase.get(), Phase::Disconnect1);
                        let held = connected_at.get().unwrap().elapsed();
                        assert!(held >= Duration::from_millis(600), "held {held:?}");
                        phase.set(Phase::Scan2);
                        "disconnected"
                    }
                    Update::Lost => {
                        assert_eq!(phase.get(), Phase::WaitLost2);
                        phase.set(Phase::Stop);
                        "lost"
                    }
                    Update::ConnectFailed => panic!("ConnectFailed in {:?}", phase.get()),
                };
                updates.borrow_mut().push(event);
            },
        )
        .await
        .unwrap();
    };
    block_on(session, Duration::from_secs(30));
    assert_eq!(
        updates.borrow().as_slice(),
        [
            "found",
            "complete",
            "connected",
            "disconnected",
            "found",
            "complete",
            "connected",
            "lost",
        ]
    );
    assert_eq!(
        commands.borrow().as_slice(),
        [
            "scan",
            "connect(0)",
            "disconnect",
            "scan",
            "connect(0)",
            "stop"
        ]
    );
}

fn target_index(found: &RefCell<Vec<Address>>, target: Address) -> usize {
    found
        .borrow()
        .iter()
        .position(|address| *address == target)
        .expect("target advertisement missing")
}
