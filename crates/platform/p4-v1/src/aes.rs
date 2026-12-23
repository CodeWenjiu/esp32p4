//! Verify the ECO1 AES register path using public FIPS 197 examples only.
//! This is a peripheral diagnostic, not a message encryption API.
use crate::time;
use esp32p4::{AES, HP_SYS_CLKRST};

pub fn self_test(aes: AES, clocks: &HP_SYS_CLKRST) -> bool {
    clocks
        .peri_clk_ctrl25()
        .modify(|_, w| w.crypto_aes_clk_en().set_bit());
    clocks.hp_rst_en2().modify(|_, w| w.rst_en_aes().set_bit());
    clocks.hp_rst_en2().modify(|_, w| {
        w.rst_en_aes()
            .clear_bit()
            .rst_en_crypto()
            .clear_bit()
            .rst_en_ds()
            .clear_bit()
    });
    // Public test key bytes 00..1f; AES-128 uses the first four words.
    for (i, reg) in aes.key_iter().enumerate() {
        // SAFETY: a key register accepts an arbitrary little-endian word.
        reg.write(|w| unsafe { w.bits(0x0302_0100 + i as u32 * 0x0404_0404) });
    }
    let plain = [0x3322_1100, 0x7766_5544, 0xbbaa_9988, 0xffee_ddcc];
    let cases = [
        (0, [0xd8e0_c469, 0x3004_7b6a, 0x80b7_cdd8, 0x5ac5_b470]),
        (2, [0xcab7_a28e, 0xbf45_6751, 0x9049_fcea, 0x8960_494b]),
    ];
    let ok = cases.into_iter().all(|(mode, cipher)| {
        for (op, input, expected) in [(mode, plain, cipher), (mode | 4, cipher, plain)] {
            // SAFETY: hw_ver1 aes_reg.h modes 0/2 (encrypt) or 4/6 (decrypt).
            aes.mode().write(|w| unsafe { w.mode().bits(op) });
            for (reg, word) in aes.text_in_iter().zip(input) {
                reg.write(|w| unsafe { w.bits(word) });
            }
            aes.trigger().write(|w| w.trigger().set_bit());
            if time::wait_until(|| aes.state().read().state().bits() == 0).is_none()
                || aes
                    .text_out_iter()
                    .zip(expected)
                    .any(|(reg, word)| reg.read().bits() != word)
            {
                return false;
            }
        }
        true
    });
    clocks.hp_rst_en2().modify(|_, w| w.rst_en_aes().set_bit());
    clocks
        .peri_clk_ctrl25()
        .modify(|_, w| w.crypto_aes_clk_en().clear_bit());
    ok
}
