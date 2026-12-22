//! P4 reference endpoint. Only an explicitly negotiated survey may use warm Wi-Fi.
#![no_std]
#![no_main]

use board::{Board, Console, Model, smartarduino::P4DevKit};
use coprocessor::packet::{BulkLink, MTU, SURVEY_PORT, SURVEY_REQUEST};
use esp_hal::time::Instant;
use firmware_common as _;
use firmware_coprocessor::{Buffers, Echo, Frame, Link, Processor, serve_packets};
use p4_runtime::{
    self as runtime,
    time::{Delay, Timer},
};
use p4_wifi::sdio::{RxBuffer, WirelessHost, link::Speed};
use static_cell::ConstStaticCell;
use wireless::aic8800::fullmac::Radio;

#[esp_hal::main]
fn main() -> ! {
    let board = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
    // Only reset the local peripheral here. Do not select Slot 1 until requested.
    let host = WirelessHost::new(board.network).expect("SDHOST");
    runtime::run(board.soc.runtime, |spawner, timers| {
        runtime::start_time(spawner, timers.timer0);
        spawner.spawn(session(board.debug_rx, host).expect("coprocessor task already spawned"));
    })
}

struct Uart(<P4DevKit as Model>::Console);

impl Uart {
    async fn read(&mut self, mut remaining: &mut [u8], body: bool) -> Result<(), &'static str> {
        let mut started = body.then(Instant::now);
        while !remaining.is_empty() {
            if started.is_some_and(|t| t.elapsed().as_millis() >= 1000) {
                return Err("partial UART transfer");
            }
            let n = self.0.try_read(remaining).map_err(|_| "UART RX")?;
            if n != 0 {
                started.get_or_insert_with(Instant::now);
            }
            remaining = &mut remaining[n..];
            if !remaining.is_empty() {
                Timer::after_millis(1).await;
            }
        }
        Ok(())
    }
}

impl Link for Uart {
    type Error = &'static str;
    async fn receive(&mut self) -> Result<Frame, Self::Error> {
        let mut frame = [0; size_of::<Frame>()];
        self.read(&mut frame, false).await?;
        Ok(frame)
    }
    async fn send(&mut self, frame: &Frame) -> Result<(), Self::Error> {
        defmt::info!("CP: frame {=[u8]:02x}", &frame[..]);
        Ok(())
    }
}

impl BulkLink for Uart {
    async fn receive_data(&mut self, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.read(bytes, true).await
    }
    async fn send_data(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        // TX belongs to the diagnostic logger. Bound each synchronous write
        // and yield between records; the descriptor covers the entire packet.
        for chunk in bytes.chunks(128) {
            defmt::info!("CP: data {=[u8]:02x}", chunk);
            Timer::after_millis(1).await;
        }
        Ok(())
    }
}

struct Endpoint(Option<WirelessHost>);
impl Processor for Endpoint {
    const SURVEY: bool = true;
    async fn process(&mut self, port: u8, input: &[u8], output: &mut [u8; MTU]) -> usize {
        if port != SURVEY_PORT {
            return Echo.process(port, input, output).await;
        }
        // Never forward UART bytes, addresses or lengths to the physical device.
        if input != SURVEY_REQUEST {
            output[0] = 1;
            return 1;
        }
        let Some(mut host) = self.0.take() else {
            output[0] = 2;
            return 1;
        };
        match survey(&mut host).await {
            Ok(counts) => {
                output[0] = 0;
                output[1..23].copy_from_slice(counts.map(u16::to_le_bytes).as_flattened());
                23
            }
            Err(stage) => {
                output[0] = stage;
                1
            }
        }
    }
}

async fn survey(host: &mut WirelessHost) -> Result<[u16; 11], u8> {
    static RX: ConstStaticCell<RxBuffer> = ConstStaticCell::new(RxBuffer::empty());
    let device = host
        .init_aic8800(&mut Delay, Delay, Speed::Standard, |_| {})
        .await
        .map_err(|_| 3u8)?;
    let channel = device
        .wifi_only_channel(Delay, RX.take())
        .await
        .map_err(|_| 4u8)?;
    let (mut radio, _) = Radio::attach(channel).await.map_err(|_| 5u8)?;
    let mut counts = [0u16; 11];
    radio
        .scan(|ap| {
            let index = usize::from(ap.frequency().saturating_sub(2412) / 5);
            if let Some(count) = counts.get_mut(index) {
                *count = count.saturating_add(1);
            }
        })
        .await
        .map_err(|_| 6u8)?;
    Ok(counts)
}

#[embassy_executor::task]
async fn session(serial: <P4DevKit as Model>::Console, host: WirelessHost) {
    static STORAGE: ConstStaticCell<Buffers> = ConstStaticCell::new(Buffers::new());
    let uptime_ms = || Instant::now().duration_since_epoch().as_millis();
    if let Err(error) = serve_packets(
        Uart(serial),
        uptime_ms,
        STORAGE.take(),
        Endpoint(Some(host)),
    )
    .await
    {
        defmt::error!("CP: session stopped: {}", defmt::Debug2Format(&error));
    }
}
