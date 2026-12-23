//! ECO1 RMT TX0, single block, one-shot output. No refill ISR or DMA.
#[cfg(target_os = "none")]
use esp32p4::{HP_SYS_CLKRST, RMT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Transmit,
    Length,
    Timing,
}

// XTAL at 40 MHz is independent of CPU/APB frequency changes.
fn symbol((high, low): (u32, u32)) -> Result<u32, Error> {
    const NS: u32 = 25;
    let valid = |ns: u32| ns.is_multiple_of(NS) && (NS..=0x7fff * NS).contains(&ns);
    if !valid(high) || !valid(low) {
        return Err(Error::Timing);
    }
    Ok((high / NS) | (1 << 15) | ((low / NS) << 16))
}

#[cfg(target_os = "none")]
pub struct Tx {
    regs: RMT,
    started: bool,
}

#[cfg(target_os = "none")]
impl Tx {
    pub(crate) fn new(regs: RMT, hp: &HP_SYS_CLKRST, gpio: &mut crate::Gpio, pin: usize) -> Self {
        hp.soc_clk_ctrl2()
            .modify(|_, w| w.rmt_sys_clk_en().set_bit());
        hp.hp_rst_en1().modify(|_, w| w.rst_en_rmt().set_bit());
        hp.hp_rst_en1().modify(|_, w| w.rst_en_rmt().clear_bit());
        // SAFETY: on P4 the source lives in HP_SYS_CLKRST, not SYS_CONF.
        // Source 0 is XTAL, integer divider encoded as N-1, no fraction.
        hp.peri_clk_ctrl22().modify(|_, w| unsafe {
            w.rmt_clk_src_sel()
                .bits(0)
                .rmt_clk_div_num()
                .bits(0)
                .rmt_clk_div_numerator()
                .bits(0)
                .rmt_clk_div_denominator()
                .bits(0)
                .rmt_clk_en()
                .set_bit()
        });
        regs.sys_conf().modify(|_, w| {
            w.clk_en()
                .set_bit()
                .mem_clk_force_on()
                .set_bit()
                .mem_force_pd()
                .clear_bit()
                .apb_fifo_mask()
                .set_bit()
        });
        regs.ref_cnt_rst().write(|w| w.ch0().set_bit());
        // SAFETY: one 48-word memory block, channel divider 1, idle low.
        regs.ch0_tx_conf0().write(|w| unsafe {
            w.div_cnt()
                .bits(1)
                .mem_size()
                .bits(1)
                .carrier_en()
                .clear_bit()
                .idle_out_lv()
                .clear_bit()
                .idle_out_en()
                .set_bit()
                .conf_update()
                .set_bit()
        });
        gpio.output(pin, 246); // RMT_SIG_PAD_OUT0
        Self {
            regs,
            started: false,
        }
    }

    /// Start a burst of high/low pairs in ns (multiples of 25). Only reuse the
    /// channel after hardware acknowledges the previous end marker. The caller
    /// retains no buffers and need not wake again at the end of the burst.
    pub fn try_send(&mut self, pulses: &[(u32, u32)]) -> Result<(), Error> {
        if pulses.is_empty() || pulses.len() >= 48 {
            return Err(Error::Length);
        }
        let r = &self.regs;
        if self.started {
            let status = r.int_raw().read();
            if status.ch0_tx_err().bit() {
                return Err(Error::Transmit);
            }
            if !status.ch0_tx_end().bit() {
                return Err(Error::Busy);
            }
        }
        let conf = r.ch0_tx_conf0();
        conf.modify(|_, w| w.mem_rd_rst().set_bit().apb_mem_rst().set_bit());
        conf.modify(|_, w| w.mem_rd_rst().clear_bit().apb_mem_rst().clear_bit());
        let ram = (RMT::PTR as usize + 0x800) as *mut u32;
        for (i, &pulse) in pulses.iter().enumerate() {
            let word = symbol(pulse)?;
            // SAFETY: ECO1 RMTMEM is at RMT+0x800. TX0 owns the idle first
            // block; the length check leaves one word for the end marker.
            unsafe { ram.add(i).write_volatile(word) };
        }
        // SAFETY: the zero-duration symbol is inside the same idle TX0 block.
        unsafe { ram.add(pulses.len()).write_volatile(0) };
        r.int_clr().write(|w| {
            w.ch0_tx_end()
                .clear_bit_by_one()
                .ch0_tx_err()
                .clear_bit_by_one()
        });
        conf.modify(|_, w| w.conf_update().set_bit());
        conf.modify(|_, w| w.tx_start().set_bit());
        self.started = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_then_low_on_an_exact_40mhz_grid() {
        assert_eq!(symbol((350, 900)), Ok(0x0024_800e));
        assert_eq!(symbol((850, 400)), Ok(0x0010_8022));
        assert_eq!(symbol((25, 25 * 32767)), Ok(0x7fff_8001));
        for pair in [(0, 25), (25, 0), (26, 50), (25, 32768 * 25)] {
            assert_eq!(symbol(pair), Err(Error::Timing));
        }
    }
}
