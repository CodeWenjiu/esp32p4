//! D80N U02C SDIO combo boot for the paired af8bdb4a release. Firmware and
//! confirmed module settings must come from the caller; none are embedded.
use super::{CFG_BASE, CHIP_FLAGS, CINIT, Digest, PATCH, Sha256, pairs, valid_patch_prefix};
use crate::aic8800::{
    fullmac::{self, Radio, Transport},
    hci,
};

mod simulation;
pub use simulation::{Stats, rehearse};

const WIFI_JUMPS: usize = 47;
const LENGTHS: [usize; 8] = [18056, 21888, 640, 40128, 1620, 19488, 920, 2960];
/// Exact size of the eight consecutive payloads (including both tables).
pub const BUNDLE_SIZE: usize = {
    let mut total = 0;
    let mut i = 0;
    while i < LENGTHS.len() {
        total += LENGTHS[i];
        i += 1;
    }
    total
};

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Size {
        part: &'static str,
        expected: usize,
        actual: usize,
    },
    Digest,
    WifiTable,
    BtTable,
    Simulation(hci::Error<&'static str>),
}

/// Addresses and defaults embedded in the table, before any BSP overrides.
#[derive(Debug, PartialEq, Eq)]
pub struct Report<'a> {
    pub version: &'a str,
    pub adid: u32,
    pub patch: u32,
    pub ext0: u32,
    pub settings: BtSettings,
}

/// The six user-configurable words of AICBT_MODE_T, not a complete boot policy.
#[derive(Debug, PartialEq, Eq)]
pub struct BtSettings {
    pub mode: u32,
    pub port: u32,
    pub uart_baud: u32,
    pub uart_flow_control: u32,
    pub low_power: u32,
    pub tx_power: u32,
}

// platform/fmac/userconfig.c: D80N + AIC_FEATURE_BT + AIC_HCI_OVER_SDIO.
// Reference only. No board implicitly selects this antenna/power policy.
pub const SDIO_REFERENCE: BtSettings = BtSettings {
    mode: 5, // BT_ONLY_COANT
    port: 1, // mailbox
    uart_baud: 921_600,
    uart_flow_control: 0,
    low_power: 0,
    tx_power: 0x6f2f,
};

/// Independent board information, never inferred from the live ROM. Only the
/// normal-mode SDIO/COANT profile described in the public BSP is implemented.
#[derive(Debug, PartialEq, Eq)]
pub struct SdioConfig {
    settings_base: u32,
    bt: BtSettings,
}

impl SdioConfig {
    /// `settings_base` is the expected post-patch Wi-Fi settings base for this
    /// release, not the address of the ROM slot or its preflight contents.
    pub fn new(settings_base: u32, bt: BtSettings) -> Option<Self> {
        if settings_base == 0 || !settings_base.is_multiple_of(4) || bt != SDIO_REFERENCE {
            return None;
        }
        settings_base.checked_add(COEX_OFFSET)?;
        Some(Self { settings_base, bt })
    }
}

const COEX_OFFSET: u32 = 0x4c;
const SDIO_COEX: u32 = 0x0200_0101;
// Observed on ESPP4-A with MM_VERSION available but no HCI completion.
const WIFI_ONLY: u32 = 0x0200_0001;

/// Snapshot, not an authorization to boot or proof of a live controller.
#[derive(Debug, PartialEq, Eq)]
pub struct Running {
    pub settings_base: u32,
    pub coex: Option<u32>,
}

impl Running {
    pub fn matches_sdio(&self) -> bool {
        self.coex == Some(SDIO_COEX)
    }
}

/// Inspect an idle, already running FullMAC. Only query the D80N BSP's
/// documented Wi-Fi settings field on the recognized U02C layout. Neither
/// the live slot nor the UART can select an arbitrary address. No writes,
/// HCI, management reset, upload or attempt to salvage a failed session.
pub async fn inspect<T: Transport>(io: T) -> Result<Running, fullmac::Error<T::Error>> {
    inspect_radio(io).await.map(|(_, state)| state)
}

