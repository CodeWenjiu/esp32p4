extern crate std;

use super::*;

use std::cell::RefCell;
use std::rc::Rc;
use std::vec::Vec;

const REGION_BYTES: usize = 64 * 1024;
const SECTOR_BYTES: usize = 4096;
const SLOT_BYTES: usize = 64;
const WORD_BYTES: usize = 4;
const WORD_COUNT: usize = REGION_BYTES / WORD_BYTES;
const SLOT_WORDS: usize = SLOT_BYTES / WORD_BYTES;
const SLOT_COUNT: usize = REGION_BYTES / SLOT_BYTES;
const ERASED: u32 = 0xFFFF_FFFF;
const BRIGHTNESS_WORD: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestNorError {
    OutOfBounds,
    Unaligned,
    AlreadyProgrammed,
    CannotSetBit,
    PowerLoss,
}

struct NorState {
    words: Vec<u32>,
    programmed: Vec<bool>,
    program_calls: usize,
    erase_calls: usize,
    violations: usize,
    fail_program_at: Option<usize>,
}

impl NorState {
    fn blank() -> Self {
        Self {
            words: std::vec![ERASED; WORD_COUNT],
            programmed: std::vec![false; WORD_COUNT],
            program_calls: 0,
            erase_calls: 0,
            violations: 0,
            fail_program_at: None,
        }
    }

    fn word_start(&mut self, offset: usize, len: usize) -> Result<usize, TestNorError> {
        if !offset.is_multiple_of(WORD_BYTES) {
            self.violations += 1;
            return Err(TestNorError::Unaligned);
        }
        let bytes = match len.checked_mul(WORD_BYTES) {
            Some(bytes) => bytes,
            None => {
                self.violations += 1;
                return Err(TestNorError::OutOfBounds);
            }
        };
        let end = match offset.checked_add(bytes) {
            Some(end) => end,
            None => {
                self.violations += 1;
                return Err(TestNorError::OutOfBounds);
            }
        };
        if end > REGION_BYTES {
            self.violations += 1;
            return Err(TestNorError::OutOfBounds);
        }
        Ok(offset / WORD_BYTES)
    }

    fn read(&mut self, offset: usize, words: &mut [u32]) -> Result<(), TestNorError> {
        let start = self.word_start(offset, words.len())?;
        words.copy_from_slice(&self.words[start..start + words.len()]);
        Ok(())
    }

    fn program(&mut self, offset: usize, words: &[u32]) -> Result<(), TestNorError> {
        let call = self.program_calls;
        self.program_calls += 1;
        if self.fail_program_at == Some(call) {
            self.fail_program_at = None;
            return Err(TestNorError::PowerLoss);
        }

        let start = self.word_start(offset, words.len())?;
        for (i, &word) in words.iter().enumerate() {
            let index = start + i;
            if self.programmed[index] {
                self.violations += 1;
                return Err(TestNorError::AlreadyProgrammed);
            }
            if (self.words[index] & word) != word {
                self.violations += 1;
                return Err(TestNorError::CannotSetBit);
            }
        }
        for (i, &word) in words.iter().enumerate() {
            let index = start + i;
            self.words[index] = word;
            self.programmed[index] = true;
        }
        Ok(())
    }

    fn erase(&mut self, offset: usize) -> Result<(), TestNorError> {
        self.erase_calls += 1;
        if !offset.is_multiple_of(SECTOR_BYTES) {
            self.violations += 1;
            return Err(TestNorError::Unaligned);
        }
        let end = match offset.checked_add(SECTOR_BYTES) {
            Some(end) => end,
            None => {
                self.violations += 1;
                return Err(TestNorError::OutOfBounds);
            }
        };
        if end > REGION_BYTES {
            self.violations += 1;
            return Err(TestNorError::OutOfBounds);
        }

        let first = offset / WORD_BYTES;
        let last = end / WORD_BYTES;
        for index in first..last {
            self.words[index] = ERASED;
            self.programmed[index] = false;
        }
        Ok(())
    }
}

#[derive(Clone)]
struct TestNor {
    inner: Rc<RefCell<NorState>>,
}

impl TestNor {
    fn blank() -> Self {
        Self {
            inner: Rc::new(RefCell::new(NorState::blank())),
        }
    }

