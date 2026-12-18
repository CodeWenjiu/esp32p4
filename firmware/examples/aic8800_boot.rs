//! Boot the U02C FullMAC, then scan or join an explicitly selected network.
#![no_std]
#![no_main]

#[path = "aic8800_boot/check.rs"]
mod check;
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
    sdio::{RxBuffer, WirelessHost, link::Speed},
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
    fn session_random(&mut self, snonce: &mut [u8; 32]) -> Option<(u64, u64)> {
        let _source = TrngSource::new(self.rng.reborrow(), self.adc.reborrow());
        let rng = Trng::try_new().ok()?;
        let mut seed = [0; 8];
        rng.read(&mut seed);
        rng.read(snonce);
        // The diagnostic cookie is public; never expose the stack seed or SNonce.
        let mut cookie = [0; 8];
        rng.read(&mut cookie);
        Some((u64::from_le_bytes(seed), u64::from_le_bytes(cookie)))
    }
}

async fn receive_profile(
    rx: &mut UartRx<'static, Blocking>,
    delay: &mut OneShot,
    frame: &mut provision::Frame,
) -> Result<bool, ()> {
    // The host waits for READY. Only before that boundary can we discard
    // boot-time input and clear latched UART faults without losing a request.
    // Bound the drain even if another sender keeps the port busy.
    const DRAIN_LIMIT: usize = 4;
    for attempt in 1..=DRAIN_LIMIT {
        match rx.read_buffered(&mut frame[..]) {
            Ok(0) => break,
            Ok(n) => defmt::warn!("AIC: UART discarded {} bytes before ready", n),
            Err(e) => defmt::warn!("AIC: UART before ready: {:?}", e),
        }
        if attempt == DRAIN_LIMIT {
            defmt::error!("AIC: UART RX not idle before ready");
            return Err(());
        }
    }
    defmt::info!("AIC: Wi-Fi provisioning ready v1");
    read_frame(rx, delay, frame).await
}

async fn read_frame(
    rx: &mut UartRx<'static, Blocking>,
    delay: &mut OneShot,
    frame: &mut provision::Frame,
) -> Result<bool, ()> {
    let mut used = 0;
    for _ in 0..1000 {
        used += rx.read_buffered(&mut frame[used..]).map_err(|e| {
            defmt::error!("AIC: UART RX {:?} after {}/{} bytes", e, used, frame.len());
        })?;
        if used == frame.len() {
            return Ok(true);
        }
        delay.delay_millis_async(2).await;
    }
    if used == 0 {
        return Ok(false);
    }
    defmt::error!(
        "AIC: UART request timed out after {}/{} bytes",
        used,
        frame.len()
    );
    Err(())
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
    defmt::info!(
        "AIC: SDIO F1 re-enabled at {} kHz; checking FullMAC",
        device.link().config.hz / 1000
    );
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
    let mut targets = provision::Frame::new([0; provision::SIZE]);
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
            let mode = if provision::is_self_check(&profile) {
                defmt::info!("SELF: targets ready v1");
                if !matches!(
                    read_frame(&mut input.rx, &mut delay, &mut targets).await,
                    Ok(true)
                ) {
                    defmt::error!("SELF: missing targets");
                    return;
                }
                let Some((http, ntp)) = provision::decode_targets(&targets) else {
                    defmt::error!("SELF: invalid targets");
                    return;
                };
                ipv4::Mode::SelfCheck { http, ntp }
            } else if provision::is_net_check(&profile) {
                ipv4::Mode::Lan
            } else {
                ipv4::Mode::Normal
            };
            defmt::info!("AIC: Wi-Fi profile received");
            Some(Target::Wpa2 { ssid, pmk, mode })
        }
        Err(()) => return,
    };
    // Four-byte CIS checks at 40 MHz do not validate sustained F1 DMA reads.
    let device = match host
        .init_aic8800(&mut delay, timeout, Speed::Standard, |_| {})
        .await
    {
        Ok(device) => device,
        Err(e) => {
            drop(profile);
            replay(&mut button, || {
                defmt::error!("AIC: link: {}", defmt::Debug2Format(&e))
            })
            .await
        }
    };
    let config = device.link().config;
    defmt::info!(
        "AIC: SDIO {}-bit {} kHz, resumed={=bool}",
        if config.four_bit { 4u8 } else { 1u8 },
        config.hz / 1000,
        device.info().enumeration.is_none()
    );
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
