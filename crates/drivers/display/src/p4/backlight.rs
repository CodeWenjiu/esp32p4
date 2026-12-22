//! Active-high PWM backlight. esp-hal 1.3 does not expose an LEDC driver on P4.
use esp_hal::{
    gpio::{Level, Output, OutputPin},
    peripherals::{GPIO, HP_SYS_CLKRST, LEDC},
};

// ESP32-P4 gpio_sig_map.h: LEDC_LS_SIG_OUT_PAD_OUT0_IDX.
const LEDC_OUT0: u16 = 126;
const RESOLUTION: u8 = 12;
const PERIOD: u32 = 1 << RESOLUTION;

/// Owns LEDC (including its shared clock) and the backlight pin. Uses timer 0 / channel 0.
pub struct Backlight {
    _ledc: LEDC<'static>,
    _output: Output<'static>,
    pin: usize,
    percent: u8,
}

impl Backlight {
    /// Start dark. The panel enables PWM only after scanout is stable.
    pub fn new(ledc: LEDC<'static>, pin: impl OutputPin + 'static) -> Self {
        let number = pin.number() as usize;
        let output = Output::new(pin, Level::Low, Default::default());
        // HP_SYS_CLKRST registers also gate unrelated peripherals on the boot hart.
        critical_section::with(|_| {
            let clocks = HP_SYS_CLKRST::regs();
            clocks
                .soc_clk_ctrl3()
                .modify(|_, w| w.ledc_apb_clk_en().set_bit());
            clocks.hp_rst_en1().modify(|_, w| w.rst_en_ledc().set_bit());
            clocks
                .hp_rst_en1()
                .modify(|_, w| w.rst_en_ledc().clear_bit());
            // SAFETY: P4 ledc_ll_set_slow_clk_sel selects XTAL with 0.
            clocks
                .peri_clk_ctrl22()
                .modify(|_, w| unsafe { w.ledc_clk_src_sel().bits(0).ledc_clk_en().set_bit() });
        });

        let regs = LEDC::regs();
        let timer = regs.timer(0).conf();
        // SAFETY: 18-bit Q10.8 divisor 2, 12-bit counter: 40 MHz / 2 / 4096 ≈ 4.88 kHz.
        timer.write(|w| unsafe {
            w.duty_res()
                .bits(RESOLUTION)
                .clk_div()
                .bits(2 << 8)
                .para_up()
                .set_bit()
        });
        timer.modify(|_, w| w.rst().clear_bit());

        // As in P4 ledc_duty_config, use one zero-scale step for constant duty.
        // Unused gamma RAM can contain stale steps even after peripheral reset.
        for i in 1..16 {
            regs.ch_gamma_range(i).reset();
        }
        // SAFETY: one cycle, one step, one range; all fit their respective fields.
        unsafe {
            regs.ch_gamma_range(0).write(|w| {
                w.duty_inc()
                    .set_bit()
                    .duty_cycle()
                    .bits(1)
                    .duty_num()
                    .bits(1)
            });
            regs.ch_gamma_conf(0)
                .write(|w| w.ch_gamma_entry_num().bits(1));
        }
        // SAFETY: Output owns this pin and has enabled it low. Only replace its
        // data source; channel 0 resets to disabled with a low idle level.
        GPIO::regs()
            .func_out_sel_cfg(number)
            .write(|w| unsafe { w.out_sel().bits(LEDC_OUT0).oen_sel().set_bit() });
        Self {
            _ledc: ledc,
            _output: output,
            pin: number,
            percent: 0,
        }
    }

    pub(super) fn set_brightness(&mut self, percent: u8) {
        let percent = percent.min(100);
        if self.percent == percent {
            return;
        }
        let ticks = (u32::from(percent) * PERIOD + 50) / 100;
        let ch = LEDC::regs().ch(0);
        // SAFETY: duty has four fractional bits; even 100% (4096 ticks) fits.
        ch.duty().write(|w| unsafe { w.duty().bits(ticks << 4) });
        ch.conf1().write(|w| w.duty_start().set_bit());
        ch.conf0()
            .write(|w| w.sig_out_en().bit(percent != 0).para_up().set_bit());
        self.percent = percent;
    }
}

impl Drop for Backlight {
    fn drop(&mut self) {
        // Restore the GPIO's low output latch before stopping the PWM clock.
        GPIO::regs().func_out_sel_cfg(self.pin).reset();
        critical_section::with(|_| {
            let clocks = HP_SYS_CLKRST::regs();
            clocks
                .peri_clk_ctrl22()
                .modify(|_, w| w.ledc_clk_en().clear_bit());
            clocks
                .soc_clk_ctrl3()
                .modify(|_, w| w.ledc_apb_clk_en().clear_bit());
        });
    }
}
