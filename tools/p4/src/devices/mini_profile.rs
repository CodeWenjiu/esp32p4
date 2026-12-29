//! Receive one wrapped Wi-Fi profile from the Mini. Never echo USB bytes.
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use espflash::cli::monitor::parser::serial::Serial;
use miette::{Context, IntoDiagnostic, Result, ensure, miette};
use settings::WifiProfile;

use super::{Binding, binding_path, listen_usb, lock_directory};
use crate::{capture, workspace};

const BOARD: &str = "spotpear-mini";
const WIFI: &str = "mini-wifi.profile";
pub(super) const COURSE: &str = "mini-course.profile";
const SIZE: usize = 59;

pub(crate) fn run(port: Option<&str>, duration: Duration) -> Result<()> {
    let (file, binding, mut usb) = prepare(port, WIFI)?;
    eprintln!("已匹配绑定的 Mini，正在监听 USB，不复位设备，不读取 ROM MAC。");
    eprintln!(
        "等待手动导出（{duration:?}）。连上 WPA2 后，请在 Mini 的 Wi-Fi 页点击 IPv4 地址下方的「导出配置」。"
    );
    eprintln!(
        "若屏幕显示「本机配置」「仅本次上电记住，无法导出」或「设备密钥不可用」，请按 Ctrl+C 退出。"
    );
    eprintln!(
        "本机配置无需导出，更新时用 just p4 flash spotpear-mini ui --release --local-setup 重新录入。"
    );
    let profile = receive(&mut usb, duration)?;
    save(&file, &binding, &profile)?;
    println!(
        "已保存封装的 Wi-Fi 配置到 {}",
        file.with_file_name(WIFI).display()
    );
    Ok(())
}

pub(super) fn mini_binding() -> Result<(PathBuf, Binding)> {
    let catalog = workspace::catalog()?;
    ensure!(
        catalog.hardware(BOARD)?.console == super::Console::UsbSerialJtag,
        "expected Spotpear Mini native USB"
    );
    let file = binding_path(&catalog.root, BOARD)?;
    let binding = bound_mini(&file)?;
    Ok((file, binding))
}

pub(super) fn prepare(
    port: Option<&str>,
    name: &str,
) -> Result<(PathBuf, Binding, impl serialport::SerialPort)> {
    let (file, binding) = mini_binding()?;
    let output = file.with_file_name(name);
    ensure!(
        output
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        "need a new profile path, move any existing {} first",
        output.display()
    );
    let usb = listen_usb(port, Some(&binding))?;
    Ok((file, binding, usb))
}

pub(super) fn bound_mini(file: &Path) -> Result<Binding> {
    let dir = file.parent().expect("binding directory");
    ensure!(
        dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            && file.symlink_metadata().is_ok_and(|m| m.is_file()),
        "expected a bound Spotpear Mini and a non-symlink .p4flash directory and binding"
    );
    Binding::load(Some(file))?.ok_or_else(|| miette!("missing Spotpear Mini binding"))
}

pub(super) fn save(file: &Path, expected: &Binding, profile: &WifiProfile) -> Result<()> {
    publish(file, expected, WIFI, &profile.record())
}

pub(super) fn save_course(
    file: &Path,
    expected: &Binding,
    profile: &settings::course::Profile,
) -> Result<()> {
    publish(file, expected, COURSE, profile.record())
}

fn publish(file: &Path, expected: &Binding, name: &str, record: &[u8]) -> Result<()> {
    let _lock = lock_directory(file)?;
    ensure!(
        &bound_mini(file)? == expected,
        "Mini binding changed during capture"
    );
    let path = file.with_file_name(name);
    // Publish only complete records. hard_link fails if the destination exists,
    // including a dangling symlink or a file created by a concurrent receiver.
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .into_diagnostic()?;
    let result = output
        .write_all(record)
        .and_then(|()| output.sync_all())
        .and_then(|()| fs::hard_link(&tmp, &path));
    let _ = fs::remove_file(tmp);
    result.into_diagnostic().wrap_err_with(|| {
        format!(
            "could not save {} (existing files are never replaced)",
            path.display()
        )
    })
}

fn receive(serial: &mut dyn serialport::SerialPort, duration: Duration) -> Result<WifiProfile> {
    let mut line = Line::default();
    let mut record = None;
    capture::watch(serial, &mut Serial, duration, io::sink(), |chunk| {
        let online = line.dhcp_seen;
        record = line.feed(chunk)?;
        if !online && line.dhcp_seen && record.is_none() {
            eprintln!("Mini 已取得 IPv4 地址。请在触屏上点「导出配置」，联网后不会自动发送。");
        }
        Ok(record.is_some())
    })?;
    record.ok_or_else(|| {
        if line.invalid_export {
            miette!("收到的 Wi-Fi 配置不完整或格式错误。请重新运行 mini-profile 并再次点「导出配置」。")
        } else {
            miette!("等待超时，未收到 Wi-Fi 配置。请确认屏幕上有「导出配置」，再运行 mini-profile 并点该按钮。")
        }
    })
}

