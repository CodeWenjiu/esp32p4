use super::{BtSettings, Error, Report, SDIO_REFERENCE, SdioConfig, bt_table, verify};

#[test]
fn config_requires_a_usable_base_and_the_supported_sdio_profile() {
    for base in [0, 1, 0x8000_0001, 0xffff_ffb4, 0xffff_fffc] {
        assert!(SdioConfig::new(base, SDIO_REFERENCE).is_none());
    }
    let uart = BtSettings {
        port: 2,
        ..SDIO_REFERENCE
    };
    assert!(SdioConfig::new(0x8000_0000, uart).is_none());
    let other_power = BtSettings {
        tx_power: 0x6f2f_6f2f,
        ..SDIO_REFERENCE
    };
    assert!(SdioConfig::new(0x8000_0000, other_power).is_none());
}

const ADID: u32 = 0x0010_1568;
const PATCH: u32 = 0x0010_a600;
const EXT0: u32 = 0x4061_d800;
const MODE: u32 = 0x1122_3344;
const PORT: u32 = 0x5566_7788;
const VERSION: &[u8] = b"TEST-U02C";

const TABLE_LEN: usize = 920;
const PINF_DATA: usize = 16 + 24;
const TRAP_DATA: usize = PINF_DATA + 6 * 8 + 24;
const TB4_DATA: usize = TRAP_DATA + 21 * 8 + 24;
const MODE_DATA: usize = TB4_DATA + 25 * 8 + 24;
const POWER_DATA: usize = MODE_DATA + 18 * 8 + 24;
const TAF_DATA: usize = POWER_DATA + 3 * 8 + 24;
const VER_DATA: usize = TAF_DATA + 11 * 8 + 24;

pub(super) fn put_pair(buf: &mut [u8], offset: usize, a: u32, b: u32) {
    buf[offset..offset + 4].copy_from_slice(&a.to_le_bytes());
    buf[offset + 4..offset + 8].copy_from_slice(&b.to_le_bytes());
}

struct Builder {
    buf: [u8; TABLE_LEN],
    pos: usize,
}

impl Builder {
    fn new() -> Self {
        let mut builder = Self {
            buf: [0; TABLE_LEN],
            pos: 0,
        };
        builder.bytes(b"AICBT_PT_TAG\0\0\0\0");
        builder
    }

    fn bytes(&mut self, bytes: &[u8]) {
        let end = self.pos + bytes.len();
        self.buf[self.pos..end].copy_from_slice(bytes);
        self.pos = end;
    }

    fn pair(&mut self, a: u32, b: u32) {
        self.bytes(&a.to_le_bytes());
        self.bytes(&b.to_le_bytes());
    }

    fn section(&mut self, name: &[u8; 16], kind: u32, count: u32) {
        self.bytes(name);
        self.pair(kind, count);
    }

    fn synthetic_pairs(&mut self, base: u32, count: u32) {
        for i in 0..count {
            self.pair(base + i * 4, i);
        }
    }
}

pub(super) fn valid_table() -> [u8; TABLE_LEN] {
    let mut b = Builder::new();
    b.section(b"AICBT_PINF_T\0\0\0\0", 0, 6);
    b.pair(0x0010_efac, ADID);
    b.pair(0x0010_efb0, PATCH);
    b.pair(0x4050_0150, 1);
    b.pair(0x4050_0150, 1);
    b.pair(1, 1);
    b.pair(0, EXT0);
    b.section(b"AICBT_TRAP_T\0\0\0\0", 1, 21);
    b.synthetic_pairs(0x1000, 21);
    b.section(b"AICBT_PATCH_TB4\0", 2, 25);
    b.synthetic_pairs(0x2000, 25);
    b.section(b"AICBT_MODE_T\0\0\0\0", 3, 18);
    b.pair(0x0010_1bac, 0);
    b.pair(0x0010_1bb0, 0);
    b.pair(0x0010_1ba8, 0xff);
    b.pair(0x0010_1b98, MODE);
    b.pair(0x0010_1b90, PORT);
    b.pair(0x0010_1b9c, 921_600);
    b.pair(0x0010_1ba0, 1);
    b.pair(0x0010_1b94, 0);
    b.pair(0x0010_1bb8, 0x6f2f_6f2f);
    b.synthetic_pairs(0x3000, 9);
    b.section(b"AICBT_POWER_ON\0\0", 4, 3);
    b.synthetic_pairs(0x4000, 3);
    b.section(b"AICBT_PATCH_TAF\0", 5, 11);
    b.synthetic_pairs(0x5000, 11);
    b.section(b"AICBT_VER_INFO\0\0", 6, 8);
    b.bytes(VERSION);
    b.pos += 64 - VERSION.len();
    assert_eq!(b.pos, TABLE_LEN);
    b.buf
}

