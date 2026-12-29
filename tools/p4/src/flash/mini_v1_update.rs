//! Only overwrite whole application sectors covered by a verified Mini backup.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use espflash::{flasher::Flasher, image_format::Segment};
use md5::{Digest, Md5};
use miette::{Context, IntoDiagnostic, Result, ensure};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::{FACTORY, FACTORY_SIZE};
use crate::flash::{Progress, write_app};

const SECTOR: usize = 4096;
const FACTORY_END: u32 = FACTORY + FACTORY_SIZE;
const WINDOW: u32 = 16 * 1024 * 1024;
const CAPACITY: u32 = 32 * 1024 * 1024;

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("writing to String");
    }
    hex
}

fn md5(bytes: &[u8]) -> u128 {
    u128::from_be_bytes(Md5::digest(bytes).into())
}

// Only carry settings from the last verified installation. The full backup
// and surrounding partitions are still checked by prepare/check_preserved.
#[cfg(unix)]
pub(super) fn verify_receipt(binding: &Path, serial: &str, current: u128) -> Result<()> {
    let name = format!("mini-{}", serial.replace(':', ""));
    let receipt = fs::read_to_string(binding.with_file_name(format!("{name}-factory.md5")))
        .into_diagnostic()
        .wrap_err("keeping local settings requires a previous verified Mini installation")?;
    let sha = fs::read_to_string(
        binding
            .with_file_name(format!("{name}-original"))
            .join("flash.sha256"),
    )
    .into_diagnostic()?;
    let mut parts = receipt.split_ascii_whitespace();
    let backup = parts.next();
    let digest = parts.next();
    let len = parts.next().and_then(|s| s.parse::<usize>().ok());
    ensure!(
        backup.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && backup == sha.split_ascii_whitespace().next()
            && digest == Some(format!("{current:032x}").as_str())
            && len.is_some_and(|n| n > 0 && n <= FACTORY_SIZE as usize && n.is_multiple_of(SECTOR))
            && parts.next().is_none(),
        "cannot keep local settings: factory image or backup does not match the last verified Mini installation"
    );
    Ok(())
}

pub(super) struct Update {
    data: Zeroizing<Vec<u8>>,
    written_len: usize,
    already_installed: bool,
    factory: u128,
    preserved: [(u32, u32, u128); 3],
    receipt: PathBuf,
    backup_sha: String,
}

