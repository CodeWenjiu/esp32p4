//! In-memory SDIO peer. Responses exercise the host protocol, not the firmware.
use super::{Error, Images, MODE_ADDRS, Report, SDIO_REFERENCE, SdioConfig, Transport};

// Synthetic address space. Neither value is derived from a board ROM dump.
const SETTINGS: u32 = 0x8000_0000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub blocks: usize,
    pub bytes: usize,
    pub words: usize,
    pub starts: usize,
    pub commands: usize,
}

/// Validate the pinned release before running its loader against a synthetic
/// peer. All delays are virtual; no payload is executed or sent to a device.
pub async fn rehearse<'a>(
    wifi: [&'a [u8]; 4],
    bt: [&'a [u8]; 4],
) -> Result<(Report<'a>, Stats), Error> {
    let images = Images::new(wifi, bt)?;
    let mut peer = Peer::new(wifi, bt);
    let config = SdioConfig {
        settings_base: SETTINGS,
        bt: SDIO_REFERENCE,
    };
    images
        .boot(&mut peer, &config)
        .await
        .map_err(Error::Simulation)?;
    Ok((images.table.report, peer.stats))
}

struct Peer<'a> {
    images: [(u32, &'a [u8]); 6],
    image: usize,
    offset: usize,
    mode: [Option<u32>; MODE_ADDRS.len()],
    coex: Option<u32>,
    stats: Stats,
    rx: [u8; 128],
    queued: [u8; 128],
    pending: usize,
    #[cfg(test)]
    trace: tests::Trace,
}

impl<'a> Peer<'a> {
    fn new(wifi: [&'a [u8]; 4], bt: [&'a [u8]; 4]) -> Self {
        Self {
            images: [
                (0x0013_3000, wifi[0]),
                (0x0010_1568, bt[0]),
                (0x0010_a600, bt[1]),
                (0x4061_d800, bt[3]),
                (0x0018_8000, wifi[1]),
                (0x0013_8000, wifi[3]),
            ],
            image: 0,
            offset: 0,
            mode: [None; MODE_ADDRS.len()],
            coex: None,
            stats: Stats::default(),
            rx: [0; 128],
            queued: [0; 128],
            pending: 0,
            #[cfg(test)]
            trace: tests::Trace::default(),
        }
    }

    fn reply(&mut self, id: u16, params: &[u8]) {
        let len = 16 + params.len().next_multiple_of(4);
        let frame = &mut self.queued[self.pending..self.pending + len];
        frame.fill(0);
        frame[..2].copy_from_slice(&(12 + params.len() as u16).to_le_bytes());
        frame[2] = 0x11;
        frame[4..6].copy_from_slice(&id.to_le_bytes());
        frame[10..12].copy_from_slice(&(params.len() as u16).to_le_bytes());
        frame[16..16 + params.len()].copy_from_slice(params);
        self.pending += len;
    }

    fn block(&mut self, addr: u32, len: usize, data: &[u8]) -> Result<(), &'static str> {
        let &(base, image) = self.images.get(self.image).ok_or("extra image")?;
        let chunk = if self.image == 4 { 512 } else { 1024 };
        if addr != base + self.offset as u32
            || len != chunk.min(image.len() - self.offset)
            || data.len() != 1024
            || data[..len] != image[self.offset..self.offset + len]
            || data[len..].iter().any(|&b| b != 0)
        {
            return Err("unexpected block address, length, content or padding");
        }
        self.stats.blocks += 1;
        self.stats.bytes += len;
        self.offset += len;
        if self.offset == image.len() {
            self.offset = 0;
            self.image += 1;
        }
        self.reply(0x40c, &[0; 4]);
        Ok(())
    }

    fn hci(&mut self, params: &[u8]) -> Result<(), &'static str> {
        let [4, 0, 0, 0, 1, lo, hi, 0, ..] = params else {
            return Err("not an H4 read command");
        };
        let mut event = [0; 4 + 7 + 64];
        let payload = &mut event[11..];
        let len = match (self.stats.commands, u16::from_le_bytes([*lo, *hi])) {
            (0, 0x1001) => 8,
            (1, 0x1003) => {
                payload[4] = 0x40;
                8
            }
            (2, 0x1002) => {
                payload[25] = 6;
                64
            }
            (3, 0x2003) => 8,
            (4, 0x2002) => {
                payload[..3].copy_from_slice(&[27, 0, 4]);
                3
            }
            _ => return Err("unexpected HCI command"),
        };
        self.stats.commands += 1;
        event[0] = 7 + len;
        event[4..11].copy_from_slice(&[4, 0x0e, 4 + len, 1, *lo, *hi, 0]);
        self.reply(0x0c11, &[0]);
        self.reply(0x0c12, &event[..11 + usize::from(len)]);
        Ok(())
    }
}

