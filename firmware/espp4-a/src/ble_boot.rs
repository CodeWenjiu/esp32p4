//! Shared by the interactive UI and the one-shot BLE diagnostic.
use board::Console;
use p4_runtime::time::{Delay, Duration, Timer, with_timeout};
use p4_wifi::sdio::{Aic8800, Channel, RxBuffer, WirelessHost, link::Speed};
use wireless::{
    aic8800::boot::combo::{BUNDLE_SIZE, Images, Route, SdioConfig},
    provision::{BleRequest, Frame, SIZE},
};

async fn receive(rx: &mut impl Console, mut buf: &mut [u8]) -> Option<()> {
    while !buf.is_empty() {
        let n = rx.try_read(buf).ok()?;
        buf = &mut buf[n..];
        if !buf.is_empty() {
            Timer::after_millis(1).await;
        }
    }
    Some(())
}

pub async fn request(serial: &mut impl Console) -> Option<(BleRequest, Option<SdioConfig>)> {
    let mut frame = Frame::new([0; SIZE]);
    defmt::info!("BLE: ready v1");
    receive(serial, &mut frame[..]).await?;
    if let Some((operation, config)) = BleRequest::decode_combo(&frame) {
        Some((operation, Some(config)))
    } else {
        Some((BleRequest::decode(&frame)?, None))
    }
}

async fn warm_link(host: &mut WirelessHost) -> Option<Aic8800<'_, Delay>> {
    host.init_aic8800(&mut Delay, Delay, Speed::Standard, |_| {})
        .await
        .inspect_err(|err| defmt::error!("BLE: link: {}", defmt::Debug2Format(err)))
        .ok()
}

/// Separate diagnostic: never fall through into a controller session.
pub async fn inspect(mut host: WirelessHost, rx: &mut RxBuffer) {
    let Some(device) = warm_link(&mut host).await else {
        return;
    };
    match device.inspect_combo(Delay, rx).await {
        Ok(state) => {
            defmt::info!("BLE: U02C settings slot={=u32:#010x}", state.settings_base);
            match state.coex {
                Some(word) => defmt::info!(
                    "BLE: coex={=u32:#010x}, SDIO reference match={} (HCI not tested)",
                    word,
                    state.matches_sdio()
                ),
                None => defmt::warn!("BLE: unknown layout; coex not read"),
            }
            defmt::info!("BLE: inspection complete");
        }
        Err(err) => defmt::error!("BLE: inspection failed: {}", defmt::Debug2Format(&err)),
    }
}

pub async fn open<'a, 'b>(
    host: &'a mut WirelessHost,
    rx: &'a mut RxBuffer,
    serial: &mut impl Console,
    config: Option<SdioConfig>,
    bundle: impl FnOnce() -> Option<&'b mut [u8; BUNDLE_SIZE]>,
    requested_ble: bool,
) -> Option<Route<Channel<'a, Delay>>> {
    let opened = if let Some(config) = config {
        let Some(bundle) = bundle() else {
            defmt::error!("BLE: no bundle storage; radio untouched");
            return None;
        };
        defmt::info!("BLE: awaiting U02C bundle v1");
        let Ok(Some(())) = with_timeout(Duration::from_secs(16), receive(serial, bundle)).await
        else {
            defmt::error!("BLE: incomplete U02C bundle; radio untouched");
            return None;
        };
        let images = match Images::from_bundle(bundle) {
            Ok(images) => images,
            Err(err) => {
                defmt::error!(
                    "BLE: invalid U02C bundle; radio untouched: {}",
                    defmt::Debug2Format(&err)
                );
                return None;
            }
        };
        defmt::info!("BLE: verified U02C bundle; fresh SDIO enumeration");
        host.boot_combo(Delay, Delay, rx, &images, &config)
            .await
            .map(Route::Bluetooth)
    } else {
        warm_link(host).await?.route_ble(Delay, rx).await
    };
    match opened {
        Ok(route) => {
            match &route {
                Route::Idle(_) if requested_ble => {
                    defmt::error!("BLE: idle link, combo firmware required; no HCI sent")
                }
                Route::Wifi(_) if requested_ble => {
                    defmt::error!("BLE: U02C coex=0x02000001, SDIO BLE not enabled; no HCI sent")
                }
                _ => (),
            }
            Some(route)
        }
        Err(err) => {
            defmt::error!(
                "Radio: SDIO controller unavailable: {}",
                defmt::Debug2Format(&err)
            );
            None
        }
    }
}
