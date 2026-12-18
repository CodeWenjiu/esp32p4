//! Opt-in responder for p4flash. No arbitrary echo and no heap or extra sockets.
use core::net::Ipv4Addr;
use network::{Stack, tcp};

const PORT: u16 = 42424;

pub struct Check {
    pub cookie: u64,
    pub udp: u32,
    pub tcp: u32,
}

impl Check {
    pub fn new(cookie: u64) -> Self {
        Self {
            cookie,
            udp: 0,
            tcp: 0,
        }
    }

    pub fn close(stack: &mut Stack<'_>) {
        stack.udp().close();
        stack.tcp().0.abort();
    }

    // Flip the direction bit so an unrelated echo service cannot pass the test.
    fn reply(&self, packet: &mut [u8; 9]) -> bool {
        if packet[..8] != self.cookie.to_be_bytes() || !(1..=30).contains(&packet[8]) {
            return false;
        }
        packet[8] |= 0x80;
        true
    }

    pub fn poll(&mut self, stack: &mut Stack<'_>, ip: Ipv4Addr) -> Result<(), ()> {
        let mut packet = [0; 9];
        let udp = stack.udp();
        if !udp.is_open() {
            udp.bind((ip, PORT)).map_err(|_| ())?;
        }
        if udp.can_send()
            && let Ok((9, from)) = udp.recv_slice(&mut packet)
            && from.local_address == Some(ip.into())
            && self.reply(&mut packet)
        {
            udp.send_slice(&packet, from.endpoint).map_err(|_| ())?;
            self.udp = self.udp.wrapping_add(1);
        }

        let tcp = stack.tcp().0;
        if !tcp.is_open() {
            tcp.listen((ip, PORT)).map_err(|_| ())?;
        }
        // TCP is a stream. Leave incomplete requests in smoltcp's ring buffer.
        if tcp.may_send()
            && tcp.recv_queue() >= packet.len()
            && tcp.send_capacity() - tcp.send_queue() >= packet.len()
        {
            if tcp.recv_slice(&mut packet) != Ok(packet.len()) || !self.reply(&mut packet) {
                tcp.abort();
                return Ok(());
            }
            if tcp.send_slice(&packet) != Ok(packet.len()) {
                return Err(());
            }
            self.tcp = self.tcp.wrapping_add(1);
        }
        if tcp.state() == tcp::State::CloseWait && tcp.recv_queue() < packet.len() {
            tcp.close();
        }
        Ok(())
    }
}