    fn foreign(fill: u32) -> Self {
        let state = NorState {
            words: std::vec![fill; WORD_COUNT],
            programmed: std::vec![fill != ERASED; WORD_COUNT],
            program_calls: 0,
            erase_calls: 0,
            violations: 0,
            fail_program_at: None,
        };
        Self {
            inner: Rc::new(RefCell::new(state)),
        }
    }

    fn fail_program_on_call(&self, call: usize) {
        self.inner.borrow_mut().fail_program_at = Some(call);
    }

    fn program_calls(&self) -> usize {
        self.inner.borrow().program_calls
    }

    fn erase_calls(&self) -> usize {
        self.inner.borrow().erase_calls
    }

    fn violations(&self) -> usize {
        self.inner.borrow().violations
    }

    fn corrupt_latest_brightness(&self) {
        let mut state = self.inner.borrow_mut();
        for slot in (0..SLOT_COUNT).rev() {
            let base = slot * SLOT_WORDS;
            if state.words[base..base + SLOT_WORDS]
                .iter()
                .any(|&word| word != ERASED)
            {
                // Brightness is the low byte of the fourth word.
                state.words[base + BRIGHTNESS_WORD] &= !0x0000_0002;
                return;
            }
        }
        panic!("no record found to corrupt");
    }

    fn set_latest_brightness_word(&self, brightness_word: u32) {
        let mut state = self.inner.borrow_mut();
        for slot in (0..SLOT_COUNT).rev() {
            let base = slot * SLOT_WORDS;
            if state.words[base..base + SLOT_WORDS]
                .iter()
                .any(|&word| word != ERASED)
            {
                state.words[base + BRIGHTNESS_WORD] = brightness_word;
                state.words[base + 14] = checksum(&state.words[base..base + 14]);
                return;
            }
        }
        panic!("no record found to update");
    }

    fn plant_record(&self, slot: usize, words: &[u32; SLOT_WORDS]) {
        assert!(slot < SLOT_COUNT);
        let mut state = self.inner.borrow_mut();
        let base = slot * SLOT_WORDS;
        for (index, &word) in words.iter().enumerate() {
            state.words[base + index] = word;
            state.programmed[base + index] = word != ERASED;
        }
    }

    fn contains_bytes(&self, needle: &[u8]) -> bool {
        let state = self.inner.borrow();
        let mut bytes = Vec::with_capacity(REGION_BYTES);
        for &word in &state.words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.windows(needle.len()).any(|window| window == needle)
    }
}

impl Storage for TestNor {
    type Error = TestNorError;

    fn blocking_read(&mut self, offset: usize, words: &mut [u32]) -> Result<(), Self::Error> {
        self.inner.borrow_mut().read(offset, words)
    }

    fn blocking_program(&mut self, offset: usize, words: &[u32]) -> Result<(), Self::Error> {
        self.inner.borrow_mut().program(offset, words)
    }

    fn blocking_erase(&mut self, offset: usize) -> Result<(), Self::Error> {
        self.inner.borrow_mut().erase(offset)
    }
}

fn settings(brightness: u8) -> Settings {
    match Settings::new(brightness) {
        Some(settings) => settings,
        None => panic!("brightness rejected"),
    }
}

fn open(nor: &TestNor) -> Journal<TestNor> {
    match Journal::blocking_open(nor.clone()) {
        Ok(journal) => journal,
        Err(_) => panic!("journal open failed"),
    }
}

fn drive_step<S: Storage>(journal: &mut Journal<S>, value: Settings) {
    loop {
        match journal.blocking_step(value) {
            Ok(Step::Ready) => return,
            Ok(Step::Reclaimed) => {}
            Err(_) => panic!("journal step failed"),
        }
    }
}

const SYNTHETIC_KEY: [u8; 32] = [0x11; 32];
const WRONG_SYNTHETIC_KEY: [u8; 32] = [0x22; 32];
const SYNTHETIC_PMK: [u8; 32] = [
    0x53, 0x59, 0x4E, 0x54, 0x48, 0x45, 0x54, 0x49, 0x43, 0x2D, 0x50, 0x4D, 0x4B, 0x2D, 0x4E, 0x4F,
    0x54, 0x2D, 0x52, 0x45, 0x41, 0x4C, 0x2D, 0x30, 0x31, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
];
const OTHER_SYNTHETIC_PMK: [u8; 32] = [0x3C; 32];

