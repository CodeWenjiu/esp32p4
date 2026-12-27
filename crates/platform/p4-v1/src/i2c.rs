//! ESP32-P4 ECO1 I2C0 master driver using the 40 MHz XTAL clock.

use crate::{Gpio, time};
use esp32p4::{HP_SYS_CLKRST, I2C0};

const SIGNAL_SCL: u16 = 68;
const SIGNAL_SDA: u16 = 69;
const FIFO_LEN: usize = 32;
const TIMEOUT_US: u64 = 25_000;
const INTR_MASK: u32 = 0x0003_ffff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Nack,
    ArbitrationLost,
    Timeout,
    Incomplete,
    InvalidLength,
}

pub struct I2c {
    regs: I2C0,
}

impl I2c {
    pub(crate) fn new(
        regs: I2C0,
        hp: &HP_SYS_CLKRST,
        gpio: &mut Gpio,
        sda: usize,
        scl: usize,
    ) -> Self {
        hp.soc_clk_ctrl2()
            .modify(|_, w| w.i2c0_apb_clk_en().set_bit());
        // ECO1 has no I2C_CLK_CONF at +0x54. The entire divider lives in
        // HP_SYS_CLKRST (see ESP-IDF i2c_ll_master_set_bus_timing).
        hp.peri_clk_ctrl10().modify(|_, w| unsafe {
            w.i2c0_clk_src_sel().clear_bit();
            w.i2c0_clk_div_num().bits(0);
            w.i2c0_clk_div_numerator().bits(0);
            w.i2c0_clk_div_denominator().bits(0);
            w.i2c0_clk_en().set_bit()
        });
        Self::hardware_reset(hp);

        gpio.open_drain_inout(sda, SIGNAL_SDA);
        gpio.open_drain_inout(scl, SIGNAL_SCL);

        let mut i2c = Self { regs };
        i2c.configure_100khz();
        i2c
    }

    fn hardware_reset(hp: &esp32p4::hp_sys_clkrst::RegisterBlock) {
        hp.hp_rst_en1().modify(|_, w| w.rst_en_i2c0().set_bit());
        hp.hp_rst_en1().modify(|_, w| w.rst_en_i2c0().clear_bit());
    }

    fn configure_100khz(&mut self) {
        // 40 MHz XTAL -> half_cycle = 200 ticks at 100 kHz.
        unsafe {
            self.regs.ctr().write(|w| {
                w.sda_force_out()
                    .open_drain()
                    .scl_force_out()
                    .open_drain()
                    .ms_mode()
                    .set_bit()
                    .clk_en()
                    .set_bit()
                    .arbitration_en()
                    .clear_bit()
            });
            self.regs
                .scl_low_period()
                .write(|w| w.scl_low_period().bits(199));
            self.regs.scl_high_period().write(|w| {
                w.scl_high_period()
                    .bits(102)
                    .scl_wait_high_period()
                    .bits(98)
            });
            self.regs.sda_hold().write(|w| w.time().bits(49));
            self.regs.sda_sample().write(|w| w.time().bits(99));
            self.regs.scl_rstart_setup().write(|w| w.time().bits(199));
            self.regs.scl_stop_setup().write(|w| w.time().bits(199));
            self.regs.scl_start_hold().write(|w| w.time().bits(199));
            self.regs.scl_stop_hold().write(|w| w.time().bits(199));
            self.regs.filter_cfg().write(|w| {
                w.scl_filter_thres()
                    .bits(7)
                    .sda_filter_thres()
                    .bits(7)
                    .scl_filter_en()
                    .set_bit()
                    .sda_filter_en()
                    .set_bit()
            });
            // 2^17 XTAL cycles (~3.28 ms), before the transaction deadline.
            self.regs
                .to()
                .write(|w| w.time_out_value().bits(17).time_out_en().set_bit());
            self.regs
                .scl_st_time_out()
                .write(|w| w.scl_st_to().bits(0x10));
            self.regs
                .scl_main_st_time_out()
                .write(|w| w.scl_main_st_to().bits(0x10));
        }
        self.regs.int_ena().write(|w| unsafe { w.bits(0) });
        self.reset_fifos();
        self.regs.int_clr().write(|w| unsafe { w.bits(INTR_MASK) });
        self.update();
    }

    fn update(&self) {
        self.regs.ctr().modify(|_, w| w.conf_upgate().set_bit());
    }

