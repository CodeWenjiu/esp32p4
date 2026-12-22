//! Real warm Wi-Fi + UART Bumble HCI, through the production mux on P4.
//! The adapter below is diagnostic only. There is no Bluetooth RF on the board.
#![no_std]
#![no_main]

#[path = "common/virtual_link.rs"]
mod virtual_link;

use bluetooth::{Address, Event, H4};
use board::{
    Board,
    smartarduino::{DebugRx, P4DevKit},
};
use core::cell::Cell;
use embassy_futures::join::join;
use firmware_common::psram::{FutureSlot, Psram};
use p4_runtime::{
    self as runtime,
    time::{Delay, Timer},
};
use p4_wifi::sdio::{Channel, RxBuffer, WirelessHost, link::Speed};
use wireless::aic8800::{
    fullmac::{Radio, Transport},
    hci, mux,
    sta::DataTransport,
};

struct Buffers {
    rx: &'static mut RxBuffer,
    workspace: &'static mut [u8],
    host: FutureSlot<{ 32 * 1024 }>,
}

#[esp_hal::main]
fn main() -> ! {
    let Board { soc, devices } = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    let mut psram = Psram::new(devices.psram, Default::default());
    let buffers = Buffers {
        rx: psram
            .reserve_slot()
            .expect("SDIO RX")
            .write(RxBuffer::empty()),
        workspace: psram.reserve(mux::WORKSPACE_BYTES).expect("mux storage"),
        host: psram.reserve_future().expect("BLE host"),
    };
    let host = WirelessHost::new(devices.network).expect("SDHOST");
    runtime::run(soc.runtime, |spawner, timers| {
        runtime::start_time(spawner, timers.timer0);
        spawner.spawn(session(host, devices.debug_rx, buffers).expect("combo task"));
    })
}

#[derive(Default)]
struct Overlap {
    scanning: Cell<bool>,
    sent: Cell<u32>,
    received: Cell<u32>,
}

struct Mixed<'a> {
    wifi: Channel<'a, Delay>,
    uart: virtual_link::Link,
    overlap: &'a Overlap,
    confirmation: bool,
    virtual_rx: bool,
    message: [u8; 280],
}

impl Mixed<'_> {
    fn reply(&mut self, id: u16, params: usize) -> usize {
        self.virtual_rx = true;
        self.message[..2].copy_from_slice(&(12 + params as u16).to_le_bytes());
        self.message[2] = 0x11;
        self.message[4..6].copy_from_slice(&id.to_le_bytes());
        self.message[10..12].copy_from_slice(&(params as u16).to_le_bytes());
        16 + params.next_multiple_of(4)
    }
}

impl Transport for Mixed<'_> {
    type Error = &'static str;

    fn fallback_mac(&self) -> Option<[u8; 6]> {
        self.wifi.fallback_mac()
    }

    async fn wait_ms(&mut self, ms: u32) {
        Timer::after_millis(ms.into()).await;
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), Self::Error> {
        // Only FullMAC management and passive scan requests can reach SDIO.
        // UART input is never used as a physical command or transfer length.
        if frame.len() < 20 || frame[2] != 0x11 {
            return Err("not a control request");
        }
        let id = u16::from_le_bytes([frame[8], frame[9]]);
        match id {
            0x0c10 => {
                if self.confirmation
                    || frame.len() != 1536
                    || frame[14..16] != (hci::PARAM_BYTES as u16).to_le_bytes()
                {
                    return Err("invalid virtual mailbox request");
                }
                let len = u32::from_le_bytes(frame[16..20].try_into().unwrap()) as usize;
                let h4 = frame[20..].get(..len).ok_or("invalid H4 size")?;
                self.uart.send(h4).await.map_err(|_| "UART H4 TX")?;
                self.confirmation = true;
                if self.overlap.scanning.get() {
                    self.overlap.sent.set(self.overlap.sent.get() + 1);
                }
            }
            0 | 2 | 4 | 6 | 0x73 | 0x7b | 0x1400 | 0x1402 | 0x1000 => {
                self.wifi.send(frame).await.map_err(|_| "SDIO TX")?;
                if id == 0x1000 {
                    self.overlap.scanning.set(true);
                }
            }
            _ => return Err("unexpected management request"),
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, Self::Error> {
        // Alternate sources when both are busy. Never cancel a live DMA read.
        self.message.fill(0);
        if core::mem::take(&mut self.confirmation) {
            return Ok(self.reply(0x0c11, 1));
        }
        if !self.virtual_rx {
            let mut packet = [0; 260];
            if let Some(n) = self
                .uart
                .try_receive(&mut packet)
                .map_err(|_| "UART H4 RX")?
            {
                self.message[16..20].copy_from_slice(&(n as u32).to_le_bytes());
                self.message[20..20 + n].copy_from_slice(&packet[..n]);
                if self.overlap.scanning.get() {
                    self.overlap.received.set(self.overlap.received.get() + 1);
                }
                return Ok(self.reply(0x0c12, 4 + n));
            }
        }
        self.virtual_rx = false;
        self.wifi.receive().await.map_err(|_| "SDIO RX")
    }

    fn rx_buffer(&mut self) -> &[u8] {
        if self.virtual_rx {
            &self.message
        } else {
            self.wifi.rx_buffer()
        }
    }
}

impl DataTransport for Mixed<'_> {
    async fn credits(&mut self) -> Result<u8, Self::Error> {
        self.wifi.credits().await.map_err(|_| "SDIO credits")
    }
}