fn synthetic_profile(pmk: &[u8; 32]) -> WifiProfile {
    match WifiProfile::wrap(&SYNTHETIC_KEY, pmk) {
        Some(profile) => profile,
        None => panic!("synthetic profile rejected"),
    }
}

fn legacy_brightness_record(sequence: u32, brightness: u8) -> [u32; SLOT_WORDS] {
    let mut words = [ERASED; SLOT_WORDS];
    words[..4].copy_from_slice(&[MAGIC, FORMAT, sequence, u32::from(brightness)]);
    words[14] = checksum(&words[..14]);
    words[15] = COMMIT;
    words
}

#[test]
fn blank_boot_does_not_write() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    assert_eq!(journal.current(), settings(60));
    match journal.blocking_step(settings(60)) {
        Ok(Step::Ready) => {}
        _ => panic!("saving the default on a blank journal should be a no-op"),
    }
    assert_eq!(nor.program_calls(), 0);
    assert_eq!(nor.erase_calls(), 0);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn repeated_save_is_deduplicated() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let value = settings(35);
    drive_step(&mut journal, value);
    assert_eq!(journal.current(), value);

    let programs = nor.program_calls();
    let erases = nor.erase_calls();
    match journal.blocking_step(value) {
        Ok(Step::Ready) => {}
        _ => panic!("duplicate save should be ready without work"),
    }
    assert_eq!(nor.program_calls(), programs);
    assert_eq!(nor.erase_calls(), erases);

    drop(journal);
    let mut journal = open(&nor);
    assert_eq!(journal.current(), value);
    match journal.blocking_step(value) {
        Ok(Step::Ready) => {}
        _ => panic!("duplicate save after reopen should be ready without work"),
    }
    assert_eq!(nor.program_calls(), programs);
    assert_eq!(nor.erase_calls(), erases);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn commit_failure_blocks_same_instance_rewrite() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let first = settings(30);
    let second = settings(70);
    drive_step(&mut journal, first);
    assert_eq!(journal.current(), first);

    let before = nor.program_calls();
    // The first call programs the body, the second commits the last word.
    nor.fail_program_on_call(before + 1);
    match journal.blocking_step(second) {
        Err(_) => {}
        Ok(_) => panic!("commit program should fail"),
    }
    assert_eq!(journal.current(), first);

    let programs_after_failure = nor.program_calls();
    let erases_after_failure = nor.erase_calls();
    match journal.blocking_step(second) {
        Err(Error::ReadOnly) => {}
        other => panic!("same instance must reject rewrite, got {other:?}"),
    }
    assert_eq!(nor.program_calls(), programs_after_failure);
    assert_eq!(nor.erase_calls(), erases_after_failure);
    assert_eq!(journal.current(), first);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn high_bits_in_brightness_record_are_ignored() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let first = settings(30);
    let second = settings(70);
    drive_step(&mut journal, first);
    drive_step(&mut journal, second);
    assert_eq!(journal.current(), second);

    nor.set_latest_brightness_word(0x0000_0100 | u32::from(second.brightness()));
    drop(journal);

    let mut reopened = open(&nor);
    assert_eq!(reopened.current(), first);
    let third = settings(45);
    drive_step(&mut reopened, third);
    assert_eq!(reopened.current(), third);
    drop(reopened);

    let final_journal = open(&nor);
    assert_eq!(final_journal.current(), third);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn multiple_bank_rotations_preserve_latest_on_reopen() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let low = settings(30);
    let high = settings(70);
    let mut written = 0usize;
    let mut reclaims = 0usize;
    let mut latest = settings(60);

    while written < 1600 {
        let value = if written.is_multiple_of(2) { low } else { high };
        match journal.blocking_step(value) {
            Ok(Step::Ready) => {
                assert_eq!(journal.current(), value);
                latest = value;
                written += 1;
            }
            Ok(Step::Reclaimed) => reclaims += 1,
            Err(_) => panic!("journal step failed"),
        }
        assert!(reclaims < 64, "unexpected reclaim loop");
    }
    assert!(reclaims >= 2, "expected both banks to rotate repeatedly");
    drop(journal);

    let reopened = open(&nor);
    assert_eq!(reopened.current(), latest);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn power_loss_before_commit_skips_bad_slot() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let first = settings(30);
    let second = settings(70);
    drive_step(&mut journal, first);
    assert_eq!(journal.current(), first);

    let before = nor.program_calls();
    // The first call programs the 60-byte body, the second commits the last word.
    nor.fail_program_on_call(before + 1);
    match journal.blocking_step(second) {
        Err(_) => {}
        _ => panic!("commit program should fail"),
    }
    assert_eq!(journal.current(), first);
    drop(journal);

    let mut reopened = open(&nor);
    assert_eq!(reopened.current(), first);
    drive_step(&mut reopened, second);
    assert_eq!(reopened.current(), second);
    drop(reopened);

    let final_journal = open(&nor);
    assert_eq!(final_journal.current(), second);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn crc_failure_falls_back_to_previous_record() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let first = settings(30);
    let second = settings(70);
    drive_step(&mut journal, first);
    drive_step(&mut journal, second);
    assert_eq!(journal.current(), second);

    nor.corrupt_latest_brightness();
    drop(journal);

    let mut reopened = open(&nor);
    assert_eq!(reopened.current(), first);
    let third = settings(45);
    drive_step(&mut reopened, third);
    assert_eq!(reopened.current(), third);
    drop(reopened);

    let final_journal = open(&nor);
    assert_eq!(final_journal.current(), third);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn reclaim_power_loss_keeps_latest_record() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let low = settings(30);
    let high = settings(70);
    let next = settings(45);
    let mut reclaimed = false;

    for i in 0..1400usize {
        let value = if i % 2 == 0 { low } else { high };
        match journal.blocking_step(value) {
            Ok(Step::Ready) => {
                assert_eq!(journal.current(), value);
            }
            Ok(Step::Reclaimed) => {
                let expected = journal.current();
                drop(journal);
                let mut reopened = open(&nor);
                assert_eq!(reopened.current(), expected);

                drive_step(&mut reopened, next);
                assert_eq!(reopened.current(), next);
                drop(reopened);

                let final_journal = open(&nor);
                assert_eq!(final_journal.current(), next);
                reclaimed = true;
                break;
            }
            Err(_) => panic!("journal step failed while filling banks"),
        }
    }

    assert!(
        reclaimed,
        "journal did not reclaim within expected capacity"
    );
    assert_eq!(nor.violations(), 0);
}

