//! Heap-free settings journal. Offsets are bytes relative to an exclusively
//! owned 64 KiB NOR region; the board adapter enforces the physical bounds.
#![no_std]
#![forbid(unsafe_code)]

pub mod course;
pub mod mini;
mod wifi;
pub use wifi::WifiProfile;

pub const BYTES: usize = 64 * 1024;
pub const SECTOR: usize = 4096;
const BANK: usize = BYTES / 2;
const RECORD: usize = 64;
const MAGIC: u32 = u32::from_le_bytes(*b"P4CF");
const FORMAT: u32 = 1 << 16 | 1; // schema version, payload length in bytes
const WITH_WIFI: u32 = 2 << 16 | 41;
const COMMIT: u32 = u32::from_le_bytes(*b"DONE");
const ERASED: u32 = u32::MAX;

pub trait Storage {
    type Error;
    fn blocking_read(&mut self, offset: usize, words: &mut [u32]) -> Result<(), Self::Error>;
    fn blocking_program(&mut self, offset: usize, words: &[u32]) -> Result<(), Self::Error>;
    /// Erase exactly one 4 KiB sector.
    fn blocking_erase(&mut self, offset: usize) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    brightness: u8,
    wifi: Option<WifiProfile>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            brightness: 60,
            wifi: None,
        }
    }
}

impl Settings {
    pub fn new(brightness: u8) -> Option<Self> {
        (5..=100).contains(&brightness).then_some(Self {
            brightness,
            wifi: None,
        })
    }

    pub fn wifi(&self) -> Option<WifiProfile> {
        self.wifi
    }

    pub fn with_wifi(mut self, wifi: Option<WifiProfile>) -> Self {
        self.wifi = wifi;
        self
    }

    pub fn brightness(self) -> u8 {
        self.brightness
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Storage(E),
    ReadOnly,
    Verify,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// A sector of the inactive bank was erased. Yield before calling again.
    Reclaimed,
    Ready,
}

fn checksum(words: &[u32]) -> u32 {
    let mut hash = crc32fast::Hasher::new();
    for word in words {
        hash.update(&word.to_le_bytes());
    }
    hash.finalize()
}

pub struct Journal<S> {
    storage: S,
    current: Settings,
    sequence: u32,
    active: usize,
    used: [usize; 2],
    read_only: bool,
}

impl<S: Storage> Journal<S> {
    /// Boot-only scan. No formatting, writes or erases, even on first use.
    pub fn blocking_open(storage: S) -> Result<Self, Error<S::Error>> {
        let mut journal = Self {
            storage,
            current: Settings::default(),
            sequence: 0,
            active: 0,
            used: [0; 2],
            read_only: false,
        };
        let mut page = [0u32; 64];
        for offset in (0..BYTES).step_by(size_of_val(&page)) {
            journal
                .storage
                .blocking_read(offset, &mut page)
                .map_err(Error::Storage)?;
            for (index, words) in page.as_chunks::<{ RECORD / 4 }>().0.iter().enumerate() {
                if words.iter().all(|&w| w == ERASED) {
                    continue;
                }
                let bank = offset / BANK;
                // Torn slots are consumed, never programmed a second time.
                journal.used[bank] = offset % BANK + (index + 1) * RECORD;
                if words[0] != MAGIC || !matches!(words[1], FORMAT | WITH_WIFI) {
                    journal.read_only = true;
                    continue;
                }
                let seq = words[2];
                if words[15] == COMMIT
                    && words[14] == checksum(&words[..14])
                    && seq > journal.sequence
                    && let Ok(brightness) = u8::try_from(words[3])
                    && let Some(value) = Settings::new(brightness)
                {
                    journal.active = bank;
                    journal.sequence = seq;
                    journal.current = value.with_wifi((words[1] == WITH_WIFI).then(|| {
                        let mut bytes = [0; 40];
                        for (dst, word) in
                            bytes.as_chunks_mut::<4>().0.iter_mut().zip(&words[4..14])
                        {
                            *dst = word.to_le_bytes();
                        }
                        WifiProfile(bytes)
                    }));
                }
            }
        }
        Ok(journal)
    }

    pub fn current(&self) -> Settings {
        self.current
    }
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// One bounded operation: erase one inactive sector *or* append one
    /// record. An ambiguous program/verify failure requires a new boot scan.
    pub fn blocking_step(&mut self, value: Settings) -> Result<Step, Error<S::Error>> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        if self.current == value {
            return Ok(Step::Ready);
        }
        let seq = self.sequence.checked_add(1).ok_or(Error::ReadOnly)?;
        let mut bank = self.active;
        if self.used[bank] == BANK {
            bank ^= 1;
            // Work backwards so the high-water mark is recoverable after a reset.
            if self.used[bank] != 0 {
                let sector = (self.used[bank] - 1) / SECTOR * SECTOR;
                self.read_only = true;
                self.storage
                    .blocking_erase(bank * BANK + sector)
                    .map_err(Error::Storage)?;
                self.read_only = false;
                self.used[bank] = sector;
                return Ok(Step::Reclaimed);
            }
        }
        let offset = bank * BANK + self.used[bank];
        let mut words = [ERASED; RECORD / 4];
        words[..4].copy_from_slice(&[MAGIC, FORMAT, seq, u32::from(value.brightness)]);
        if let Some(profile) = value.wifi {
            words[1] = WITH_WIFI;
            for (word, bytes) in words[4..14].iter_mut().zip(profile.0.as_chunks::<4>().0) {
                *word = u32::from_le_bytes(*bytes);
            }
        }
        words[14] = checksum(&words[..14]);
        let mut check = [0; RECORD / 4];
        self.read_only = true;
        self.storage
            .blocking_read(offset, &mut check)
            .map_err(Error::Storage)?;
        if check != [ERASED; RECORD / 4] {
            return Err(Error::Verify);
        }
        self.storage
            .blocking_program(offset, &words[..15])
            .map_err(Error::Storage)?;
        self.storage
            .blocking_read(offset, &mut check)
            .map_err(Error::Storage)?;
        if check != words {
            return Err(Error::Verify);
        }
        words[15] = COMMIT;
        self.storage
            .blocking_program(offset + 60, &words[15..])
            .map_err(Error::Storage)?;
        self.storage
            .blocking_read(offset, &mut check)
            .map_err(Error::Storage)?;
        if check != words {
            return Err(Error::Verify);
        }
        self.used[bank] += RECORD;
        self.active = bank;
        self.sequence = seq;
        self.current = value;
        self.read_only = false;
        Ok(Step::Ready)
    }
}

#[cfg(test)]
mod tests;
