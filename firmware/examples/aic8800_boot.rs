//! Boot the U02C FullMAC, then scan or join an explicitly selected network.
#![no_std]
#![no_main]

#[path = "aic8800_boot/ipv4.rs"]
mod ipv4;
#[path = "aic8800_boot/session.rs"]
mod session;

use esp_hal::{
    Blocking,
    peripherals::{ADC1, RNG},
    rng::{Trng, TrngSource},
    uart::UartRx,
};
use espp4_a::{
    Board, BootButton,
    sdio::{RxBuffer, WirelessHost},
};
use firmware::runtime::{self, OneShot, Timers};
use session::Target;
use static_cell::ConstStaticCell;
use wireless::{aic8800::boot::U02c, provision};

static RX: ConstStaticCell<RxBuffer> = ConstStaticCell::new(RxBuffer::EMPTY);

struct Provisioning {
    rx: UartRx<'static, Blocking>,
    rng: RNG<'static>,
    adc: ADC1<'static>,
}

impl Provisioning {
    // Release the ADC entropy source before waiting for BOOT or the network.
    fn session_random(&mut self, snonce: &mut [u8; 32]) -> Option<u64> {
        let _source = TrngSource::new(self.rng.reborrow(), self.adc.reborrow());
        let rng = Trng::try_new().ok()?;
        let mut seed = [0; 8];
        rng.read(&mut seed);
        rng.read(snonce);
        Some(u64::from_le_bytes(seed))
    }
}

async fn receive_profile(
    rx: &mut UartRx<'static, Blocking>,
    delay: &mut OneShot,
    frame: &mut provision::Frame,
) -> Result<bool, ()> {
    let mut used = 0;
    defmt::info!("AIC: Wi-Fi provisioning ready v1");
    for _ in 0..1000 {
        used += rx.read_buffered(&mut frame[used..]).map_err(|_| ())?;
        if used == frame.len() {
            return Ok(true);
        }
        delay.delay_millis_async(2).await;
    }
    if used == 0 { Ok(false) } else { Err(()) }
}

#[esp_hal::main]
fn main() -> ! {
    let board = Board::new(esp_hal::init(Default::default()));
    let images = wireless::include_u02c!().expect("invalid U02C firmware");
    let host = match WirelessHost::new(board.sdhost, board.wireless) {
        Ok(host) => host,
        Err(e) => {
            defmt::error!("AIC: SDHOST setup: {}", defmt::Debug2Format(&e));
            firmware::monitor_boot(board.boot)
        }
    };
    let input = Provisioning {
        rx: board.debug_rx,
        rng: board.rng,
        adc: board.adc1,
    };
    runtime::run(board.from_cpu_intr2, board.timg0, |spawner, timers| {
        spawner.spawn(boot(host, timers, images, board.boot, input).expect("boot already spawned"));
    })
}

// The UART adapter can disappear during a module power cycle. Replay the
// terminal result on BOOT without resetting either chip or touching the FIFO.
async fn replay(button: &mut BootButton, log: impl Fn()) -> ! {
    loop {
        log();
        button.wait_for_release().await;
        button.wait_for_press().await;
    }
}

async fn recover_sdio(mut host: WirelessHost, mut delay: OneShot, timeout: OneShot) {
    defmt::info!("AIC: explicit SDIO reset requested");
    let device = match host.reset_aic8800_sdio(&mut delay, timeout).await {
        Ok(device) => device,
        Err(e) => {
            defmt::error!("AIC: SDIO reset failed: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    defmt::info!("AIC: SDIO re-enumerated; checking FullMAC");
    match device.attach_after_reset(delay, RX.take()).await {
        Ok((_, info)) => {
            defmt::info!(
                "AIC: FullMAC lmac={=u32:#010x} stale_rx={}",
                info.lmac,
                info.stale_rx
            );
            defmt::info!("AIC: SDIO recovery verified");
        }
        Err(e) => defmt::error!("AIC: FullMAC recovery failed: {}", defmt::Debug2Format(&e)),
    }
}

#[embassy_executor::task]
async fn boot(
    mut host: WirelessHost,
    timers: Timers,
    images: U02c<'static>,
    mut button: BootButton,
    mut input: Provisioning,
) {
    let (mut delay, timeout) = timers.into_one_shots();
    let mut profile = provision::Frame::new([0; provision::SIZE]);
    let target = match receive_profile(&mut input.rx, &mut delay, &mut profile).await {
        Ok(false) => Target::open_test(),
        Ok(true) if provision::is_sdio_reset(&profile) => {
            drop(profile);
            return recover_sdio(host, delay, timeout).await;
        }
        Ok(true) => {
            let Some((ssid, pmk)) = provision::decode(&profile) else {
                defmt::error!("AIC: invalid Wi-Fi profile");
                return;
            };
            defmt::info!("AIC: Wi-Fi profile received");
            Some(Target::Wpa2 { ssid, pmk })
        }
        Err(()) => {
            defmt::error!("AIC: Wi-Fi UART error or incomplete profile");
            return;
        }
    };
    let device = match host.init_aic8800(&mut delay, timeout, |_| {}).await {
        Ok(device) => device,
        Err(e) => {
            drop(profile);
            replay(&mut button, || {
                defmt::error!("AIC: link: {}", defmt::Debug2Format(&e))
            })
            .await
        }
    };
    let (radio, info) = match device
        .boot(delay, RX.take(), images, |stage| {
            defmt::info!("AIC: U02C {}", defmt::Debug2Format(&stage))
        })
        .await
    {
        Ok(session) => session,
        Err(e) => {
            drop(profile);
            replay(&mut button, || {
                defmt::error!("AIC: boot failed: {}", defmt::Debug2Format(&e))
            })
            .await
        }
    };
    defmt::info!(
        "AIC: FullMAC lmac={=u32:#010x} features={=u32:#010x} mac={=[u8]:02x} stations={} vifs={} boot={:?} stale_rx={} stale_bytes={}",
        info.lmac,
        info.features,
        info.mac,
        info.max_stations,
        info.max_interfaces,
        info.boot_status,
        info.stale_rx,
        info.stale_bytes
    );
    let report = session::run(radio, &info, target, &mut input, &mut button).await;
    drop(profile);
    if let Some(report) = report {
        replay(&mut button, || report.log(&info)).await
    }
}
