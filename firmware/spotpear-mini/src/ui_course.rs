//! Course scheduling shares the network runner but never waits on the panel.
use course_schedule::{
    Error, Status, Time, format_day,
    service::{Credentials, Failure, Service, Stage, Step, Transport, TransportError},
};
use demo_ui::{CoursePhase, courses};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use firmware_spotpear_mini::course::{Row, Timetable, failure_label};
use network::{Network, State};
use p4_runtime::psram::Psram;
use p4_v1::{Usb, micros};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Label {
    Text(&'static str),
    Synced,
    Confirmed,
    Failed(Stage, Failure),
}

struct Panel {
    normal: Label,
    enrollment: Option<(&'static str, u64)>,
    drawn: Option<Label>,
    table: Option<&'static mut Timetable>,
    dirty: bool,
    day: Option<u32>,
}

static PANEL: Mutex<CriticalSectionRawMutex, Panel> = Mutex::new(Panel {
    normal: Label::Text("等待网络校时"),
    enrollment: None,
    drawn: None,
    table: None,
    dirty: false,
    day: None,
});

/// Allow a late USB listener to distinguish a successful refresh from an
/// idle or failing service without disclosing the timetable or its size.
pub fn health() -> &'static str {
    PANEL.lock(|panel| match panel.normal {
        Label::Synced | Label::Confirmed => "ok",
        Label::Failed(..) => "err",
        Label::Text(_) => "wait",
    })
}

pub fn status(text: &'static str) {
    if matches!(
        text,
        "等待电脑发送账号" | "配置已发送，请更新固件" | "配置失败，请重试"
    ) {
        let until = micros() / 1000 + 15_000;
        PANEL.lock(|panel| panel.enrollment = Some((text, until)));
    } else {
        PANEL.lock(|panel| panel.normal = Label::Text(text));
    }
}

/// This copy belongs to the display. Headless signing does not require it.
pub fn init(pool: &mut Psram) -> Option<()> {
    let table = pool.reserve_slot()?.write(Timetable::new());
    PANEL.lock(|panel| panel.table = Some(table));
    Some(())
}

// Both tasks run on the foreground hart and neither yields while holding the
// table. Keep sorting and Slint allocations outside interrupt-free sections.
pub fn publish(service: &Service<16>) {
    let Some(now) = now() else { return };
    if let Some(table) = PANEL.lock(|panel| panel.table.take()) {
        let changed = table.refresh(service, now);
        PANEL.lock(|panel| {
            panel.dirty |= changed;
            panel.table = Some(table);
        });
    }
}

fn display_row(row: &Row) -> demo_ui::CourseRow {
    let phase = match row.status {
        Status::Pending => CoursePhase::Pending,
        Status::InFlight => CoursePhase::Checking,
        Status::AwaitingConfirmation => CoursePhase::Unverified,
        Status::RetryScheduled => CoursePhase::Retry,
        Status::Confirmed => CoursePhase::Confirmed,
        Status::Expired => CoursePhase::Expired,
    };
    courses::row(
        row.title(),
        row.teacher(),
        row.course.opens_at,
        row.course.closes_at,
        phase,
    )
}

fn date(day: u32) -> Option<slint::SharedString> {
    let digits = format_day(day).ok()?;
    let ymd = core::str::from_utf8(&digits).ok()?;
    let weekday = ["一", "二", "三", "四", "五", "六", "日"][(day as usize + 3) % 7];
    Some(slint::format!(
        "{}年{}月{}日  周{weekday}",
        &ymd[..4],
        &ymd[4..6],
        &ymd[6..]
    ))
}

pub fn update(ui: &demo_ui::Demo, now: u64, link: super::ui_radio::Connection) {
    let day = link.local.map(|(day, _)| day);
    courses::set_connection(
        ui,
        link.online,
        link.can_provision && super::ui_course_setup::available(),
        link.local.map(|(_, s)| s),
    );
    let (changed, table) = PANEL.lock(|panel| {
        let table = if panel.dirty || day != panel.day {
            panel.day = day;
            panel.dirty = false;
            panel.table.take()
        } else {
            None
        };
        if let Some(table) = table.as_ref()
            && matches!(panel.normal, Label::Synced | Label::Confirmed)
            && table.last_refresh().is_none_or(|t| Some(t.day()) != day)
        {
            panel.normal = Label::Text(if day.is_some() {
                "正在查询课表"
            } else {
                "等待网络校时"
            });
        }
        let current = match panel.enrollment {
            Some((text, until)) if now < until => Label::Text(text),
            _ => {
                panel.enrollment = None;
                panel.normal
            }
        };
        (
            (panel.drawn.replace(current) != Some(current)).then_some(current),
            table,
        )
    });
    if let Some(table) = table {
        let last = table.last_refresh().filter(|t| Some(t.day()) == day);
        courses::set_schedule(
            ui,
            day.and_then(date).unwrap_or_default(),
            last.map(Time::second),
            table.rows().iter().map(display_row),
        );
        PANEL.lock(|panel| panel.table = Some(table));
    }
    match changed {
        Some(Label::Text(text)) => courses::set_status(ui, text, false),
        Some(Label::Failed(stage, failure)) => {
            if let Failure::Transport(TransportError::HttpStatus(code)) = failure
                && stage != Stage::Submit
            {
                let text = slint::format!("HTTP {code}，稍后重试");
                courses::set_status(ui, text.as_str(), true);
            } else {
                courses::set_status(ui, failure_label(stage, failure), true);
            }
        }
        Some(Label::Confirmed) => courses::set_status(ui, "签到已确认", false),
        Some(Label::Synced) => courses::set_status(ui, "课表已同步", false),
        None => (),
    }
}

fn stage(stage: Stage, service: &Service<16>) {
    if stage == Stage::Timestamp {
        publish(service);
    }
    status(match stage {
        Stage::Login => "正在登录",
        Stage::Schedule => "正在查询课表",
        Stage::Timestamp | Stage::Submit => "正在核对签到",
    });
}

fn report_failure(port: &Usb) {
    let Label::Failed(stage, failure) = PANEL.lock(|panel| panel.normal) else {
        return;
    };
    // Some response errors include course IDs. Only expose fixed categories.
    match failure {
        Failure::Response(Error::ServiceStatus) => {
            super::log(port, format_args!("course {stage:?} service rejected"))
        }
        Failure::Response(_) => super::log(port, format_args!("course {stage:?} invalid response")),
        Failure::Transport(error) => super::log(port, format_args!("course {stage:?} {error:?}")),
        _ => super::log(port, format_args!("course {stage:?} {failure:?}")),
    }
}

fn now() -> Option<Time> {
    super::ui_radio::clock()?.timetable(micros() / 1000)
}

pub async fn run(
    net: &Network<'_>,
    service: &mut Service<16>,
    transport: &mut impl Transport,
    account: &settings::course::Credentials,
    request: &mut [u8],
    response: &mut [u8],
    port: &Usb,
) {
    service.on_stage(stage);
    loop {
        if net.state() == State::Configuring {
            service.disconnect();
            publish(service);
            net.wait_online().await;
        }
        // Check the lease generation across both long sleeps and exchanges,
        // even if DHCP replaces the lease with the same IPv4 address.
        let result = net
            .timeout(40_000, async {
                if now().is_none() {
                    status(super::ui_radio::clock_message());
                }
                let credentials = Credentials {
                    username: account.username(),
                    password: account.password(),
                };
                let step = service
                    .step(transport, credentials, request, response, now)
                    .await;
                if let Step::Wait(seconds) = step {
                    // Recheck the wall clock after an NTP adjustment.
                    net.wait_for_update(u64::from(seconds.clamp(1, 15)) * 1000)
                        .await;
                }
                Ok(step)
            })
            .await;
        // A monitor attached during the retry delay must still see the error.
        match result {
            Ok(Step::Wait(_)) => report_failure(port),
            Ok(Step::LoggedIn) => super::log(port, format_args!("course login ok")),
            Ok(Step::Refreshed { .. }) => {
                super::log(port, format_args!("course schedule ok"));
                PANEL.lock(|panel| panel.normal = Label::Synced);
            }
            Ok(Step::Confirmed) => {
                super::log(port, format_args!("course confirmed"));
                PANEL.lock(|panel| panel.normal = Label::Confirmed);
            }
            Ok(Step::Failed(stage, cause)) => {
                PANEL.lock(|panel| panel.normal = Label::Failed(stage, cause));
                report_failure(port);
            }
            Err(error) => {
                super::log(port, format_args!("course {error:?}"));
                service.disconnect();
                status("网络异常，稍后重试");
            }
        }
        publish(service);
    }
}
