use crate::{
    Memory, Sensor, Sha256, Usb, aes, analog, clock, interrupt, memory, psram, random, time,
};
use embassy_executor::{SendSpawner, Spawner};
use esp32p4::{EFUSE, HP_SYS_CLKRST, INTERRUPT_CORE0, LP_AON_CLKRST, LP_PERI, LP_WDT, PMU};
use static_cell::StaticCell;

pub type Power = power_management::PowerManager<clock::Clock>;

pub struct Watchdog(LP_WDT);

impl Watchdog {
    pub fn is_enabled(&self) -> bool {
        self.0.config0().read().wdt_en().bit()
    }

    pub fn feed(&self) {
        if self.is_enabled() {
            // SAFETY: the LP watchdog unlock key occupies the full register.
            self.0
                .wprotect()
                .write(|w| unsafe { w.wdt_wkey().bits(0x50d8_3aa1) });
            self.0.feed().write(|w| w.feed().set_bit());
            self.0.wprotect().reset();
        }
    }
}

/// Optional devices. Taking a token does not power up its peripheral.
pub struct Parts {
    pub gpio: crate::Gpio,
    pub i2c0: esp32p4::I2C0,
    pub rmt: esp32p4::RMT,
    pub sdhost: esp32p4::SDHOST,
    pub dma: esp32p4::AXI_DMA,
    pub dsi: (
        esp32p4::MIPI_DSI_HOST,
        esp32p4::MIPI_DSI_BRIDGE,
        esp32p4::DMA,
    ),
    pub usb: Usb,
    pub watchdog: Watchdog,
    pub flash: esp32p4::SPI1,
    pub aes: esp32p4::AES,
    pub sha: esp32p4::SHA,
    pub psram: psram::Psram,
    pub adc: (esp32p4::ADC, esp32p4::LP_ADC, esp32p4::LP_SYS),
    pub tsens: esp32p4::LP_TSENS,
    pub reset_reason: u32,
}

/// The analog bus and clock tree are exclusive to the startup phase.
pub struct Startup {
    hp: HP_SYS_CLKRST,
    lp: LP_PERI,
    aon: LP_AON_CLKRST,
    pmu: PMU,
    efuse: EFUSE,
    bus: analog::Bus,
    matrix: INTERRUPT_CORE0,
    dma_enabled: bool,
    vdma_enabled: bool,
    dual: bool,
}

impl Startup {
    /// # Safety
    /// Call once from low SRAM on the ECO1 boot hart with MIE masked, the
    /// second hart parked, the early ROM symbols and CLIC vectors installed.
    /// All listed peripherals and the entire PSRAM mapping must be unused.
    /// If using DSI, VO3 must supply only the idle MIPI PHY (no active CSI);
    /// the legacy Mini 2.5 V setting may be powered down for calibration.
    /// For dual-core operation reserve both FROM_CPU sources (0 and 1), both
    /// interrupt matrices, a private stack, and the worker ROM entry/vectors.
    pub unsafe fn init() -> (Self, Parts) {
        unsafe extern "C" {
            fn rtc_get_reset_reason(cpu: i32) -> u32;
        }
        // SAFETY: the caller transfers the ROM's exclusive peripheral ownership.
        unsafe {
            let hp = HP_SYS_CLKRST::steal();
            time::init(esp32p4::SYSTIMER::steal(), &hp);
            let pmu = PMU::steal();
            let lp = LP_PERI::steal();
            let bus = analog::Bus::new(esp32p4::LP_I2C_ANA_MST::steal(), &lp, &pmu);
            let startup = Self {
                hp,
                lp,
                pmu,
                bus,
                aon: LP_AON_CLKRST::steal(),
                efuse: EFUSE::steal(),
                matrix: INTERRUPT_CORE0::steal(),
                dma_enabled: false,
                vdma_enabled: false,
                dual: false,
            };
            let parts = Parts {
                gpio: crate::Gpio::new(
                    esp32p4::GPIO::steal(),
                    esp32p4::IO_MUX::steal(),
                    esp32p4::LP_IO_MUX::steal(),
                ),
                i2c0: esp32p4::I2C0::steal(),
                rmt: esp32p4::RMT::steal(),
                sdhost: esp32p4::SDHOST::steal(),
                dma: esp32p4::AXI_DMA::steal(),
                dsi: (
                    esp32p4::MIPI_DSI_HOST::steal(),
                    esp32p4::MIPI_DSI_BRIDGE::steal(),
                    esp32p4::DMA::steal(),
                ),
                usb: Usb(esp32p4::USB_DEVICE::steal()),
                watchdog: Watchdog(LP_WDT::steal()),
                flash: esp32p4::SPI1::steal(),
                aes: esp32p4::AES::steal(),
                sha: esp32p4::SHA::steal(),
                psram: psram::Psram::new(
                    esp32p4::MEMSPI2::steal(),
                    esp32p4::MEMSPI3::steal(),
                    esp32p4::IOMUX_MSPI_PIN::steal(),
                ),
                adc: (
                    esp32p4::ADC::steal(),
                    esp32p4::LP_ADC::steal(),
                    esp32p4::LP_SYS::steal(),
                ),
                tsens: esp32p4::LP_TSENS::steal(),
                reset_reason: rtc_get_reset_reason(0),
            };
            (startup, parts)
        }
    }

    /// Take the SHA token for the pre-provisioned, protected upstream HMAC key.
    pub fn hmac(&self, sha: esp32p4::SHA) -> Option<crate::Hmac> {
        crate::Hmac::new(sha, &self.efuse)
    }

