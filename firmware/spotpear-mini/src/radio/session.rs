use super::*;

impl Link {
    pub async fn call(
        &mut self,
        id: u32,
        profile: Option<rpc::Station<'_>>,
    ) -> Result<Fields<'_>, Error> {
        self.uid = self.uid.wrapping_add(1);
        let uid = self.uid;
        let mut packet = rpc::Packet::new([0; 192]);
        let len = match profile {
            Some(station) if id == rpc::CONFIG => rpc::configure(&mut packet, uid, station)?,
            Some(_) => return Err(Error::Profile),
            None => rpc::request(&mut packet, id, uid, None)?,
        };
        self.send(hosted::SERIAL, 0, &packet[..len]).await?;
        drop(packet);
        let until = Instant::now() + Duration::from_secs(if id == rpc::SCAN { 8 } else { 3 });
        loop {
            if Instant::now() >= until {
                return Err(Error::Rpc(id, u32::MAX));
            }
            Timer::after_millis(1).await;
            let Some(frame) = self.receive().await? else {
                continue;
            };
            if frame.interface != hosted::SERIAL {
                continue;
            }
            let msg = Message::parse(frame.payload)?;
            match msg.id {
                rpc::CONNECTED => self.connected = true,
                rpc::DISCONNECTED => {
                    self.connected = false;
                    if id == rpc::CONNECT {
                        return Err(Error::Disconnected);
                    }
                }
                response if response == id + 0x100 && msg.uid == uid => {
                    let status = msg.fields.number(if id == rpc::GET_MAC { 2 } else { 1 })?;
                    if status != 0 {
                        return Err(Error::Rpc(id, status));
                    }
                    break;
                }
                _ => (),
            }
        }
        Ok(Message::parse(Frame::parse(&self.rx, self.checked)?.payload)?.fields)
    }

    /// A single bus turn, also used by the offline BLE diagnostic. Do not
    /// wait for a command reply here: the network runner needs every STA frame.
    pub async fn pump(
        &mut self,
        out: Option<&mut [u8; 1514]>,
        found: impl FnMut(hosted::scan::Advertisement<'_>),
    ) -> Result<(Option<usize>, Option<Result<u32, Error>>), Error> {
        use hosted::coexist::{Action, Wifi};
        let frame = if self.read_packet().await? {
            Some(Frame::parse(&self.rx, self.checked)?)
        } else {
            None
        };
        let (wifi, action) =
            self.scanner
                .step(Instant::now().as_millis(), &mut self.uid, frame, found)?;
        let mut len = None;
        match wifi {
            Wifi::Ethernet(packet) => {
                if let Some(out) = out {
                    out.get_mut(..packet.len())
                        .ok_or(Error::Network)?
                        .copy_from_slice(packet);
                    len = Some(packet.len());
                }
            }
            Wifi::Disconnected => self.connected = false,
            Wifi::Idle => (),
        }
        let mut result = None;
        match action {
            Action::Feature(command) => {
                let mut packet = rpc::Packet::new([0; 192]);
                let n = rpc::bluetooth(&mut packet, self.uid, command)?;
                self.send(hosted::SERIAL, 0, &packet[..n]).await?;
            }
            Action::Hci(command) => self.send(hosted::HCI, 1, command).await?,
            Action::Complete(scan) => result = Some(scan.map_err(Error::Ble)),
            Action::Wait => (),
        }
        if len.is_none() {
            Timer::after_millis(1).await;
        }
        Ok((len, result))
    }

    pub async fn start_wifi(&mut self) -> Result<(), Error> {
        for id in [rpc::INIT, rpc::STORAGE, rpc::SET_MODE, rpc::START] {
            self.call(id, None).await?;
        }
        let mac = self.call(rpc::GET_MAC, None).await?.bytes(1)?;
        self.mac = mac.try_into().map_err(|_| Error::Card)?;
        Ok(())
    }

    pub async fn scan_count(&mut self) -> Result<u32, Error> {
        self.call(rpc::SCAN, None).await?;
        let count = self.call(rpc::COUNT, None).await?.number(2)?;
        Ok(count)
    }

    pub async fn connect(&mut self) -> Result<(), Error> {
        self.connected = false;
        self.call(rpc::CONNECT, None).await?;
        let until = Instant::now() + Duration::from_secs(20);
        while !self.connected {
            if Instant::now() >= until {
                return Err(Error::Timeout);
            }
            Timer::after_millis(2).await;
            if let Some(frame) = self.receive().await?
                && frame.interface == hosted::SERIAL
            {
                match Message::parse(frame.payload)?.id {
                    rpc::CONNECTED => self.connected = true,
                    rpc::DISCONNECTED => return Err(Error::Disconnected),
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

impl network::Device for Link {
    type Error = Error;
    fn mac(&self) -> [u8; 6] {
        self.mac
    }
    async fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Error> {
        let (len, _) = self.pump(Some(out), |_| {}).await?;
        if !self.connected {
            return Err(Error::Disconnected);
        }
        Ok(len)
    }
    async fn transmit(&mut self, frame: &[u8]) -> Result<bool, Error> {
        self.send(hosted::STA, 0, frame).await?;
        Ok(true)
    }
    async fn wait_ms(&mut self, ms: u32) {
        Timer::after_millis(ms.into()).await;
    }
}

// Keep initialization of the socket pool out of the nested network polling path.
#[inline(never)]
pub fn init_buffers(
    buffers: &mut core::mem::MaybeUninit<network::Buffers>,
) -> &mut network::Buffers {
    buffers.write(network::Buffers::new())
}
