//! ECO1 analog I²C master. Only accessible during single-hart startup.
use crate::time;
use esp32p4::{LP_I2C_ANA_MST, LP_PERI, PMU};

pub struct Bus(LP_I2C_ANA_MST);

pub enum Block {
    Mpll,
    Sar,
}

pub struct Device<'a> {
    bus: &'a mut Bus,
    slave: u32,
}

impl Bus {
    pub fn new(regs: LP_I2C_ANA_MST, lp: &LP_PERI, pmu: &PMU) -> Self {
        lp.clk_en().modify(|_, w| w.ck_en_lp_i2cmst().set_bit());
        pmu.rf_pwc().modify(|_, w| w.perif_i2c_rstb().clear_bit());
        pmu.rf_pwc().modify(|_, w| w.xpd_perif_i2c().set_bit());
        pmu.rf_pwc().modify(|_, w| w.perif_i2c_rstb().set_bit());
        regs.clk160m()
            .modify(|_, w| w.clk_i2c_mst_sel_160m().set_bit());
        Self(regs)
    }

    fn idle(&self) -> Option<()> {
        time::wait_until(|| !self.0.i2c0_ctrl().read().i2c0_busy().bit())
    }

    pub fn select(&mut self, block: Block) -> Option<Device<'_>> {
        let (slave, mask) = match block {
            Block::Mpll => (0x63, 1 << 9),
            Block::Sar => (0x69, 1 << 7),
        };
        self.idle()?;
        // SAFETY: esp_rom_regi2c_esp32p4.c master 0 selection. The borrow
        // prevents a second user from changing the selected analog block.
        unsafe {
            self.0.ana_conf2().modify(|_, w| w.ana_conf2().bits(0));
            self.0.ana_conf1().modify(|_, w| w.ana_conf1().bits(0));
            self.0.ana_conf2().modify(|_, w| w.ana_conf2().bits(mask));
        }
        Some(Device { bus: self, slave })
    }
}

impl Device<'_> {
    fn transfer(&mut self, reg: u8, data: Option<u8>) -> Option<u8> {
        let op = data.map_or(0, |v| (1 << 24) | (u32::from(v) << 16));
        // SAFETY: master 0 format: write strobe, data, register, slave.
        self.bus
            .0
            .i2c0_ctrl()
            .write(|w| unsafe { w.i2c0_ctrl().bits(op | (u32::from(reg) << 8) | self.slave) });
        self.bus.idle()?;
        Some((self.bus.0.i2c0_ctrl().read().bits() >> 16) as u8)
    }
    pub fn read(&mut self, reg: u8) -> Option<u8> {
        self.transfer(reg, None)
    }
    pub fn write(&mut self, reg: u8, data: u8) -> Option<()> {
        self.transfer(reg, Some(data)).map(|_| ())
    }
}