#[test]
fn foreign_region_opens_but_refuses_to_write() {
    let nor = TestNor::foreign(0xA5A5_5A5A);
    let mut journal = open(&nor);
    let value = settings(40);
    match journal.blocking_step(value) {
        Err(_) => {}
        _ => panic!("step should reject foreign region"),
    }
    assert_eq!(nor.program_calls(), 0);
    assert_eq!(nor.erase_calls(), 0);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn legacy_brightness_record_is_compatible() {
    let nor = TestNor::blank();
    nor.plant_record(0, &legacy_brightness_record(1, 25));

    let mut journal = open(&nor);
    assert_eq!(journal.current(), settings(25));
    assert!(journal.current().wifi().is_none());

    let upgraded = settings(25).with_wifi(Some(synthetic_profile(&SYNTHETIC_PMK)));
    drive_step(&mut journal, upgraded);
    assert_eq!(journal.current(), upgraded);
    drop(journal);

    let reopened = open(&nor);
    assert_eq!(reopened.current(), upgraded);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn wifi_profile_survives_reopen_brightness_change_and_clear() {
    let nor = TestNor::blank();
    let profile = synthetic_profile(&SYNTHETIC_PMK);
    let mut journal = open(&nor);

    let initial = settings(40).with_wifi(Some(profile));
    drive_step(&mut journal, initial);
    drop(journal);

    let mut journal = open(&nor);
    assert_eq!(journal.current(), initial);
    let brighter = settings(80).with_wifi(Some(profile));
    drive_step(&mut journal, brighter);
    drop(journal);

    let mut journal = open(&nor);
    assert_eq!(journal.current(), brighter);
    let cleared = settings(80).with_wifi(None);
    drive_step(&mut journal, cleared);
    assert_eq!(journal.current(), cleared);
    drop(journal);

    let reopened = open(&nor);
    assert_eq!(reopened.current(), cleared);
    assert!(reopened.current().wifi().is_none());
    assert_eq!(nor.violations(), 0);
}

#[test]
fn duplicate_wifi_save_is_deduplicated() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let value = settings(35).with_wifi(Some(synthetic_profile(&SYNTHETIC_PMK)));
    drive_step(&mut journal, value);
    assert_eq!(journal.current(), value);

    let programs = nor.program_calls();
    let erases = nor.erase_calls();
    match journal.blocking_step(value) {
        Ok(Step::Ready) => {}
        _ => panic!("duplicate wifi save should be ready without work"),
    }
    assert_eq!(nor.program_calls(), programs);
    assert_eq!(nor.erase_calls(), erases);
    drop(journal);

    let mut journal = open(&nor);
    assert_eq!(journal.current(), value);
    match journal.blocking_step(value) {
        Ok(Step::Ready) => {}
        _ => panic!("duplicate wifi save after reopen should be ready without work"),
    }
    assert_eq!(nor.program_calls(), programs);
    assert_eq!(nor.erase_calls(), erases);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn failed_wifi_save_falls_back_and_retries() {
    let nor = TestNor::blank();
    let mut journal = open(&nor);
    let first = settings(30).with_wifi(Some(synthetic_profile(&SYNTHETIC_PMK)));
    let second = settings(70).with_wifi(Some(synthetic_profile(&OTHER_SYNTHETIC_PMK)));
    drive_step(&mut journal, first);
    assert_eq!(journal.current(), first);

    let before = nor.program_calls();
    // The first call programs the body, the second commits the last word.
    nor.fail_program_on_call(before + 1);
    match journal.blocking_step(second) {
        Err(_) => {}
        Ok(_) => panic!("commit program should fail"),
    }
    assert_eq!(journal.current(), first);
    drop(journal);

    let mut reopened = open(&nor);
    assert_eq!(reopened.current(), first);
    drive_step(&mut reopened, second);
    assert_eq!(reopened.current(), second);
    drop(reopened);

    let final_journal = open(&nor);
    assert_eq!(final_journal.current(), second);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn synthetic_wifi_profile_key_checks_redaction_and_storage() {
    let profile = synthetic_profile(&SYNTHETIC_PMK);
    let opened = match profile.open(&SYNTHETIC_KEY) {
        Some(pmk) => pmk,
        None => panic!("correct synthetic key rejected"),
    };
    assert_eq!(*opened, SYNTHETIC_PMK);
    assert!(profile.open(&WRONG_SYNTHETIC_KEY).is_none());

    assert_eq!(std::format!("{profile:?}"), "WifiProfile(REDACTED)");
    let value = settings(40).with_wifi(Some(profile));
    let debug = std::format!("{value:?}");
    assert!(debug.contains("WifiProfile(REDACTED)"));
    let raw_profile = std::format!("{:?}", profile.0);
    assert!(!debug.contains(raw_profile.as_str()));

    let nor = TestNor::blank();
    let mut journal = open(&nor);
    drive_step(&mut journal, value);
    assert_eq!(journal.current(), value);
    assert!(!nor.contains_bytes(&SYNTHETIC_PMK));
    drop(journal);

    let reopened = open(&nor);
    assert_eq!(reopened.current(), value);
    assert_eq!(nor.violations(), 0);
}

#[test]
fn wifi_usb_record_is_canonical_and_device_bound() {
    let profile = WifiProfile::wrap(&[1; 32], &[2; 32]).unwrap();
    let mut record = profile.record();
    let round_trip = WifiProfile::from_record(&record).unwrap();
    assert_eq!(round_trip, profile);
    assert!(round_trip.open(&[3; 32]).is_none());
    assert!(WifiProfile::from_record(&record[..58]).is_none());
    record[58] = b'B'; // Non-zero trailing bits.
    assert!(WifiProfile::from_record(&record).is_none());
    record[58] = b'=';
    assert!(WifiProfile::from_record(&record).is_none());
}