    /// Canonical ROM MAC for a fresh software installation on an ECO1 chip.
    /// Never accept one when KEY5 has a purpose, protection or a data error.
    pub fn local_setup_mac(&self) -> Option<[u8; 6]> {
        let efuse = &self.efuse;
        if efuse.rd_repeat_data2().read().key_purpose_5().bits() != 0
            || efuse.rd_wr_dis().read().bits() & (1 << 28) != 0
            || efuse.rd_repeat_data0().read().rd_dis().bits() & (1 << 5) != 0
            || efuse.rd_rs_data_err1().read().rd_key5_data_fail().bit()
        {
            return None;
        }
        let mut mac = [0; 6];
        mac[..2].copy_from_slice(&efuse.rd_mac_sys1().read().mac_1().bits().to_be_bytes());
        mac[2..].copy_from_slice(&efuse.rd_mac_sys0().read().mac_0().bits().to_be_bytes());
        Some(mac)
    }

    /// Launch the optional second executor once. Spawn tasks only in the
    /// `System::run` initializer, after hart 0 installs its timer and IPI routes.
    /// A failed launch cannot be retried without resetting the chip.
    pub fn start_worker(&mut self) -> Result<SendSpawner, crate::StartError> {
        let spawner = crate::worker::start(&self.hp, &self.pmu)?;
        self.dual = true;
        Ok(spawner)
    }

    /// Reserve the RMT group for one-shot transmission on channel zero.
    pub fn rmt_tx(
        &mut self,
        regs: esp32p4::RMT,
        gpio: &mut crate::Gpio,
        pin: usize,
    ) -> crate::rmt::Tx {
        crate::rmt::Tx::new(regs, &self.hp, gpio, pin)
    }

    /// Initialize I2C0 in 100 kHz master mode on the requested SDA/SCL pins.
    pub fn i2c0(
        &mut self,
        regs: esp32p4::I2C0,
        gpio: &mut crate::Gpio,
        sda: usize,
        scl: usize,
    ) -> crate::i2c::I2c {
        crate::i2c::I2c::new(regs, &self.hp, gpio, sda, scl)
    }

    /// Prepare the SDHOST clock tree before DFS takes ownership. Pads remain disconnected.
    pub fn sdhost(&mut self, regs: esp32p4::SDHOST) -> crate::sdhost::Host {
        crate::sdhost::Host::new(regs, &self.hp, &self.aon)
    }

    /// Reserve AXI DMA for memory copies. The AHB peripheral DMA is independent.
    pub fn dma(&mut self, regs: esp32p4::AXI_DMA) -> crate::dma::Dma {
        self.dma_enabled = true;
        crate::dma::Dma::new(regs, &self.hp)
    }

    /// Power up the MIPI DSI D-PHY and initialize command-mode transport.
    pub fn dsi(
        &mut self,
        peripherals: (
            esp32p4::MIPI_DSI_HOST,
            esp32p4::MIPI_DSI_BRIDGE,
            esp32p4::DMA,
        ),
        lanes: u8,
        lane_mbps: u16,
    ) -> Result<crate::dsi::Dsi, crate::dsi::Error> {
        let bus = crate::dsi::Dsi::new(
            peripherals,
            &self.hp,
            &self.pmu,
            &self.efuse,
            lanes,
            lane_mbps,
        )?;
        self.vdma_enabled = true;
        Ok(bus)
    }

    pub fn flash_id(&self, flash: esp32p4::SPI1) -> Option<u32> {
        memory::flash_id(flash)
    }

    pub fn test_aes(&self, aes: esp32p4::AES) -> bool {
        aes::self_test(aes, &self.hp)
    }

    pub fn sha256(&self, sha: esp32p4::SHA) -> Sha256 {
        Sha256::new(sha, &self.hp)
    }

    /// Only for in-package 32 MiB AP HEX PSRAM supplied by LDO2.
    pub fn probe_psram(&mut self, psram: psram::Psram) -> Result<Memory, &'static str> {
        psram.probe(&self.hp, &self.aon, &self.pmu, &self.efuse, &mut self.bus)
    }

    pub fn sample_adc(
        &mut self,
        (adc, lp, sys): (esp32p4::ADC, esp32p4::LP_ADC, esp32p4::LP_SYS),
    ) -> Option<[u32; 8]> {
        random::sample(&self.hp, &mut self.bus, adc, lp, sys)
    }

    /// Finish using the SAR bus before enabling TSENS. The clock measurement
    /// below also provides the sensor's 300 µs settling time.
    pub fn finish(mut self, tsens: Option<esp32p4::LP_TSENS>) -> Option<System> {
        static POWER: StaticCell<Power> = StaticCell::new();
        let sensor = tsens.and_then(|t| Sensor::new(t, &self.lp, &mut self.bus, &self.efuse));
        let clock = clock::Clock::new(self.hp, &self.aon)?;
        Some(System {
            matrix: self.matrix,
            dma_enabled: self.dma_enabled,
            vdma_enabled: self.vdma_enabled,
            dual: self.dual,
            power: POWER.init(Power::new(clock)),
            sensor,
        })
    }
}

pub struct System {
    matrix: INTERRUPT_CORE0,
    dma_enabled: bool,
    vdma_enabled: bool,
    dual: bool,
    power: &'static Power,
    sensor: Option<Sensor>,
}

impl System {
    pub fn power(&self) -> &'static Power {
        self.power
    }

    pub fn run(self, init: impl FnOnce(Spawner, Option<Sensor>)) -> ! {
        interrupt::init(self.matrix, self.dma_enabled, self.vdma_enabled, self.dual);
        p4_runtime::run_on(
            p4_runtime::Hart::Boot,
            |spawner| init(spawner, self.sensor),
            time::prepare_sleep,
            riscv::asm::wfi,
            |_| self.power.service(),
        )
    }
}
