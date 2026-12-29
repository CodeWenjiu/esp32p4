//! Read-only Mini v1.3 provisioning diagnostics. Never read a key data register.
use espflash::target::Chip;
use miette::{Result, ensure};

use super::{mini_profile, read_identity, with_usb_rom};

#[derive(Debug, PartialEq)]
pub(super) struct Status {
    purpose: u8,
    read_protected: bool,
    write_protected: bool,
    data_error: bool,
}

impl Status {
    // ESP-IDF v5.5.4: esp32p4/esp_efuse_table.csv and hw_ver1/soc/efuse_reg.h.
    // Only BLOCK0 configuration and the error summary are permitted here.
    pub(super) fn read(mut read_reg: impl FnMut(u32) -> Result<u32>) -> Result<Self> {
        let base = Chip::Esp32p4.efuse_reg();
        Ok(Self {
            write_protected: read_reg(base + 0x2c)? & (1 << 28) != 0,
            read_protected: read_reg(base + 0x30)? & (1 << 5) != 0,
            purpose: ((read_reg(base + 0x38)? >> 12) & 0xf) as u8,
            data_error: read_reg(base + 0x1c4)? & (1 << 3) != 0,
        })
    }

    fn configured(&self) -> bool {
        self.purpose == 8 && self.read_protected && self.write_protected && !self.data_error
    }

    // Purpose 0 by itself says nothing about the contents of the block.
    // Do not inspect those contents, or switch a protected device to this mode.
    pub(super) fn allows_local_setup(&self) -> bool {
        self.purpose == 0 && !self.read_protected && !self.write_protected && !self.data_error
    }
}

pub(crate) fn run(port: Option<&str>) -> Result<()> {
    let (_, binding) = mini_profile::mini_binding()?;
    with_usb_rom(port, Some(&binding), |rom, _| {
        let (revision, mac) = read_identity(rom)?;
        binding.verify(&mac)?;
        ensure!(revision == (1, 3), "expected a v1.3 Mini, got {revision:?}");
        let status = Status::read(|address| Ok(rom.read_reg(address)?))?;
        println!(
            "Mini v1.3 KEY5: purpose={} (HMAC_UP=8), read_protected={}, write_protected={}, data_error={}",
            status.purpose, status.read_protected, status.write_protected, status.data_error
        );
        if status.configured() {
            println!("保护位与用途符合要求。此检查未运行固件的 HMAC 自检。");
        } else if status.allows_local_setup() {
            println!("KEY5 未配置为设备密钥。可用 --local-setup 在本机录入配置，无需开机解锁。");
            println!("此模式下能读取设备 Flash 的人可以恢复凭据。");
        } else {
            println!("KEY5 的用途、保护位或错误状态不符合要求。无法使用设备密钥或 --local-setup。");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_setup_only_accepts_unprotected_purpose_zero_without_errors() {
        for purpose in 0..=15 {
            for flags in 0..8 {
                let status = Status {
                    purpose,
                    read_protected: flags & 1 != 0,
                    write_protected: flags & 2 != 0,
                    data_error: flags & 4 != 0,
                };
                assert_eq!(status.allows_local_setup(), purpose == 0 && flags == 0);
                assert!(!(status.configured() && status.allows_local_setup()));
            }
        }
    }

    #[test]
    fn only_reads_the_four_status_words_and_requires_all_conditions() {
        let valid = [1 << 28, 1 << 5, 8 << 12, 0];
        for change in [None, Some(0), Some(1), Some(2), Some(3)] {
            let mut words = valid;
            if let Some(i) = change {
                words[i] ^= [1 << 28, 1 << 5, 1 << 12, 1 << 3][i];
            }
            let mut visited = Vec::new();
            let status = Status::read(|address| {
                visited.push(address);
                Ok(words[visited.len() - 1])
            })
            .unwrap();
            assert_eq!(
                visited,
                [0x5012_d02c, 0x5012_d030, 0x5012_d038, 0x5012_d1c4]
            );
            assert_eq!(status.configured(), change.is_none());
        }
    }
}
