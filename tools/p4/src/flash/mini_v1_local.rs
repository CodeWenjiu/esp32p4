//! Personalize only the in-memory ESP image. Keep the ELF and its descriptor
//! hash identical to the workspace build, including on interrupted installs.
use super::{DESC, FACTORY, Image, LocalSetup, Request, Resolved, UI_MARKER, devices::mini_setup};
use espflash::{
    command::{Command, CommandResponseValue, CommandType},
    connection::Connection,
};
use md5::Md5;
use miette::{IntoDiagnostic, Result, ensure, miette};
use object::{
    LittleEndian, elf,
    read::elf::{ElfFile32, SectionHeader},
};
use settings::mini;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

const DESC_LEN: usize = 256;
// 24-byte image header, first segment header, then the application descriptor.
const START: usize = 32 + DESC_LEN;
const END: usize = START + mini::LEN;

pub(super) fn install(
    mut image: Image<'_>,
    request: &Request,
    port: Option<&str>,
    resolved: &Resolved,
    elf: &[u8],
) -> Result<()> {
    ensure!(
        request.action.updates()
            && request.source.is_workspace_build("spotpear-mini")
            && image.ram.is_none(),
        "expected a workspace Mini UI update"
    );
    check_slot(elf, image.app.data())?;
    let mac = mini_setup::bound_mac()?;
    let replace_account = if request.keep_setup {
        eprintln!(
            "将通过 USB 沿用同一块 Mini 的 Wi-Fi、课程账号和软件密钥。请使用可信电脑和直连 USB。"
        );
        None
    } else if request.keep_wifi {
        Some(mini_setup::prompt_account()?)
    } else {
        let record = mini_setup::prompt(mac)?;
        fill(image.app.data_mut(), &record);
        None
    };
    let result = image.execute_verified(
        request,
        port,
        resolved,
        Some(LocalSetup {
            mac,
            replace_account,
        }),
    );
    image.app.data_mut().zeroize();
    result
}

// Same-board upgrade only. Read exactly the existing configuration slot
// through the verified RAM stub. Never request a dump or write it to disk.
pub(super) fn reuse_setup(
    connection: &mut Connection,
    app: &mut [u8],
    mac: [u8; 6],
    account: Option<&settings::course::Credentials>,
) -> Result<()> {
    fn packet(connection: &mut Connection) -> Result<Zeroizing<Vec<u8>>> {
        let Some(CommandResponseValue::Vector(bytes)) =
            connection.read_flash_response()?.map(|p| p.value)
        else {
            return Err(miette!("missing Mini setup packet"));
        };
        Ok(Zeroizing::new(bytes))
    }
    connection.with_timeout(CommandType::ReadFlash.timeout(), |link| {
        link.command(Command::ReadFlash {
            offset: FACTORY + START as u32,
            size: mini::LEN as u32,
            block_size: 0x400,
            max_in_flight: 1,
        })
    })?;
    let slot = packet(connection)?;
    ensure!(slot.len() == mini::LEN, "incomplete Mini setup packet");
    connection.write_raw(mini::LEN as u32)?;
    let digest = packet(connection)?;
    apply_slot(app, mac, account, &slot, &digest)
}

fn apply_slot(
    app: &mut [u8],
    mac: [u8; 6],
    account: Option<&settings::course::Credentials>,
    slot: &[u8],
    digest: &[u8],
) -> Result<()> {
    ensure!(
        Md5::digest(slot).as_slice() == digest,
        "Mini setup transfer checksum mismatch"
    );
    let record = slot
        .try_into()
        .map_err(|_| miette!("unexpected Mini setup slot size"))?;
    let installation = mini::Installation::open(mac, record)
        .ok_or_else(|| miette!("no valid local setup for this Mini"))?;
    if let Some(account) = account {
        let updated = installation
            .with_account(account)
            .ok_or_else(|| miette!("could not replace the Mini course account"))?;
        fill(app, &updated);
    } else {
        fill(app, record);
    }
    Ok(())
}