impl Update {
    pub(super) fn prepare(
        app: &Segment<'_>,
        binding: &Path,
        serial: &str,
        current: u128,
    ) -> Result<Self> {
        // serial has already been matched to the ROM MAC. Keep the last verified
        // factory digest outside the immutable dump so a new build can replace it.
        let name = format!("mini-{}", serial.replace(':', ""));
        let dir = binding.with_file_name(format!("{name}-original"));
        let receipt = binding.with_file_name(format!("{name}-factory.md5"));
        let sha = fs::read_to_string(dir.join("flash.sha256"))
            .into_diagnostic()
            .wrap_err_with(|| {
                format!("need a verified backup in {} before writing", dir.display())
            })?;
        let mut backup = fs::read(dir.join("flash.bin")).into_diagnostic()?;
        let backup_sha = sha256(&backup);
        ensure!(
            backup.len() == CAPACITY as usize
                && sha.split_ascii_whitespace().next() == Some(&backup_sha),
            "invalid Mini backup size or SHA-256: {}",
            dir.display()
        );
        let preserved =
            [(0, FACTORY), (FACTORY_END, WINDOW), (WINDOW, CAPACITY)].map(|(start, end)| {
                (
                    start,
                    end - start,
                    md5(&backup[start as usize..end as usize]),
                )
            });
        let factory_slice = &mut backup[FACTORY as usize..FACTORY_END as usize];
        let original = md5(factory_slice);
        let written_len = app.data().len().next_multiple_of(SECTOR);
        ensure!(
            app.addr == FACTORY && written_len != 0 && written_len <= factory_slice.len(),
            "Mini update would exceed the factory partition"
        );
        let mut restore_to = written_len;
        let last = match fs::read_to_string(&receipt) {
            Ok(value) => Some(value),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err).into_diagnostic(),
        };
        let mut expected_factory = Zeroizing::new(factory_slice.to_vec());
        expected_factory[..app.data().len()].copy_from_slice(app.data());
        expected_factory[app.data().len()..written_len].fill(0xff);
        let factory = md5(&expected_factory);
        if current != original && current != factory {
            let mut parts = last.as_deref().unwrap_or("").split_ascii_whitespace();
            let rec_sha = parts.next();
            let rec_md5 = parts.next();
            let rec_len = parts.next().and_then(|s| s.parse::<usize>().ok());
            ensure!(
                rec_sha == Some(backup_sha.as_str())
                    && rec_md5 == Some(format!("{current:032x}").as_str()),
                "unknown factory contents; expected the backup, this image or the last verified Mini update"
            );
            if let Some(prev_len) = rec_len
                && prev_len > written_len
                && prev_len <= factory_slice.len()
            {
                restore_to = prev_len;
            }
        }
        // Include original sectors beyond a smaller replacement image. Allocate
        // once so that a resize cannot leave a copy of an installation behind.
        let data = Zeroizing::new(expected_factory[..restore_to].to_vec());
        Ok(Self {
            data,
            written_len,
            already_installed: current == factory,
            factory,
            preserved,
            receipt,
            backup_sha,
        })
    }

    pub(super) fn check_preserved(
        &self,
        mut checksum: impl FnMut(u32, u32) -> Result<u128>,
    ) -> Result<()> {
        for (start, size, digest) in self.preserved {
            let actual = checksum(start, size)?;
            ensure!(
                actual == digest,
                "Mini Flash differs from backup at {start:#x}..{:#x}: expected {digest:032x}, got {actual:032x}",
                start + size
            );
        }
        Ok(())
    }

    pub(super) fn write(self, device: &mut Flasher, progress: &mut Progress) -> Result<()> {
        // Preflight has checked the entire factory partition, all preserved
        // regions and the connected MAC. Recover an interrupted receipt without
        // a second erase/write cycle when the image is already identical.
        if self.already_installed {
            progress.log(format_args!(
                "factory MD5 {:032x} verified; other Flash regions unchanged; skipping write",
                self.factory
            ));
            return self.record();
        }
        progress.log(format_args!(
            "backup matched; rev1 RAM stub update limited to {FACTORY:#x}..{:#x}",
            FACTORY as usize + self.data.len()
        ));
        // espflash verifies exactly the supplied length, including the final
        // sector's 0xff padding. Check the rest against the original dump too.
        write_app(
            device.connection(),
            Segment::new(FACTORY, &self.data),
            true,
            progress,
        )?;
        let actual = device.checksum_md5(FACTORY, FACTORY_SIZE)?;
        ensure!(
            actual == self.factory,
            "Mini factory readback mismatch: {actual:032x}"
        );
        self.check_preserved(|addr, size| Ok(device.checksum_md5(addr, size)?))?;
        progress.log(format_args!(
            "factory MD5 {actual:032x} verified; other Flash regions unchanged"
        ));
        self.record()
    }

    fn record(self) -> Result<()> {
        fs::write(
            self.receipt,
            format!(
                "{} {:032x} {}\n",
                self.backup_sha, self.factory, self.written_len
            ),
        )
        .into_diagnostic()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;

    const SERIAL: &str = "AA:BB:CC:DD:EE:FF";
    const APP_LEN: usize = 65_616;
    const PADDED: usize = 69_632;

    fn app() -> Vec<u8> {
        (0..APP_LEN).map(|i| (i % 251) as u8).collect()
    }

    fn name() -> String {
        format!("mini-{}", SERIAL.replace(':', ""))
    }

    fn rejected(result: Result<Update>) -> String {
        match result {
            Ok(_) => panic!("expected Mini update to be rejected"),
            Err(err) => err.to_string(),
        }
    }

    struct Fixture {
        root: PathBuf,
        binding: PathBuf,
        backup_dir: PathBuf,
        backup: Vec<u8>,
        sha: String,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "p4-mini-update-{}-{}-{nonce}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let binding = root.join("binding.toml");
            let backup_dir = root.join(format!("{}-original", name()));
            fs::create_dir_all(&backup_dir).unwrap();
            let mut backup = vec![0u8; CAPACITY as usize];
            backup[..FACTORY as usize].fill(0x11);
            backup[FACTORY as usize..FACTORY_END as usize].fill(0x22);
            backup[FACTORY as usize + PADDED..FACTORY_END as usize].fill(0x33);
            backup[WINDOW as usize..].fill(0x44);
            let sha = sha256(&backup);
            fs::write(backup_dir.join("flash.bin"), &backup).unwrap();
            fs::write(
                backup_dir.join("flash.sha256"),
                format!("{sha}  flash.bin\n"),
            )
            .unwrap();
            Self {
                root,
                binding,
                backup_dir,
                backup,
                sha,
            }
        }

        fn prepare(&self, app: &Segment<'_>, current: u128) -> Result<Update> {
            Update::prepare(app, &self.binding, SERIAL, current)
        }

        fn receipt(&self) -> PathBuf {
            self.binding
                .with_file_name(format!("{}-factory.md5", name()))
        }

        fn write_receipt(&self, contents: &str) {
            fs::write(self.receipt(), contents).unwrap();
        }

        fn original(&self) -> u128 {
            md5(&self.backup[FACTORY as usize..FACTORY_END as usize])
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    #[cfg(unix)]
    fn keeping_wifi_requires_the_same_installation_and_backup() {
        let fx = Fixture::new();
        let current = fx.original();
        let valid = || verify_receipt(&fx.binding, SERIAL, current).is_ok();
        assert!(!valid());
        fx.write_receipt(&format!("{} {current:032x} 4096", fx.sha));
        assert!(valid());
        assert!(verify_receipt(&fx.binding, SERIAL, current ^ 1).is_err());
        for size in ["0", "4097", "33554432", "bad", "4096 extra"] {
            fx.write_receipt(&format!("{} {current:032x} {size}", fx.sha));
            assert!(!valid());
        }
        fx.write_receipt(&format!("{} {current:032x} 4096", "0".repeat(64)));
        assert!(!valid());
    }

    #[test]
    fn prepare_pads_app_and_keeps_factory_tail() {
        let fx = Fixture::new();
        let raw = app();
        assert_eq!(raw.len(), APP_LEN);
        assert_eq!(raw.len().next_multiple_of(SECTOR), PADDED);
        let app = Segment::new(FACTORY, &raw);
        let update = fx.prepare(&app, fx.original()).unwrap();
        assert_eq!(update.receipt, fx.receipt());
        assert_eq!(update.backup_sha, fx.sha);
        assert_eq!(update.data.len(), PADDED);
        assert_eq!(&update.data[..APP_LEN], &raw[..]);
        assert!(update.data[APP_LEN..].iter().all(|&byte| byte == 0xff));
        let mut factory = fx.backup[FACTORY as usize..FACTORY_END as usize].to_vec();
        factory[..PADDED].copy_from_slice(&update.data);
        assert_eq!(factory[PADDED], 0x33);
        assert_eq!(
            &factory[PADDED..],
            &fx.backup[FACTORY as usize + PADDED..FACTORY_END as usize]
        );
        let expected = md5(&factory);
        assert_eq!(update.factory, expected);
        factory[PADDED] ^= 0xff;
        assert_ne!(update.factory, md5(&factory));
    }

    #[test]
    fn check_preserved_queries_exact_regions_and_stops_at_first_failure() {
        let fx = Fixture::new();
        let raw = app();
        let app = Segment::new(FACTORY, &raw);
        let update = fx.prepare(&app, fx.original()).unwrap();
        let mut queries = Vec::new();
        update
            .check_preserved(|addr, size| {
                queries.push((addr, size));
                Ok(match (addr, size) {
                    (0, FACTORY) => md5(&fx.backup[..FACTORY as usize]),
                    (FACTORY_END, 0xf_0000) => {
                        md5(&fx.backup[FACTORY_END as usize..WINDOW as usize])
                    }
                    (WINDOW, size) if size == CAPACITY - WINDOW => {
                        md5(&fx.backup[WINDOW as usize..CAPACITY as usize])
                    }
                    _ => return Err(miette::miette!("unexpected query {addr:#x}/{size:#x}")),
                })
            })
            .unwrap();
        assert_eq!(
            queries,
            [
                (0, FACTORY),
                (FACTORY_END, 0xf_0000),
                (WINDOW, CAPACITY - WINDOW)
            ]
        );
        // The early P4 ROM wraps high Flash addresses back to the low window.
        let err = update
            .check_preserved(|addr, size| {
                let start = (addr % WINDOW) as usize;
                Ok(md5(&fx.backup[start..start + size as usize]))
            })
            .unwrap_err();
        assert!(err.to_string().contains("0x1000000..0x2000000"));
        let mut calls = Vec::new();
        let err = update
            .check_preserved(|addr, size| {
                calls.push((addr, size));
                Ok(md5(b"wrong"))
            })
            .unwrap_err();
        assert_eq!(calls, [(0, FACTORY)]);
        assert!(err.to_string().contains("Mini Flash differs from backup"));
        calls.clear();
        let err = update
            .check_preserved(|addr, size| {
                calls.push((addr, size));
                Err(miette::miette!("read failed"))
            })
            .unwrap_err();
        assert_eq!(calls, [(0, FACTORY)]);
        assert!(err.to_string().contains("read failed"));
    }

    #[test]
    fn prepare_accepts_original_same_image_and_matching_receipt() {
        let fx = Fixture::new();
        let raw = app();
        let app = Segment::new(FACTORY, &raw);
        let original = fx.original();
        assert!(!fx.receipt().exists());
        let update = fx.prepare(&app, original).unwrap();
        let same = update.factory;
        assert_ne!(same, original);
        assert!(!update.already_installed);
        assert!(fx.prepare(&app, same).unwrap().already_installed);
        let unknown = 0x1234_5678_9abc_def0_fedc_ba98_7654_3210u128;
        let err = rejected(fx.prepare(&app, unknown));
        assert!(err.contains("unknown factory contents"));
        fx.write_receipt(&format!("{} {unknown:032x}\n", "0".repeat(64)));
        assert!(fx.prepare(&app, unknown).is_err());
        fx.write_receipt(&format!("{} {:032x}\n", fx.sha, unknown ^ 1));
        assert!(fx.prepare(&app, unknown).is_err());
        fx.write_receipt(&format!("{} {unknown:032x}\n", fx.sha));
        fx.prepare(&app, unknown).unwrap();
    }

    #[test]
    fn prepare_rejects_bad_backup_and_wrong_address() {
        let fx = Fixture::new();
        let raw = app();
        let original = fx.original();
        for addr in [FACTORY - SECTOR as u32, FACTORY + SECTOR as u32] {
            let app = Segment::new(addr, &raw);
            let err = rejected(fx.prepare(&app, original));
            assert!(err.contains("factory partition"));
        }
        let app = Segment::new(FACTORY, &raw);
        fs::write(
            fx.backup_dir.join("flash.sha256"),
            format!("{} flash.bin\n", "0".repeat(64)),
        )
        .unwrap();
        let err = rejected(fx.prepare(&app, original));
        assert!(err.contains("invalid Mini backup"));
        fs::write(
            fx.backup_dir.join("flash.sha256"),
            format!("{} flash.bin\n", fx.sha),
        )
        .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(fx.backup_dir.join("flash.bin"))
            .unwrap()
            .set_len(CAPACITY as u64 - 1)
            .unwrap();
        let err = rejected(fx.prepare(&app, original));
        assert!(err.contains("invalid Mini backup"));
    }
}