#[embassy_executor::task]
async fn session(mut host: WirelessHost, serial: DebugRx, buffers: Buffers) {
    let device = match host
        .init_aic8800(&mut Delay, Delay, Speed::Standard, |_| {})
        .await
    {
        Ok(device) => device,
        Err(e) => return defmt::error!("BV: SDIO init: {}", defmt::Debug2Format(&e)),
    };
    // Do not use route_ble: this diagnostic must never probe a physical HCI.
    let wifi = match device.wifi_only_channel(Delay, buffers.rx).await {
        Ok(channel) => channel,
        Err(e) => return defmt::error!("BV: preflight: {}", defmt::Debug2Format(&e)),
    };
    let overlap = Overlap::default();
    let mixed = Mixed {
        wifi,
        uart: virtual_link::Link::new(serial),
        overlap: &overlap,
        confirmation: false,
        virtual_rx: false,
        message: [0; 280],
    };
    defmt::info!("BV: SDIO Wi-Fi + virtual controller ready v1");
    let mailbox = match hci::Mailbox::open(mixed).await {
        Ok(mailbox) => mailbox,
        Err(e) => return defmt::error!("BV: virtual HCI probe: {}", defmt::Debug2Format(&e)),
    };
    let target = Address::random([0xcd, 0xab, 0x56, 0x34, 0x12, 0xc2]);
    let mut reports = 0u32;
    let mut name = false;
    let mut disconnected = false;
    let result = mux::run(
        mailbox,
        buffers.workspace,
        |ms| Timer::after_millis(ms.into()),
        async |station, controller| {
            let wifi = async {
                let (mut radio, _) = Radio::attach(station).await?;
                let result = radio.scan(|_| reports += 1).await.map(|_| ());
                overlap.scanning.set(false);
                result
            };
            let ble = buffers.host.store(bluetooth::run(
                controller,
                [1, 2, 3, 4, 5, 6],
                Some(target),
                |event| match event {
                    Event::DeviceName(bytes) => name = bytes == b"P4 virtual sensor",
                    Event::Disconnected => disconnected = true,
                    _ => (),
                },
            ));
            join(wifi, ble).await
        },
    )
    .await;
    defmt::info!(
        "BV: Wi-Fi reports={}, virtual H4 during scan: tx={}, rx={}",
        reports,
        overlap.sent.get(),
        overlap.received.get()
    );
    if matches!(result, Ok((Ok(()), Ok(()))))
        && name
        && disconnected
        && reports > 0
        && overlap.sent.get() > 0
        && overlap.received.get() > 0
    {
        defmt::info!("BV: SDIO scan + virtual GATT and disconnect complete");
    } else {
        defmt::error!("BV: overlap failed: {}", defmt::Debug2Format(&result));
    }
}