#[test]
fn bt_table_reports_embedded_values() {
    let table = valid_table();
    let report = bt_table(&table).unwrap().report;
    assert_eq!(
        report,
        Report {
            version: "TEST-U02C",
            adid: ADID,
            patch: PATCH,
            ext0: EXT0,
            settings: BtSettings {
                mode: MODE,
                port: PORT,
                uart_baud: 921_600,
                uart_flow_control: 1,
                low_power: 0,
                tx_power: 0x6f2f_6f2f,
            },
        }
    );
}

#[test]
fn bt_table_checks_each_user_setting_address() {
    for index in 0..9 {
        let mut table = valid_table();
        table[MODE_DATA + index * 8] ^= 4;
        assert_eq!(bt_table(&table), None);
    }
}

#[test]
fn bt_table_rejects_truncated_input() {
    let table = valid_table();
    for len in [
        0,
        1,
        15,
        16,
        PINF_DATA - 1,
        PINF_DATA + 6 * 8,
        TRAP_DATA - 1,
        VER_DATA - 1,
        TABLE_LEN - 1,
    ] {
        assert_eq!(bt_table(&table[..len]), None);
    }
}

#[test]
fn bt_table_rejects_wrong_section_type_or_count() {
    let mut table = valid_table();
    put_pair(&mut table, MODE_DATA - 8, 4, 18);
    assert_eq!(bt_table(&table), None);

    let mut table = valid_table();
    put_pair(&mut table, POWER_DATA - 8, 4, 4);
    assert_eq!(bt_table(&table), None);
}

#[test]
fn bt_table_rejects_trailing_bytes() {
    let table = valid_table();

    let mut extra_byte = [0u8; TABLE_LEN + 1];
    extra_byte[..TABLE_LEN].copy_from_slice(&table);
    assert_eq!(bt_table(&extra_byte), None);

    let mut extra_pair = [0u8; TABLE_LEN + 8];
    extra_pair[..TABLE_LEN].copy_from_slice(&table);
    assert_eq!(bt_table(&extra_pair), None);
}

#[test]
fn bt_table_rejects_invalid_reset_or_extension() {
    let mut table = valid_table();
    put_pair(&mut table, PINF_DATA + 2 * 8, 0x4050_0150, 2);
    assert_eq!(bt_table(&table), None);

    let mut table = valid_table();
    put_pair(&mut table, PINF_DATA + 4 * 8, 2, 1);
    assert_eq!(bt_table(&table), None);

    let mut table = valid_table();
    put_pair(&mut table, PINF_DATA + 5 * 8, 1, EXT0);
    assert_eq!(bt_table(&table), None);
}

static ZERO: [u8; 40128] = [0; 40128];

fn zero_parts() -> ([&'static [u8]; 4], [&'static [u8]; 4]) {
    (
        [&ZERO[..18056], &ZERO[..21888], &ZERO[..640], &ZERO[..40128]],
        [&ZERO[..1620], &ZERO[..19488], &ZERO[..920], &ZERO[..2960]],
    )
}

#[test]
fn verify_rejects_missing_parts_and_wrong_digest() {
    const NAMES: [&str; 8] = [
        "wifi/cinit",
        "wifi/patch",
        "wifi/patch_tbl",
        "wifi/calib",
        "bt/adid",
        "bt/patch",
        "bt/patch_table",
        "bt/ext0",
    ];
    const LENS: [usize; 8] = [18056, 21888, 640, 40128, 1620, 19488, 920, 2960];

    let (wifi, bt) = zero_parts();
    assert_eq!(verify(wifi, bt), Err(Error::Digest));
    assert_eq!(super::BUNDLE_SIZE, 105_700);
    assert!(matches!(
        super::Images::from_bundle(&[0; super::BUNDLE_SIZE]),
        Err(Error::Digest)
    ));

    for index in 0..8 {
        let (mut wifi, mut bt) = zero_parts();
        if index < 4 {
            wifi[index] = &ZERO[..0];
        } else {
            bt[index - 4] = &ZERO[..0];
        }
        assert_eq!(
            verify(wifi, bt),
            Err(Error::Size {
                part: NAMES[index],
                expected: LENS[index],
                actual: 0,
            })
        );
    }

    let (wifi, mut bt) = zero_parts();
    bt[2] = &ZERO[..919];
    assert_eq!(
        verify(wifi, bt),
        Err(Error::Size {
            part: "bt/patch_table",
            expected: 920,
            actual: 919,
        })
    );
}
