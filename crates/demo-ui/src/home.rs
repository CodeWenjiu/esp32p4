use super::Demo;
use slint::SharedString;

pub(super) struct Home {
    second: Option<u64>,
    history: [i32; 24],
    visible: bool,
}

impl Default for Home {
    fn default() -> Self {
        Self {
            second: None,
            history: [-1; 24],
            visible: false,
        }
    }
}

impl Home {
    /// Record the last 24 samples even in Pulse, without invalidating hidden widgets.
    /// Return true when the remaining fields need refreshing.
    pub(super) fn update(&mut self, ui: &Demo, now_ms: u64, load: Option<u8>) -> bool {
        let seconds = now_ms / 1000;
        let new_sample = self.second.replace(seconds) != Some(seconds);
        let percent = load.map_or(-1, i32::from);
        if new_sample {
            self.history.rotate_left(1);
            self.history[self.history.len() - 1] = percent;
        }
        let was_visible = self.visible;
        self.visible = !ui.get_pulse_open();
        if !self.visible || (was_visible && !new_sample) {
            return false;
        }
        ui.set_history(self.history.into());
        ui.set_load(percent);
        ui.set_uptime(if seconds < 86400 {
            slint::format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        } else {
            slint::format!(
                "{}d {:02}:{:02}",
                seconds / 86400,
                seconds / 3600 % 24,
                seconds / 60 % 60
            )
        });
        true
    }
}

pub(super) fn temperature(celsius: Option<f32>) -> SharedString {
    match celsius {
        Some(t) if t.is_finite() => slint::format!("{t:.1}"),
        _ => "--".into(),
    }
}

#[cfg(test)]
pub(super) mod tests;
