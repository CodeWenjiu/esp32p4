use super::*;
use sha2::{Digest, Sha256};

// Independent ELF32/RISC-V fixture mirroring firmware/spotpear-mini/mini.x.
const PH: usize = 52;
const SH: usize = PH + 4 * 32;
const STRINGS: usize = SH + 7 * 40;
const APP_DESC: usize = STRINGS + 60;
const ENTRY: usize = APP_DESC + 256;
const TEXT: usize = ENTRY + 12;
const DATA: usize = TEXT + 16;
const LEN: usize = DATA + 4;
const NAMES: &[u8] = b"\0.flash.appdesc\0.p4.v1_3.entry\0.text\0.data\0.bss\0.shstrtab\0";
const ENTRY_BYTES: [u8; 12] = [
    0x13, 0x05, 0x10, 0x00, 0x17, 0x03, 0xf0, 0x0f, 0x67, 0x00, 0x03, 0xfe,
];
const TEXT_BYTES: [u8; 16] = [
    0x13, 0x05, 0x00, 0x00, 0x73, 0x70, 0x04, 0x30, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
];
const DATA_BYTES: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn build() -> Vec<u8> {
    let mut elf = vec![0; LEN];
    elf[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    for (at, v) in [
        (16, 2u16),
        (18, 243),
        (40, 52),
        (42, 32),
        (44, 4),
        (46, 40),
        (48, 7),
        (50, 6),
    ] {
        elf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    word(&mut elf, 20, 1);
    word(&mut elf, 24, 0x4001_0020);
    word(&mut elf, 28, PH as u32);
    word(&mut elf, 32, SH as u32);

    let loads = [
        [1, APP_DESC, 0x4000_0020, 0x4000_0020, 256, 256, 4, 4],
        [1, ENTRY, 0x4001_0020, 0x4001_0020, 12, 12, 5, 4],
        [1, TEXT, 0x4ff1_0000, 0x4ff1_0000, 16, 16, 5, 4],
        [1, DATA, 0x4ff1_0010, 0x4ff1_0010, 4, 12, 6, 4],
    ];
    for (i, load) in loads.into_iter().enumerate() {
        let at = PH + i * 32;
        let load = load.map(|v| v as u32);
        elf[at..at + 32].copy_from_slice(load.map(u32::to_le_bytes).as_flattened());
    }

    let sections = [
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        [1, 1, 2, 0x4000_0020, APP_DESC as u32, 256, 0, 0, 4, 0],
        [16, 1, 6, 0x4001_0020, ENTRY as u32, 12, 0, 0, 4, 0],
        [31, 1, 6, 0x4ff1_0000, TEXT as u32, 16, 0, 0, 4, 0],
        [37, 1, 3, 0x4ff1_0010, DATA as u32, 4, 0, 0, 4, 0],
        [43, 8, 3, 0x4ff1_0014, LEN as u32, 8, 0, 0, 4, 0],
        [48, 3, 0, 0, STRINGS as u32, NAMES.len() as u32, 0, 0, 1, 0],
    ];
    for (i, section) in sections.into_iter().enumerate() {
        let at = SH + i * 40;
        elf[at..at + 40].copy_from_slice(section.map(u32::to_le_bytes).as_flattened());
    }
    elf[STRINGS..STRINGS + NAMES.len()].copy_from_slice(NAMES);

    let mut desc = [0; 256];
    desc[..4].copy_from_slice(&0xabcd_5432u32.to_le_bytes());
    desc[16..21].copy_from_slice(b"0.1.0");
    desc[48..64].copy_from_slice(b"spotpear-mini-v1");
    desc[178..180].copy_from_slice(&u16::MAX.to_le_bytes());
    desc[180] = 16;
    elf[APP_DESC..ENTRY].copy_from_slice(&desc);
    elf[ENTRY..TEXT].copy_from_slice(&ENTRY_BYTES);
    elf[TEXT..DATA].copy_from_slice(&TEXT_BYTES);
    elf[DATA..].copy_from_slice(&DATA_BYTES);
    elf
}

fn with_edit(at: usize, value: u32) -> Vec<u8> {
    let mut elf = build();
    word(&mut elf, at, value);
    elf
}

fn from_byte(at: usize, value: u8) -> Vec<u8> {
    let mut elf = build();
    elf[at] = value;
    elf
}

fn packed_segments(app: &[u8]) -> Vec<(u32, u32, &[u8])> {
    let mut at = 24;
    let mut segments = Vec::new();
    for _ in 0..app[1] {
        let addr = u32::from_le_bytes(app[at..at + 4].try_into().unwrap());
        let len = u32::from_le_bytes(app[at + 4..at + 8].try_into().unwrap()) as usize;
        segments.push((addr, at as u32 + 8, &app[at + 8..at + 8 + len]));
        at += 8 + len;
    }
    assert!(at < app.len());
    segments
}

#[test]
fn accepts_mini_v1_and_extracts_ram() {
    let elf = build();

    let output = image(&elf).unwrap().unwrap();
    assert_eq!(output.app.addr, 0x10000);
    assert_eq!(output.app.size(), 0x10050);
    let ram = output.ram.as_deref().expect("mini-v1 SRAM image");
    assert_eq!(ram, [&TEXT_BYTES[..], &DATA_BYTES[..]].concat());

    let app = output.app.data();
    assert_eq!(&app[..4], &[0xe9, 4, 2, 0x40]);
    assert_eq!(&app[4..8], &0x4001_0020u32.to_le_bytes());
    assert_eq!(&app[15..19], &[103, 0, 103, 0]);

    let segments = packed_segments(app);
    assert_eq!(segments.len(), 4);
    assert_eq!((segments[0].0, segments[0].2.len()), (DESC, 256));
    assert_eq!(&segments[0].2[..4], &0xabcd_5432u32.to_le_bytes());
    assert_eq!(segments[0].2[180], 16);
    assert_eq!(segments[1].0, BASE);
    assert_eq!(segments[1].2, ram);
    assert_eq!(segments[2].0, 0);
    assert!(segments[2].2.iter().all(|&b| b == 0));
    assert_eq!(segments[3].2, &ENTRY_BYTES[..]);

    // ESP32-P4 shares the 0x4000_0000..0x4400_0000 Flash window between D and I.
    let mapped: Vec<_> = segments
        .iter()
        .map(|&(addr, at, _)| (addr, at))
        .filter(|(addr, _)| (0x4000_0000..0x4400_0000).contains(addr))
        .collect();
    assert_eq!(mapped, [(0x4000_0020, 0x20), (0x4001_0020, 0x10020)]);
    for (addr, at) in mapped {
        assert_eq!((output.app.addr + at) % 0x10000, addr % 0x10000);
    }

    let (body, digest) = app.split_at(app.len() - 32);
    assert_eq!(digest, Sha256::digest(body).as_slice());
}

#[test]
fn mini_ui_is_flash_only_and_requires_its_own_descriptor() {
    let mut elf = build();
    let marker = STRINGS + 16;
    elf[marker..marker + UI_MARKER.len()].copy_from_slice(UI_MARKER);
    elf[marker + UI_MARKER.len()] = 0;
    assert!(image(&elf).is_err());
    elf[APP_DESC + 48..APP_DESC + 64].copy_from_slice(b"spotpear-mini-ui");
    let output = image(&elf).unwrap().unwrap();
    assert!(output.ram.is_none());
    assert_eq!(output.app.addr, FACTORY);
    assert_eq!(&output.app.data()[15..19], &[103, 0, 103, 0]);
}

#[test]
fn rejects_corrupted_app_checksum_tail_and_segment_header() {
    let elf = build();
    let output = image(&elf).unwrap().unwrap();
    let app = output.app.data();
    let desc = &app[32..32 + 256];
    let ram = output.ram.as_deref().expect("mini-v1 SRAM image");
    for (at, rehash, what) in [
        (app.len() - 33, true, "checksum"),
        (app.len() - 1, false, "SHA-256"),
        (3, true, "Flash configuration"),
        (15, true, "minimum revision"),
        (17, true, "maximum revision"),
        (24, true, "segment header"),
    ] {
        let mut bad = app.to_vec();
        bad[at] ^= 1;
        if rehash {
            let (body, digest) = bad.split_at_mut(app.len() - 32);
            digest.copy_from_slice(&Sha256::digest(body));
        }
        assert!(
            validate(&bad, desc, ram, &ENTRY_BYTES[..]).is_err(),
            "accepted corrupted {what}"
        );
    }
}

#[test]
fn ignores_elfs_without_the_v1_3_marker() {
    let mut elf = build();
    elf[STRINGS + 17] = b'x';
    assert!(image(&elf).unwrap().is_none());
}

#[test]
fn rejects_bad_entry_segments_and_app_desc() {
    assert!(image(&with_edit(24, 0x4001_0024)).is_err());
    for i in 0..4 {
        let at = PH + i * 32;
        let mut elf = build();
        let paddr = u32::from_le_bytes(elf[at + 12..at + 16].try_into().unwrap()) ^ 4;
        word(&mut elf, at + 12, paddr);
        assert!(
            image(&elf).is_err(),
            "accepted wrong p_paddr for segment {i}"
        );
        assert!(
            image(&with_edit(at + 24, 7)).is_err(),
            "accepted wrong p_flags for segment {i}"
        );
    }
    assert!(
        image(&with_edit(APP_DESC, 0)).is_err(),
        "accepted wrong app descriptor magic"
    );
    assert!(
        image(&from_byte(APP_DESC + 180, 15)).is_err(),
        "accepted wrong MMU page size"
    );
}

#[test]
fn rejects_flash_and_ram_flag_edits() {
    for (at, what) in [
        (PH + 24, "appdesc segment flags"),
        (PH + 32 + 24, "Flash entry segment flags"),
        (PH + 2 * 32 + 24, "RAM text segment flags"),
        (PH + 3 * 32 + 24, "RAM data segment flags"),
        (SH + 40 + 8, "appdesc section flags"),
        (SH + 2 * 40 + 8, "Flash entry section flags"),
    ] {
        let elf = build();
        let value = elf[at] ^ 1;
        assert!(
            image(&from_byte(at, value)).is_err(),
            "accepted {what} edit at {at}"
        );
    }
}

#[test]
fn rejects_changed_entry_offsets_and_interrupt_mask() {
    for (at, what) in [
        (ENTRY + 7, "Flash jump high offset"),
        (ENTRY + 11, "Flash jump low offset"),
        (TEXT + 4, "RAM common entry interrupt mask"),
    ] {
        let elf = build();
        let value = elf[at] ^ 1;
        assert!(
            image(&from_byte(at, value)).is_err(),
            "accepted {what} edit at {at}"
        );
    }
}

#[test]
fn rejects_wrong_text_data_and_bss_section_flags() {
    let text = SH + 3 * 40 + 8;
    let data = SH + 4 * 40 + 8;
    let bss = SH + 5 * 40 + 8;
    for (at, value, what) in [
        (text, 7, ".text writable"),
        (data, 2, ".data nonempty missing SHF_WRITE"),
        (bss, 1, ".bss missing SHF_ALLOC"),
        (bss, 2, ".bss missing SHF_WRITE"),
        (bss, 7, ".bss executable"),
    ] {
        assert!(
            image(&from_byte(at, value)).is_err(),
            "accepted {what} edit at {at}"
        );
    }
}

#[test]
fn rejects_oversized_bss_and_truncated_elf() {
    let bss = MAX_PAYLOAD + 1;
    let mut elf = build();
    word(&mut elf, SH + 5 * 40 + 20, bss);
    word(&mut elf, PH + 3 * 32 + 20, 4 + bss);
    assert!(image(&elf).is_err(), "accepted BSS beyond MAX_PAYLOAD");
    let elf = build();
    for cut in [0, PH, SH, STRINGS - 1, APP_DESC, DATA, elf.len() - 1] {
        assert!(
            image(&elf[..cut]).is_err(),
            "accepted ELF truncated to {cut}"
        );
    }
}

const BOOTLOADER_MD5: u128 = 0xe1d7370a_4eb42d08_00f7fe48_9fae40fa;
const PARTITION_TABLE_MD5: u128 = 0x4a3fd6d4_4b5af604_bf3a4aa5_88ffbc7e;
const FACTORY_MD5: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
const REGION_MD5S: [u128; 3] = [BOOTLOADER_MD5, PARTITION_TABLE_MD5, FACTORY_MD5];

fn mini_info() -> DeviceInfo {
    DeviceInfo {
        chip: Chip::Esp32p4,
        revision: Some((1, 3)),
        crystal_frequency: XtalFrequency::_40Mhz,
        flash_size: FlashSize::_32Mb,
        features: Vec::new(),
        mac_address: Some("AA:BB:CC:DD:EE:FF".into()),
    }
}

fn edited(edit: impl FnOnce(&mut DeviceInfo)) -> DeviceInfo {
    let mut info = mini_info();
    edit(&mut info);
    info
}

#[test]
fn check_mini_requires_identity_and_matches_mac_case_insensitively() {
    let info = mini_info();
    for serial in ["aa:bb:cc:dd:ee:ff", "Aa:Bb:Cc:Dd:Ee:Ff"] {
        assert!(check_mini(&info, serial).is_ok());
    }
    for (what, info) in [
        ("chip", edited(|info| info.chip = Chip::Esp32s3)),
        ("revision", edited(|info| info.revision = Some((1, 2)))),
        ("missing revision", edited(|info| info.revision = None)),
        (
            "flash size",
            edited(|info| info.flash_size = FlashSize::_16Mb),
        ),
        (
            "crystal",
            edited(|info| info.crystal_frequency = XtalFrequency::_26Mhz),
        ),
        ("missing MAC", edited(|info| info.mac_address = None)),
        (
            "other MAC",
            edited(|info| info.mac_address = Some("00:11:22:33:44:55".into())),
        ),
    ] {
        assert!(
            check_mini(&info, "aa:bb:cc:dd:ee:ff").is_err(),
            "accepted {what}"
        );
    }
}

#[test]
fn probe_layout_verifies_original_regions_and_returns_factory_md5() {
    let mut calls = Vec::new();
    let factory = probe_layout(|addr, size| {
        calls.push((addr, size));
        Ok(match addr {
            0x2000 => BOOTLOADER_MD5,
            0x8000 => PARTITION_TABLE_MD5,
            0x1_0000 => FACTORY_MD5,
            _ => panic!("unexpected region at {addr:#x}"),
        })
    })
    .unwrap();
    assert_eq!(factory, FACTORY_MD5);
    assert_eq!(
        calls,
        [(0x2000, 0x6000), (0x8000, 0x1000), (0x1_0000, 0xf0_0000)]
    );
}

#[test]
fn probe_layout_stops_at_first_bad_region_or_transport_error() {
    for transport in [false, true] {
        let failures = if transport { 3 } else { 2 };
        for fail_at in 0..failures {
            let mut calls = 0;
            let result = probe_layout(|_, _| {
                let index = calls;
                calls += 1;
                if index == fail_at {
                    return if transport {
                        Err(miette::miette!("transport failure"))
                    } else {
                        Ok(0)
                    };
                }
                Ok(REGION_MD5S[index])
            });
            assert!(
                result.is_err(),
                "accepted bad region at call {fail_at} (transport={transport})"
            );
            assert_eq!(
                calls,
                fail_at + 1,
                "continued after failure at call {fail_at} (transport={transport})"
            );
        }
    }
}

fn pack_mini_app(desc: &[u8], ram: &[u8], entry: &[u8]) -> Vec<u8> {
    let gap = PAGE + 0x20 - (32 + desc.len()) - 16;
    let (first, rest) = ram.split_at(ram.len().min(gap));
    let count = if first.len() == gap && rest.is_empty() {
        3
    } else {
        4
    };
    let mut app = vec![0; 24];
    app[..4].copy_from_slice(&[0xe9, count, 2, 0x40]);
    app[4..8].copy_from_slice(&super::ENTRY.to_le_bytes());
    app[12..14].copy_from_slice(&Chip::Esp32p4.id().to_le_bytes());
    app[15..17].copy_from_slice(&REV.to_le_bytes());
    app[17..19].copy_from_slice(&REV.to_le_bytes());
    app[23] = 1;
    let mut xor = 0xef;
    for (addr, payload) in [
        (DESC, desc),
        (BASE, first),
        (super::ENTRY, entry),
        (BASE + first.len() as u32, rest),
    ] {
        if payload.is_empty() {
            continue;
        }
        app.extend_from_slice(&addr.to_le_bytes());
        app.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        app.extend_from_slice(payload);
        xor = payload.iter().fold(xor, |sum, &byte| sum ^ byte);
    }
    let end = (app.len() + 1).next_multiple_of(16);
    app.resize(end, 0);
    app[end - 1] = xor;
    let digest = Sha256::digest(&app);
    app.extend_from_slice(&digest);
    app
}

fn reseal_mini_app(app: &mut [u8]) {
    let mut xor = 0xef;
    let mut at = 24;
    for _ in 0..app[1] {
        let len = u32::from_le_bytes(app[at + 4..at + 8].try_into().unwrap()) as usize;
        xor = app[at + 8..at + 8 + len]
            .iter()
            .fold(xor, |sum, &byte| sum ^ byte);
        at += 8 + len;
    }
    let end = (at + 1).next_multiple_of(16);
    assert_eq!(app.len(), end + 32);
    app[at..end - 1].fill(0);
    app[end - 1] = xor;
    let digest = Sha256::digest(&app[..end]);
    app[end..].copy_from_slice(&digest);
}

#[test]
fn validates_synthetic_70_kib_ram_with_espflash_split_segments() {
    let desc: Vec<u8> = (0..256usize).map(|i| (i * 3 + 0x40) as u8).collect();
    let ram: Vec<u8> = (0..70usize * 1024)
        .map(|i| (i * 5 + i / 257) as u8)
        .collect();
    let entry = ENTRY_BYTES;
    let gap = PAGE + 0x20 - (32 + desc.len()) - 16;
    assert_eq!(gap, 65264);

    let app = pack_mini_app(&desc, &ram, &entry);
    validate(&app, &desc, &ram, &entry).unwrap();

    let (addrs, offsets, lens): (Vec<_>, Vec<_>, Vec<_>) = {
        let segments = packed_segments(&app);
        (
            segments.iter().map(|s| s.0).collect(),
            segments.iter().map(|s| s.1 as usize).collect(),
            segments.iter().map(|s| s.2.len()).collect(),
        )
    };
    assert_eq!(addrs, [DESC, BASE, super::ENTRY, BASE + gap as u32]);
    assert_eq!(lens, [desc.len(), gap, entry.len(), ram.len() - gap]);

    for (index, what) in [
        (0, "app descriptor"),
        (1, "SRAM first segment"),
        (2, "Flash entry"),
        (3, "SRAM second segment"),
    ] {
        let header = offsets[index] - 8;
        let mut wrong_addr = app.clone();
        let addr = u32::from_le_bytes(wrong_addr[header..header + 4].try_into().unwrap()) ^ 4;
        wrong_addr[header..header + 4].copy_from_slice(&addr.to_le_bytes());
        reseal_mini_app(&mut wrong_addr);
        assert!(
            validate(&wrong_addr, &desc, &ram, &entry).is_err(),
            "accepted wrong address for {what}"
        );

        let mut wrong_content = app.clone();
        wrong_content[offsets[index]] ^= 1;
        reseal_mini_app(&mut wrong_content);
        assert!(
            validate(&wrong_content, &desc, &ram, &entry).is_err(),
            "accepted wrong content for {what}"
        );
    }
}

#[cfg(unix)]
mod local_install {
    use super::*;
    use settings::{course::Credentials, mini};

    fn blank_ui() -> Vec<u8> {
        let mut elf = build();
        elf[APP_DESC + 48..APP_DESC + 64].copy_from_slice(b"spotpear-mini-ui");
        let marker = STRINGS + 16;
        elf[marker..marker + UI_MARKER.len()].copy_from_slice(UI_MARKER);
        elf[marker + UI_MARKER.len()] = 0;
        // Move the section name table, repurpose the BSS header for DROM.
        elf.extend_from_within(STRINGS..STRINGS + NAMES.len());
        elf.extend_from_slice(mini::SECTION);
        elf.push(0);
        word(&mut elf, SH + 6 * 40 + 16, LEN as u32);
        word(
            &mut elf,
            SH + 6 * 40 + 20,
            (NAMES.len() + mini::SECTION.len() + 1) as u32,
        );
        let offset = elf.len().next_multiple_of(4);
        let slot = [
            NAMES.len() as u32,
            1,
            2,
            DESC + 256,
            offset as u32,
            mini::LEN as u32,
            0,
            0,
            1,
            0,
        ];
        elf[SH + 5 * 40..SH + 6 * 40].copy_from_slice(slot.map(u32::to_le_bytes).as_flattened());
        elf.resize(offset + mini::LEN, 0);
        elf
    }

    fn verify_install(elf: &[u8]) {
        let mut output = image(elf).unwrap().unwrap();
        assert!(output.ram.is_none());
        local::check_slot(elf, output.app.data()).unwrap();
        let mac = [0x02, 1, 2, 3, 4, 5];
        let account = Credentials::new("test@example.invalid", "example-only").unwrap();
        let data = mini::seal(mac, &[0x51; 32], b"341", &[0x52; 32], &account).unwrap();
        local::fill(output.app.data_mut(), &data);
        let app = output.app.data();
        assert!(local::check_slot(elf, app).is_err());
        let segments = packed_segments(app);
        let (body, digest) = app.split_at(app.len() - 32);
        assert_eq!(digest, Sha256::digest(body).as_slice());
        let xor = segments
            .iter()
            .flat_map(|(_, _, bytes)| bytes.iter())
            .fold(0xef, |x, b| x ^ b);
        assert_eq!(body.last(), Some(&xor));
        let (addr, offset, drom) = segments[0];
        assert_eq!((addr, offset), (DESC, 32));
        let record = drom[256..256 + mini::LEN].try_into().unwrap();
        let boot = mini::Installation::open(mac, record).unwrap();
        assert_eq!(boot.account().unwrap().input(), account.input());
        assert_eq!(
            *boot.wifi().open(&boot.wifi_key(b"341")).unwrap(),
            [0x52; 32]
        );
        // Packaging must never modify the source build, including on retries.
        let again = image(elf).unwrap().unwrap();
        local::check_slot(elf, again.app.data()).unwrap();
    }

    #[test]
    fn setup_only_personalizes_an_empty_ui_image_in_memory() {
        let mut elf = blank_ui();
        verify_install(&elf);
        let original = image(&elf).unwrap().unwrap().app.data().to_vec();
        assert!(local::check_slot(&build(), &original).is_err());
        assert!(local::check_slot(&elf, &original[..320]).is_err());
        *elf.last_mut().unwrap() = 0xff;
        assert!(local::check_slot(&elf, &original).is_err());
        *elf.last_mut().unwrap() = 0;
        word(&mut elf, SH + 5 * 40 + 12, DESC + 260);
        assert!(local::check_slot(&elf, &original).is_err());
    }

    #[test]
    #[ignore = "set P4_MINI_TEST_ELF to a profile-free release spotpear-mini-ui ELF"]
    fn release_ui_uses_the_same_slot_and_checksum() {
        let path = std::env::var_os("P4_MINI_TEST_ELF").unwrap();
        let elf = std::fs::read(&path).unwrap();
        verify_install(&elf);
        assert!(std::fs::read(path).unwrap() == elf);
    }
}