impl Transport for &mut Peer<'_> {
    type Error = &'static str;

    async fn send(&mut self, frame: &[u8]) -> Result<(), Self::Error> {
        if self.pending != 0 {
            return Err("unconsumed response");
        }
        let id = u16::from_le_bytes([frame[8], frame[9]]);
        let len = usize::from(u16::from_le_bytes([frame[14], frame[15]]));
        let params = &frame[16..16 + len];
        let arg =
            |i: usize| u32::from_le_bytes([frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]);
        let (addr, value) = (arg(16), arg(20));
        #[cfg(test)]
        self.trace.sent.push((id, addr, value));
        match (id, len) {
            (0x400, 4) => {
                let word: u32 = match addr {
                    0x4050_0000 => 0x6703_8819,
                    0x20 => 0x8819_0002,
                    0x0018_8000 if self.image == 0 => 0,
                    0x4050_0184 if self.stats.starts == 0 => 0,
                    0x4050_0184 if self.stats.starts == 1 => 3 << 12,
                    0x0001_0170 if self.image == 0 => 0xdead_beef,
                    0x0001_0170 if self.image == 5 => SETTINGS,
                    0x8000_004c if self.image == 5 => self.coex.ok_or("missing coex write")?,
                    0x0018_8008 if self.stats.starts == 1 => 0,
                    0x0018_8008 if self.stats.starts == 2 => 3,
                    0x0012_0000 if self.stats.starts == 2 => 0,
                    _ if self.image == 4 => {
                        let index = MODE_ADDRS
                            .iter()
                            .position(|&a| a == addr)
                            .ok_or("unexpected BT read")?;
                        self.mode[index].ok_or("missing BT mode write")?
                    }
                    _ => return Err("unexpected ROM read"),
                };
                let mut reply = [0; 8];
                reply[..4].copy_from_slice(params);
                reply[4..].copy_from_slice(&word.to_le_bytes());
                self.reply(0x401, &reply);
            }
            (0x40b, 1032) => self.block(addr, value as usize, &params[8..])?,
            (0x402, 8) => {
                if addr == 0 || !addr.is_multiple_of(4) {
                    return Err("invalid table destination");
                }
                if let Some(index) = MODE_ADDRS.iter().position(|&a| a == addr) {
                    self.mode[index] = Some(value);
                }
                if addr == SETTINGS + 0x4c
                    && (self.image != 5
                        || value != 0x0200_0101
                        || self.coex.replace(value).is_some())
                {
                    return Err("unexpected coex configuration");
                }
                self.stats.words += 1;
                self.reply(0x403, params);
            }
            (0x40d, 8) => {
                match (self.stats.starts, self.image, addr, value) {
                    (0, 1, 0x0013_3009, 4) | (1, 6, 0x0013_8009, 4) | (2, 6, 0x0012_0000, 5) => (),
                    _ => return Err("unexpected start address, mode or order"),
                }
                self.stats.starts += 1;
                self.reply(0x40e, &[0; 4]);
            }
            (4, 0) if self.stats.starts == 3 => self.reply(5, &[1; 28]),
            (0x0c10, 1028) if self.stats.starts == 3 => self.hci(params)?,
            _ => return Err("unexpected command or size"),
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<usize, Self::Error> {
        core::mem::swap(&mut self.rx, &mut self.queued);
        #[cfg(test)]
        self.trace.receive(&mut self.rx, &mut self.pending).await;
        Ok(core::mem::take(&mut self.pending))
    }

    fn rx_buffer(&mut self) -> &[u8] {
        &self.rx
    }

    async fn wait_ms(&mut self, _ms: u32) {
        #[cfg(test)]
        self.trace.wait(_ms);
    }
}

#[cfg(test)]
#[path = "simulation_tests.rs"]
mod tests;
