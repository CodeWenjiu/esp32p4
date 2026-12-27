//! UI-facing BLE commands and notifications. Only the firmware owns the
//! controller and scan entries; the UI selects an index, never a label.
use crate::{Bluetooth, BluetoothAction, BluetoothPhase, BluetoothRow, Demo};
use slint::{ComponentHandle, Model, SharedString, VecModel};

pub const MAX_DEVICES: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Scan,
    Connect(usize),
    Disconnect,
}

/// `name` bytes are only valid up to `len`; `address` is already in display
/// order (most significant byte first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: [u8; 31],
    pub len: u8,
    pub address: [u8; 6],
    pub random: bool,
    pub rssi: i8,
    pub connectable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Diagnostic,
    AutoScanning,
    Found(Device),
    Complete,
    Connected,
    Disconnected,
    Lost,
    ConnectFailed,
    Unavailable,
    NotEnabled,
    Failed,
    Ready,
}

fn empty_row() -> BluetoothRow {
    BluetoothRow {
        name: SharedString::default(),
        address: SharedString::default(),
        random: false,
        signal: 0,
        connectable: false,
    }
}

fn blocked(phase: BluetoothPhase) -> bool {
    matches!(
        phase,
        BluetoothPhase::Diagnostic
            | BluetoothPhase::Unavailable
            | BluetoothPhase::NotEnabled
            | BluetoothPhase::Failed
    )
}

fn start_scan(bluetooth: &Bluetooth) {
    bluetooth.set_scroll_y(0.0);
    bluetooth.set_rows(VecModel::from_slice(&[]));
    bluetooth.set_peer(empty_row());
    bluetooth.set_phase(BluetoothPhase::Scanning);
}

fn prepare(ui: &Demo, scan_only: bool) -> Bluetooth<'_> {
    let bluetooth = ui.global::<Bluetooth>();
    bluetooth.set_enabled(true);
    bluetooth.set_opened(false);
    bluetooth.set_scan_only(scan_only);
    bluetooth.set_phase(BluetoothPhase::Idle);
    bluetooth.set_rows(VecModel::from_slice(&[]));
    bluetooth.set_peer(empty_row());
    bluetooth.set_scroll_y(0.0);
    bluetooth
}

/// Bind the BLE page and start it in the idle state. Selection is only
/// accepted after a completed scan, and blocked or busy actions are ignored.
pub fn bind(ui: &Demo, submit: impl Fn(Request) + 'static) {
    bind_mode(ui, false, submit);
}

fn bind_mode(ui: &Demo, scan_only: bool, submit: impl Fn(Request) + 'static) {
    let weak = ui.as_weak();
    let bluetooth = prepare(ui, scan_only);
    bluetooth.on_action(move |action, index| {
        let Some(ui) = weak.upgrade() else { return };
        let bluetooth = ui.global::<Bluetooth>();
        if action == BluetoothAction::Back {
            bluetooth.set_opened(false);
            return;
        }
        if action == BluetoothAction::Open {
            bluetooth.set_opened(true);
        }
        if !bluetooth.get_opened() {
            return;
        }
        let phase = bluetooth.get_phase();
        if blocked(phase) || bluetooth.get_busy() {
            return;
        }
        if scan_only
            && matches!(
                action,
                BluetoothAction::Connect | BluetoothAction::Disconnect
            )
        {
            return;
        }
        if bluetooth.get_linked() {
            if action == BluetoothAction::Disconnect {
                bluetooth.set_phase(BluetoothPhase::Leaving);
                submit(Request::Disconnect);
            }
            return;
        }
        match action {
            BluetoothAction::Open => {
                let ready = phase == BluetoothPhase::Ready && bluetooth.get_rows().row_count() != 0;
                if !ready {
                    start_scan(&bluetooth);
                    submit(Request::Scan);
                }
            }
            BluetoothAction::Scan => {
                start_scan(&bluetooth);
                submit(Request::Scan);
            }
            BluetoothAction::Connect => {
                if phase != BluetoothPhase::Ready || index < 0 {
                    return;
                }
                let Some(device) = bluetooth.get_rows().row_data(index as usize) else {
                    return;
                };
                if !device.connectable {
                    return;
                }
                bluetooth.set_peer(device);
                bluetooth.set_phase(BluetoothPhase::Connecting);
                submit(Request::Connect(index as usize));
            }
            BluetoothAction::Disconnect | BluetoothAction::Back => {}
        }
    });
}

