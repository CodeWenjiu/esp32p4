//! One long-lived central, with immutable scan results between user commands.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Scan,
    Connect(usize),
    Disconnect,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    Found(Peer),
    Complete,
    Connected,
    ConnectFailed,
    Disconnected,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub address: Address,
    pub connectable: bool,
    pub rssi: i8,
    pub name: [u8; 31],
    pub len: u8,
}

// AD length includes the type, not the length byte. A truncated element
// cannot provide a name or change the identity of the selected peer.
fn local_name(mut data: &[u8]) -> &[u8] {
    let mut short = &[][..];
    while let Some((&len, rest)) = data.split_first() {
        let Some((field, tail)) = rest.split_at_checked(len.into()) else {
            break;
        };
        match field {
            [] => break,
            [0x09, name @ ..] => return name,
            [0x08, name @ ..] => short = name,
            _ => (),
        }
        data = tail;
    }
    short
}

struct Results<const N: usize>([Option<Peer>; N]);

impl<const N: usize> Results<N> {
    fn observe(&mut self, event: Event<'_>) {
        let Event::Advertisement {
            address,
            rssi,
            connectable,
            data,
        } = event
        else {
            return;
        };
        if !matches!(address.kind, AddrKind::PUBLIC | AddrKind::RANDOM) {
            return;
        }
        let mut peer = Peer {
            address,
            rssi,
            connectable,
            name: [0; 31],
            len: 0,
        };
        if let Some(i) = self
            .0
            .iter()
            .position(|p| p.is_some_and(|p| p.address == address))
        {
            let old = self.0[i].take().unwrap();
            self.0[i..].rotate_left(1);
            peer.connectable |= old.connectable;
            peer.name = old.name;
            peer.len = old.len;
        }
        let name = local_name(data);
        if name.len() > usize::from(peer.len) && name.len() <= peer.name.len() {
            peer.name[..name.len()].copy_from_slice(name);
            peer.len = name.len() as u8;
        }
        // Prefer usable devices even in a room full of beacons. 127 denotes
        // unavailable RSSI, not the strongest signal.
        let rank = |p: Peer| (p.connectable, p.rssi != 127, p.rssi);
        if let Some(i) = self
            .0
            .iter()
            .position(|p| p.is_none_or(|p| rank(peer) > rank(p)))
        {
            self.0[i..].rotate_right(1);
            self.0[i] = Some(peer);
        }
    }
}

/// `next` must be cancellation-safe: a remote disconnect can win the race.
/// Submit one request at a time. Indices refer to the most recent completed
/// scan, not device names. Use `Stop` rather than dropping the SDIO future.
pub async fn run<const N: usize, T: fullmac::Transport>(
    mailbox: hci::Mailbox<T>,
    random: [u8; 6],
    mut next: impl AsyncFnMut() -> Command,
    mut emit: impl AsyncFnMut(Update),
) -> Result<(), Error<T::Error>> {
    check_capabilities(&mailbox, true)?;
    let local = local_address(random)?;
    with_controller(mailbox, async |controller| {
        let results = RefCell::new(Results([None; N]));
        let collecting = core::cell::Cell::new(false);
        let reports = Reports {
            target: None,
            seen: Signal::new(),
            emit: RefCell::new(|event: Event<'_>| {
                if collecting.get() {
                    results.borrow_mut().observe(event);
                }
            }),
        };
        let mut resources = HostResources::<DefaultPacketPool, 1, 3>::new();
        let stack = trouble_host::new(controller, &mut resources)
            .set_random_address(local)
            .build();
        let mut runner = stack.runner();
        let work = async {
            let mut central = stack.central();
            'session: loop {
                let index = match next().await {
                    Command::Scan => {
                        results.borrow_mut().0.fill(None);
                        collecting.set(true);
                        with_timeout(Duration::from_secs(15), scan(&mut central, &reports.seen))
                            .await
                            .map_err(|_| Error::Timeout)??;
                        collecting.set(false);
                        for i in 0..N {
                            let Some(peer) = results.borrow().0[i] else {
                                break;
                            };
                            emit(Update::Found(peer)).await;
                        }
                        emit(Update::Complete).await;
                        continue;
                    }
                    Command::Connect(i) => i,
                    // A user disconnect can race an unsolicited link loss.
                    Command::Disconnect => continue,
                    Command::Stop => return Ok(()),
                };
                let peer = results.borrow().0.get(index).copied().flatten();
                let Some(peer) = peer.filter(|p| p.connectable) else {
                    emit(Update::ConnectFailed).await;
                    continue;
                };
                let connection = match connect(&mut central, peer.address).await {
                    Ok(connection) => connection,
                    Err(
                        Error::Timeout
                        | Error::Host(BleHostError::BleHost(trouble_host::Error::Timeout)),
                    ) => {
                        emit(Update::ConnectFailed).await;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let disconnected = async {
                    while !matches!(
                        connection.next().await,
                        ConnectionEvent::Disconnected { .. }
                    ) {}
                };
                let mut disconnected = core::pin::pin!(disconnected);
                let matched = connection.peer_address() == peer.address;
                let stop = if matched {
                    emit(Update::Connected).await;
                    loop {
                        match select(disconnected.as_mut(), next()).await {
                            Either::First(()) => {
                                emit(Update::Lost).await;
                                continue 'session;
                            }
                            Either::Second(Command::Disconnect) => break false,
                            Either::Second(Command::Stop) => break true,
                            Either::Second(_) => continue,
                        }
                    }
                } else {
                    false
                };
                connection.disconnect();
                with_timeout(Duration::from_secs(5), disconnected)
                    .await
                    .map_err(|_| Error::Timeout)?;
                emit(if matched {
                    Update::Disconnected
                } else {
                    Update::ConnectFailed
                })
                .await;
                if stop {
                    return Ok(());
                }
            }
        };
        match select(runner.run_with_handler(&reports), work).await {
            Either::First(r) => {
                r?;
                Err(Error::Stopped)
            }
            Either::Second(r) => r,
        }
    })
    .await
    .map_err(Error::Mailbox)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_scan_order_are_not_identity() {
        assert_eq!(local_name(&[2, 8, b'A', 3, 9, b'B', b'C']), b"BC");
        assert_eq!(local_name(&[3, 9, b'X']), b"");
        assert_eq!(local_name(&[0, 2, 9, b'X']), b"");
        let random = Address::random([1; 6]);
        let public = Address::new(AddrKind::PUBLIC, random.addr);
        let mut results = Results([None; 2]);
        let mut add = |address, rssi, connectable, data: &'static [u8]| {
            results.observe(Event::Advertisement {
                address,
                rssi,
                connectable,
                data,
            });
        };
        add(random, -77, true, &[2, 9, b'X']);
        add(Address::random([2; 6]), -20, false, &[]);
        add(public, -80, true, &[2, 9, b'X']);
        add(random, 127, false, &[]);
        let [Some(a), Some(b)] = results.0 else {
            panic!()
        };
        assert_eq!((a.address, b.address), (public, random));
        assert!(b.connectable && b.len == 1 && b.name[0] == b'X');
    }
}