pub(super) fn check_slot(bytes: &[u8], app: &[u8]) -> Result<()> {
    let file = ElfFile32::<LittleEndian>::parse(bytes).into_diagnostic()?;
    let e = file.endian();
    let sections = file.elf_section_table();
    let mut slots = sections
        .iter()
        .filter(|s| sections.section_name(e, s) == Ok(mini::SECTION));
    let slot = slots
        .next()
        .ok_or_else(|| miette!("Mini UI has no local setup section"))?;
    ensure!(
        sections.section_by_name(e, UI_MARKER).is_some()
            && slots.next().is_none()
            && slot.sh_type(e) == elf::SHT_PROGBITS
            && slot.sh_flags(e) & (elf::SHF_ALLOC | elf::SHF_WRITE | elf::SHF_EXECINSTR)
                == elf::SHF_ALLOC
            && slot.sh_addr(e) == DESC + DESC_LEN as u32
            && slot.data(e, bytes).into_diagnostic()? == mini::EMPTY,
        "expected a blank Mini UI setup section without embedded profiles"
    );
    ensure!(
        app.len() >= END + 33
            && app[23] == 1
            && app[24..28] == DESC.to_le_bytes()
            && u32::from_le_bytes(app[28..32].try_into().unwrap()) >= (DESC_LEN + mini::LEN) as u32
            && app[START..END] == mini::EMPTY,
        "expected an empty setup slot in the first DROM segment"
    );
    Ok(())
}

// The validated slot contained all zeroes, so each new byte contributes
// directly to the ESP image XOR. The trailing SHA-256 also covers that XOR.
pub(super) fn fill(app: &mut [u8], record: &[u8; mini::LEN]) {
    let (body, digest) = app.split_at_mut(app.len() - 32);
    body[START..END].copy_from_slice(record);
    let checksum = body.last_mut().unwrap();
    *checksum = record.iter().fold(*checksum, |acc, byte| acc ^ byte);
    digest.copy_from_slice(&Sha256::digest(body));
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::course::Credentials;

    #[test]
    fn preserve_only_an_intact_same_board_record_with_optional_account_change() {
        let mac = [2, 1, 2, 3, 4, 5];
        let old = Credentials::new("old", "fixture").unwrap();
        let new = Credentials::new("new", "fixture").unwrap();
        let record = mini::seal(mac, &[5; 32], b"test", &[7; 32], &old).unwrap();
        let checksum = Md5::digest(&record[..]);
        let mut app = vec![0; END + 33];
        let truncated = &record[1..];
        let mut damaged = *record;
        damaged[mini::LEN - 1] ^= 1;
        for replacement in [None, Some(&new)] {
            assert!(apply_slot(&mut app, mac, replacement, &record[..], &[0; 16]).is_err());
            assert!(apply_slot(&mut app, [0; 6], replacement, &record[..], &checksum).is_err());
            assert!(
                apply_slot(
                    &mut app,
                    mac,
                    replacement,
                    truncated,
                    &Md5::digest(truncated)
                )
                .is_err()
            );
            assert!(
                apply_slot(&mut app, mac, replacement, &damaged, &Md5::digest(damaged)).is_err()
            );
        }
        assert!(app.iter().all(|&b| b == 0));
        let mut preserved = app.clone();
        apply_slot(&mut preserved, mac, None, &record[..], &checksum).unwrap();
        assert!(preserved[START..END] == record[..]);
        let (body, digest) = preserved.split_at(preserved.len() - 32);
        assert_eq!(Sha256::digest(body).as_slice(), digest);
        apply_slot(&mut app, mac, Some(&new), &record[..], &checksum).unwrap();
        let saved = mini::Installation::open(mac, app[START..END].try_into().unwrap()).unwrap();
        assert!(saved.account().unwrap().input() == new.input());
        assert!(*saved.wifi().open(&saved.wifi_key(b"test")).unwrap() == [7; 32]);
        let (body, digest) = app.split_at(app.len() - 32);
        assert_eq!(Sha256::digest(body).as_slice(), digest);
    }
}
