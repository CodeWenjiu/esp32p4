//! Opt-in ESP32-P4-EXT diagnostic. A plain Mini keeps its expansion pads free.
use super::usb::report;
pub use crate::radio::Ext;
use crate::radio::{Error, Link, init_buffers, probe};
use embassy_time::{Duration, Instant, Timer};
use network::diagnostics::{Event, SelfCheck};
use p4_v1::{Usb, sdhost::Host};
use wireless::{
    hosted::rpc::{self, Fields},
    provision,
};
use zeroize::Zeroize;

#[derive(Default)]
pub struct Trigger(usize);
impl Trigger {
    pub fn requested(&mut self, port: &Usb) -> bool {
        const MAGIC: &[u8] = b"mini-ext-c6\n";
        for _ in 0..64 {
            let Some(b) = port.try_read() else {
                break;
            };
            self.0 = if b == MAGIC[self.0] {
                self.0 + 1
            } else {
                usize::from(b == MAGIC[0])
            };
            if self.0 == MAGIC.len() {
                self.0 = 0;
                return true;
            }
        }
        false
    }
}

#[embassy_executor::task]
pub async fn run(port: &'static Usb, ext: Ext) {
    let Ext {
        host,
        seeds,
        task,
        buffers,
    } = ext;
    task.store(session(port, host, seeds, buffers)).await;
}

async fn session(
    port: &Usb,
    host: Host,
    seeds: Option<[u64; 2]>,
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
) {
    let mut link = Link::new(host);
    if let Err(error) = diagnose(port, &mut link, seeds, buffers).await {
        Timer::after_millis(5).await;
        error.report(|args| report(port, args));
    }
}

mod session;
use session::diagnose;