    fn reset_fifos(&self) {
        self.regs.fifo_conf().write(|w| unsafe {
            w.tx_fifo_rst()
                .set_bit()
                .rx_fifo_rst()
                .set_bit()
                .nonfifo_en()
                .clear_bit()
                .fifo_prt_en()
                .set_bit()
                .rxfifo_wm_thrhd()
                .bits(1)
                .txfifo_wm_thrhd()
                .bits(8)
        });
        self.regs
            .fifo_conf()
            .modify(|_, w| w.tx_fifo_rst().clear_bit().rx_fifo_rst().clear_bit());
        self.update();
    }

    fn clear_unused_cmds(&self, from: usize) {
        for idx in from..8 {
            self.regs.comd(idx).write(|w| unsafe { w.bits(0) });
        }
    }

    fn recover(&mut self) {
        // ESP32-P4 does not have a reliable software FSM reset; pulse the
        // peripheral reset bit in HP_SYS_CLKRST and restore registers.
        // SAFETY: only touches the I2C0 reset bit; clock tree registers are untouched.
        let hp = unsafe { &*HP_SYS_CLKRST::PTR };
        Self::hardware_reset(hp);
        self.configure_100khz();
    }

    fn write_byte(&self, byte: u8) {
        self.regs
            .data()
            .write(|w| unsafe { w.fifo_rdata().bits(byte) });
    }

    fn read_byte(&self) -> u8 {
        self.regs.data().read().fifo_rdata().bits()
    }

