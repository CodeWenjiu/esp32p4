//! Linux LAN checks for the single address advertised on the trusted UART.
use miette::{Context, IntoDiagnostic, Result, ensure};
use std::{net::Ipv4Addr, process::Command};

fn run(cmd: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .into_diagnostic()
        .wrap_err_with(|| format!("run {cmd}"))?;
    ensure!(
        out.status.success(),
        "{cmd} failed ({}): {}{}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim(),
        String::from_utf8_lossy(&out.stdout).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub(crate) fn preflight() -> Result<()> {
    ensure!(cfg!(target_os = "linux"), "--lan and --bench require Linux");
    run("ip", &["-V"])?;
    run("ping", &["-V"])?;
    Ok(())
}

fn parse_interface(ip: Ipv4Addr, route: &str) -> Result<String> {
    let parts: Vec<_> = route.split_whitespace().collect();
    // Only accept the direct route form, not local/broadcast or via a router.
    if let [target, "dev", dev, rest @ ..] = parts.as_slice()
        && *target == ip.to_string()
        && ip.is_private()
        && *dev != "lo"
        && !dev.starts_with('-')
        && !rest.iter().any(|s| matches!(*s, "dev" | "via"))
    {
        return Ok((*dev).to_owned());
    }
    miette::bail!("expected a direct private LAN route to {ip}, got: {route}");
}

pub(super) fn interface(ip: Ipv4Addr) -> Result<String> {
    parse_interface(ip, &run("ip", &["-4", "route", "get", &ip.to_string()])?)
}

pub(super) fn ping(ip: Ipv4Addr, dev: &str) -> Result<()> {
    let addr = ip.to_string();
    let args = [
        "-4", "-n", "-I", dev, "-c", "1", "-w", "2", "-W", "2", &addr,
    ];
    run("ping", &args)?;
    Ok(())
}

fn parse_neighbor(ip: Ipv4Addr, dev: &str, mac: [u8; 6], out: &str) -> Result<()> {
    let expected = mac.map(|b| format!("{b:02x}")).join(":");
    let parts: Vec<_> = out.split_whitespace().collect();
    ensure!(
        out.lines().count() == 1
            && parts.first() == Some(&ip.to_string().as_str())
            && parts.windows(2).any(|p| p == ["dev", dev])
            && matches!(
                parts.last().copied(),
                Some("REACHABLE" | "STALE" | "DELAY" | "PROBE" | "PERMANENT")
            ),
        "no usable neighbor for {ip} on {dev}: {out}"
    );
    ensure!(
        parts
            .windows(2)
            .any(|p| p[0] == "lladdr" && p[1].eq_ignore_ascii_case(&expected)),
        "expected board MAC {expected}, got: {out}"
    );
    Ok(())
}

pub(super) fn neighbor(ip: Ipv4Addr, dev: &str, mac: [u8; 6]) -> Result<()> {
    // Filtering by dev makes iproute2 omit the interface from its output.
    let out = run("ip", &["-4", "neigh", "show", "to", &ip.to_string()])?;
    parse_neighbor(ip, dev, mac, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 2);

    #[test]
    fn requires_direct_unicast_route() {
        let good = "192.168.1.2 dev eth0 src 192.168.1.3 uid 1000\n cache\n";
        assert_eq!(parse_interface(IP, good).unwrap(), "eth0");
        for bad in [
            "192.168.1.2 via 192.168.1.1 dev eth0 src 192.168.1.3",
            "local 192.168.1.2 dev lo src 192.168.1.2",
            "broadcast 192.168.1.2 dev eth0 src 192.168.1.3",
            "192.168.1.2 dev lo src 127.0.0.1",
            "10.0.0.1 dev eth0 src 10.0.0.2",
        ] {
            assert!(parse_interface(IP, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn requires_one_matching_neighbor() {
        let matches = |s: &str| parse_neighbor(IP, "eth0", [2, 1, 2, 3, 4, 5], s).is_ok();
        let good = "192.168.1.2 dev eth0 lladdr 02:01:02:03:04:05 REACHABLE";
        assert!(matches(good));
        for bad in [
            "192.168.1.2 dev eth0 INCOMPLETE".into(),
            good.replace("REACHABLE", "FAILED"),
            good.replace("REACHABLE", "NOARP"),
            good.replace(":05", ":06"),
            good.replace("eth0", "eth1"),
            good.replace(".2 ", ".3 "),
            format!("{good}\n{good}"),
        ] {
            assert!(!matches(&bad), "{bad}");
        }
    }
}
