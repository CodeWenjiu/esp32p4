//! One borrowed ingress frame and one retained egress frame. The radio can
//! await DMA after polling without borrowing an smoltcp token across an await.
use smoltcp::{
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    time::Instant,
};

pub const MTU: usize = 1514;

pub struct Output {
    pub bytes: [u8; MTU],
    pub len: usize,
    pub id: u32,
}

impl Output {
    pub const fn new() -> Self {
        Self {
            bytes: [0; MTU],
            len: 0,
            id: 0,
        }
    }
}

pub struct Port<'a> {
    pub rx: Option<&'a [u8]>,
    pub tx: &'a mut Output,
}

pub struct Input<'a>(&'a [u8]);

impl RxToken for Input<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

impl TxToken for &mut Output {
    fn set_meta(&mut self, meta: smoltcp::phy::PacketMeta) {
        self.id = meta.id;
    }
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let result = f(&mut self.bytes[..len]);
        self.len = len;
        result
    }
}

impl Device for Port<'_> {
    type RxToken<'a>
        = Input<'a>
    where
        Self: 'a;
    type TxToken<'a>
        = &'a mut Output
    where
        Self: 'a;

    fn receive(&mut self, _: Instant) -> Option<(Input<'_>, &mut Output)> {
        if self.tx.len != 0 {
            return None;
        }
        Some((Input(self.rx.take()?), self.tx))
    }

    fn transmit(&mut self, _: Instant) -> Option<&mut Output> {
        (self.tx.len == 0).then_some(self.tx)
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MTU;
        // One token per poll is not a link burst limit. A limit here also
        // clamps every TCP receive window advertised by smoltcp.
        caps.max_burst_size = None;
        caps
    }
}
