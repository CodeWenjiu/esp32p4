//! Spotpear ESP32-P4 Mini. P3 is an expansion header, not a populated SDIO device.
pub use crate::console::UsbRx as DebugRx;
use crate::{
    Board, Header, Model, console,
    p4::{GpioButton, Soc},
};
use esp_hal::{
    gpio::{AnyPin, Input, InputConfig, Level, Pull},
    peripherals::{GPIO10, PSRAM, Peripherals, RMT, RMT_CH0, SDHOST, USB_HS},
};

pub struct Mini {
    pub boot: GpioButton,
    pub debug_rx: DebugRx,
    pub psram: PSRAM<'static>,
    pub rgb_data: GPIO10<'static>,
    pub rmt: RMT<'static>,
    pub rmt_tx: RMT_CH0<'static>,
    pub sdhost: SDHOST<'static>,
    pub usb_hs: USB_HS<'static>,
    /// P3 pins 3..=12, in physical order. GPIO7/8 are shared with P2.
    pub p3: Header<AnyPin<'static>, 10>,
}

impl Mini {
    pub const PSRAM_BYTES: usize = 32 * 1024 * 1024;
}

impl Model for Mini {
    type Peripherals = Peripherals;
    type Soc = Soc;

    fn map(p: Peripherals) -> Board<Self> {
        let debug_rx = console::usb_serial_jtag(p.USB_DEVICE, p.GPIO25, p.GPIO24)
            .expect("Mini requires the USB Serial/JTAG PHY on GPIO24/25");
        let boot = Input::new(p.GPIO35, InputConfig::default().with_pull(Pull::Up));
        let soc = board_core::take_p4_soc!(p);
        let devices = Self {
            boot: GpioButton::new(boot, Level::Low),
            debug_rx,
            psram: p.PSRAM,
            rgb_data: p.GPIO10,
            rmt: p.RMT,
            rmt_tx: p.RMT_CH0,
            sdhost: p.SDHOST,
            usb_hs: p.USB_HS,
            p3: Header::new([
                p.GPIO7.into(),
                p.GPIO8.into(),
                p.GPIO14.into(),
                p.GPIO15.into(),
                p.GPIO16.into(),
                p.GPIO17.into(),
                p.GPIO18.into(),
                p.GPIO19.into(),
                p.GPIO6.into(),
                p.GPIO54.into(),
            ]),
        };
        Board { soc, devices }
    }
}
