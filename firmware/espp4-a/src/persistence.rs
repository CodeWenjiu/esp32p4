//! Only this task owns FLASH. The UI publishes the latest value, never an I/O request.
use core::cell::Cell;
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use esp_hal::{
    Blocking, efuse,
    flash::{self, Flash},
    peripherals::FLASH,
};
use firmware_common::flash_layout as layout;
use p4_system::{Power, time::Timer};
use p4_wifi::sdio;

use settings::{Journal, Settings, Step, Storage, WifiProfile};

const _: () = assert!(settings::BYTES == layout::SETTINGS_SIZE);
const _: () = assert!(settings::SECTOR == Flash::SECTOR_SIZE as usize);
// Merge edits against the latest desired snapshot, not the last commit: a
// brightness change can still be in its debounce period when DHCP completes.
static DESIRED: Mutex<CriticalSectionRawMutex, Cell<Option<Settings>>> =
    Mutex::new(Cell::new(None));
static CHANGED: Signal<CriticalSectionRawMutex, Settings> = Signal::new();

struct Region(Flash<'static, Blocking>);

impl Region {
    fn address(offset: usize, bytes: usize) -> Result<u32, flash::Error> {
        layout::settings_address(offset, bytes).ok_or(flash::Error::OutOfBounds)
    }
}

impl Storage for Region {
    type Error = flash::Error;

    fn blocking_read(&mut self, offset: usize, words: &mut [u32]) -> Result<(), Self::Error> {
        self.0
            .read(Self::address(offset, size_of_val(words))?, words)
    }

    fn blocking_program(&mut self, offset: usize, words: &[u32]) -> Result<(), Self::Error> {
        let address = Self::address(offset, size_of_val(words))?;
        // SAFETY: Region is constructed only for the verified factory layout. The
        // entire range is beyond the image, never mapped by this firmware. The
        // journal checks erased words first and uses internal stack RAM for I/O.
        unsafe { self.0.write(address, words) }
    }

    fn blocking_erase(&mut self, offset: usize) -> Result<(), Self::Error> {
        let address = Self::address(offset, settings::SECTOR)?;
        // SAFETY: same unmapped region as above, checked for the full sector.
        unsafe { self.0.erase(address, address + Flash::SECTOR_SIZE) }
    }
}

/// Called before the first executor poll. Never format an unexpected layout.
pub fn init(token: FLASH<'static>, spawner: Spawner, power: &'static Power) -> u8 {
    let fallback = Settings::default().brightness();
    let Ok(mut flash) = Flash::new(token, Default::default()) else {
        defmt::warn!("Settings: flash unavailable");
        return fallback;
    };
    let mut table = [0u32; 1024];
    if flash.capacity() != board::smartarduino::P4DevKit::FLASH_BYTES
        || efuse::flash_encryption()
        || flash.read(layout::TABLE, &mut table).is_err()
        || !layout::matches_table(bytemuck::cast_slice(&table))
    {
        defmt::warn!("Settings: unsupported flash or partition table; writes disabled");
        return fallback;
    }
    let journal = match Journal::blocking_open(Region(flash)) {
        Ok(journal) => journal,
        Err(err) => {
            defmt::warn!("Settings: read failed: {}", defmt::Debug2Format(&err));
            return fallback;
        }
    };
    let brightness = journal.current().brightness();
    defmt::info!("Settings: startup brightness {}%", brightness);
    if journal.is_read_only() {
        defmt::warn!("Settings: unknown data; writes disabled");
    } else {
        DESIRED.lock(|state| state.set(Some(journal.current())));
        spawner.spawn(save(journal, power).expect("settings task already spawned"));
    }
    brightness
}

fn update(edit: impl FnOnce(Settings) -> Settings) {
    DESIRED.lock(|state| {
        if let Some(old) = state.get() {
            let next = edit(old);
            if next != old {
                state.set(Some(next));
                CHANGED.signal(next);
            }
        }
    });
}

pub fn changed(brightness: u8) {
    if let Some(value) = Settings::new(brightness) {
        update(|old| value.with_wifi(old.wifi()));
    }
}

pub fn profile() -> Option<WifiProfile> {
    DESIRED.lock(|state| state.get().and_then(|s| s.wifi()))
}

pub fn remember(profile: Option<WifiProfile>) {
    update(|old| old.with_wifi(profile));
}

#[embassy_executor::task]
async fn save(mut journal: Journal<Region>, power: &'static Power) {
    loop {
        let mut value = CHANGED.wait().await;
        let mut wait_ms = 2000;
        while value != journal.current() {
            let profile_changed = journal.current().wifi() != value.wifi();
            if profile_changed {
                wait_ms = 8;
            }
            if let Either::First(next) = select(CHANGED.wait(), Timer::after_millis(wait_ms)).await
            {
                value = next;
                wait_ms = 2000;
                continue;
            }
            // No await between checking for in-flight I2C/display DMA/SDIO and
            // completing one cache-off step on the single foreground executor.
            wait_ms = 8;
            if power.is_bus_locked() || sdio::is_transfer_active() {
                continue;
            }
            match journal.blocking_step(value) {
                Ok(Step::Reclaimed) => continue,
                Ok(Step::Ready) => {
                    if profile_changed {
                        crate::wifi::remembered(value.wifi().is_some()).await;
                    } else {
                        defmt::info!("Settings: saved brightness {}%", value.brightness());
                    }
                }
                Err(err) => {
                    DESIRED.lock(|state| state.set(None));
                    crate::wifi::remembered(false).await;
                    defmt::warn!(
                        "Settings: save failed, disabled until reboot: {}",
                        defmt::Debug2Format(&err)
                    );
                    return;
                }
            }
        }
    }
}
