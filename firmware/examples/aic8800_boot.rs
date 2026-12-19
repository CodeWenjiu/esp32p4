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
    peripherals::{ADC1, RNG, SDHOST},
    rng::{Trng, TrngSource},
    sdmmc::{Config, DelayPhase, SlotConfig},
    uart::UartRx,
};
use espp4_a::{
    Board, BootButton, WirelessPins,
    sdio::{RxBuffer, WirelessHost, link::Speed},
};
use firmware::runtime::{self, OneShot, Timers};
use session::Target;
use static_cell::ConstStaticCell;
use wireless::{aic8800::boot::U02c, provision};

static RX: ConstStaticCell<RxBuffer> = ConstStaticCell::new(RxBuffer::empty());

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

    let input = Provisioning {
        rx: board.debug_rx,
        rng: board.rng,
        adc: board.adc1,
    };
    runtime::run(board.from_cpu_intr2, board.timg0, |spawner, timers| {
        spawner.spawn(
            boot(
                board.sdhost,
                board.wireless,
                timers,
                images,
                board.boot,
                input,
            )
            .expect("boot already spawned"),
        );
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
    sdhost: SDHOST<'static>,
    pins: WirelessPins,
    timers: Timers,
    images: U02c<'static>,
    mut button: BootButton,
    mut input: Provisioning,
) {
    let (mut delay, timeout) = timers.into_one_shots();
    let mut profile = provision::Frame::new([0; provision::SIZE]);
    let mut targets = provision::Frame::new([0; provision::SIZE]);
    let Ok(received) = receive_profile(&mut input.rx, &mut delay, &mut profile).await else {
        return;
    };
    let mode = if received && provision::is_self_check(&profile) {
        defmt::info!("SELF: targets ready v1");
        if !matches!(
            read_frame(&mut input.rx, &mut delay, &mut targets).await,
            Ok(true)
        ) {
            defmt::error!("SELF: missing targets");
            return;
        }
        if let Some(plan) = provision::decode_plan(&targets) {
            ipv4::Mode::SelfCheck(plan)
        } else if let Some(plan) = provision::decode_download(&targets) {
            ipv4::Mode::Download(plan)
        } else {
            defmt::error!("SELF: invalid targets");
            return;
        }
    } else if provision::is_net_check(&profile) || provision::is_bench(&profile) {
        ipv4::Mode::Lan {
            bench: provision::is_bench(&profile),
        }
    } else {
        ipv4::Mode::Normal
    };
    // The controller-wide divider is fixed at construction, so read the whole
    // request first. No other task needs service during this startup reset.
    let passive = provision::SdioTiming::decode(&profile);
    let timing = match mode {
        ipv4::Mode::Download(plan) if !plan.high_speed => Some(provision::SdioTiming {
            mhz: 20,
            phase: 0,
            divider: provision::SdioTiming::HIGH_SPEED.divider,
        }),
        ipv4::Mode::Download(_) => Some(provision::SdioTiming::HIGH_SPEED),
        ipv4::Mode::SelfCheck(plan) if plan.high_speed => Some(provision::SdioTiming::HIGH_SPEED),
        _ => passive,
    };
    let host = if let Some(plan) = timing {
        defmt::info!(
            "AIC: SDIO timing {} MHz PLL160M / {} phase={}",
            plan.mhz,
            plan.divider,
            plan.phase
        );
        let phases = [
            DelayPhase::_0,
            DelayPhase::_1,
            DelayPhase::_2,
            DelayPhase::_3,
        ];
        WirelessHost::with_config(
            sdhost,
            pins,
            Config::default().with_module_div(plan.divider),
            SlotConfig::default().with_input_delay_phase(phases[usize::from(plan.phase)]),
        )
    } else {
        WirelessHost::new(sdhost, pins)
    };
    let mut host = match host {
        Ok(host) => host,
        Err(e) => {
            defmt::error!("AIC: SDHOST setup: {}", defmt::Debug2Format(&e));
            return;
        }
    };
    let target = match received {
        false => Target::open_test(),
        true if passive.is_some() => None,
        true if provision::is_sdio_reset(&profile) => {
            drop(profile);
            return recover_sdio(host, delay, timeout).await;
        }
        true => {
            let Some((ssid, pmk)) = provision::decode(&profile) else {
                defmt::error!("AIC: invalid Wi-Fi profile");
                return;
            };

            defmt::info!("AIC: Wi-Fi profile received");
            Some(Target::Wpa2 { ssid, pmk, mode })
        }
    };
    // Four-byte CIS checks at 40 MHz do not validate sustained F1 DMA reads.
    let speed = if timing.is_some_and(|plan| plan.mhz == 40) {
        Speed::High
    } else {
        Speed::Standard
    };
    let device = match host.init_aic8800(&mut delay, timeout, speed, |_| {}).await {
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
    if timing.is_some_and(|plan| !config.four_bit || config.hz != u32::from(plan.mhz) * 1_000_000) {
        defmt::error!("AIC: SDIO timing did not negotiate requested 4-bit clock");
        return;
    }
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
    if passive.is_some() {
        return session::check_timing(radio).await;
    }
    let report = session::run(radio, &info, target, &mut input, &mut button).await;
    drop(profile);
    if let Some(report) = report {
        replay(&mut button, || report.log(&info)).await
    }
}
