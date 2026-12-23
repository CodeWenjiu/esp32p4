//! P4 SHA-256, register mode. No DMA, interrupts or heap.
use crate::time;
use esp32p4::{HP_SYS_CLKRST, SHA};

pub struct Sha256(SHA);

impl Sha256 {
    pub fn new(sha: SHA, clocks: &HP_SYS_CLKRST) -> Self {
        clocks
            .peri_clk_ctrl25()
            .modify(|_, w| w.crypto_sha_clk_en().set_bit());
        clocks.hp_rst_en2().modify(|_, w| w.rst_en_sha().set_bit());
        clocks.hp_rst_en2().modify(|_, w| {
            w.rst_en_sha()
                .clear_bit()
                .rst_en_crypto()
                .clear_bit()
                .rst_en_ds()
                .clear_bit()
                .rst_en_hmac()
                .clear_bit()
                .rst_en_ecdsa()
                .clear_bit()
        });
        Self(sha)
    }

    pub fn digest(&mut self, data: &[u8]) -> Option<[u8; 32]> {
        if self.0.busy().read().state().bit() {
            return None;
        }
        // SAFETY: SHA_MODE=2 selects SHA-256 on hw_ver1 (sha_reg.h).
        self.0.mode().write(|w| unsafe { w.mode().bits(2) });
        let mut first = true;
        let mut block = |bytes: &[u8; 64]| {
            for (reg, word) in self.0.m_mem_iter().zip(bytes.as_chunks::<4>().0) {
                let value = u32::from_le_bytes(*word);
                // SAFETY: the message registers accept arbitrary byte strings.
                reg.write(|w| unsafe { w.bits(value) });
            }
            if first {
                self.0.start().write(|w| w.start().set_bit());
                first = false;
            } else {
                self.0.continue_().write(|w| w.continue_().set_bit());
            }
            time::wait_until(|| !self.0.busy().read().state().bit())
        };
        let (chunks, rem) = data.as_chunks::<64>();
        for bytes in chunks {
            block(bytes)?;
        }
        let mut tail = [0; 64];
        tail[..rem.len()].copy_from_slice(rem);
        tail[rem.len()] = 0x80;
        if rem.len() >= 56 {
            block(&tail)?;
            tail.fill(0);
        }
        tail[56..].copy_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        block(&tail)?;
        let mut digest = [0; 32];
        for (out, reg) in digest
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.0.h_mem_iter())
        {
            *out = reg.read().bits().to_le_bytes();
        }
        Some(digest)
    }

    pub fn self_test(&mut self) -> bool {
        // FIPS 180-4 test message: padding crosses the block boundary.
        self.digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")
            == Some([
                0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8, 0xe5, 0xc0, 0x26, 0x93, 0x0c, 0x3e,
                0x60, 0x39, 0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67, 0xf6, 0xec, 0xed, 0xd4,
                0x19, 0xdb, 0x06, 0xc1,
            ])
    }
}