/// Bind the BLE page in observe-only mode: it scans for BLE broadcasts and
/// never connects. Scanning is allowed regardless of Wi-Fi state.
pub fn bind_scanner(ui: &Demo, scan: impl Fn() + 'static) {
    bind_mode(ui, true, move |_| scan());
}

impl Device {
    fn name(self) -> SharedString {
        let bytes = &self.name[..usize::from(self.len).min(self.name.len())];
        match core::str::from_utf8(bytes) {
            Ok(name) if !name.chars().any(char::is_control) => SharedString::from(name),
            _ => slint::format!("{:02X?}", bytes),
        }
    }

    fn address(self) -> SharedString {
        let [a, b, c, d, e, f] = self.address;
        slint::format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}")
    }

    fn row(self) -> BluetoothRow {
        BluetoothRow {
            name: self.name(),
            address: self.address(),
            random: self.random,
            signal: self.rssi.into(),
            connectable: self.connectable,
        }
    }
}

pub fn update(ui: &Demo, notice: Notice) {
    let bluetooth = ui.global::<Bluetooth>();
    let phase = bluetooth.get_phase();
    match notice {
        Notice::AutoScanning if phase == BluetoothPhase::Idle => start_scan(&bluetooth),
        Notice::AutoScanning => (),
        Notice::Found(device) => {
            if phase != BluetoothPhase::Scanning {
                return;
            }
            let rows = bluetooth.get_rows();
            if rows.row_count() < MAX_DEVICES {
                let _ = rows.push_row(device.row());
            }
        }
        Notice::Complete => {
            if phase != BluetoothPhase::Scanning {
                return;
            }
            bluetooth.set_phase(if bluetooth.get_rows().row_count() == 0 {
                BluetoothPhase::Empty
            } else {
                BluetoothPhase::Ready
            });
        }
        Notice::Connected => {
            if phase != BluetoothPhase::Connecting {
                return;
            }
            bluetooth.set_phase(BluetoothPhase::Connected);
        }
        Notice::Disconnected => {
            if phase != BluetoothPhase::Leaving {
                return;
            }
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Offline);
        }
        Notice::ConnectFailed => {
            if phase != BluetoothPhase::Connecting {
                return;
            }
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Rejected);
        }
        Notice::Lost => {
            if !matches!(phase, BluetoothPhase::Connected | BluetoothPhase::Leaving) {
                return;
            }
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Lost);
        }
        Notice::Diagnostic => {
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Diagnostic);
        }
        Notice::Unavailable => {
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Unavailable);
        }
        Notice::NotEnabled => {
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::NotEnabled);
        }
        Notice::Failed => {
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Failed);
        }
        Notice::Ready => {
            if phase != BluetoothPhase::Idle && !blocked(phase) {
                return;
            }
            bluetooth.set_peer(empty_row());
            bluetooth.set_phase(BluetoothPhase::Idle);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{BluetoothAction, BluetoothPhase, Event, Mailbox};
    use core::cell::{Cell, RefCell};
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use slint::{ComponentHandle, PhysicalSize};
    use slint_backend::Ui;
    use std::rc::Rc;
    use touch::Report;

    fn device(name: &str, address: [u8; 6], random: bool, rssi: i8, connectable: bool) -> Device {
        Device {
            name: core::array::from_fn(|i| name.as_bytes().get(i).copied().unwrap_or(0)),
            len: name.len() as u8,
            address,
            random,
            rssi,
            connectable,
        }
    }

    fn bind_for(view: &Ui<crate::Demo>) -> Rc<RefCell<Vec<Request>>> {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let log = sent.clone();
        bind(&view.component, move |request| {
            log.borrow_mut().push(request)
        });
        sent
    }

    fn bind_scanner_for(view: &Ui<crate::Demo>) -> Rc<Cell<usize>> {
        let scans = Rc::new(Cell::new(0));
        let count = scans.clone();
        bind_scanner(&view.component, move || count.set(count.get() + 1));
        scans
    }

    fn tap(view: &Ui<crate::Demo>, x: u16, y: u16) {
        let mut input = crate::input::Input::default();
        input.handle(view, Report::Single { id: 0, x, y });
        input.handle(view, Report::Released);
    }

    fn swipe(view: &Ui<crate::Demo>, points: &[(u16, u16)]) {
        let mut input = crate::input::Input::default();
        for &(x, y) in points {
            input.handle(view, Report::Single { id: 0, x, y });
        }
        input.handle(view, Report::Released);
    }

    #[test]
    fn device_formats_name_and_address_for_slint() {
        let mut raw = device(
            "Mesh",
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01],
            false,
            -42,
            true,
        );
        raw.name[5] = b'X';
        let row = raw.row();
        assert_eq!(row.name.as_str(), "Mesh");
        assert_eq!(row.address.as_str(), "AA:BB:CC:DD:EE:01");
        assert_eq!(row.signal, -42);
        assert!(!row.random && row.connectable);

        let empty = Device { len: 0, ..raw };
        assert_eq!(empty.name().as_str(), "");

        let invalid = Device {
            name: core::array::from_fn(|i| [b'A', 0, 0x80, b'B'][i.min(3)]),
            len: 4,
            ..raw
        };
        assert_eq!(invalid.name().as_str(), "[41, 00, 80, 42]");

        let long = Device {
            name: [b'a'; 31],
            len: 40,
            ..raw
        };
        assert_eq!(long.name().as_str().len(), 31);
    }

    pub(crate) fn guard_flow(view: &Ui<crate::Demo>) {
        let sent = bind_for(view);
        let ui = &view.component;
        let bt = ui.global::<Bluetooth>();
        assert!(bt.get_enabled());
        assert!(!bt.get_opened());
        assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
        assert_eq!(bt.get_rows().row_count(), 0);
        assert_eq!(bt.get_peer().name.as_str(), "");

        let public = device(
            "Mesh",
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01],
            false,
            -42,
            true,
        );
        let locked = device(
            "Locked",
            [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
            false,
            -70,
            false,
        );

        // Stale notices while idle do not reach a searching or error screen.
        for notice in [
            Notice::Found(public),
            Notice::Complete,
            Notice::Connected,
            Notice::Disconnected,
            Notice::Lost,
            Notice::ConnectFailed,
        ] {
            update(ui, notice);
            assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
            assert_eq!(bt.get_rows().row_count(), 0);
        }
        bt.invoke_action(BluetoothAction::Scan, 0);
        assert!(sent.borrow().is_empty());

        bt.invoke_action(BluetoothAction::Open, 0);
        assert!(bt.get_opened());
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        assert_eq!(*sent.borrow(), [Request::Scan]);

        // Notices from an older attempt must not skip phases or add rows early.
        for notice in [
            Notice::Connected,
            Notice::Disconnected,
            Notice::Lost,
            Notice::ConnectFailed,
            Notice::Ready,
        ] {
            update(ui, notice);
            assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        }
        update(ui, Notice::Found(public));
        update(ui, Notice::Found(locked));
        update(ui, Notice::Complete);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_rows().row_count(), 2);

        // Late scan results, Ready and connection results are ignored here.
        for notice in [
            Notice::Found(public),
            Notice::Complete,
            Notice::Connected,
            Notice::Disconnected,
            Notice::Lost,
            Notice::ConnectFailed,
            Notice::Ready,
        ] {
            update(ui, notice);
            assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
            assert_eq!(bt.get_rows().row_count(), 2);
        }

        // Only a connectable row from a completed scan can start connecting.
        for index in [-1, 1, 2] {
            bt.invoke_action(BluetoothAction::Connect, index);
        }
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(sent.borrow().len(), 1);
        bt.invoke_action(BluetoothAction::Connect, 0);
        assert_eq!(bt.get_phase(), BluetoothPhase::Connecting);
        assert_eq!(bt.get_peer().name.as_str(), "Mesh");
        assert_eq!(sent.borrow().last(), Some(&Request::Connect(0)));

        // Busy actions and late notices cannot restart or skip the connection.
        let count = sent.borrow().len();
        bt.invoke_action(BluetoothAction::Scan, 0);
        bt.invoke_action(BluetoothAction::Connect, 0);
        bt.invoke_action(BluetoothAction::Disconnect, 0);
        assert_eq!(sent.borrow().len(), count);
        for notice in [
            Notice::Found(public),
            Notice::Complete,
            Notice::Disconnected,
            Notice::Lost,
            Notice::Ready,
        ] {
            update(ui, notice);
            assert_eq!(bt.get_phase(), BluetoothPhase::Connecting);
        }
        update(ui, Notice::Connected);
        assert_eq!(bt.get_phase(), BluetoothPhase::Connected);
        assert_eq!(bt.get_peer().name.as_str(), "Mesh");

        // Scanning or selecting again needs an explicit disconnect first.
        bt.invoke_action(BluetoothAction::Scan, 0);
        bt.invoke_action(BluetoothAction::Connect, 0);
        assert_eq!(sent.borrow().len(), count);
        bt.invoke_action(BluetoothAction::Disconnect, 0);
        assert_eq!(bt.get_phase(), BluetoothPhase::Leaving);
        assert_eq!(bt.get_peer().name.as_str(), "Mesh");
        assert_eq!(sent.borrow().last(), Some(&Request::Disconnect));
        let count = sent.borrow().len();
        bt.invoke_action(BluetoothAction::Disconnect, 0);
        bt.invoke_action(BluetoothAction::Scan, 0);
        bt.invoke_action(BluetoothAction::Connect, 0);
        assert_eq!(sent.borrow().len(), count);
        update(ui, Notice::Connected);
        update(ui, Notice::ConnectFailed);
        assert_eq!(bt.get_phase(), BluetoothPhase::Leaving);
        update(ui, Notice::Disconnected);
        assert_eq!(bt.get_phase(), BluetoothPhase::Offline);
        assert_eq!(bt.get_peer().name.as_str(), "");

        // Connect failures and lost links clear the peer and allow a rescan.
        bt.invoke_action(BluetoothAction::Scan, 0);
        update(ui, Notice::Found(public));
        update(ui, Notice::Complete);
        bt.invoke_action(BluetoothAction::Connect, 0);
        update(ui, Notice::ConnectFailed);
        assert_eq!(bt.get_phase(), BluetoothPhase::Rejected);
        assert_eq!(bt.get_peer().name.as_str(), "");
        bt.invoke_action(BluetoothAction::Scan, 0);
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        update(ui, Notice::Complete);
        assert_eq!(bt.get_phase(), BluetoothPhase::Empty);
        update(ui, Notice::Ready);
        assert_eq!(bt.get_phase(), BluetoothPhase::Empty);
        bt.invoke_action(BluetoothAction::Scan, 0);
        update(ui, Notice::Found(public));
        update(ui, Notice::Complete);
        bt.invoke_action(BluetoothAction::Connect, 0);
        update(ui, Notice::Connected);
        update(ui, Notice::Lost);
        assert_eq!(bt.get_phase(), BluetoothPhase::Lost);
        assert_eq!(bt.get_peer().name.as_str(), "");
        bt.invoke_action(BluetoothAction::Back, 0);
        assert!(!bt.get_opened());
    }

    pub(crate) fn blocks_flow(view: &Ui<crate::Demo>) {
        let sent = bind_for(view);
        let ui = &view.component;
        let bt = ui.global::<Bluetooth>();

        let public = device(
            "Mesh",
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01],
            false,
            -42,
            true,
        );
        bt.invoke_action(BluetoothAction::Open, 0);
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        for i in 0..MAX_DEVICES + 5 {
            let mut found = public;
            found.rssi = -42 - i as i8;
            update(ui, Notice::Found(found));
        }
        assert_eq!(bt.get_rows().row_count(), MAX_DEVICES);
        update(ui, Notice::Complete);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);

        for (notice, phase) in [
            (Notice::Diagnostic, BluetoothPhase::Diagnostic),
            (Notice::Unavailable, BluetoothPhase::Unavailable),
            (Notice::NotEnabled, BluetoothPhase::NotEnabled),
            (Notice::Failed, BluetoothPhase::Failed),
        ] {
            update(ui, notice);
            assert_eq!(bt.get_phase(), phase);
            let count = sent.borrow().len();
            bt.invoke_action(BluetoothAction::Scan, 0);
            bt.invoke_action(BluetoothAction::Connect, 0);
            bt.invoke_action(BluetoothAction::Disconnect, 0);
            assert_eq!(sent.borrow().len(), count);
            assert_eq!(bt.get_phase(), phase);
            update(ui, Notice::Ready);
            assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
            bt.invoke_action(BluetoothAction::Scan, 0);
            assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
            assert_eq!(sent.borrow().len(), count + 1);
            bt.invoke_action(BluetoothAction::Back, 0);
            assert!(!bt.get_opened());
            bt.invoke_action(BluetoothAction::Open, 0);
            assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
            assert_eq!(sent.borrow().len(), count + 1);
            update(ui, Notice::Complete);
            assert_eq!(bt.get_phase(), BluetoothPhase::Empty);
        }

        // Opening while blocked shows the blocked screen without scanning.
        for (notice, phase) in [
            (Notice::Unavailable, BluetoothPhase::Unavailable),
            (Notice::NotEnabled, BluetoothPhase::NotEnabled),
        ] {
            update(ui, notice);
            bt.invoke_action(BluetoothAction::Back, 0);
            let count = sent.borrow().len();
            bt.invoke_action(BluetoothAction::Open, 0);
            assert!(bt.get_opened());
            assert_eq!(bt.get_phase(), phase);
            assert_eq!(sent.borrow().len(), count);
            bt.invoke_action(BluetoothAction::Back, 0);
            update(ui, Notice::Ready);
            assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
            assert!(!bt.get_opened());
        }
    }

    pub(crate) fn event_flow(view: &Ui<crate::Demo>) {
        let sent = bind_for(view);
        let ui = &view.component;
        let bt = ui.global::<Bluetooth>();
        bt.invoke_action(BluetoothAction::Open, 0);
        assert_eq!(*sent.borrow(), [Request::Scan]);

        let mailbox: Mailbox<NoopRawMutex> = Mailbox::new();
        let mut input = crate::input::Input::default();
        let public = device(
            "Phone",
            [0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
            true,
            -55,
            true,
        );
        mailbox
            .try_send(Event::Bluetooth(Notice::Found(public)))
            .unwrap();
        mailbox
            .try_send(Event::Bluetooth(Notice::Complete))
            .unwrap();
        crate::events::dispatch(&mailbox, view, &mut input);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_rows().row_count(), 1);

        mailbox.try_send(Event::Button).unwrap();
        crate::events::dispatch(&mailbox, view, &mut input);
        assert!(!bt.get_opened());

        mailbox
            .try_send(Event::Bluetooth(Notice::Unavailable))
            .unwrap();
        crate::events::dispatch(&mailbox, view, &mut input);
        assert_eq!(bt.get_phase(), BluetoothPhase::Unavailable);
        update(ui, Notice::Ready);
        assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
        scanner_flow(view);
    }

    fn scanner_flow(view: &Ui<crate::Demo>) {
        let ui = &view.component;
        let wifi = ui.global::<crate::Wifi>();
        let bt = ui.global::<Bluetooth>();
        crate::wifi::update(ui, crate::wifi::Notice::Disconnected);
        ui.window().set_size(PhysicalSize::new(480, 800));
        let scans = bind_scanner_for(view);
        assert!(bt.get_scan_only());
        assert!(!bt.get_opened());
        assert_eq!(bt.get_phase(), BluetoothPhase::Idle);
        assert_eq!(bt.get_status().as_str(), "BLE 仅扫描");
        let mut frame = vec![0u16; 480 * 800];
        let mut draw = || {
            ui.window().request_redraw();
            let _ = view.draw(&mut frame);
        };
        draw();

        // Wi-Fi on DHCP no longer blocks BLE scanning.
        crate::wifi::update(ui, crate::wifi::Notice::Dhcp);
        assert!(wifi.get_linked() && wifi.get_address().is_empty());
        bt.invoke_action(BluetoothAction::Open, 0);
        assert!(bt.get_opened());
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        assert_eq!(bt.get_status().as_str(), "正在扫描 BLE 广播…");
        assert_eq!(scans.get(), 1);

        let public = device(
            "Mesh",
            [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x01],
            false,
            -42,
            true,
        );
        let locked = device(
            "Locked",
            [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
            false,
            -70,
            false,
        );
        update(ui, Notice::Found(public));
        update(ui, Notice::Found(locked));
        update(ui, Notice::Complete);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_rows().row_count(), 2);
        assert_eq!(bt.get_status().as_str(), "BLE 广播（仅扫描）");
        draw();

        // Scan-only mode never connects, including from a tapped row.
        bt.invoke_action(BluetoothAction::Connect, 0);
        bt.invoke_action(BluetoothAction::Disconnect, 0);
        tap(view, 120, 251);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_peer().name.as_str(), "");
        assert_eq!(scans.get(), 1);

        // Online Wi-Fi keeps its address across rescans.
        crate::wifi::update(
            ui,
            crate::wifi::Notice::Online(core::net::Ipv4Addr::new(192, 168, 4, 20)),
        );
        assert!(wifi.get_linked());
        assert_eq!(wifi.get_address().as_str(), "192.168.4.20");
        draw();
        tap(view, 381, 141);
        assert_eq!(scans.get(), 2);
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        assert_eq!(wifi.get_address().as_str(), "192.168.4.20");

        // All broadcast rows remain scrollable at 480x800, but never connect.
        for i in 0..MAX_DEVICES {
            let mut found = public;
            found.rssi = -42 - i as i8;
            update(ui, Notice::Found(found));
        }
        update(ui, Notice::Complete);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_rows().row_count(), MAX_DEVICES);
        draw();
        for _ in 0..4 {
            swipe(view, &[(120, 760), (120, 700), (120, 240)]);
            draw();
            assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        }
        let bottom = bt.get_scroll_y();
        assert!(bottom < -1400.0, "did not reach last device: {bottom}");
        tap(view, 120, 750);
        assert_eq!(bt.get_phase(), BluetoothPhase::Ready);
        assert_eq!(bt.get_peer().name.as_str(), "");
        assert_eq!(scans.get(), 2);
        assert_eq!(wifi.get_address().as_str(), "192.168.4.20");

        // The 854 layout keeps its original rescan button and back behavior.
        ui.window().set_size(PhysicalSize::new(480, 854));
        let mut frame = vec![0u16; 480 * 854];
        ui.window().request_redraw();
        let _ = view.draw(&mut frame);
        tap(view, 381, 141);
        assert_eq!(scans.get(), 3);
        assert_eq!(bt.get_phase(), BluetoothPhase::Scanning);
        assert_eq!(wifi.get_address().as_str(), "192.168.4.20");
        tap(view, 400, 39);
        assert!(!bt.get_opened());

        let _ = bind_for(view);
        assert!(!bt.get_scan_only());
        assert_eq!(bt.get_status().as_str(), "未连接");
    }
}
