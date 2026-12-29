//! ESP32-P4 ECO1 ROM upstream HMAC. This API never programs an eFuse.
use esp32p4::{EFUSE, SHA};
use zeroize::Zeroizing;

// esp32p4/rom/{efuse,hmac}.h uses the physical eFuse block number.
const KEY5: u32 = 9;
const HMAC_UP: u32 = 8;
unsafe extern "C" {
    fn ets_efuse_get_key_purpose(block: u32) -> u32;
    fn ets_hmac_enable();
    fn ets_hmac_calculate_message(block: u32, msg: *const u8, len: usize, out: *mut u8) -> i32;
    fn ets_hmac_disable();
}

/// Exclusive use of the SHA engine and an already protected HMAC_UP key.
pub struct Hmac {
    _sha: SHA,
    mac: [u8; 6],
}

impl Hmac {
    pub(crate) fn new(sha: SHA, efuse: &EFUSE) -> Option<Self> {
        // ECO1 esp_efuse_table.csv: WR_DIS.BLOCK_KEY5 bit 28, RD_DIS.BLOCK_KEY5 bit 37.
        if efuse.rd_wr_dis().read().bits() & (1 << 28) == 0
            || efuse.rd_repeat_data0().read().rd_dis().bits() & (1 << 5) == 0
            || efuse.rd_rs_data_err1().read().rd_key5_data_fail().bit()
            // SAFETY: valid block; this only reads its purpose.
            || unsafe { ets_efuse_get_key_purpose(KEY5) } != HMAC_UP
        {
            return None;
        }
        let mut mac = [0; 6];
        mac[..4].copy_from_slice(&efuse.rd_mac_sys0().read().mac_0().bits().to_le_bytes());
        mac[4..].copy_from_slice(&efuse.rd_mac_sys1().read().mac_1().bits().to_le_bytes());
        Some(Self { _sha: sha, mac })
    }

    /// Derive a key bound to the device MAC, application domain and context.
    pub fn derive(&mut self, domain: &[u8], context: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
        let mut input = [0u32; 16];
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut input);
        let mut len = 0;
        for part in [domain, &self.mac, context] {
            bytes.get_mut(len..len + part.len())?.copy_from_slice(part);
            len += part.len();
        }
        let mut out = Zeroizing::new([0u32; 8]);
        // SAFETY: sole SHA owner, aligned boot-hart SRAM buffers, no DMA. The
        // upstream ROM call consumes len bytes and returns a 32-byte digest.
        let status = unsafe {
            ets_hmac_enable();
            let status =
                ets_hmac_calculate_message(KEY5, bytes.as_ptr(), len, out.as_mut_ptr().cast());
            ets_hmac_disable();
            status
        };
        if status != 0 || out.iter().all(|word| *word == 0) {
            return None;
        }
        Some(Zeroizing::new(bytemuck::cast(*out)))
    }
}
