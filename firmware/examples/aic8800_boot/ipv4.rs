//! Application policy for one authorized association. Only LAN needs raw sockets.
use super::check::Check;
use core::convert::Infallible;
use espp4_a::sdio::Channel;
pub use firmware::wifi::Exit;
use firmware::wifi::Wifi;
use network::{
    Buffers, Device, Network, State,
    diagnostics::{Event, SelfCheck},
};
use wireless::aic8800::sta::Association;

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Normal,
    Lan,
    SelfCheck { http: &'a str, ntp: &'a str },
}

fn report_self_check(event: Event) {
    match event {
        Event::Finished(true) => defmt::info!("SELF: PASS"),
        Event::Finished(false) => defmt::error!("SELF: FAIL (see stage results)"),
        Event::InvalidLease => defmt::error!("SELF: missing or invalid gateway/DNS"),
        Event::EchoUnavailable => defmt::error!("SELF: cannot start ICMP echo"),
        Event::LeaseChanged => defmt::error!("SELF: DHCP configuration changed"),
        other => defmt::info!("SELF: {}", defmt::Debug2Format(&other)),
    }
}

async fn monitor(net: &Network<'_>, stable: &mut bool) -> Infallible {
    loop {
        let progress = net.progress();
        let state = net.state();
        if matches!(state, State::Online(_)) && progress.state_for_ms >= 60_000 {
            *stable = true;
        }
        defmt::info!(
            "IPv4: {} rx={} tx={} arp_rx={} arp_tx={}",
            defmt::Debug2Format(&state),
            progress.rx.frames,
            progress.tx.frames,
            progress.rx.arp,
            progress.tx.arp
        );
        net.wait_for_update(10_000).await;
    }
}

pub async fn run(
    link: Association<'_, Channel<'_>>,
    seed: u64,
    storage: &mut Buffers,
    mode: Mode<'_>,
    cookie: u64,
) -> (Exit, bool) {
    let wifi = Wifi::new(link);
    defmt::info!("AIC: associated, requesting DHCPv4");
    if matches!(mode, Mode::Lan) {
        let mut check = Check::new(cookie);
        let mac = wifi.mac();
        let exit = wifi
            .run_raw(seed, storage, |stack, progress| {
                check.serve(stack, progress, mac)
            })
            .await;
        return (exit, false);
    }
    let mut stable = false;
    let result = wifi
        .run(seed, storage, async |net| {
            let ip = net.wait_online().await;
            if let Mode::SelfCheck { http, ntp } = mode {
                defmt::info!("IPv4: {}", defmt::Debug2Format(&State::Online(ip)));
                SelfCheck::new(http, ntp, cookie)
                    .run(net, report_self_check)
                    .await;
            }
            monitor(net, &mut stable).await
        })
        .await;
    match result {
        Err(exit) => (exit, stable),
        Ok(never) => match never {},
    }
}
