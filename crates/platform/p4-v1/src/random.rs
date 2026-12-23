//! ECO1 startup-only ADC noise source, before TSENS claims the SAR bus.
//! A conversion and variation check is not a cryptographic entropy estimate.
use crate::{
    analog::{Block, Bus},
    time,
};
use esp32p4::{ADC, HP_SYS_CLKRST, LP_ADC, LP_SYS};

/// Capture a boot sample without leaving the ADC running. Never expose raw
/// samples on USB. No use of the ECO3-only LP_TRNG peripheral.
pub fn sample(
    hp: &HP_SYS_CLKRST,
    bus: &mut Bus,
    adc: ADC,
    lp: LP_ADC,
    sys: LP_SYS,
) -> Option<[u32; 8]> {
    let mut sar = bus.select(Block::Sar)?;
    let saved = [sar.read(9)?, sar.read(1)?, sar.read(0)?];
    let source = hp.peri_clk_ctrl22().read().adc_clk_src_sel().bits();
    let clock = hp.peri_clk_ctrl23().read().bits();
    let enabled = hp.soc_clk_ctrl2().read().adc_apb_clk_en().bit();
    let mux = lp.meas1_mux().read().sar1_dig_force().bit();
    let start = lp.meas1_ctrl2().read().meas1_start_force().bit();
    let pad = lp.meas1_ctrl2().read().sar1_en_pad_force().bit();
    let reset = || {
        hp.hp_rst_en2().modify(|_, w| w.rst_en_adc().set_bit());
        hp.hp_rst_en2().modify(|_, w| w.rst_en_adc().clear_bit());
    };
    reset();
    hp.soc_clk_ctrl2()
        .modify(|_, w| w.adc_apb_clk_en().set_bit());
    // SAFETY: IDF bootloader_random_esp32p4.c: XTAL, no fractional divider.
    hp.peri_clk_ctrl22()
        .modify(|_, w| unsafe { w.adc_clk_src_sel().bits(0) });
    hp.peri_clk_ctrl23().modify(|_, w| unsafe {
        w.adc_clk_en()
            .set_bit()
            .adc_clk_div_num()
            .bits(0)
            .adc_clk_div_numerator()
            .bits(0)
            .adc_clk_div_denominator()
            .bits(0)
    });
    adc.ctrl().modify(|_, w| w.sar_clk_gated().set_bit());
    let result = (|| {
        // DTEST=0, ENT=1 and ADC1 initial code 2166. Preserve unrelated bits.
        sar.write(9, (saved[0] & !0x1f) | 0x10)?;
        sar.write(1, (saved[1] & !0xf) | 8)?;
        sar.write(0, 0x76)?;
        // SAFETY: repeat the ADC1 channel 10 / 12 dB internal noise pattern
        // in all four 6-bit slots. No GPIO mux or external pad is selected.
        const ITEM: u32 = (10 << 2) | 3;
        adc.sar1_patt_tab1()
            .write(|w| unsafe { w.bits(ITEM * 0x41041) });
        lp.meas1_mux().modify(|_, w| w.sar1_dig_force().set_bit());
        lp.meas1_ctrl2().modify(|_, w| {
            w.meas1_start_force()
                .set_bit()
                .sar1_en_pad_force()
                .set_bit()
        });
        adc.ctrl().modify(|_, w| unsafe {
            w.sar1_patt_len()
                .bits(0)
                .xpd_sar1_force()
                .pu()
                .sar_clk_div()
                .bits(15)
        });
        adc.ctrl2().modify(|_, w| unsafe {
            w.timer_target()
                .bits(100)
                .timer_sel()
                .set_bit()
                .timer_en()
                .set_bit()
        });
        let mut samples = [0u32; 8];
        for word in &mut samples {
            for _ in 0..4 {
                adc.int_clr().write(|w| w.adc1_done().clear_bit_by_one());
                time::wait_until(|| adc.int_raw().read().adc1_done().bit())?;
                let since = time::micros();
                while time::micros() - since < 14 {
                    *word ^= sys.rng_data().read().bits();
                }
                *word ^= sys.rng_data().read().bits();
            }
        }
        samples.windows(2).all(|w| w[0] != w[1]).then_some(samples)
    })();
    adc.ctrl2().modify(|_, w| w.timer_en().clear_bit());
    adc.ctrl()
        .modify(|_, w| w.xpd_sar1_force().pd().sar_clk_gated().clear_bit());
    lp.meas1_mux().modify(|_, w| w.sar1_dig_force().bit(mux));
    lp.meas1_ctrl2().modify(|_, w| {
        w.meas1_start_force()
            .bit(start)
            .sar1_en_pad_force()
            .bit(pad)
    });
    reset();
    // SAFETY: restore the unmodified clock configuration from this boot.
    hp.peri_clk_ctrl23().write(|w| unsafe { w.bits(clock) });
    hp.peri_clk_ctrl22()
        .modify(|_, w| unsafe { w.adc_clk_src_sel().bits(source) });
    hp.soc_clk_ctrl2()
        .modify(|_, w| w.adc_apb_clk_en().bit(enabled));
    for (reg, data) in [9, 1, 0].into_iter().zip(saved) {
        sar.write(reg, data)?;
    }
    result
}