async fn inspect_radio<T: Transport>(
    io: T,
) -> Result<(Radio<T>, Running), fullmac::Error<T::Error>> {
    // Read-only allowlist, independent of the board-specific SdioConfig.
    const U02C_LAYOUT: u32 = 0x0011_0178;
    let mut radio = Radio::inspect_running(io).await?;
    radio.identify_u02c().await?;
    let settings_base = radio.read_word(CFG_BASE).await?;
    let coex = if settings_base == U02C_LAYOUT {
        Some(radio.read_word(U02C_LAYOUT + COEX_OFFSET).await?)
    } else {
        None
    };
    Ok((
        radio,
        Running {
            settings_base,
            coex,
        },
    ))
}

/// Hand off only a known Wi-Fi-only controller. Unlike `route`, this never
/// sends physical HCI commands, even when a combo controller is detected.
pub async fn wifi_only<T: Transport>(io: T) -> Result<T, hci::Error<T::Error>> {
    let (radio, state) = inspect_radio(io).await.map_err(hci::Error::Radio)?;
    if state.coex != Some(WIFI_ONLY) {
        return Err(hci::Error::UnsupportedSettings(state));
    }
    Ok(radio.io)
}

/// Exclusive handoff. Only the SDIO adapter can observe an idle link before
/// any FullMAC commands. Neither unsuccessful HCI nor partial boot returns I/O.
pub enum Route<T> {
    Idle(T),
    Wifi(T),
    Bluetooth(hci::Mailbox<T>),
}

/// Classify a running U02C on the same transport as the subsequent HCI probe.
/// Do not infer a Wi-Fi handoff from an arbitrary non-matching configuration.
pub async fn route<T: Transport>(io: T) -> Result<Route<T>, hci::Error<T::Error>> {
    let (mut radio, state) = inspect_radio(io).await.map_err(hci::Error::Radio)?;
    match state.coex {
        Some(SDIO_COEX) => {
            radio.finish_inspection();
            hci::Mailbox::from_confirmed(radio)
                .await
                .map(Route::Bluetooth)
        }
        Some(WIFI_ONLY) => Ok(Route::Wifi(radio.io)),
        _ => Err(hci::Error::UnsupportedSettings(state)),
    }
}

/// An immutable, validated set. Construct before taking the SDIO bus; never
/// mix the Wi-Fi-only release with a Bluetooth patch from a different build.
pub struct Images<'a> {
    wifi: [&'a [u8]; 4],
    bt: [&'a [u8]; 4],
    table: Table<'a>,
}

impl<'a> Images<'a> {
    /// Same component order and release checks as [`verify`].
    pub fn new(wifi: [&'a [u8]; 4], bt: [&'a [u8]; 4]) -> Result<Self, Error> {
        Ok(Self {
            wifi,
            bt,
            table: validate(wifi, bt)?,
        })
    }

    /// Decode a fixed-size UART bundle. Offsets never come from the sender.
    pub fn from_bundle(bytes: &'a [u8; BUNDLE_SIZE]) -> Result<Self, Error> {
        let mut remaining = &bytes[..];
        let parts = LENGTHS.map(|len| {
            let (part, rest) = remaining.split_at(len);
            remaining = rest;
            part
        });
        let [a, b, c, d, e, f, g, h] = parts;
        Self::new([a, b, c, d], [e, f, g, h])
    }

    /// Boot a freshly enumerated, idle controller and transfer the same FIFO
    /// to the HCI host. Never retry after failure or cancellation: part of the
    /// volatile patch may already be running. No warm attach or Wi-Fi fallback.
    pub async fn boot<T: Transport>(
        &self,
        io: T,
        config: &SdioConfig,
    ) -> Result<hci::Mailbox<T>, hci::Error<T::Error>> {
        let radio = self.load(io, config).await.map_err(hci::Error::Radio)?;
        hci::Mailbox::from_confirmed(radio).await
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Table<'a> {
    report: Report<'a>,
    info: &'a [u8],
    trap: &'a [u8],
    before: &'a [u8],
    mode: &'a [u8],
    power: &'a [u8],
    after: &'a [u8],
}

/// Little-endian payloads in order: Wi-Fi cinit, patch, patch_tbl, calib;
/// Bluetooth adid, patch, patch_table, ext0. Pin both sets as one release.
pub fn verify<'a>(wifi: [&[u8]; 4], bt: [&'a [u8]; 4]) -> Result<Report<'a>, Error> {
    Ok(validate(wifi, bt)?.report)
}