    fn check_errors(&self) -> Result<(), Error> {
        let raw = self.regs.int_raw().read();
        if raw.nack().bit_is_set() {
            return Err(Error::Nack);
        }
        if raw.arbitration_lost().bit_is_set() {
            return Err(Error::ArbitrationLost);
        }
        if raw.time_out().bit_is_set()
            || raw.scl_st_to().bit_is_set()
            || raw.scl_main_st_to().bit_is_set()
        {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    fn all_commands_done(&self, count: usize) -> bool {
        for idx in 0..count {
            let cmd = self.regs.comd(idx).read();
            if !cmd.command_done().bit_is_set() {
                return false;
            }
        }
        true
    }

    fn start(&mut self, commands: usize) -> Transfer<'_> {
        self.regs.int_clr().write(|w| unsafe { w.bits(INTR_MASK) });
        self.regs.ctr().modify(|_, w| w.trans_start().set_bit());
        Transfer {
            bus: self,
            commands,
            start: time::micros(),
            done: false,
        }
    }

    fn run_transaction(&mut self, commands: usize) -> Result<(), Error> {
        let mut transfer = self.start(commands);
        while !transfer.complete()? {
            core::hint::spin_loop();
        }
        Ok(())
    }

    /// Write up to 31 bytes to a 7-bit target during startup.
    pub fn blocking_write(&mut self, addr: u8, data: &[u8]) -> Result<(), Error> {
        self.prepare_write(addr, data)?;
        self.run_transaction(3)
    }

    pub async fn write(&mut self, addr: u8, data: &[u8]) -> Result<(), Error> {
        self.prepare_write(addr, data)?;
        self.start(3).wait(1 + data.len()).await
    }

    fn prepare_write(&mut self, addr: u8, data: &[u8]) -> Result<(), Error> {
        if 1 + data.len() > FIFO_LEN {
            return Err(Error::InvalidLength);
        }
        self.reset_fifos();
        self.regs.comd(0).write(|w| w.opcode().rstart());
        self.regs.comd(1).write(|w| unsafe {
            w.opcode()
                .write()
                .byte_num()
                .bits((1 + data.len()) as u8)
                .ack_check_en()
                .set_bit()
                .ack_exp()
                .clear_bit()
        });
        self.regs.comd(2).write(|w| w.opcode().stop());
        self.clear_unused_cmds(3);
        self.update();

        self.write_byte(addr << 1);
        for &byte in data {
            self.write_byte(byte);
        }
        Ok(())
    }

    /// Write a short command/register slice (<= 30 bytes) then read up to 32 bytes.
    pub async fn write_read(
        &mut self,
        addr: u8,
        write: &[u8],
        read: &mut [u8],
    ) -> Result<(), Error> {
        let commands = self.prepare_write_read(addr, write, read.len())?;
        self.start(commands)
            .wait(2 + write.len() + read.len())
            .await?;
        self.receive(read)
    }

    pub fn blocking_write_read(
        &mut self,
        addr: u8,
        write: &[u8],
        read: &mut [u8],
    ) -> Result<(), Error> {
        let commands = self.prepare_write_read(addr, write, read.len())?;
        self.run_transaction(commands)?;
        self.receive(read)
    }

    fn prepare_write_read(&mut self, addr: u8, write: &[u8], len: usize) -> Result<usize, Error> {
        if len == 0 || len > FIFO_LEN || 2 + write.len() > FIFO_LEN {
            return Err(Error::InvalidLength);
        }
        self.reset_fifos();

        let mut idx = 0;
        self.regs.comd(idx).write(|w| w.opcode().rstart());
        idx += 1;
        self.regs.comd(idx).write(|w| unsafe {
            w.opcode()
                .write()
                .byte_num()
                .bits((1 + write.len()) as u8)
                .ack_check_en()
                .set_bit()
                .ack_exp()
                .clear_bit()
        });
        idx += 1;
        self.regs.comd(idx).write(|w| w.opcode().rstart());
        idx += 1;
        self.regs.comd(idx).write(|w| unsafe {
            w.opcode()
                .write()
                .byte_num()
                .bits(1)
                .ack_check_en()
                .set_bit()
                .ack_exp()
                .clear_bit()
        });
        idx += 1;
        if len > 1 {
            self.regs.comd(idx).write(|w| unsafe {
                w.opcode()
                    .read()
                    .byte_num()
                    .bits((len - 1) as u8)
                    .ack_value()
                    .clear_bit()
            });
            idx += 1;
        }
        self.regs
            .comd(idx)
            .write(|w| unsafe { w.opcode().read().byte_num().bits(1).ack_value().set_bit() });
        idx += 1;
        self.regs.comd(idx).write(|w| w.opcode().stop());
        idx += 1;
        self.clear_unused_cmds(idx);
        self.update();

        self.write_byte(addr << 1);
        for &byte in write {
            self.write_byte(byte);
        }
        self.write_byte((addr << 1) | 1);

        Ok(idx)
    }

    fn receive(&mut self, read: &mut [u8]) -> Result<(), Error> {
        if usize::from(self.regs.sr().read().rxfifo_cnt().bits()) < read.len() {
            self.recover();
            return Err(Error::Incomplete);
        }
        for byte in read.iter_mut() {
            *byte = self.read_byte();
        }
        Ok(())
    }

    /// Read up to 32 bytes directly from a 7-bit target.
    pub fn blocking_read(&mut self, addr: u8, read: &mut [u8]) -> Result<(), Error> {
        if read.is_empty() || read.len() > FIFO_LEN {
            return Err(Error::InvalidLength);
        }
        self.reset_fifos();

        let mut idx = 0;
        self.regs.comd(idx).write(|w| w.opcode().rstart());
        idx += 1;
        self.regs.comd(idx).write(|w| unsafe {
            w.opcode()
                .write()
                .byte_num()
                .bits(1)
                .ack_check_en()
                .set_bit()
                .ack_exp()
                .clear_bit()
        });
        idx += 1;
        if read.len() > 1 {
            self.regs.comd(idx).write(|w| unsafe {
                w.opcode()
                    .read()
                    .byte_num()
                    .bits((read.len() - 1) as u8)
                    .ack_value()
                    .clear_bit()
            });
            idx += 1;
        }
        self.regs
            .comd(idx)
            .write(|w| unsafe { w.opcode().read().byte_num().bits(1).ack_value().set_bit() });
        idx += 1;
        self.regs.comd(idx).write(|w| w.opcode().stop());
        idx += 1;
        self.clear_unused_cmds(idx);
        self.update();

        self.write_byte((addr << 1) | 1);

        self.run_transaction(idx)?;
        self.receive(read)
    }
}

// Retain exclusive access until STOP, including when a waiting task is cancelled.
struct Transfer<'a> {
    bus: &'a mut I2c,
    commands: usize,
    start: u64,
    done: bool,
}

impl Transfer<'_> {
    fn complete(&mut self) -> Result<bool, Error> {
        self.bus.check_errors()?;
        if self.bus.regs.int_raw().read().trans_complete().bit_is_set()
            && self.bus.all_commands_done(self.commands)
        {
            self.bus.check_errors()?;
            self.bus
                .regs
                .int_clr()
                .write(|w| unsafe { w.bits(INTR_MASK) });
            self.done = true;
        } else if time::micros().wrapping_sub(self.start) >= TIMEOUT_US {
            return Err(Error::Timeout);
        }
        Ok(self.done)
    }

    async fn wait(mut self, bytes: usize) -> Result<(), Error> {
        // At 100 kHz each byte including ACK takes 90 us. Only poll after
        // that wire time, allowing extra time for START/STOP and stretching.
        embassy_time::Timer::after_micros(bytes as u64 * 90 + 60).await;
        while !self.complete()? {
            embassy_time::Timer::after_micros(100).await;
        }
        Ok(())
    }
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.bus.recover();
        }
    }
}
