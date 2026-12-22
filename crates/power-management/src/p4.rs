//! ESP32-P4 v3.x, boot hart only. Once DFS starts this must be the only bus
//! clock writer. Peripherals must not use the HAL's integer-only CPU/bus rates
//! for timing; use `cpu_mhz` for telemetry and independent clocks for I/O.
use super::{
    Activity, Driver, PowerManager, PowerPolicy, Speed,
    plan::{Change, CpuDivider, transition},
};
use esp_hal::{
    clock::{
        ClockConfig, CpuClock,
        ll::{self, ApbClkConfig, ClockTree, CpuClkConfig, MemClkConfig, MpllClkConfig},
    },
    peripherals::HP_SYS_CLKRST,
    psram::PsramTimingParams,
    time::Instant,
};
use static_cell::StaticCell;

// Keep MSPI below the minimum AXI rate (90 MHz) without retiming live PSRAM.
pub const PSRAM_TIMING: PsramTimingParams = PsramTimingParams::MHZ_80;

pub fn boot_clocks() -> ClockConfig {
    let mut clocks = ClockConfig::from(CpuClock::_200MHz);
    clocks.mpll_clk = Some(MpllClkConfig::_400);
    clocks
}

fn divider() -> CpuDivider {
    let status = HP_SYS_CLKRST::regs().cpu_clk_status0().read();
    CpuDivider {
        div_num: status.cpu_div_num_cur().bits(),
        numerator: status.cpu_div_numerator_cur().bits(),
        denominator: status.cpu_div_denominator_cur().bits(),
    }
}

/// Effective CPU rate with `boot_clocks`' fixed 400 MHz CPLL, including fractions.
pub fn cpu_mhz() -> u32 {
    divider().mhz()
}

pub type Power = PowerManager<P4>;

pub struct P4 {
    idle_micros: fn() -> u32,
}

impl Power {
    /// Take once on the boot hart, after initializing with [`boot_clocks`].
    pub fn take(idle_micros: fn() -> u32) -> Option<&'static Self> {
        Self::take_with_policy(idle_micros, PowerPolicy::default())
    }

    pub fn take_with_policy(
        idle_micros: fn() -> u32,
        policy: PowerPolicy,
    ) -> Option<&'static Self> {
        static POWER: StaticCell<Power> = StaticCell::new();
        let power = POWER.try_init_with(|| {
            assert_eq!(cpu_mhz(), Speed::BOOT.mhz());
            Self::with_policy(P4 { idle_micros }, policy)
        })?;
        Some(power)
    }
}

impl Driver for P4 {
    fn activity(&self) -> Activity {
        Activity {
            now_us: Instant::now().duration_since_epoch().as_micros(),
            idle_us: (self.idle_micros)(),
        }
    }

    fn apply(&mut self, target: Speed) {
        apply(target);
    }
}

fn apply(target: Speed) {
    let (old, mem, apb) = ClockTree::with(|tree| {
        let boot = boot_clocks();
        assert_eq!(tree.cpu_root_clk(), boot.cpu_root_clk);
        assert_eq!(tree.cpll_clk(), boot.cpll_clk);
        assert_eq!(tree.sys_clk(), boot.sys_clk);
        assert_eq!(tree.mpll_clk(), boot.mpll_clk);
        let old = Speed::from_mhz(cpu_mhz()).expect("unexpected P4 CPU clock");
        // TRM 12.3.1: apply each divider separately. SYS stays at /1.
        transition(old, target, |change| match change {
            Change::Cpu(speed) => set_cpu(tree, speed),
            Change::Mem(div) => tree.bus_clock_update(|group| {
                ll::configure_mem_clk(group, MemClkConfig::new(u32::from(div - 1)))
            }),
            Change::Apb(div) => tree.bus_clock_update(|group| {
                ll::configure_apb_clk(group, ApbClkConfig::new(u32::from(div - 1)))
            }),
        });
        let mem = target.mhz() * 1_000_000 / (tree.mem_clk().expect("MEM clock").divisor() + 1);
        let apb = mem / (tree.apb_clk().expect("APB clock").divisor() + 1);
        (old, mem, apb)
    });
    defmt::info!(
        "DFS: CPU {} -> {} MHz, MEM {} Hz, APB {} Hz",
        old.mhz(),
        target.mhz(),
        mem,
        apb,
    );
}

fn set_cpu(tree: &mut ClockTree, speed: Speed) {
    let div = CpuDivider::new(speed);
    tree.bus_clock_update(|group| {
        // esp-hal 1.3 programs the integer part and clears both fraction fields.
        // Add the fraction before the same latch; its cache models the peak rate.
        ll::configure_cpu_clk(group, CpuClkConfig::new(u32::from(div.div_num)));
        if div.numerator != 0 {
            // SAFETY: the clock tree lock covers this read-modify-write and latch.
            // TRM 12.3.1: 0 < numerator < denominator <= 40; bus limits are
            // satisfied even for the shortest cycle of the fractional divider.
            HP_SYS_CLKRST::regs()
                .root_clk_ctrl0()
                .modify(|_, w| unsafe {
                    w.cpu_clk_div_numerator()
                        .bits(div.numerator)
                        .cpu_clk_div_denominator()
                        .bits(div.denominator)
                });
        }
    });
    // Check the applied divider, not its shadow, before relaxing any bus limit.
    assert_eq!(divider(), div);
    if div.numerator != 0 {
        // The latch just set ROM ticks/us from the HAL's integer-only cache.
        // Correct it under ClockTree::with. Bus latches only occur at 100/200 MHz.
        esp_hal::rom::ets_update_cpu_frequency_rom(speed.mhz());
    }
}
