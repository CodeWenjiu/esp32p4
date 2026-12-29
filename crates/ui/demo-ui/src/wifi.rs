//! UI-facing Wi-Fi commands and notifications. Only the firmware owns the
//! radio and the exact scan entries; the UI selects an index, never a label.
use crate::{Demo, Wifi, WifiAction, WifiExport, WifiPhase, WifiRow};
use core::{cell::RefCell, net::Ipv4Addr};
use slint::{ComponentHandle, Model, SharedString, VecModel};
use slint_window::{Offscreen, Overlay, Ui};
use zeroize::{Zeroize, Zeroizing};

pub const MAX_NETWORKS: usize = 24;

// Native-pixel geometry of Networks and NetworkTile in wifi.slint.
const WIDTH: usize = 480;
const PITCH: usize = 89;
const HEIGHT: usize = 627;
pub(crate) const STRIP_BYTES: usize = MAX_NETWORKS * PITCH * WIDTH * 2;

/// Rasterize only newly exposed cards. The scan model is immutable between
/// Complete and leaving the list; the pressed state is the only live styling.
#[derive(Default)]
pub(crate) struct ListCache {
    tile: Option<Offscreen<crate::NetworkTile>>,
    valid: u32,
    pressed: i32,
    marked: Option<i32>,
}

impl ListCache {
    pub(crate) fn update(&mut self, view: &Ui<Demo>, strip: &mut dyn Overlay) {
        let wifi = view.component.global::<Wifi>();
        let ready = wifi.get_opened()
            && matches!(wifi.get_phase(), WifiPhase::Scanning | WifiPhase::Ready)
            && wifi.get_selected() < 0;
        if !ready && self.tile.is_none() {
            return;
        }
        let rows = wifi.get_rows();
        let count = rows.row_count();
        if !ready
            || count > MAX_NETWORKS
            || count * PITCH <= HEIGHT + 8
            || !strip.fits(WIDTH, MAX_NETWORKS * PITCH)
        {
            strip.hide();
            self.valid = 0;
            self.tile = None;
            if wifi.get_cached() {
                wifi.set_cached(false);
            }
            return;
        }
        let top = ((-wifi.get_scroll_y() + 0.5) as usize).min(count * PITCH - 8 - HEIGHT);
        let marked = wifi
            .get_remembered()
            .then_some(wifi.get_saved_index())
            .filter(|&index| {
                index >= 0 && rows.row_data(index as usize).is_some_and(|ap| ap.secure)
            });
        if self.marked != marked {
            self.valid = 0;
            self.marked = marked;
        }
        let pressed = wifi.get_pressed();
        if self.pressed != pressed {
            for index in [self.pressed, pressed] {
                if (index as usize) < MAX_NETWORKS {
                    self.valid &= !(1u32 << index);
                }
            }
            self.pressed = pressed;
        }
        if self.tile.is_none() {
            self.tile = view.offscreen(crate::NetworkTile::new);
        }
        let Some(tile) = self.tile.as_ref() else {
            return;
        };
        let cached = strip.show(18..462, 211..211 + HEIGHT, top, &mut |pixels, stride| {
            let mut painted = false;
            for i in top / PITCH..(top + HEIGHT).div_ceil(PITCH) {
                if self.valid & (1 << i) != 0 {
                    continue;
                }
                tile.component
                    .set_ap(rows.row_data(i).expect("visible scan entry"));
                tile.component.set_saved(self.marked == Some(i as i32));
                tile.component.set_pressed(i as i32 == pressed);
                let start = i * PITCH * stride;
                tile.render(&mut pixels[start..start + PITCH * stride], stride);
                self.valid |= 1 << i;
                painted = true;
            }
            painted
        });
        if wifi.get_cached() != cached {
            wifi.set_cached(cached);
        }
    }
}

pub enum Request<'a> {
    Scan,
    Join { index: usize, password: &'a [u8] },
    Reconnect { index: usize },
    Disconnect,
    Forget,
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: [u8; 32],
    pub len: u8,
    pub bssid: [u8; 6],
    pub rssi: i8,
    pub security: Security,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Found(Network),
    Complete,
    Dhcp,
    Online(Ipv4Addr),
    Disconnected,
    DisconnectUnconfirmed,
    JoinFailed,
    Lost,
    DhcpTimeout,
    Unavailable,
    Diagnostic,
    AutoScanning,
    Reconnecting(Network),
    Remembered(bool),
    SavedIndex(usize),
    Exportable(bool),
    Exported(bool),
}

/// Pause background reconnect while the user chooses a network or types a password.
pub fn choosing(ui: &Demo) -> bool {
    let wifi = ui.global::<Wifi>();
    wifi.get_opened() && matches!(wifi.get_phase(), WifiPhase::Scanning | WifiPhase::Ready)
}

