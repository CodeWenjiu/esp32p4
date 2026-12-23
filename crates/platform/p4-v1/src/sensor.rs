//! P4 ECO1 LP_TSENS. Only startup accesses the shared SAR analog bus.
use crate::{
    Temperature,
    analog::{Block, Bus},
};
use esp32p4::{EFUSE, LP_PERI, LP_TSENS};

pub struct Sensor {
    regs: LP_TSENS,
    trim: Option<i32>,
}

impl Sensor {
    /// Called before interrupts. Allow at least 300 us to settle before sampling.
    pub(crate) fn new(regs: LP_TSENS, lp: &LP_PERI, bus: &mut Bus, efuse: &EFUSE) -> Option<Self> {
        lp.clk_en().modify(|_, w| w.ck_en_lp_tsens().set_bit());
        lp.reset_en().modify(|_, w| w.rst_en_lp_tsens().set_bit());
        lp.reset_en().modify(|_, w| w.rst_en_lp_tsens().clear_bit());
        let mut sar = bus.select(Block::Sar)?;
        let dac = sar.read(6)? | 0x0f; // TSENS_DAC: offset 0, -10..80 °C
        sar.write(6, dac)?;
        if sar.read(6)? != dac {
            return None;
        }
        regs.ctrl().modify(|_, w| w.power_up().set_bit());
        regs.wakeup_ctrl().modify(|_, w| w.wakeup_en().set_bit());
        regs.ctrl().modify(|_, w| w.sample_en().set_bit());
        // BLK10 bit 96, read-only. RD_DIS[6] protects the entire block.
        let trim = if efuse.rd_repeat_data0().read().rd_dis().bits() & (1 << 6) == 0 {
            Temperature::trim(efuse.rd_sys_part2_data3().read().bits())
        } else {
            None
        };
        Some(Self { regs, trim })
    }

    pub fn sample(&self) -> Option<Temperature> {
        // OUT is latched. READY isn't held high between conversions.
        Temperature::from_raw(self.regs.ctrl().read().out().bits(), self.trim)
    }
}