#[derive(Default)]
struct Line {
    bytes: Vec<u8>,
    dhcp_seen: bool,
    invalid_export: bool,
}

impl Line {
    fn feed(&mut self, chunk: &[u8]) -> Result<Option<WifiProfile>> {
        for &byte in chunk {
            if byte == b'\n' {
                let line = self.bytes.strip_suffix(b"\r");
                // Report a firmware crash without echoing any raw serial bytes.
                ensure!(
                    !line
                        .is_some_and(|s| s == b"mini-ui PANIC" || s.starts_with(b"mini-ui FAULT ")),
                    "Mini UI crashed before Wi-Fi export. Check the installed UI firmware."
                );
                let profile = line.and_then(WifiProfile::from_record);
                self.dhcp_seen |= line == Some(b"mini-ui Wi-Fi DHCP ready");
                self.invalid_export |= profile.is_none() && self.bytes.starts_with(b"P4W1:");
                self.bytes.clear();
                if profile.is_some() {
                    return Ok(profile);
                }
            } else if self.bytes.len() < SIZE + 2 {
                // One extra byte marks overflow until the next line boundary.
                self.bytes.push(byte);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_canonical_records_across_every_split() {
        for end in ["A", "Q", "g", "w"] {
            let line = format!("P4W1:-_{}{}\r\n", "z".repeat(51), end);
            for split in 0..line.len() {
                let mut decoder = Line::default();
                assert!(decoder.feed(&line.as_bytes()[..split]).unwrap().is_none());
                assert_eq!(
                    decoder
                        .feed(&line.as_bytes()[split..])
                        .unwrap()
                        .unwrap()
                        .record(),
                    &line.as_bytes()[..SIZE]
                );
            }
        }
    }

    #[test]
    fn ignores_invalid_lines_and_never_matches_a_suffix() {
        let body = "A".repeat(54);
        let line = format!("P4W1:{body}\r\n");
        let mut decoder = Line::default();
        for bad in [
            format!("P4W2:{body}\r\n"),
            format!("P4W1:{body}\n"),
            format!("P4W1:{body}\r\r\n"),
            line.replacen('A', "+", 1),
            line.replacen('A', "=", 1),
            format!("P4W1:{}B\r\n", &body[..53]),
            format!("P4W1:{}\r\n", &body[..53]),
            format!("{}{line}", "x".repeat(4096)),
            format!("log {line}"),
        ] {
            assert!(decoder.feed(bad.as_bytes()).unwrap().is_none());
        }
        assert!(decoder.feed(line.as_bytes()).unwrap().is_some());
    }

    #[test]
    fn dhcp_does_not_complete_export_and_invalid_records_are_distinguished() {
        let mut decoder = Line::default();
        assert!(decoder.feed(b"mini-ui Wi-Fi DHCP rea").unwrap().is_none());
        assert!(!decoder.dhcp_seen);
        assert!(decoder.feed(b"dy\r\n").unwrap().is_none());
        assert!(decoder.dhcp_seen && !decoder.invalid_export);
        assert!(decoder.feed(b"P4W1:bad\r\n").unwrap().is_none());
        assert!(decoder.invalid_export);
        let valid = format!("P4W1:{}\r\n", "A".repeat(54));
        assert!(decoder.feed(valid.as_bytes()).unwrap().is_some());
    }

    #[test]
    fn crash_during_export_stops_the_wait_without_echoing_usb_data() {
        for message in ["PANIC", "FAULT c=0x1 pc=0x1234"] {
            let mut decoder = Line::default();
            assert!(decoder.feed(b"ignored\r\nmini-ui ").unwrap().is_none());
            let error = decoder
                .feed(format!("{message}\r\n").as_bytes())
                .unwrap_err();
            assert!(error.to_string().contains("crashed"));
            assert!(!error.to_string().contains(message));
        }
    }

    #[test]
    fn passive_capture_times_out_without_echoing_or_accepting_partial_records() {
        use serialport::SerialPort;
        use std::io::Read;
        let (mut host, mut peer) = serialport::TTYPort::pair().unwrap();
        let line = format!("P4W1:{}", "A".repeat(54));
        peer.write_all(line.as_bytes()).unwrap();
        let error = receive(&mut host, Duration::from_millis(20)).unwrap_err();
        assert!(error.to_string().contains("等待超时"));
        assert!(!error.to_string().contains("P4W1:"));
        peer.set_timeout(Duration::from_millis(20)).unwrap();
        assert_eq!(
            peer.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        peer.write_all(format!("log\r\n{line}\r\n").as_bytes())
            .unwrap();
        assert_eq!(
            receive(&mut host, Duration::from_secs(1)).unwrap().record(),
            line.as_bytes()
        );
    }
}
