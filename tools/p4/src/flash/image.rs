use espflash::{
    flasher::{FlashData, FlashSettings, FlashSize},
    image_format::{
        Metadata, Segment,
        idf::{IdfBootloaderFormat, check_idf_bootloader},
    },
    target::{Chip, XtalFrequency},
};
use miette::{Result, ensure};

pub(crate) use crate::cli::FlashMode;

pub(crate) const STUB_THRESHOLD: u32 = 128 * 1024;
pub(crate) const MIN_REV: u16 = 300;
pub(crate) const FLASH: FlashSize = FlashSize::_16Mb;
pub(crate) use firmware_common::flash_layout::{FACTORY, FACTORY_SIZE, TABLE};

pub(crate) struct Image<'a> {
    pub(crate) app: Segment<'a>,
    pub(crate) table: Segment<'a>,
    pub(crate) min_rev: u16,
}

impl Image<'_> {
    pub(crate) fn use_stub(&self, mode: FlashMode) -> bool {
        match mode {
            FlashMode::Auto => self.app.size() >= STUB_THRESHOLD,
            FlashMode::Rom => false,
            FlashMode::Stub => true,
        }
    }
}

pub(crate) fn image(elf: &Vec<u8>) -> Result<Image<'_>> {
    let metadata = Metadata::from_bytes(Some(elf));
    ensure!(
        metadata.chip_name() == Some("esp32p4"),
        "expected an ESP32-P4 esp-hal ELF"
    );
    check_idf_bootloader(elf)?;
    let min_rev = metadata.min_chip_revision().unwrap_or(0).max(MIN_REV);
    let settings = FlashSettings::new(None, Some(FLASH), None);
    let data = FlashData::new(
        settings,
        min_rev,
        None,
        Chip::Esp32p4,
        XtalFrequency::_40Mhz,
    );
    let format = IdfBootloaderFormat::new(elf, &data, None, None, None, None)?;
    let segments: Vec<_> = format.flash_segments().collect();
    let [_boot, table, app] = segments
        .try_into()
        .map_err(|_| miette::miette!("unexpected image layout"))?;
    check_layout(table.addr, table.data().len(), app.addr, app.data().len())?;
    ensure!(
        firmware_common::flash_layout::matches_table(table.data()),
        "unexpected factory partition layout; settings area not reserved"
    );
    Ok(Image {
        app,
        table,
        min_rev,
    })
}

pub(crate) fn check_layout(table: u32, table_len: usize, app: u32, app_len: usize) -> Result<()> {
    ensure!(
        table == TABLE && (1..=4096).contains(&table_len),
        "unexpected partition table"
    );
    ensure!(
        app == FACTORY && (1..=FACTORY_SIZE).contains(&app_len),
        "application outside factory partition"
    );
    Ok(())
}
