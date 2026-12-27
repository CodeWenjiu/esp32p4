use super::*;

impl Link {
    async fn ble(&mut self) -> Result<u32, Error> {
        self.scanner.start();
        loop {
            if let (_, Some(result)) = self.pump(None, |_| {}).await? {
                return result;
            }
        }
    }

    async fn scan(&mut self, port: &Usb) -> Result<(), Error> {
        self.start_wifi().await?;
        report(port, format_args!("ext STA started"));
        let count = self.scan_count().await?;
        report(port, format_args!("ext wifi aps={count}"));
        if count > 0 {
            let mut fields = self.call(rpc::RECORDS, None).await?;
            while let Some((tag, _, ap)) = fields.next_field()? {
                if tag != 3 {
                    continue;
                }
                let record = Fields(ap);
                let rssi = record.number(5)? as i32;
                let ssid = record.bytes(2).unwrap_or_default();
                let ssid = ssid.split(|b| *b == 0).next().unwrap_or_default();
                let name = core::str::from_utf8(ssid)
                    .ok()
                    .filter(|s| s.len() <= 32 && !s.contains(char::is_control))
                    .unwrap_or("<binary>");
                Timer::after_millis(4).await;
                report(port, format_args!("ext ap={name} rssi={rssi}"));
            }
        }
        Ok(())
    }

    async fn associate(&mut self, frame: &mut provision::Frame) -> Result<(), Error> {
        let (ssid, pmk) = provision::decode(frame).ok_or(Error::Profile)?;
        self.call(
            rpc::CONFIG,
            Some(rpc::Station {
                ssid,
                pmk: Some(pmk),
                bssid: None,
            }),
        )
        .await?;
        frame.zeroize();
        self.connect().await
    }
}

async fn read_frame(port: &Usb) -> Result<Option<provision::Frame>, Error> {
    let mut frame = provision::Frame::new([0; provision::SIZE]);
    let until = Instant::now() + Duration::from_secs(5);
    for (index, b) in frame.iter_mut().enumerate() {
        loop {
            if let Some(byte) = port.try_read() {
                *b = byte;
                break;
            }
            if Instant::now() >= until {
                return if index == 0 {
                    Ok(None)
                } else {
                    Err(Error::Profile)
                };
            }
            Timer::after_millis(5).await;
        }
    }
    Ok(Some(frame))
}

// Telemetry is best-effort, but the host cannot progress if it misses a handshake.
async fn marker(port: &Usb, line: &[u8]) -> Result<(), Error> {
    let until = Instant::now() + Duration::from_millis(100);
    while !port.try_send(line) {
        if Instant::now() >= until {
            return Err(Error::Timeout);
        }
        Timer::after_millis(1).await;
    }
    Ok(())
}

async fn connect(
    port: &Usb,
    link: &mut Link,
    seeds: Option<[u64; 2]>,
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
) -> Result<bool, Error> {
    marker(port, b"p4-sys ext profile-ready\r\n").await?;
    // A scan-only probe sends nothing. Never mistake a partial profile for a probe.
    let Some(mut frame) = read_frame(port).await? else {
        return Ok(false);
    };
    if !provision::is_self_check(&frame) {
        return Err(Error::Profile);
    }
    let targets = read_frame(port).await?.ok_or(Error::Profile)?;
    let [seed, nonce] = seeds.ok_or(Error::NoSeed)?;
    let (http, ntp) = provision::decode_targets(&targets).ok_or(Error::Profile)?;
    link.associate(&mut frame).await?;
    report(port, format_args!("ext associated"));

    let storage = init_buffers(buffers);
    let passed = network::run_with(
        link,
        seed,
        network::Config::Dhcp,
        storage,
        || network::Instant::from_micros(p4_v1::micros() as i64),
        async |net| {
            let ip = net.wait_online().await;
            report(port, format_args!("ext DHCP={ip}"));
            let mut passed = false;
            SelfCheck::new(http, ntp, nonce)
                .run(net, |event| match event {
                    Event::Finished(ok) => passed = ok,
                    Event::Dns(service, addr) => {
                        report(port, format_args!("ext DNS {service:?}={}", addr.is_some()))
                    }
                    Event::Http { result, .. } => report(port, format_args!("ext HTTP={result:?}")),
                    Event::Ntp { result, .. } => report(port, format_args!("ext NTP={result:?}")),
                    Event::Ping(ok) => report(port, format_args!("ext ping={ok}")),
                    _ => (),
                })
                .await;
            passed
        },
    )
    .await
    .map_err(|error| match error {
        network::Exit::Link(e) => e,
        network::Exit::DhcpTimeout => Error::DhcpTimeout,
        _ => Error::Network,
    })?;
    if !passed {
        return Err(Error::Network);
    }
    Ok(true)
}

pub(super) async fn diagnose(
    port: &Usb,
    link: &mut Link,
    seeds: Option<[u64; 2]>,
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
) -> Result<(), Error> {
    let init = probe(link, |args| report(port, args)).await?;
    if init.ble() {
        match link.ble().await {
            Ok(count) => report(port, format_args!("ext BLE reports={count}")),
            Err(e) => report(port, format_args!("ext BLE failed={e:?}")),
        }
    }
    if !init.wifi() {
        return Err(Error::Card);
    }
    let result = match link.scan(port).await {
        Ok(()) => connect(port, link, seeds, buffers).await,
        Err(e) => Err(e),
    };
    if link.connected {
        let _ = link.call(rpc::DISCONNECT, None).await;
    }
    let stopped = link.call(rpc::STOP, None).await;
    if result? {
        stopped?;
        marker(port, b"p4-sys ext net-pass\r\n").await?;
    }
    Ok(())
}
