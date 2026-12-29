//! One installation's Wi-Fi and course inputs. Keep them out of the CLI,
//! environment, workspace and build artifacts.
use std::io::{self, IsTerminal};

use console::Term;
use espflash::connection::Connection;
use miette::{IntoDiagnostic, Result, ensure, miette};
use settings::mini;
use zeroize::Zeroizing;

use super::{mini_key_status::Status, mini_profile};

fn parse_mac(text: &str) -> Result<[u8; 6]> {
    let invalid = || miette!("expected a Mini MAC in AA:BB:CC:DD:EE:FF format");
    let mut parts = text.split(':');
    let mut mac = [0; 6];
    for byte in &mut mac {
        let part = parts.next().ok_or_else(invalid)?;
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        *byte = u8::from_str_radix(part, 16).map_err(|_| invalid())?;
    }
    ensure!(parts.next().is_none(), "unexpected extra MAC components");
    Ok(mac)
}

pub(crate) fn bound_mac() -> Result<[u8; 6]> {
    let (_, binding) = mini_profile::mini_binding()?;
    parse_mac(&binding.mac)
}

/// The caller checks the ROM identity against this USB serial in the same
/// connection. Bind that identity to the one used before interactive input.
pub(crate) fn verify_target(serial: &str, expected: [u8; 6], rom: &mut Connection) -> Result<()> {
    ensure!(
        parse_mac(serial)? == expected,
        "Mini identity changed during local setup"
    );
    let status = Status::read(|address| Ok(rom.read_reg(address)?))?;
    ensure!(
        status.allows_local_setup(),
        "--local-setup requires KEY5 purpose 0 with no read or write protection and no data error"
    );
    Ok(())
}

pub(crate) fn prompt(mac: [u8; 6]) -> Result<Zeroizing<[u8; mini::LEN]>> {
    let term = Term::stderr();
    ensure!(
        term.is_term() && io::stdin().is_terminal(),
        "--local-setup requires an interactive terminal"
    );
    eprintln!("请只在可信终端录入本次烧录的 Wi-Fi 和课程账号。开机后将自动联网和签到，无需解锁。");
    eprintln!("软件密钥随本次配置写入设备。能读取设备 Flash 的人可以恢复凭据。");
    term.write_str("Wi-Fi SSID (hidden): ").into_diagnostic()?;
    let ssid = Zeroizing::new(term.read_secure_line().into_diagnostic()?);
    ensure!(
        valid_ssid(ssid.as_bytes()),
        "Wi-Fi SSID must be 1–32 bytes without NUL"
    );
    let pmk = {
        term.write_str("WPA2 passphrase (hidden): ")
            .into_diagnostic()?;
        let password = Zeroizing::new(term.read_secure_line().into_diagnostic()?);
        derive_pmk(ssid.as_bytes(), password.as_bytes())?
    };
    let credentials = super::mini_course::prompt()?;
    let mut master = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut master[..])
        .map_err(|_| miette!("could not generate an installation key from the OS"))?;
    mini::seal(mac, &master, ssid.as_bytes(), &pmk, &credentials)
        .ok_or_else(|| miette!("could not prepare the Mini installation profile"))
}

pub(crate) fn prompt_account() -> Result<settings::course::Credentials> {
    eprintln!("仅在可信电脑和直连 USB 上使用。将保留本机 Wi-Fi 配置及软件密钥，替换课程账号。");
    super::mini_course::prompt()
}
fn valid_ssid(ssid: &[u8]) -> bool {
    (1..=32).contains(&ssid.len()) && !ssid.contains(&0)
}

fn derive_pmk(ssid: &[u8], password: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    ensure!(
        (8..=63).contains(&password.len()) && password.iter().all(|b| (32..=126).contains(b)),
        "WPA2 passphrase must be 8–63 printable ASCII characters"
    );
    let mut pmk = Zeroizing::new([0; 32]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, ssid, 4096, &mut pmk[..]);
    Ok(pmk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exactly_six_pairs_in_display_order() {
        assert_eq!(
            parse_mac("02:aA:Bb:00:09:f0").unwrap(),
            [2, 170, 187, 0, 9, 240]
        );
        for invalid in [
            "",
            "02:aa:bb:cc:dd",
            "02:aa:bb:cc:dd:ee:",
            "02:aa:bb:cc:dd:ee:ff",
            "02-aa-bb-cc-dd-ee",
            "02:aa:bb:cc:dd:e",
            "02:aa:bb:cc:dd:+1",
            "02:aa:bb:cc:dd:ee ",
            "02:aa:bb:cc:dd:gg",
        ] {
            assert!(parse_mac(invalid).is_err());
        }
    }

    #[test]
    fn ssid_limits_count_bytes_and_preserve_spaces() {
        assert!(valid_ssid(b" "));
        assert!(valid_ssid(&[b'x'; 32]));
        assert!(!valid_ssid(b""));
        assert!(!valid_ssid(b"a\0b"));
        assert!(!valid_ssid("网".repeat(11).as_bytes()));
    }

    #[test]
    fn validates_mini_passphrases_and_derives_the_wpa2_test_vector() {
        for bad in [
            b"1234567".as_slice(),
            &[b'a'; 64],
            b"1234567\t",
            b"1234567\x7f",
            b"1234567\xff",
        ] {
            assert!(derive_pmk(b"IEEE", bad).is_err());
        }
        assert!(derive_pmk(b"IEEE", &[b' '; 63]).is_ok());
        let pmk = derive_pmk(b"IEEE", b"password").unwrap();
        assert_eq!(
            *pmk,
            [
                0xf4, 0x2c, 0x6f, 0xc5, 0x2d, 0xf0, 0xeb, 0xef, 0x9e, 0xbb, 0x4b, 0x90, 0xb3, 0x8a,
                0x5f, 0x90, 0x2e, 0x83, 0xfe, 0x1b, 0x13, 0x5a, 0x70, 0xe2, 0x3a, 0xed, 0x76, 0x2e,
                0x97, 0x10, 0xa1, 0x2e,
            ]
        );
    }
}
