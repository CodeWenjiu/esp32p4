//! One screen-authorized enrollment over the foreground hart's trusted USB.
//! Wi-Fi teardown drops the session, including any partially received secret.
use super::ui_course::status;
use core::sync::atomic::{AtomicU8, Ordering};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Timer, with_timeout};
use p4_v1::Usb;
use settings::course::{Credentials, INPUT_LEN, PARTS, Profile, READY};
use zeroize::Zeroizing;

const OFFLINE: u8 = 0;
const IDLE: u8 = 1;
const BUSY: u8 = 2;
const FAILED: &str = "配置失败，请重试";
static STATE: AtomicU8 = AtomicU8::new(OFFLINE);
static REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn available() -> bool {
    STATE.load(Ordering::Relaxed) == IDLE
}

/// A second tap cannot extend the deadline or authorize a later session.
pub fn request() {
    match STATE.compare_exchange(IDLE, BUSY, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => REQUEST.signal(()),
        Err(OFFLINE) => status(FAILED),
        Err(_) => (),
    }
}

struct Session;

impl Drop for Session {
    fn drop(&mut self) {
        // The panel callback and this task both run on the foreground hart.
        if STATE.swap(OFFLINE, Ordering::Relaxed) == BUSY {
            status(FAILED);
        }
        REQUEST.reset();
    }
}

pub async fn run(port: &Usb, key: Option<&[u8; 32]>) {
    let _session = Session;
    loop {
        STATE.store(IDLE, Ordering::Relaxed);
        REQUEST.wait().await;
        let Some(key) = key else {
            status("设备密钥不可用");
            continue;
        };
        status("等待电脑发送账号");
        match with_timeout(Duration::from_secs(10), enroll(port, key)).await {
            Ok(Some(())) => status("配置已发送，请更新固件"),
            _ => status(FAILED),
        }
    }
}

async fn send(port: &Usb, packet: &[u8]) {
    while !port.try_send(packet) {
        Timer::after_millis(1).await;
    }
}

async fn enroll(port: &Usb, key: &[u8; 32]) -> Option<()> {
    // Discard stale OUT data before inviting the host to send anything. Bound
    // work per poll even if a malfunctioning host continuously streams bytes.
    while (0..64).all(|_| port.try_read().is_some()) {
        Timer::after_millis(1).await;
    }
    send(port, READY).await;
    let profile = {
        let mut input = Zeroizing::new([0; INPUT_LEN]);
        for dst in input.iter_mut() {
            loop {
                if let Some(byte) = port.try_read() {
                    *dst = byte;
                    break;
                }
                Timer::after_millis(1).await;
            }
        }
        let credentials = Credentials::from_input(&input[..])?;
        let profile = Profile::wrap(key, &credentials)?;
        if profile.open(key)?.input() != credentials.input() {
            return None;
        }
        profile
    };
    for index in 0..PARTS {
        send(port, &profile.part(index)?).await;
    }
    Some(())
}
