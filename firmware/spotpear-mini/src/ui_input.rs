//! The panel adapter and touch controller share one I2C master on the EXT.
use super::{EVENTS, log, ui_radio};
use core::sync::atomic::{AtomicU8, Ordering};
use demo_ui::{Contact, Event};
use embassy_time::{Duration, Timer};
use firmware_spotpear_mini::{
    glow::{FPS, Glow},
    panel::{ADAPTER, PANEL, backlight},
    pins::BOOT_BUTTON,
};
use p4_runtime::TaskTime;
use p4_v1::{Gpio, Usb, i2c, rmt};
use touch::{
    Controller,
    gt911::{Gt911, Registers},
};

const ADDRESS: u8 = 0x5d;
pub const INITIAL_BRIGHTNESS: u8 = 60;
static BRIGHTNESS: AtomicU8 = AtomicU8::new(INITIAL_BRIGHTNESS);
pub static TOUCH_TIME: TaskTime = TaskTime::new();
pub static BUTTON_TIME: TaskTime = TaskTime::new();

pub fn set_brightness(percent: u8) {
    BRIGHTNESS.store(percent, Ordering::Relaxed);
}

struct PanelBus(i2c::I2c);

impl Registers for PanelBus {
    type Error = i2c::Error;

    async fn read(&mut self, reg: u16, data: &mut [u8]) -> Result<(), Self::Error> {
        self.0.write_read(ADDRESS, &reg.to_be_bytes(), data).await
    }

    async fn write(&mut self, reg: u16, value: u8) -> Result<(), Self::Error> {
        let [hi, lo] = reg.to_be_bytes();
        self.0.write(ADDRESS, &[hi, lo, value]).await
    }
}

#[embassy_executor::task]
pub async fn panel(bus: i2c::I2c, port: &'static Usb) {
    let mut touch = Gt911::new(PanelBus(bus));
    let mut contact = Contact::new((PANEL.width, PANEL.height));
    let mut identified = false;
    let mut brightness = 100;
    let mut offline = false;
    let mut dim_error = false;
    loop {
        TOUCH_TIME
            .measure(async {
                let requested = BRIGHTNESS.load(Ordering::Relaxed);
                if requested != brightness {
                    match touch.io_mut().0.write(ADAPTER, &backlight(requested)).await {
                        Ok(()) => {
                            brightness = requested;
                            dim_error = false;
                        }
                        Err(e) if !dim_error => {
                            log(port, format_args!("backlight: {e:?}"));
                            dim_error = true;
                        }
                        Err(_) => {}
                    }
                }
                if !identified {
                    match touch.product_id().await {
                        Ok([b'9', b'1', b'1', _]) => {
                            identified = true;
                            log(port, format_args!("GT911 at 0x5d"));
                        }
                        result => {
                            if !offline {
                                log(port, format_args!("touch ID: {result:?}"));
                            }
                            offline = true;
                            return;
                        }
                    }
                }
                match touch.read().await {
                    Ok(report) => {
                        offline = false;
                        if let Some(event) = contact.update(report) {
                            EVENTS.send(event).await;
                        }
                    }
                    Err(e) if !offline => {
                        offline = true;
                        identified = false;
                        log(port, format_args!("GT911: {e:?}"));
                        EVENTS.send(contact.cancel()).await;
                    }
                    Err(_) => {}
                }
            })
            .await;
        let delay = if offline {
            1000
        } else if contact.active() {
            8
        } else {
            16
        };
        Timer::after_millis(delay).await;
    }
}

#[embassy_executor::task]
pub async fn indicator(
    mut tx: rmt::Tx,
    mut gpio: Gpio,
    port: &'static Usb,
    mut ext: Option<ui_radio::Radio>,
    spawner: embassy_executor::Spawner,
) {
    let mut glow = Glow::default();
    let mut rgb_ok = true;
    let mut previous = false;
    let mut pressed = false;
    loop {
        BUTTON_TIME
            .measure(async {
                if ext.as_ref().is_some_and(ui_radio::Radio::requested)
                    && let Some(mut radio) = ext.take()
                {
                    radio.ext.host.attach(&mut gpio, [18, 19, 14, 15, 16, 17]);
                    spawner.spawn(ui_radio::run(radio, port).expect("one EXT radio"));
                }
                let low = gpio.is_low(BOOT_BUTTON);
                // Two matching samples, 25 ms apart, debounce both edges.
                if low == previous && low != pressed {
                    pressed = low;
                    if pressed {
                        EVENTS.send(Event::Button).await;
                    }
                }
                previous = low;
                if rgb_ok
                    && let Err(e) = tx.try_send(&led::ws2812b::frame(glow.next(pressed)))
                    && e != rmt::Error::Busy
                {
                    log(port, format_args!("RGB: {e:?}"));
                    rgb_ok = false;
                }
            })
            .await;
        Timer::after(Duration::from_micros(1_000_000 / u64::from(FPS))).await;
    }
}