fn validate<'a>(wifi: [&[u8]; 4], bt: [&'a [u8]; 4]) -> Result<Table<'a>, Error> {
    let mut hash = Sha256::new();
    for ((part, bytes), expected) in [
        ("wifi/cinit", wifi[0]),
        ("wifi/patch", wifi[1]),
        ("wifi/patch_tbl", wifi[2]),
        ("wifi/calib", wifi[3]),
        ("bt/adid", bt[0]),
        ("bt/patch", bt[1]),
        ("bt/patch_table", bt[2]),
        ("bt/ext0", bt[3]),
    ]
    .into_iter()
    .zip(LENGTHS)
    {
        if bytes.len() != expected {
            return Err(Error::Size {
                part,
                expected,
                actual: bytes.len(),
            });
        }
        hash.update(bytes);
    }
    let digest: [u8; 32] = hash.finalize().into();
    if digest
        != [
            0x78, 0xfe, 0x33, 0x32, 0x39, 0xa1, 0x44, 0x1a, 0xb1, 0x0f, 0x00, 0xb1, 0x75, 0xaf,
            0xcb, 0xdf, 0x51, 0x83, 0x3c, 0xa8, 0xb2, 0x0d, 0xc3, 0x6b, 0xd2, 0x77, 0x7f, 0x15,
            0xec, 0xbe, 0xa2, 0x6d,
        ]
    {
        return Err(Error::Digest);
    }
    let table = wifi[2];
    if !valid_patch_prefix(table, WIFI_JUMPS, wifi[1].len())
        || table[(WIFI_JUMPS + 5) * 8..64 * 8] != [0; 12 * 8]
        || table[64 * 8..] != [0xff; 16 * 8]
    {
        return Err(Error::WifiTable);
    }
    bt_table(bt[2]).ok_or(Error::BtTable)
}

// Each section has a padded name, type and count of eight-byte pairs. Use
// the expected count for slicing, never an unchecked length from the file.
fn section<'a>(input: &mut &'a [u8], name: &[u8; 16], kind: u32, count: u32) -> Option<&'a [u8]> {
    let rest = input.strip_prefix(name)?;
    let (header, rest) = rest.split_at_checked(8)?;
    if pairs(header).next()? != (kind, count) {
        return None;
    }
    let (data, next) = rest.split_at_checked(count as usize * 8)?;
    *input = next;
    Some(data)
}

// The nine BSP overrides in AICBT_MODE_T are RAM words, in table order.
// Never read back an arbitrary table entry (other sections include MMIO).
const MODE_ADDRS: [u32; 9] = [
    0x0010_1bac,
    0x0010_1bb0,
    0x0010_1ba8,
    0x0010_1b98,
    0x0010_1b90,
    0x0010_1b9c,
    0x0010_1ba0,
    0x0010_1b94,
    0x0010_1bb8,
];

fn bt_table(bytes: &[u8]) -> Option<Table<'_>> {
    let mut rest = bytes.strip_prefix(b"AICBT_PT_TAG\0\0\0\0")?;
    let info = section(&mut rest, b"AICBT_PINF_T\0\0\0\0", 0, 6)?;
    let trap = section(&mut rest, b"AICBT_TRAP_T\0\0\0\0", 1, 21)?;
    let before = section(&mut rest, b"AICBT_PATCH_TB4\0", 2, 25)?;
    let mode = section(&mut rest, b"AICBT_MODE_T\0\0\0\0", 3, 18)?;
    let power = section(&mut rest, b"AICBT_POWER_ON\0\0", 4, 3)?;
    let after = section(&mut rest, b"AICBT_PATCH_TAF\0", 5, 11)?;
    let version = section(&mut rest, b"AICBT_VER_INFO\0\0", 6, 8)?;
    if !rest.is_empty() {
        return None;
    }

    // aicbt_patch_info_unpack shortens PINF to its four writable pairs.
    // The extension count and ID are metadata, never destination addresses.
    let writable_info = &info[..4 * 8];
    let mut info = pairs(info);
    let (0x0010_efac, adid) = info.next()? else {
        return None;
    };
    let (0x0010_efb0, patch) = info.next()? else {
        return None;
    };
    // Two reset entries, then a single extension (ID 0).
    if !info
        .by_ref()
        .take(3)
        .eq([(0x4050_0150, 1), (0x4050_0150, 1), (1, 1)])
    {
        return None;
    }
    let (0, ext0) = info.next()? else { return None };
    if !pairs(mode)
        .take(MODE_ADDRS.len())
        .map(|(addr, _)| addr)
        .eq(MODE_ADDRS)
    {
        return None;
    }
    let mut words = pairs(mode).skip(3).map(|(_, value)| value);
    let settings = BtSettings {
        mode: words.next()?,
        port: words.next()?,
        uart_baud: words.next()?,
        uart_flow_control: words.next()?,
        low_power: words.next()?,
        tx_power: words.next()?,
    };
    let (text, padding) = version.split_at(version.iter().position(|&b| b == 0)?);
    if text.is_empty() || !text.is_ascii() || padding.iter().any(|&b| b != 0) {
        return None;
    }
    Some(Table {
        report: Report {
            version: core::str::from_utf8(text).ok()?,
            adid,
            patch,
            ext0,
            settings,
        },
        info: writable_info,
        trap,
        before,
        mode,
        power,
        after,
    })
}

