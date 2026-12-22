//! Opt-in responder for `just p4 net`. No arbitrary echo and no heap or extra sockets.
use core::net::Ipv4Addr;
use network::{Config, Instant, Progress, Stack, State, tcp};
use wireless::provision::BENCH_SIZE;

const PORT: u16 = 42424;

pub struct Check {
    cookie: u64,
    size: usize,
    udp: u32,
    tcp: u32,
    lease: Option<Config>,
    report: Option<Instant>,
    stopped: bool,
}

impl Check {
    pub fn new(cookie: u64, bench: bool) -> Self {
        Self {
            cookie,
            size: if bench { BENCH_SIZE } else { 9 },
            udp: 0,
            tcp: 0,
            lease: None,
            report: None,
            stopped: false,
        }
    }

    pub fn serve(&mut self, stack: &mut Stack<'_>, progress: &Progress, mac: [u8; 6]) {
        if self.stopped {
            return;
        }
        if self.lease.is_some() && stack.config() != self.lease {
            defmt::warn!("NET: stopped (lease changed)");
            return self.close(stack);
        }
        let State::Online(ip) = stack.state() else {
            return;
        };
        if progress.state_for_ms >= 60_000 || self.poll(stack, ip).is_err() {
            defmt::warn!("NET: stopped (deadline or socket error)");
            return self.close(stack);
        }
        if self.lease.is_none() {
            self.lease = stack.config();
            let mut bytes = [0; 8];
            bytes[2..].copy_from_slice(&mac);
            defmt::info!("IPv4: {}", defmt::Debug2Format(&State::Online(ip)));
            defmt::info!(
                "NET: ready {} {=u64:x} {=u64:x}",
                defmt::Display2Format(&ip),
                u64::from_be_bytes(bytes),
                self.cookie
            );
        }
        if self
            .report
            .is_none_or(|last| (progress.now - last).total_millis() >= 1000)
        {
            defmt::info!(
                "NET: stats rx={} tx={} arp_rx={} arp_tx={} udp={} tcp={}",
                progress.rx.frames,
                progress.tx.frames,
                progress.rx.arp,
                progress.tx.arp,
                self.udp,
                self.tcp
            );
            self.report = Some(progress.now);
        }
    }

    fn close(&mut self, stack: &mut Stack<'_>) {
        stack.udp().close();
        stack.tcp().0.abort();
        self.stopped = true;
    }

    // Flip the direction bit so an unrelated echo service cannot pass the test.
    fn reply(&self, packet: &mut [u8]) -> bool {
        if packet[..8] != self.cookie.to_be_bytes()
            || !(1..=30).contains(&packet[8])
            || !packet[9..].iter().all(|&b| b == 0x5a)
        {
            return false;
        }
        packet[8] |= 0x80;
        true
    }

    fn poll(&mut self, stack: &mut Stack<'_>, ip: Ipv4Addr) -> Result<(), ()> {
        let mut storage = [0; BENCH_SIZE];
        let packet = &mut storage[..self.size];
        let udp = stack.udp();
        if !udp.is_open() {
            udp.bind((ip, PORT)).map_err(|_| ())?;
        }
        if udp.can_send()
            && let Ok((len, from)) = udp.recv_slice(packet)
            && len == packet.len()
            && from.local_address == Some(ip.into())
            && self.reply(packet)
        {
            udp.send_slice(packet, from.endpoint).map_err(|_| ())?;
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
            if tcp.recv_slice(packet) != Ok(packet.len()) || !self.reply(packet) {
                tcp.abort();
                return Ok(());
            }
            if tcp.send_slice(packet) != Ok(packet.len()) {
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