/// Update the local wall clock in seconds since midnight. Hide invalid samples.
pub fn set_time(ui: &Demo, seconds: Option<u32>) {
    let seconds = seconds.filter(|&s| s < 86_400).map_or(-1, |s| s as i32);
    let wifi = ui.global::<Wifi>();
    if wifi.get_day_second() != seconds {
        wifi.set_day_second(seconds);
    }
}

/// Mini's boot profile belongs to the firmware image. The radio task sends
/// an explicitly requested export directly over USB, outside the UI.
pub fn bind_mini(ui: &Demo, submit: impl Fn(Request<'_>) + 'static) {
    bind_panel(ui, true, submit);
}

/// This installation takes its boot network from the host at flash time.
pub fn set_local_setup(ui: &Demo) {
    ui.global::<Wifi>().set_local_setup(true);
}

pub fn bind(ui: &Demo, submit: impl Fn(Request<'_>) + 'static) {
    bind_panel(ui, false, submit);
}

/// Only a key label and the mask reach Slint. Keep the editable passphrase in
/// a bounded buffer and wipe it on submission, cancellation and component drop.
fn bind_panel(ui: &Demo, mini: bool, submit: impl Fn(Request<'_>) + 'static) {
    let weak = ui.as_weak();
    let password = RefCell::new(Zeroizing::new([0u8; 63]));
    let wifi = ui.global::<Wifi>();
    wifi.set_mini(mini);
    wifi.set_local_setup(false);
    wifi.set_exportable(false);
    wifi.set_export_state(WifiExport::Idle);
    wifi.set_enabled(true);
    wifi.on_action(move |action, index, key| {
        let Some(ui) = weak.upgrade() else { return };
        let wifi = ui.global::<Wifi>();
        let mut password = password.borrow_mut();
        let mut len = wifi.get_length() as usize;
        if action == WifiAction::Back {
            if wifi.get_selected() >= 0 {
                password.zeroize();
                wifi.set_selected(-1);
                wifi.set_pressed(-1);
                wifi.set_length(0);
                wifi.set_mask(SharedString::default());
            } else {
                wifi.set_opened(false);
            }
            return;
        }
        if action == WifiAction::Open {
            wifi.set_opened(true);
        }
        if action == WifiAction::Forget {
            if wifi.get_remembered()
                && !wifi.get_busy()
                && wifi.get_phase() != WifiPhase::Dhcp
                && wifi.get_selected() < 0
            {
                wifi.set_remembered(false);
                wifi.set_saved_index(-1);
                wifi.set_exportable(false);
                wifi.set_export_state(WifiExport::Idle);
                submit(Request::Forget);
            }
            return;
        }
        if wifi.get_busy() || wifi.get_failed() || !wifi.get_opened() {
            return;
        }
        if wifi.get_linked() {
            if action == WifiAction::Disconnect {
                wifi.set_phase(WifiPhase::Leaving);
                submit(Request::Disconnect);
            } else if action == WifiAction::ExportConfig
                && wifi.get_can_export()
                && wifi.get_export_state() != WifiExport::Sending
            {
                wifi.set_export_state(WifiExport::Sending);
                submit(Request::Export);
            }
            return;
        }
        let rows = wifi.get_rows();
        if wifi.get_selected() < 0 {
            let scan = match action {
                WifiAction::Scan => true,
                WifiAction::Open => wifi.get_phase() != WifiPhase::Ready || rows.row_count() == 0,
                _ => false,
            };
            if scan {
                wifi.set_scroll_y(0.0);
                wifi.set_pressed(-1);
                wifi.set_saved_index(-1);
                wifi.set_rows(VecModel::from_slice(&[]));
                wifi.set_phase(WifiPhase::Scanning);
                wifi.set_network(SharedString::default());
                submit(Request::Scan);
                return;
            }
            if action == WifiAction::Choose
                && rows.row_data(index as usize).is_some_and(|ap| ap.supported)
            {
                wifi.set_selected(index);
            }
            return;
        }
        let index = wifi.get_selected() as usize;
        let Some(ap) = rows.row_data(index) else {
            return;
        };
        let remembered = wifi.get_remembered() && wifi.get_saved_index() == index as i32;
        match action {
            WifiAction::Key if ap.secure && len < password.len() => {
                let [byte @ 32..=126] = key.as_bytes() else {
                    return;
                };
                password[len] = *byte;
                len += 1;
            }
            WifiAction::Erase if len != 0 => {
                len -= 1;
                password[len].zeroize();
            }
            WifiAction::Join if ap.secure && len == 0 && remembered => {
                wifi.set_phase(WifiPhase::Joining);
                wifi.set_secure(true);
                wifi.set_network(ap.name);
                wifi.set_selected(-1);
                wifi.set_pressed(-1);
                wifi.set_rows(Default::default());
                password.zeroize();
                len = 0;
                submit(Request::Reconnect { index });
            }
            WifiAction::Join if !ap.secure || len >= 8 => {
                wifi.set_phase(WifiPhase::Joining);
                wifi.set_secure(ap.secure);
                wifi.set_network(ap.name);
                wifi.set_selected(-1);
                wifi.set_pressed(-1);
                wifi.set_rows(Default::default());
                submit(Request::Join {
                    index,
                    password: &password[..len],
                });
                password.zeroize();
                len = 0;
            }
            _ => return,
        }
        wifi.set_length(len as i32);
        wifi.set_mask("●".repeat(len.min(22)).as_str().into());
    });
}

impl Network {
    fn name(self) -> SharedString {
        let bytes = &self.ssid[..usize::from(self.len).min(32)];
        match core::str::from_utf8(bytes) {
            Ok(name) if !name.chars().any(char::is_control) => SharedString::from(name),
            _ => slint::format!("{:02X?}", bytes),
        }
    }

    fn row(self) -> WifiRow {
        let name = self.name();
        let [a, b, c, d, e, f] = self.bssid;
        WifiRow {
            name,
            detail: slint::format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}"),
            signal: self.rssi.into(),
            secure: self.security == Security::Wpa2,
            supported: self.security != Security::Unsupported,
        }
    }
}

pub(super) fn update(ui: &Demo, notice: Notice) {
    let wifi = ui.global::<Wifi>();
    match notice {
        Notice::Found(ap) => {
            let rows = wifi.get_rows();
            if rows.row_count() < MAX_NETWORKS {
                let _ = rows.push_row(ap.row());
            }
            return;
        }
        Notice::SavedIndex(index) => {
            wifi.set_saved_index(index as i32);
            return;
        }
        Notice::Remembered(remembered) => {
            wifi.set_remembered(remembered);
            return;
        }
        Notice::Exportable(allowed) => {
            wifi.set_exportable(allowed && wifi.get_phase() == WifiPhase::Online);
            if !wifi.get_exportable() {
                wifi.set_export_state(WifiExport::Idle);
            }
            return;
        }
        Notice::Exported(sent) => {
            if wifi.get_can_export() && wifi.get_export_state() == WifiExport::Sending {
                wifi.set_export_state(if sent {
                    WifiExport::Sent
                } else {
                    WifiExport::Failed
                });
            }
            return;
        }
        Notice::AutoScanning => {
            wifi.set_scroll_y(0.0);
            wifi.set_pressed(-1);
            wifi.set_selected(-1);
            wifi.set_saved_index(-1);
            wifi.set_rows(VecModel::from_slice(&[]));
            wifi.set_network(SharedString::default());
            wifi.set_length(0);
            wifi.set_mask(SharedString::default());
        }
        Notice::Reconnecting(ap) => {
            wifi.set_secure(ap.security == Security::Wpa2);
            wifi.set_selected(-1);
            wifi.set_pressed(-1);
            wifi.set_rows(Default::default());
            wifi.set_network(ap.name());
            wifi.set_length(0);
            wifi.set_mask(SharedString::default());
        }
        _ => {}
    }
    if wifi.get_phase() == WifiPhase::Leaving && matches!(notice, Notice::Online(_) | Notice::Dhcp)
    {
        return;
    }
    if !matches!(notice, Notice::Online(_)) {
        wifi.set_exportable(false);
        wifi.set_export_state(WifiExport::Idle);
    }
    wifi.set_address(match notice {
        Notice::Online(ip) => slint::format!("{ip}"),
        _ => SharedString::default(),
    });
    wifi.set_phase(match notice {
        Notice::Found(_)
        | Notice::SavedIndex(_)
        | Notice::Remembered(_)
        | Notice::Exportable(_)
        | Notice::Exported(_) => unreachable!(),
        Notice::AutoScanning => WifiPhase::Scanning,
        Notice::Reconnecting(_) => WifiPhase::Joining,
        Notice::Complete if wifi.get_rows().row_count() == 0 => WifiPhase::Empty,
        Notice::Complete => WifiPhase::Ready,
        Notice::Dhcp => WifiPhase::Dhcp,
        Notice::Online(_) => WifiPhase::Online,
        Notice::Disconnected => WifiPhase::Offline,
        Notice::DisconnectUnconfirmed => WifiPhase::Unconfirmed,
        Notice::JoinFailed => WifiPhase::Rejected,
        Notice::Lost => WifiPhase::Lost,
        Notice::DhcpTimeout => WifiPhase::Timeout,
        Notice::Unavailable => WifiPhase::Failed,
        Notice::Diagnostic => WifiPhase::Diagnostic,
    });
}