impl Table<'_> {
    async fn apply<T: Transport>(
        &self,
        radio: &mut Radio<T>,
        s: &BtSettings,
    ) -> Result<(), fullmac::Error<T::Error>> {
        for section in [self.info, self.trap, self.before] {
            for (addr, value) in pairs(section) {
                radio.write_word(addr, value).await?;
            }
        }
        // Linux BSP default hwinfo=-1, normal D80N mode, then the six
        // SiFli mailbox settings. Leave the authenticated source bytes intact.
        let overrides: [u32; MODE_ADDRS.len()] = [
            1,
            u32::MAX,
            0,
            s.mode,
            s.port,
            s.uart_baud,
            s.uart_flow_control,
            s.low_power,
            s.tx_power,
        ];
        for (i, (addr, value)) in pairs(self.mode).enumerate() {
            radio
                .write_word(addr, overrides.get(i).copied().unwrap_or(value))
                .await?;
        }
        // WRITE_CFM only echoes the request. Check the final RAM contents
        // after the complete MODE section, before releasing the controller.
        for (addr, expected) in MODE_ADDRS.into_iter().zip(overrides) {
            if radio.read_word(addr).await? != expected {
                return Err(fullmac::Error::Readback(addr));
            }
        }
        for (addr, value) in pairs(self.power) {
            radio.write_word(addr, value).await?;
        }
        radio.wait_ms(100).await;
        for (addr, value) in pairs(self.after) {
            radio.write_word(addr, value).await?;
        }
        Ok(())
    }
}

impl Images<'_> {
    async fn load<T: Transport>(
        &self,
        io: T,
        config: &SdioConfig,
    ) -> Result<Radio<T>, fullmac::Error<T::Error>> {
        let Self { wifi, bt, table } = self;
        let mut radio = Radio::combo_rom(io).await?;
        radio.run_once(CHIP_FLAGS, 1 << 12, CINIT, wifi[0]).await?;
        radio.upload(table.report.adid, bt[0], 1024).await?;
        radio.upload(table.report.patch, bt[1], 1024).await?;
        // D80N-specific extension setup, aicbt_ext_patch_data_load.
        radio.write_word(0x4050_6004, 0x0433_8000).await?;
        radio.write_word(0x4050_9000, 0x0004_0000).await?;
        radio.upload(table.report.ext0, bt[3], 1024).await?;
        table.apply(&mut radio, &config.bt).await?;

        radio.upload(PATCH, wifi[1], 512).await?;
        for (addr, value) in pairs(wifi[2]).take(WIFI_JUMPS + 5) {
            radio.write_word(addr, value).await?;
        }
        // Only the post-patch slot is relevant. Do not use its contents as an
        // arbitrary write destination, or apply Linux's GPIO wake override.
        if radio.read_word(CFG_BASE).await? != config.settings_base {
            return Err(fullmac::Error::Readback(CFG_BASE));
        }
        let coex = config.settings_base + COEX_OFFSET;
        radio.write_word(coex, SDIO_COEX).await?;
        // DBG_MEM_WRITE_CFM echoes the request. Verify the actual RAM before
        // calibration and START_APP enable the running MAC.
        if radio.read_word(coex).await? != SDIO_COEX {
            return Err(fullmac::Error::Readback(coex));
        }
        radio.calibrate_and_start(wifi[3], |_| {}).await?;
        radio.confirm_combo().await?;
        Ok(radio)
    }
}
