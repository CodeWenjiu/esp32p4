use esp32p4::{GPIO, IO_MUX, LP_IO_MUX};

/// Exclusive GPIO matrix and pad configuration. Leave unselected pins (including
/// USB Serial/JTAG and the boot straps) in their bootloader configuration.
pub struct Gpio {
    regs: GPIO,
    mux: IO_MUX,
    lp: LP_IO_MUX,
}

impl Gpio {
    pub(crate) fn new(regs: GPIO, mux: IO_MUX, lp: LP_IO_MUX) -> Self {
        Self { regs, mux, lp }
    }

    fn configure(&mut self, pin: usize, input: bool) {
        assert!(pin < 55);
        // SAFETY: disable only this pad before switching its mux. Function 1
        // selects the HP GPIO matrix, drive strength 2 is the normal pad drive.
        unsafe {
            if pin < 32 {
                self.regs
                    .enable_w1tc()
                    .write(|w| w.enable_w1tc().bits(1 << pin));
            } else {
                self.regs
                    .enable1_w1tc()
                    .write(|w| w.enable1_w1tc().bits(1 << (pin - 32)));
            }
            self.mux.gpio(pin).write(|w| {
                w.mcu_sel()
                    .bits(1)
                    .fun_drv()
                    .bits(2)
                    .fun_ie()
                    .bit(input)
                    .fun_wpu()
                    .bit(input)
            });
        }
        if pin < 16 {
            self.lp.pad(pin).modify(|_, w| w.mux_sel().clear_bit());
        }
    }

    pub fn input_pull_up(&mut self, pin: usize) {
        self.configure(pin, true);
        self.regs
            .func_out_sel_cfg(pin)
            .write(|w| w.oen_sel().set_bit());
    }

    pub fn is_low(&self, pin: usize) -> bool {
        assert!(pin < 55);
        if pin < 32 {
            self.regs.in_().read().bits() & (1 << pin) == 0
        } else {
            self.regs.in1().read().bits() & (1 << (pin - 32)) == 0
        }
    }

    pub(crate) fn output(&mut self, pin: usize, signal: u16) {
        self.configure(pin, false);
        self.regs.pin(pin).modify(|_, w| w.pad_driver().clear_bit());
        // SAFETY: the caller supplies a peripheral signal index. Use the GPIO
        // enable bit so the idle level remains driven between transmissions.
        unsafe {
            self.regs
                .func_out_sel_cfg(pin)
                .write(|w| w.out_sel().bits(signal).oen_sel().set_bit());
            if pin < 32 {
                self.regs
                    .enable_w1ts()
                    .write(|w| w.enable_w1ts().bits(1 << pin));
            } else {
                self.regs
                    .enable1_w1ts()
                    .write(|w| w.enable1_w1ts().bits(1 << (pin - 32)));
            }
        }
    }
}
