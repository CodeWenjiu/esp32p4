//! ECO1 CPLL stays at 360 MHz. Keep SYS /1 and APB at 90 MHz at each endpoint.
use crate::{
    clock_plan::{Change, dividers, transition},
    time,
};
use esp32p4::{HP_SYS_CLKRST, LP_AON_CLKRST};
use power_management::{Activity, Driver, Speed};

unsafe extern "C" {
    fn ets_update_cpu_frequency(ticks_per_us: u32);
}

pub struct Clock {
    regs: HP_SYS_CLKRST,
    current: Speed,
}

impl Clock {
    pub fn new(regs: HP_SYS_CLKRST, lp: &LP_AON_CLKRST) -> Option<Self> {
        // Check the source mux and measure the clock, not just the requested divider.
        let current = Speed::from_mhz(measure_mhz())?;
        let (cpu, mem, apb) = dividers(current.mhz())?;
        let root = regs.root_clk_ctrl0().read();
        if lp
            .lp_aonclkrst_hp_clk_ctrl()
            .read()
            .lp_aonclkrst_hp_root_clk_src_sel()
            .bits()
            != 1
            || root.cpu_clk_div_num().bits() != cpu
            || root.cpu_clk_div_numerator().bits() != 0
            || root.soc_clk_div_update().bit()
            || regs.root_clk_ctrl1().read().bits() != u32::from(mem)
            || regs.root_clk_ctrl2().read().bits() != u32::from(apb) << 16
        {
            return None;
        }
        let mut clock = Self { regs, current };
        // ROM download and the factory loader can hand over different rates.
        // Start the same frequency sweep regardless of the entry path.
        if current != Speed::MIN {
            clock.apply(Speed::MIN);
            if measure_mhz() != Speed::MIN.mhz() {
                return None;
            }
        }
        Some(clock)
    }

    fn latch(&self) {
        self.regs
            .root_clk_ctrl0()
            .modify(|_, w| w.soc_clk_div_update().set_bit());
        let start = time::micros();
        while self.regs.root_clk_ctrl0().read().soc_clk_div_update().bit() {
            // A partial transition leaves the bus rate unknown. Stop before the next write.
            assert!(time::micros() - start < 1_000);
        }
    }
}

impl Driver for Clock {
    fn activity(&self) -> Activity {
        Activity {
            now_us: time::micros(),
            idle_us: p4_runtime::idle_micros(),
        }
    }
    fn initial_speed(&self) -> Speed {
        self.current
    }
    fn select(request: Speed) -> Speed {
        match request.mhz() {
            90 => Speed::MIN,
            91..=180 => Speed::from_mhz(180).unwrap(),
            _ => Speed::from_mhz(360).unwrap(),
        }
    }
    fn apply(&mut self, target: Speed) {
        let (cpu, _, _) = dividers(target.mhz()).expect("unsupported ECO1 speed");
        riscv::interrupt::machine::free(|| {
            transition(self.current.mhz(), target.mhz(), |change| {
                // SAFETY: the ECO1 plan uses only integer divisors /1, /2 and /4.
                unsafe {
                    match change {
                        Change::Cpu(n) => {
                            self.regs
                                .root_clk_ctrl0()
                                .modify(|_, w| w.cpu_clk_div_num().bits(n));
                        }
                        Change::Mem(n) => {
                            self.regs
                                .root_clk_ctrl1()
                                .modify(|_, w| w.mem_clk_div_num().bits(n));
                        }
                        Change::Apb(n) => {
                            self.regs
                                .root_clk_ctrl2()
                                .modify(|_, w| w.apb_clk_div_num().bits(n));
                        }
                    }
                }
                self.latch();
            });
            assert_eq!(
                self.regs.cpu_clk_status0().read().cpu_div_num_cur().bits(),
                cpu
            );
            // SAFETY: ROM ABI from esp32p4/rom/ets_sys.h, integral ticks/us.
            unsafe { ets_update_cpu_frequency(target.mhz()) };
        });
        self.current = target;
    }
}

pub fn measure_mhz() -> u32 {
    let start = time::micros();
    let cycles = riscv::register::mcycle::read();
    while time::micros() - start < 1_000 {}
    let elapsed = riscv::register::mcycle::read().wrapping_sub(cycles);
    ((elapsed + 500) / 1_000) as u32
}
