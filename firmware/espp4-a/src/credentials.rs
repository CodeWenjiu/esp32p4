//! The P4 HAL exposes SHA but not HMAC. Use only the chip ROM's upstream
//! operation; the factory key never enters RAM. No eFuse programming here.
use esp_hal::{efuse, peripherals::SHA};
use settings::WifiProfile;
use zeroize::Zeroizing;

// ESP32-P4 ROM headers: esp32p4/rom/{efuse,hmac}.h. ROM APIs take the
// physical eFuse block number, not the zero-based HMAC key index.
const KEY5: u32 = 9;
const HMAC_UP: u32 = 8;
unsafe extern "C" {
    fn ets_efuse_get_key_purpose(block: u32) -> u32;
    fn ets_hmac_enable();
    fn ets_hmac_calculate_message(block: u32, msg: *const u8, len: usize, out: *mut u8) -> i32;
    fn ets_hmac_disable();
}

pub struct Vault {
    _sha: SHA<'static>,
}

impl Vault {
    pub fn new(sha: SHA<'static>) -> Option<Self> {
        // SAFETY: valid physical block; the ROM reads only its purpose bits.
        let purpose = unsafe { ets_efuse_get_key_purpose(KEY5) };
        let protected =
            efuse::read_bit(efuse::RD_DIS_BLOCK_KEY5) && efuse::read_bit(efuse::WR_DIS_BLOCK_KEY5);
        if purpose != HMAC_UP || !protected {
            defmt::warn!(
                "Wi-Fi: profile storage disabled (key purpose {}, protected {})",
                purpose,
                protected
            );
            return None;
        }
        let mut vault = Self { _sha: sha };
        let test = [0x5a; 32];
        let wrapped = vault.seal(b"self-test A", &test)?;
        if *vault.open(b"self-test A", wrapped)? != test
            || vault.open(b"self-test B", wrapped).is_some()
        {
            return None;
        }
        defmt::info!("Wi-Fi: protected profile storage ready");
        Some(vault)
    }

    /// Domain separation binds the PMK to this device and the exact WPA2 SSID,
    /// including non-UTF8 bytes. Neither the SSID nor a lookup hash is stored.
    fn key(&mut self, ssid: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
        if !(1..=32).contains(&ssid.len()) {
            return None;
        }
        const LABEL: &[u8] = b"P4/WPA2/KW/v1/";
        let mut words = [0u32; 16];
        let msg: &mut [u8] = bytemuck::cast_slice_mut(&mut words);
        let start = LABEL.len() + 6;
        msg[..LABEL.len()].copy_from_slice(LABEL);
        msg[LABEL.len()..start].copy_from_slice(efuse::base_mac_address().as_bytes());
        msg[start..start + ssid.len()].copy_from_slice(ssid);
        let mut result = Zeroizing::new([0u32; 8]);
        // SAFETY: the sole radio task owns SHA and is the only ROM HMAC user.
        // Both aligned SRAM buffers remain live for this synchronous call;
        // the output is exactly one SHA-256 digest. Linker selects the P4 ROM.
        let status = unsafe {
            ets_hmac_enable();
            let status = ets_hmac_calculate_message(
                KEY5,
                msg.as_ptr(),
                start + ssid.len(),
                result.as_mut_ptr().cast(),
            );
            ets_hmac_disable();
            status
        };
        if status != 0 || result.iter().all(|&word| word == 0) {
            return None;
        }
        Some(Zeroizing::new(bytemuck::cast(*result)))
    }

    pub fn seal(&mut self, ssid: &[u8], pmk: &[u8; 32]) -> Option<WifiProfile> {
        let key = self.key(ssid)?;
        WifiProfile::wrap(&key, pmk)
    }

    pub fn open(&mut self, ssid: &[u8], profile: WifiProfile) -> Option<Zeroizing<[u8; 32]>> {
        let key = self.key(ssid)?;
        profile.open(&key)
    }
}
