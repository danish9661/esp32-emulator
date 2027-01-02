//! ESP32-P4 peripherals.
//!
//! One `device_set!` table with BASE 0, so a block number is the top 20 bits of its address:
//! `0x500ca` is UART0 at 0x500CA000, `0x20800` the CLIC at 0x20800000. Base addresses are IDF
//! v5.5.3 components/soc/esp32p4/register/hw_ver1/soc/reg_base.h and include/soc/clic_reg.h.
//! The shared models (UART, USB-Serial/JTAG, systimer, timer groups, SPI flash controller,
//! efuse) come from `esp-periph`; the chip-only blocks are written here.

use emu_core::{ClockDomain, ClockTree};
use esp_periph::{device_set, mmio, Device, DeviceSet, Dispatch, Misc, RegRam, WriteEffect, NO_SOURCE};
use esp_periph::{Aes, Efuse, Etm, EtmLayout, EtmTask, FlashEncrypt, Gdma, GpSpi, Gpio, Ledc, LedcLayout, Rng, Sha, SpiMem, Systimer, TimerGroup, Uart, UartLayout, UsbSerialJtag};
use esp_periph::{efuse_flash_encryption_enabled, efuse_secure_boot_enabled, efuse_xts_key, EFUSE_SEC_LAYOUT_4BIT, XTS_LAYOUT_SPI_MEM};
use esp_periph::sdmmc::{Sdmmc, SdmmcLayout, SLOTS};
use esp_periph::usb_otg::{Dwc2, Dwc2Config};
use esp_periph::{RST_POWERON, RST_SW_CPU, RST_SW_SYS};

/// The emulator's time base: the rev < 3 application clock, CPLL 360 MHz
/// (IDF v5.5.3 sdkconfig CONFIG_ESP_DEFAULT_CPU_FREQ_MHZ_360). One instruction is one cycle.
pub const CPU_HZ: u64 = 360_000_000;

/// Interrupt sources, numbered as IDF v5.5.3 components/soc/esp32p4/include/soc/interrupts.h
/// numbers them; the interrupt matrix has one map register per source at 4 * n
/// (register/hw_ver1/soc/interrupt_core0_reg.h). rev < 3 has 128 sources.
pub mod src {
    pub const USB_SERIAL_JTAG: usize = 22;
    /// ETS_PMU_0_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h, counted from
    /// ETS_LP_RTC_INTR_SOURCE = 0: LP_WDT 1, LP_TIMER_REG0/1 2/3, MB_HP/LP 4/5, PMU_0 6).
    pub const PMU0: usize = 6;
    /// ETS_SPI2_INTR_SOURCE: GPSPI2
    pub const GPSPI2: usize = 25;
    pub const I2C1: usize = 45;
    /// ETS_I2C0_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h, counted from ETS_LP_UART_INTR_SOURCE = 16).
    pub const I2C0: usize = 44;
    /// ETS_ADC_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h, counted from ETS_LP_UART_INTR_SOURCE = 16).
    pub const ADC: usize = 37;
    pub const LEDC: usize = 52;
    /// IDF v5.5.4 components/soc/esp32p4/include/soc/interrupts.h, ETS_PCNT_INTR_SOURCE.
    pub const PCNT: usize = 111;
    /// INTERRUPT_CORE0_CAN0/1/2_INT_MAP_REG (IDF v5.5.4
    /// soc/esp32p4/register/hw_ver1/soc/interrupt_core0_reg.h; ETS_TWAI0/1/2_INTR_SOURCE 40-42).
    pub const TWAI0: usize = 40; pub const TWAI1: usize = 41; pub const TWAI2: usize = 42;
    /// ETS_RMT_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h:35,62, counted from ETS_LP_UART_INTR_SOURCE = 16).
    pub const RMT: usize = 43;
    /// ETS_PWM0_INTR_SOURCE, ETS_PWM1_INTR_SOURCE (same header).
    pub const PWM0: usize = 38;
    /// ETS_I2S0/1/2_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h:46-48, counted from
    /// ETS_LP_UART_INTR_SOURCE = 16 at :35: USB_SERIAL_JTAG 22, SDIO_HOST 23, DW_GDMA 24,
    /// SPI2 25, SPI3 26).
    pub const I2S0: usize = 27;
    pub const I2S1: usize = 28;
    pub const I2S2: usize = 29;
    /// ETS_AHB_PDMA_IN_CH0..2 (56-58) and OUT_CH0..2 (59-61)
    pub const AHB_DMA_IN_CH0: usize = 56;
    pub const AHB_DMA_OUT_CH0: usize = 59;
    /// ETS_AXI_PDMA_IN_CH0..2 (62-64) and OUT_CH0..2 (65-67)
    pub const AXI_DMA_IN_CH0: usize = 62;
    pub const AXI_DMA_OUT_CH0: usize = 65;
    /// ETS_SDIO_HOST_INTR_SOURCE: the SDMMC host
    pub const SDIO_HOST: usize = 23;
    pub const UART0: usize = 31; pub const UART1: usize = 32;
    pub const TG0_T0: usize = 46; pub const TG0_T1: usize = 47; pub const TG0_WDT: usize = 48;
    pub const TG1_T0: usize = 49; pub const TG1_T1: usize = 50; pub const TG1_WDT: usize = 51;
    pub const SYSTIMER_TARGET0: usize = 53;
    /// ETS_AES_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h; counted: RSA 68, AES 69, SHA 70,
    /// ECC 71, ECDSA 72, KM 73).
    pub const AES: usize = 69;
    /// ETS_KM_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h:93; after ETS_ECDSA, before ETS_GPIO_INTR0 74)
    pub const KM: usize = 73;
    pub const GPIO_INTR0: usize = 74;
    /// HP_SYSTEM_CPU_INT_FROM_CPU_0..3: the FreeRTOS yield and the IPC interrupts
    pub const FROM_CPU0: usize = 79;
    /// ETS_USB_OTG_INTR_SOURCE: the high-speed USB-OTG core
    pub const USB_OTG: usize = 93;
    /// ETS_ETH_MAC_INTR_SOURCE (soc/esp32p4/include/soc/interrupts.h:114, counted
    /// from ETS_LP_RTC_INTR_SOURCE = 0 at :18; ETS_GMII_PHY 89, ETS_LPI 90,
    /// ETS_PMT 91 precede it, ETS_USB_OTG 93 follows).
    pub const ETH_MAC: usize = 92;
    /// ETS_JPEG_INTR_SOURCE (94), ETS_PPA_INTR_SOURCE (95), ETS_ISP_INTR_SOURCE (99),
    /// ETS_DMA2D_IN_CH0/1 (103/104), ETS_DMA2D_OUT_CH0/1/2 (105/106/107)
    /// (soc/esp32p4/include/soc/interrupts.h, counted from ETS_LP_RTC_INTR_SOURCE = 0).
    pub const JPEG: usize = 94;
    pub const PPA: usize = 95;
    pub const ISP: usize = 99;
    pub const DMA2D_IN_CH0: usize = 103;
    pub const DMA2D_IN_CH1: usize = 104;
    pub const DMA2D_OUT_CH0: usize = 105;
    pub const DMA2D_OUT_CH1: usize = 106;
    pub const DMA2D_OUT_CH2: usize = 107;
    pub const COUNT: usize = 128;
    /// The name IDF gives a source, for diagnostics.
    pub fn name(s: usize) -> &'static str {
        match s {
            USB_SERIAL_JTAG => "USB_SERIAL_JTAG", SDIO_HOST => "SDIO_HOST", GPSPI2 => "SPI2", I2C1 => "I2C1", LEDC => "LEDC",
            I2S0 => "I2S0", I2S1 => "I2S1", I2S2 => "I2S2", 56..=58 => "AHB_PDMA_IN", 59..=61 => "AHB_PDMA_OUT", 62..=64 => "AXI_PDMA_IN", 65..=67 => "AXI_PDMA_OUT", UART0 => "UART0", UART1 => "UART1", TG0_T0 => "TG0_T0", TG0_T1 => "TG0_T1", TG0_WDT => "TG0_WDT",
            TG1_T0 => "TG1_T0", TG1_T1 => "TG1_T1", TG1_WDT => "TG1_WDT", 53 => "SYSTIMER_TARGET0", 54 => "SYSTIMER_TARGET1", 55 => "SYSTIMER_TARGET2",
            GPIO_INTR0 => "GPIO_INTR0", 79 => "FROM_CPU_INTR0", 80 => "FROM_CPU_INTR1", 81 => "FROM_CPU_INTR2", 82 => "FROM_CPU_INTR3",
            USB_OTG => "USB_OTG", ETH_MAC => "ETH_MAC", KM => "KM", RMT => "RMT", _ => "?",
        }
    }
}

/// The USB-OTG HS core's register block, DR_REG_USB2_BASE (register/hw_ver1/soc/reg_base.h); its
/// data FIFOs from 0x50001000 are not modelled (buffer DMA does not use them).
pub const USB_OTG_BLOCK: u32 = 0x50000;

pub use esp_periph::clic::{ClicCore, CLIC_IDS, CLIC_EXT_OFFSET};

/// The two interrupt matrices (0x500D6000 core 0, +0x800 core 1): a map register per source
/// holding the CLIC ID it raises, then INTR_STATUS_0..3 at 0x200 (read-only, filled from the
/// source state in `pre_access`), CLOCK_GATE at 0x210 and DATE at 0x3FC.
/// IDF v5.5.3 register/hw_ver1/soc/interrupt_core0_reg.h:1550-1616.
pub struct IntMatrix { pub map: [[u32; src::COUNT]; 2], pub status: [u32; 4], ram: RegRam }
impl Default for IntMatrix { fn default() -> Self { Self::new() } }
impl IntMatrix {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        for core in 0..2 { ram.write(core * 0x800 + 0x210, 1); ram.write(core * 0x800 + 0x3fc, 0x0200_3020); }   // REG_CLK_EN, DATE
        IntMatrix { map: [[0; src::COUNT]; 2], status: [0; 4], ram }
    }
}
impl Device for IntMatrix {
    fn read(&mut self, off: u32) -> u32 {
        let (core, o) = ((off >> 11) as usize & 1, off & 0x7ff);
        match o {
            0x000..=0x1fc => self.map[core][(o / 4) as usize],
            0x200..=0x20c => self.status[((o - 0x200) / 4) as usize],
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        let (core, o) = ((off >> 11) as usize & 1, off & 0x7ff);
        match o {
            0x000..=0x1fc => self.map[core][(o / 4) as usize] = v & 0x3f,
            0x200..=0x20c => {}
            _ => self.ram.write(off, v),
        }
        WriteEffect::INTMAP
    }
}

/// The CLIC of both cores: core 0's at 0x20800000 (configuration) and 0x20801000 (one control
/// word per ID), core 1's at +0x10000 (IDF v5.5.3 include/soc/clic_reg.h DUALCORE_CLIC_CTRL_OFF).
/// Here offsets 0x00000-0x01FFF are core 0's block and 0x10000-0x11FFF core 1's; silicon decodes
/// the window per core, each core seeing its own block first, and the bus swaps the halves when
/// core 1 is the one running (`SocBus::cur_core`).
#[derive(Default)]
pub struct Clic { pub core: [ClicCore; 2], log: bool }
impl Clic {
    pub fn write_lanes(&mut self, off: u32, v: u32, lanes: u32) {
        if self.log { eprintln!("[clic] core{} {:#06x} <- {:#010x} (lanes {:#x})", (off >> 16) & 1, off & 0xffff, v, lanes); }
        self.core[(off >> 16) as usize & 1].write(off & 0xffff, v, lanes);
    }
}
impl Device for Clic {
    fn read(&mut self, off: u32) -> u32 { self.core[(off >> 16) as usize & 1].read(off & 0xffff) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.write_lanes(off, v, 0xf); WriteEffect::INTMAP }
    fn debug(&mut self, on: bool) { self.log = on; }
}

/// The L1/L2 cache controller (0x3FF10000). Configuration reads back, from the register
/// defaults; every operation finishes at once, so its DONE bit reads 1 and its start bit
/// clears; a freeze is done as soon as it is asked for.
/// IDF v5.5.3 register/hw_ver1/soc/cache_reg.h.
pub struct Cache { ram: RegRam }
impl Default for Cache { fn default() -> Self { Self::new() } }
impl Cache {
    /// Non-zero register defaults (cache_reg.h, the `default:` of each field).
    const DEFAULTS: [(u32, u32); 28] = [
        (0x00c, 0x1), (0x010, 0x40), (0x014, 0x8), (0x018, 0x100), (0x01c, 0x8), (0x024, 0x55555), (0x028, 0x55555),
        (0x030, 0x33333), (0x034, 0x33333), (0x044, 0x3fff3fff), (0x054, 0x3fff3fff), (0x064, 0x3fff3fff), (0x074, 0x3fff3fff),
        (0x084, 0x3fff3fff), (0x09c, 0x1f), (0x264, 0x4000_0000), (0x270, 0x10), (0x278, 0x400), (0x27c, 0x8),
        (0x284, 0x50_0000), (0x288, 0x50_0000), (0x290, 0x30_0000), (0x294, 0x30_0000), (0x2a4, 0xffff_ffff),
        (0x3bc, 0xf), (0x3c8, 0x4000_0000), (0x3d4, 0x1), (0x3fc, 0x0230_4130),
    ];
    const PRELOAD: [u32; 6] = [0x0a8, 0x0b4, 0x0c0, 0x0cc, 0x0d8, 0x2a8];
    const AUTOLOAD: [u32; 6] = [0x0e4, 0x0f8, 0x10c, 0x120, 0x134, 0x2b4];
    pub fn new() -> Self { let mut ram = RegRam::new(); for (o, v) in Self::DEFAULTS { ram.write(o, v); } Cache { ram } }
}
impl Device for Cache {
    fn read(&mut self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x02c => (v & 0x1_1111) << 2 | v & !(0x1_1111 << 2),     // L1 FREEZE_CTRL: each FREEZE_DONE follows its FREEZE_EN
            0x28c => (v & 1 << 20) << 2 | v & !(1 << 22),            // L2 FREEZE_CTRL: FREEZE_DONE follows FREEZE_EN
            0x088 => v | 1 << 2,                                      // LOCK_CTRL: LOCK_DONE
            0x098 => v | 1 << 4,                                      // SYNC_CTRL: SYNC_DONE
            o if Self::PRELOAD.contains(&o) || Self::AUTOLOAD.contains(&o) => v | 1 << 1,   // PRELOAD_DONE, AUTOLOAD_DONE
            _ => v,
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        let v = match off {
            0x088 => v & !3,                                          // LOCK_ENA, UNLOCK_ENA self-clear
            0x098 => v & !0xf,                                        // INVALIDATE/CLEAN/WRITEBACK(_INVALIDATE)_ENA self-clear
            o if Self::PRELOAD.contains(&o) => v & !1,                // PRELOAD_ENA self-clears
            _ => v,
        };
        self.ram.write(off, v);
        WriteEffect::NONE
    }
}

/// HP_SYSTEM (0x500E5000): the four software interrupts the cores raise on each other
/// (CPU_INT_FROM_CPU_0..3 at 0x10, bit 0) and the core-stall status.
/// IDF v5.5.3 register/hw_ver1/soc/hp_system_reg.h:40-88, 362-380.
#[derive(Default)]
pub struct HpSys { pub from_cpu: u32, ram: RegRam }
impl Device for HpSys {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x10..=0x1c => (self.from_cpu >> ((off - 0x10) / 4)) & 1,
            0x64 => 0,                                                // CPU_CORESTALLED_ST: no core stalled
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x10..=0x1c => { let b = (off - 0x10) / 4; if v & 1 != 0 { self.from_cpu |= 1 << b } else { self.from_cpu &= !(1 << b) } }
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { (self.from_cpu & 0xf) as u64 }
}

/// HP_SYS_CLKRST (0x500E6000): clock dividers, gates and resets. Configuration reads back, from
/// the register defaults for the fields the boot reads before writing them; the divider-update
/// strobe clears at once and every PLL calibration reports done.
/// IDF v5.5.3 register/hw_ver1/soc/hp_sys_clkrst_reg.h:29-50 (ROOT_CLK_CTRL0), the
/// SOC_CLK_CTRL0 and HP_RST_EN0 defaults, 2989-3040 (ANA_PLL_CTRL0).
pub struct HpClkRst { ram: RegRam }
impl Default for HpClkRst { fn default() -> Self { Self::new() } }
impl HpClkRst {
    pub const SOC_CLK_CTRL0: u32 = 0x14;
    pub const HP_RST_EN0: u32 = 0xc0;
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(Self::SOC_CLK_CTRL0, 0xe6df_97af);                  // CORE1_CPU_CLK_EN (bit 4) off
        ram.write(Self::HP_RST_EN0, 0x100);                            // RST_EN_CORE1_GLOBAL (bit 8) on
        HpClkRst { ram }
    }
    /// The SDMMC host's clock into its card-clock dividers: PERI_CLK_CTRL01.REG_SDIO_LS_CLK_SRC_SEL
    /// (bit 23) picks PLL_F160M (0) or the 200 MHz SDIO PLL (1), PERI_CLK_CTRL02's SDIO_LS edges
    /// divide it by EDGE_L + 1, by 1 when all three are 0 (hp_sys_clkrst_reg.h:1150-1270;
    /// sdmmc_ll_select_clk_source, sdmmc_ll_get_clock_div in hal/esp32p4/include/hal/sdmmc_ll.h).
    pub fn sdio_ls_hz(&self) -> u64 {
        let src = if self.ram.read(0x34) >> 23 & 1 != 0 { 200_000_000 } else { 160_000_000 };
        let edges = self.ram.read(0x38);
        let (l, h, n) = (edges >> 9 & 0xf, edges >> 13 & 0xf, edges >> 17 & 0xf);
        src / if l == 0 && h == 0 && n == 0 { 1 } else { l as u64 + 1 }
    }
    /// Core 1 runs once its clock is on and its global reset released (hal/esp32p4/include/hal/cpu_utility_ll.h).
    pub fn core1_released(&self) -> bool { self.ram.read(Self::SOC_CLK_CTRL0) & (1 << 4) != 0 && self.ram.read(Self::HP_RST_EN0) & (1 << 8) == 0 }
}
impl Device for HpClkRst {
    fn read(&mut self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x04 => v & !(1 << 4),                                    // ROOT_CLK_CTRL0.SOC_CLK_DIV_UPDATE
            0xbc => v | 0x155,                                        // ANA_PLL_CTRL0: PLLA, CPU, SDIO, SYS PLL and MSPI CAL_END
            _ => v,
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.ram.write(off, v); WriteEffect::NONE }
}

/// The always-on LP blocks as one device: LP_SYSTEM at 0x000 (software reset, core 1's boot
/// address, the store registers), LP_CLKRST at 0x1000 (reset cause, per-core software reset),
/// LP_TIMER at 0x2000 (the RTC counter). All of it survives a chip reset.
/// IDF v5.5.3 register/hw_ver1/soc/lp_system_reg.h:48-152, 838; lp_clkrst_reg.h:231-473;
/// lp_timer_reg.h.
pub struct LpAon {
    pub ram: [RegRam; 3],
    pub reset_cause: u32,
    pub sw_reset: bool,
    /// RTC slow-clock ticks since power-on and the value latched by an UPDATE
    pub slow_ticks: u64,
    pub time_latch: u64,
    /// LP_TIMER alarm targets (48-bit: TARn_HI carries 16 bits) and their enables
    /// (TARn_HI bit 31), IDF v5.5.4 register/hw_ver1/soc/lp_timer_reg.h:17,29,48,60
    /// (`lp_timer_ll_set_alarm_target`, hal/esp32p4/include/hal/lp_timer_ll.h:25-38).
    pub tar: [u64; 2],
    pub tar_en: [bool; 2],
    /// LP_TIMER HP-side raw interrupt latch: SOC_WAKEUP (alarm) bit 31, OVERFLOW bit 30
    /// (lp_timer_reg.h:180-186), cleared through INT_CLR (+0x34).
    pub lp_timer_hp_raw: u32,
    /// LP_TIMER LP-side raw interrupt latch, same bits, cleared through LP_INT_CLR
    /// (+0x44, lp_timer_reg.h:302-322): the LP core's alarm interrupt (cause 27 in
    /// IDF's lp_core vector table, components/ulp/lp_core/lp_core/port/esp32p4/vector_table.S).
    pub lp_timer_lp_raw: u32,
}
impl Default for LpAon { fn default() -> Self { Self::new() } }
impl LpAon {
    pub const BOOT_ADDR_HP_CORE1: u32 = 0x164;
    pub fn new() -> Self {
        let mut ram = [RegRam::new(), RegRam::new(), RegRam::new()];
        ram[0].write(0x08, 0x1fff_c7f8);                              // LP_SYSTEM_REG_SYS_CTRL default
        LpAon { ram, reset_cause: RST_POWERON, sw_reset: false, slow_ticks: 0, time_latch: 0, tar: [0; 2], tar_en: [false; 2], lp_timer_hp_raw: 0, lp_timer_lp_raw: 0 }
    }
    fn request_reset(&mut self, cause: u32) { self.reset_cause = cause; self.sw_reset = true; }
    pub fn core1_boot_addr(&self) -> u32 { self.ram[0].read(Self::BOOT_ADDR_HP_CORE1) }
    /// LP_SYSTEM_LP_CORE_BOOT_ADDR (+0x18, lp_system_reg.h:196-199; `lp_core_ll_set_boot_address`,
    /// hal/esp32p4/include/hal/lp_core_ll.h): where the LP core starts when woken.
    pub fn lp_boot_addr(&self) -> u32 { self.ram[0].read(0x18) }
    /// LP_SYSTEM_BOOT_ADDR_HP_LP_REG (+0x28, lp_system_reg.h:258-261;
    /// `lp_core_ll_set_app_boot_address`, hal/esp32p4/include/hal/lp_core_ll.h:139-142):
    /// where the LP-ROM bootloader jumps after its initialization.
    pub fn lp_app_boot_addr(&self) -> u32 { self.ram[0].read(0x28) }
    /// LP_TIMER_LP_INT_ST (+0x3c): LP-side raw bits enabled in LP_INT_ENA (+0x40).
    pub fn lp_timer_st(&self) -> u32 { self.lp_timer_lp_raw & self.ram[2].read(0x40) }
}
impl Device for LpAon {
    fn read(&mut self, off: u32) -> u32 {
        let (blk, o) = ((off >> 12) as usize, off & 0xfff);
        match (blk, o) {
            (0, 0x08) => self.ram[0].read(o) & !(1 << 1),             // SYS_SW_RST reads 0
            (1, 0x10) => (self.ram[1].read(o) & !(0x3f << 7)) | (self.reset_cause & 0x3f) << 7,   // RESET_CAUSE.HPCORE0_RESET_CAUSE
            (1, 0x14) => self.ram[1].read(o) & !(1 << 13 | 1 << 29),  // HPCPU_RESET_CTRL0: HPCORE0/1_SW_RESET read 0
            (2, 0x00) => self.tar[0] as u32,                          // LP_TIMER_TAR0_LOW
            (2, 0x04) => ((self.tar[0] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[0]) << 31),  // TAR0_HIGH + EN
            (2, 0x08) => self.tar[1] as u32,                          // LP_TIMER_TAR1_LOW
            (2, 0x0c) => ((self.tar[1] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[1]) << 31),  // TAR1_HIGH + EN
            (2, 0x10) => self.ram[2].read(o) & !(1 << 28),            // LP_TIMER_UPDATE self-clears
            (2, 0x14) => self.time_latch as u32,                      // LP_TIMER_MAIN_BUF0_LOW
            (2, 0x18) => (self.time_latch >> 32) as u32,              // LP_TIMER_MAIN_BUF0_HIGH
            (2, 0x28) => self.lp_timer_hp_raw,                        // LP_TIMER_INT_RAW
            (2, 0x2c) => self.lp_timer_hp_raw & self.ram[2].read(0x30),  // LP_TIMER_INT_ST
            (2, 0x34) => 0,                                           // LP_TIMER_INT_CLR is write-only
            (2, 0x38) => self.lp_timer_lp_raw,                        // LP_TIMER_LP_INT_RAW
            (2, 0x3c) => self.lp_timer_st(),                          // LP_TIMER_LP_INT_ST
            (2, 0x44) => 0,                                           // LP_TIMER_LP_INT_CLR is write-only
            (b, o) if b < 3 => self.ram[b].read(o),
            _ => 0,
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        let (blk, o) = ((off >> 12) as usize, off & 0xfff);
        match (blk, o) {
            (0, 0x08) => { if v & (1 << 1) != 0 { self.request_reset(RST_SW_SYS); } self.ram[0].write(o, v & !(1 << 1)); }
            (1, 0x14) => { if v & (1 << 13) != 0 { self.request_reset(RST_SW_CPU); } self.ram[1].write(o, v & !(1 << 13 | 1 << 29)); }
            // HP_SDMMC_EMAC_RST_CTRL.RST_EN_SDMMC (bit 28) resets the SDMMC host
            // (lp_clkrst_reg.h:989-1005; sdmmc_ll_reset_register pulses it)
            (1, 0x4c) => { self.ram[1].write(o, v); if v & (1 << 28) != 0 { return WriteEffect::PERIPH_RESET; } }
            // HP_USB_CLKRST_CTRL1.RST_EN_USB_OTG20 (bit 2) holds the USB-OTG HS core in reset
            // (lp_clkrst_reg.h:928-952; _usb_utmi_ll_reset_register pulses it)
            (1, 0x48) => { let old = self.ram[1].read(o); self.ram[1].write(o, v); if (old ^ v) & (1 << 2) != 0 { return WriteEffect::PERIPH_RESET; } }
            (2, 0x00) => self.tar[0] = (self.tar[0] & !0xffff_ffff) | v as u64,
            (2, 0x08) => self.tar[1] = (self.tar[1] & !0xffff_ffff) | v as u64,
            (2, 0x04) => { self.tar[0] = (self.tar[0] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[0] = v & (1 << 31) != 0; }
            (2, 0x0c) => { self.tar[1] = (self.tar[1] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[1] = v & (1 << 31) != 0; }
            (2, 0x28) => {}                                           // INT_RAW latches are hardware-set
            (2, 0x34) => self.lp_timer_hp_raw &= !v,                  // INT_CLR
            (2, 0x38) => {}                                           // LP_INT_RAW latches are hardware-set
            (2, 0x44) => self.lp_timer_lp_raw &= !v,                  // LP_INT_CLR
            (2, 0x10) => { if v & (1 << 28) != 0 { self.time_latch = self.slow_ticks; } self.ram[2].write(o, v); }
            (b, o) if b < 3 => self.ram[b].write(o, v),
            _ => {}
        }
        WriteEffect::NONE
    }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::RtcSlow) }
    fn tick(&mut self, ticks: u64) {
        const MASK48: u64 = (1 << 48) - 1;
        let prev = self.slow_ticks;
        self.slow_ticks += ticks;
        // An alarm fires when the (48-bit) counter crosses its target in this tick,
        // latching both raw bits (MAIN_TIMER_LP_INT_RAW bit 31 / SOC_WAKEUP bit 31):
        // the HP one the PMU sleep FSM wakes on (sleep.rs), the LP one the LP core's
        // timer interrupt presents from (bus.rs `pump_lp`).
        let delta = ticks & MASK48;
        for i in 0..2 {
            if self.tar_en[i] {
                let ahead = (self.tar[i] & MASK48).wrapping_sub(prev & MASK48) & MASK48;
                if ahead != 0 && ahead <= delta { self.lp_timer_hp_raw |= 1 << 31; self.lp_timer_lp_raw |= 1 << 31; }
            }
        }
        if self.slow_ticks >> 48 != prev >> 48 { self.lp_timer_hp_raw |= 1 << 30; self.lp_timer_lp_raw |= 1 << 30; }
    }
    fn has_deadline(&self) -> bool { true }
    fn next_deadline(&self) -> Option<u64> {
        const MASK48: u64 = (1 << 48) - 1;
        let now = self.slow_ticks & MASK48;
        let mut best: Option<u64> = None;
        for i in 0..2 {
            if self.tar_en[i] {
                let d = (self.tar[i] & MASK48).wrapping_sub(now) & MASK48;
                best = Some(best.map_or(d, |b: u64| b.min(d)));
            }
        }
        best.map(|d| d.max(1))
    }
}

/// The PMU (0x50115000 — block 0x50115; 0x50116 is LP_WDT — DR_REG_PMU_BASE =
/// DR_REG_LPAON_BASE + 0x5000, IDF v5.5.4
/// register/hw_ver1/soc/reg_base.h:135): only the HP sleep FSM's wakeup block is modelled —
/// SLP_WAKEUP_STATUS0 at +0x144 (the latched cause, `pmu_ll_hp_get_wakeup_cause`,
/// hal/esp32p4/include/hal/pmu_ll.h:557-560, carried in register RAM) and the HP interrupt
/// set at +0x164..0x170 (INT_RAW/ST/ENA/CLR; SOC_WAKEUP bit 31 is what the sleep code polls,
/// `pmu_ll_hp_is_sleep_wakeup`, pmu_ll.h:532-535; pmu_reg.h:2629,2753,2877,2998). SLP_WAKEUP_
/// CNTL0 (+0x120, SLEEP_REQ bit 31 WT, pmu_reg.h:2341-2348) and CNTL2 (+0x128, WAKEUP_ENA,
/// pmu_reg.h:2372) are register RAM; the bus's sleep-entry hook reads the SLEEP_REQ write
/// (sleep.rs). The HP_SLEEP power/clock/analog tables the firmware programmed beforehand
/// (PMU+0x00.., pmu_struct.h hp_sys[3]) are register RAM and their analog sequencing is not
/// simulated, as on the H2. The LP-core side of the same block (LP_INT_RAW/ST/ENA/CLR
/// at +0x174..0x180, LP_CPU_PWR0/1/2 at +0x184..0x18c and HP_LP_CPU_COMM at +0x19c;
/// register/hw_ver1/soc/pmu_reg.h:3125,3401,3539,3677-3805) drives the bus LP pump
/// (`bus.rs`): SOC_LP_CORE_SUPPORTED 1 (soc/esp32p4/include/soc/soc_caps.h:50).
pub struct Pmu {
    ram: RegRam,
    pub hp_int_raw: u32,
    hp_int_ena: u32,
    /// LP-side raw latch: HP_SW_TRIGGER bit 31 (the comm pulse below), LP_CPU_WAKEUP
    /// bit 26 (latched by the pump on an LP wake), the rest hardware-set analog bits.
    pub lp_int_raw: u32,
    lp_int_ena: u32,
    /// LP_CPU_PWR0 written bits (SLP_STALL_EN bit 29, SLP_RESET_EN bit 30); the RO
    /// WAITI_RDY/STALL_RDY bits 0/1 are composed on read from `lp_waiti`/`lp_stall`.
    lp_pwr0: u32,
    /// LP_CPU_PWR2.wakeup_en bits 30:0 (HP_CPU bit 22, LP_TIMER_1 bit 18, ...;
    /// hal/esp32p4/include/hal/lp_core_ll.h:24-33).
    pub lp_wakeup_en: u32,
    /// LP_CPU_PWR3.WAKEUP_CAUSE (RO, pmu_reg.h:3769): the wakeup sources that last
    /// woke the LP core, latched by the bus pump.
    pub lp_wakeup_cause: u32,
    /// PWR1.SLEEP_REQ (bit 31, WT) written: the pump sleeps the LP core if stalled-enabled.
    pub sleep_req: bool,
    /// HP_LP_CPU_COMM pulses written, consumed by the bus (`periph_write`).
    pub hp_trigger: bool,
    pub lp_trigger: bool,
    /// LP core RO status for PWR0, maintained by the bus pump.
    pub lp_waiti: bool,
    pub lp_stall: bool,
}
impl Default for Pmu { fn default() -> Self { Self::new() } }
impl Pmu {
    pub fn new() -> Self {
        // PWR0 reset defaults: SLP_STALL_FLAG_EN bit 20 = 1, SLP_STALL_WAIT bits 28:21 = 255
        // (pmu_reg.h:3708-3731), which firmware read-modify-writes.
        Pmu { ram: RegRam::new(), hp_int_raw: 0, hp_int_ena: 0, lp_int_raw: 0, lp_int_ena: 0, lp_pwr0: (0xff << 21) | (1 << 20), lp_wakeup_en: 0, lp_wakeup_cause: 0, sleep_req: false, hp_trigger: false, lp_trigger: false, lp_waiti: false, lp_stall: false }
    }
    /// PMU_LP_INT_ST (+0x178): LP-side raw bits enabled in LP_INT_ENA (+0x17c).
    pub fn lp_st(&self) -> u32 { self.lp_int_raw & self.lp_int_ena }
    pub fn slp_stall_en(&self) -> bool { self.lp_pwr0 & (1 << 29) != 0 }
    pub fn slp_reset_en(&self) -> bool { self.lp_pwr0 & (1 << 30) != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x164 => self.hp_int_raw, 0x168 => self.hp_int_raw & self.hp_int_ena, 0x16c => self.hp_int_ena,
            0x170 => 0,                                       // HP INT_CLR is write-only
            0x174 => self.lp_int_raw, 0x178 => self.lp_st(), 0x17c => self.lp_int_ena,
            0x180 => 0,                                       // LP INT_CLR is write-only
            0x184 => (self.lp_pwr0 & !3) | u32::from(self.lp_waiti) | u32::from(self.lp_stall) << 1,  // PWR0: RO status in 0/1
            0x188 => 0,                                       // PWR1.SLEEP_REQ is write-only
            0x18c => self.lp_wakeup_en,                       // PWR2.WAKEUP_EN
            0x190 => self.lp_wakeup_cause,                    // PWR3.WAKEUP_CAUSE (RO)
            0x19c => 0,                                       // HP_LP_CPU_COMM is write-only
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x16c => self.hp_int_ena = v,
            0x170 => self.hp_int_raw &= !v,
            0x164 => {}                                       // INT_RAW latches are hardware-set
            0x17c => self.lp_int_ena = v,
            0x180 => self.lp_int_raw &= !v,
            0x174 => {}                                       // LP INT_RAW latches are hardware-set
            0x184 => self.lp_pwr0 = v,
            0x188 => { if v & (1 << 31) != 0 { self.sleep_req = true; } }
            0x18c => self.lp_wakeup_en = v & 0x7fff_ffff,
            0x190 => {}                                       // PWR3.WAKEUP_CAUSE is read-only
            0x19c => {                                        // HP_TRIGGER_LP bit 31, LP_TRIGGER_HP bit 30
                if v & (1 << 31) != 0 { self.hp_trigger = true; }
                if v & (1 << 30) != 0 { self.lp_trigger = true; }
            }
            _ => self.ram.write(off, v),
        }
    }
}
impl Device for Pmu {
    fn read(&mut self, off: u32) -> u32 { Pmu::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Pmu::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { u64::from(self.hp_int_raw & self.hp_int_ena != 0) }
}

/// The analog I2C master (I2C_ANA_MST, 0x50124000): the regi2c path to the PLL, bias and SAR
/// trim registers, a CTRL word per host — [7:0] block, [15:8] register, [23:16] data, [24]
/// write, [25] busy. A transfer completes at once; written values read back per (block,
/// register), which is how the clock code reads back the CPU PLL divider it programmed.
/// IDF v5.5.3 components/esp_rom/patches/esp_rom_regi2c_esp32p4.c, register/hw_ver1/soc/i2c_ana_mst_reg.h.
#[derive(Default)]
pub struct AnaMst { ram: RegRam, pub ana: esp_periph::Regi2c }
impl Device for AnaMst {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 | 0x04 => self.ana.read(0, self.ram.read(off), |_| &0),
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off == 0x00 || off == 0x04 { self.ana.write(0, v); }
        self.ram.write(off, v);
        WriteEffect::NONE
    }
}

/// The SAR ADCs: the HP digital controller (DR_REG_ADC_BASE 0x500DE000, IDF v5.5.3
/// register/hw_ver1/soc/reg_base.h: DR_REG_ADC_BASE = HPPERIPH1 + 0x1E000; adc_reg.h: CTRL 0x00
/// with SAR1_PATT_LEN [17:14]/SAR2 [21:18], WORK_MODE [3:2], SAR_SEL bit4, START bit1,
/// PATT_P_CLEAR bits 22/23; CTRL2 0x04 TIMER_TARGET [23:12]/TIMER_EN bit24; pattern tabs
/// SAR1 0x18..0x24/SAR2 0x28..0x34; SAR1_DATA_STATUS 0x40/SAR2 0x64; INT_ENA/RAW/ST/CLR
/// 0x50/0x54/0x58/0x5c, DONE bits 31/30; DMA_CONF 0x60) and the LP one-shot controller behind
/// the alias block (DR_REG_LP_ADC_BASE 0x50127000; lp_adc_reg.h MEAS1_CTRL2 0xc/MEAS2_CTRL2
/// 0x30: DATA [15:0], DONE bit16, START bit17, START_FORCE bit18, EN_PAD [30:19]). One
/// `AnalogInputs` feeds both, as on silicon. Model choices (documented, following the S31
/// local model): a START rising edge runs one pattern pass synchronously, TIMER_EN paces
/// further steps from `tick`, LP DONE drops when START falls; thresholds, the arbiter and
/// the IIR filter are storage only. The DMA FIFO (type2 packing, as the shared SarAdc: raw
/// [11:0], reserved bit12, 4-bit channel [16:13], unit bit17; the P4 shares the S3/P4 branch of IDF v5.5.4
/// hal adc_types.h:208-226, not the C6 no-unit branch at :228) is drained by the bus into the
/// AHB-GDMA IN channel bound to trigger 8 (SOC_GDMA_TRIG_PERIPH_ADC0_BUS = AHB,
/// components/soc/esp32p4/include/soc/gdma_channel.h:16,36) at each DMA_CONF EOF_NUM frame
/// (adc_reg.h:693-717), as the C6 bus's `adc_dma_step` does. ADC2's channel field carries +2 in both programming
/// paths (IDF v5.5.3 hal/esp32p4 adc_ll.h adc_ll_digi_set_pattern_table,
/// adc_oneshot_ll_set_channel) and is decoded back here. No P4 calibration curves are wired:
/// volts convert with the S31 model's linear 0..3.3 V transfer, attenuation is ignored, and
/// host raw counts (`set_raw`) bypass conversion entirely. Pads: ADC1 ch0..7 = GPIO16..23,
/// ADC2 ch0..5 = GPIO49..54 (soc/esp32p4/include/soc/adc_channel.h).
pub struct SarAdcP4 {
    pub analog: esp_periph::AnalogInputs,
    /// CPU cycles at the last access (synced in `pre_access`, as on the C6), the timestamp
    /// host waveform conversions are sampled at.
    pub now_cycles: u64,
    ram: RegRam,
    lp_ram: RegRam,
    raw_int: u32,
    int_ena: u32,
    patt_idx: [u8; 2],
    alter: u8,
    meas: u32,
    eof_count: u32,
    acc: u64,
    fifo: [u32; 16],
    fifo_head: usize,
    fifo_len: u8,
    digi_done: bool,
    digi_overflow: bool,
    digi_on_cached: bool,
    lp_data: [u16; 2],
    lp_done: [bool; 2],
}
impl Default for SarAdcP4 { fn default() -> Self { Self::new(CPU_HZ) } }
impl SarAdcP4 {
    pub fn new(cpu_hz: u64) -> Self {
        let mut ram = RegRam::new();
        ram.write(0x00, (15 << 14) | (15 << 18) | (1 << 5) | (1 << 30)); // PATT_LENs, SAR_CLK_GATED, WAIT_ARB_CYCLE (adc_reg.h defaults)
        ram.write(0x04, 255 << 1 | 10 << 12); // MAX_MEAS_NUM, TIMER_TARGET (adc_reg.h defaults)
        ram.write(0x60, 255); // DMA_CONF EOF_NUM (adc_reg.h default)
        SarAdcP4 { analog: esp_periph::AnalogInputs::new(cpu_hz), now_cycles: 0, ram, lp_ram: RegRam::new(), raw_int: 0, int_ena: 0,
                   patt_idx: [0; 2], alter: 0, meas: 0, eof_count: 0, acc: 0, fifo: [0; 16], fifo_head: 0, fifo_len: 0,
                   digi_done: false, digi_overflow: false, digi_on_cached: false, lp_data: [0; 2], lp_done: [false; 2] }
    }
    fn adc_pin(unit: u32, ch: u32) -> Option<u8> {
        match (unit, ch) { (0, 0..=7) => Some(16 + ch as u8), (1, 0..=5) => Some(49 + ch as u8), _ => None }
    }
    fn digi_on(&self) -> bool { self.ram.read(0x00) & 2 != 0 || self.ram.read(0x04) & (1 << 24) != 0 }
    fn patt_len(&self, unit: u32) -> usize { (((self.ram.read(0x00) >> (14 + 4 * unit)) & 0xf) + 1) as usize }
    fn patt_tab_off(unit: u32, idx: usize) -> u32 { (if unit == 0 { 0x18 } else { 0x28 }) + 4 * (idx / 4) as u32 }
    fn step(&mut self, unit: u32) {
        let len = self.patt_len(unit);
        let p = &mut self.patt_idx[unit as usize];
        if u32::from(*p) as usize >= len { *p = 0; }
        let idx = usize::from(*p);
        *p = ((idx + 1) % len) as u8;
        let tab = self.ram.read(Self::patt_tab_off(unit, idx));
        let item = (tab >> (18 - 6 * (idx & 3))) & 0x3f;
        let field = (item >> 2) & 0xf;
        let ch = if unit == 0 { field } else { field.saturating_sub(2) };
        let raw = Self::adc_pin(unit, ch).map_or(0, |pin| self.analog.convert(pin, self.now_cycles, p4_adc_volts_to_raw)) & 0xfff;
        self.ram.write(if unit == 0 { 0x40 } else { 0x64 }, raw);
        self.raw_int |= 1 << (31 - unit);
        if self.fifo_len < 16 {
            // IDF v5.5.4 adc_types.h:208-226 S3/P4 type2: data[11:0], reserved12, channel [16:13], unit bit17.
            self.fifo[(self.fifo_head + self.fifo_len as usize) & 15] = raw | (ch << 13) | (unit << 17);
            self.fifo_len += 1;
        } else { self.digi_overflow = true; }
        self.meas = self.meas.wrapping_add(1);
        self.eof_count = self.eof_count.wrapping_add(1);
        let eof_num = self.ram.read(0x60) & 0xffff;
        if eof_num != 0 && self.eof_count >= eof_num { self.eof_count = 0; self.digi_done = true; }
        // MEAS_NUM_LIMIT (adc_reg.h:129-135) at MAX_MEAS_NUM [8:1] (:136-142): conversions
        // stop (TIMER_EN self-clears) and done raises, as the shared SarAdc does
        // (esp-periph sar_adc.rs digi_emit). EOF alone does not stop conversions: the
        // EOF counter resets at each frame (adc_ll.h:437) and the continuous driver
        // disables the meas limit (adc_continuous.c adc_continuous_start).
        let ctrl2 = self.ram.read(0x04);
        if ctrl2 & 1 != 0 { let max = (ctrl2 >> 1) & 0xff; if max != 0 && self.meas >= max {
            self.ram.write(0x04, ctrl2 & !(1 << 24)); self.digi_on_cached = self.digi_on(); self.digi_done = true; self.acc = 0;
        } }
    }
    fn pass(&mut self, unit: u32) { let len = self.patt_len(unit); for _ in 0..len { self.step(unit); } }
    fn convert_step(&mut self) {
        match (self.ram.read(0x00) >> 2) & 3 {
            1 => { self.step(0); self.step(1); }
            2 => { let u = u32::from(self.alter & 1); self.alter ^= 1; self.step(u); }
            _ => self.step((self.ram.read(0x00) >> 4) & 1),
        }
    }
    pub fn digi_next(&mut self) -> Option<u32> {
        if self.fifo_len == 0 { return None; }
        let v = self.fifo[self.fifo_head];
        self.fifo_head = (self.fifo_head + 1) & 15;
        self.fifo_len -= 1;
        Some(v)
    }
    pub fn digi_fifo_len(&self) -> u32 { u32::from(self.fifo_len) }
    /// DMA_CONF.EOF_NUM [15:0] at +0x60 (adc_reg.h:697-703): conversions per DMA frame.
    /// The guest driver builds descriptors with suc_eof=0 and keys frame completion on
    /// this count (hal/esp32p4 adc_ll.h:441-443; hal adc_hal.c adc_hal_digi_dma_link), so
    /// the bus frames the FIFO stream by it, as the shared SarAdc exposes it.
    pub fn digi_eof_num(&self) -> u32 { self.ram.read(0x60) & 0xffff }
    pub fn digi_conv_done(&self) -> bool { self.digi_done }
    pub fn digi_overflow(&self) -> bool { self.digi_overflow }
    fn lp_read(&mut self, off: u32) -> u32 {
        match off {
            0x0c => (self.lp_ram.read(off) & !(0xffff | (1 << 16))) | u32::from(self.lp_data[0]) | u32::from(self.lp_done[0]) << 16,
            0x30 => (self.lp_ram.read(off) & !(0xffff | (1 << 16))) | u32::from(self.lp_data[1]) | u32::from(self.lp_done[1]) << 16,
            _ => self.lp_ram.read(off),
        }
    }
    fn lp_write(&mut self, off: u32, v: u32) {
        let Some(unit) = (match off { 0x0c => Some(0usize), 0x30 => Some(1), _ => None }) else { self.lp_ram.write(off, v); return };
        let was = self.lp_ram.read(off) & (1 << 17) != 0;
        let now = v & (1 << 17) != 0;
        self.lp_ram.write(off, v);
        if !now { self.lp_done[unit] = false; }
        else if !was {
            let en_pad = (v >> 19) & 0xfff;
            let bit = en_pad.trailing_zeros();
            let ch = if unit == 0 { bit } else { bit.saturating_sub(2) };
            let raw = Self::adc_pin(unit as u32, ch).filter(|_| en_pad != 0).map_or(0, |pin| self.analog.convert(pin, self.now_cycles, p4_adc_volts_to_raw));
            self.lp_data[unit] = (raw & 0xfff) as u16;
            self.lp_done[unit] = true;
        }
    }
}
fn p4_adc_volts_to_raw(volts: f32) -> u32 { ((volts.clamp(0.0, 3.3) * 4095.0 / 3.3) + 0.5) as u32 }
impl Device for SarAdcP4 {
    fn clock(&self) -> Option<ClockDomain> { if self.digi_on_cached { Some(ClockDomain::Apb) } else { None } }
    fn tick(&mut self, ticks: u64) {
        if !self.digi_on() { return; }
        self.acc = self.acc.saturating_add(ticks);
        let interval = (((self.ram.read(0x04) >> 12) & 0xfff).max(1)) as u64;
        let mut n = 0u32;
        // No halt at digi_done: EOF_NUM frames repeat in continuous mode (the EOF counter
        // resets per frame, adc_ll.h:437); only the meas limit stops conversions, by
        // clearing TIMER_EN in step(). Mirrors the shared SarAdc tick.
        while self.acc >= interval && n < 64 && self.digi_on() {
            self.acc -= interval;
            self.convert_step();
            n += 1;
        }
        if self.acc >= interval { self.acc = 0; self.digi_overflow = true; }
    }
    fn irq_sources(&self) -> u64 { u64::from(self.raw_int & self.int_ena & (1 << 31 | 1 << 30) != 0) }
    fn read(&mut self, off: u32) -> u32 {
        if off >= 0x1_0000 { return self.lp_read(off - 0x1_0000); }
        match off { 0x54 => self.raw_int, 0x58 => self.raw_int & self.int_ena, 0x5c => 0, _ => self.ram.read(off) }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off >= 0x1_0000 { self.lp_write(off - 0x1_0000, v); return WriteEffect::NONE; }
        match off {
            0x00 => {
                let old = self.ram.read(0x00);
                self.ram.write(off, v);
                if v & !old & (1 << 22) != 0 { self.patt_idx[0] = 0; }
                if v & !old & (1 << 23) != 0 { self.patt_idx[1] = 0; }
                self.digi_on_cached = self.digi_on();
                if v & 2 != 0 && old & 2 == 0 {
                    match (v >> 2) & 3 {
                        1 => { self.pass(0); self.pass(1); }
                        2 => { let u = u32::from(self.alter & 1); self.alter ^= 1; self.pass(u); }
                        _ => self.pass((v >> 4) & 1),
                    }
                }
            }
            0x04 => { self.ram.write(off, v); self.digi_on_cached = self.digi_on(); }
            0x40 | 0x64 => {} // DATA_STATUS is hardware-written
            0x50 => { self.ram.write(off, v); self.int_ena = v; }
            0x5c => { self.raw_int &= !v; if v & 0xc000_0000 != 0 { self.digi_done = false; } } // INT_CLR DONE bits31/30 (adc_reg.h SAR1/SAR2_DONE_INT_RAW)
            0x60 => {
                self.ram.write(off, v);
                if v & (1 << 30) != 0 { self.fifo_head = 0; self.fifo_len = 0; self.patt_idx = [0; 2]; self.meas = 0; self.eof_count = 0; self.digi_done = false; self.digi_overflow = false; }
            }
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
}

/// LP_TSENS (0x5012F000 = DR_REG_LPPERIPH_BASE 0x50120000 + 0xF000, IDF v5.5.4
/// register/hw_ver1/soc/reg_base.h:12,162; hw_ver3 carries the identical tsens_reg.h):
/// TSENS_CTRL +0x0 carries TSENS_OUT [7:0] RO, TSENS_READY bit8 RO, INT_EN bit12,
/// IN_INV bit13, CLK_DIV [21:14], POWER_UP bit22 (tsens_reg.h:17-73); wake
/// INT_RAW/ST/ENA/CLR bit0 at +0x8..0x14 and WAKEUP_CTRL +0x24 with RO
/// OVER_UPPER_TH bit29 against TH_HIGH [21:14] (tsens_reg.h:85-204). The LL powers
/// up via `LP_TSENS.ctrl.power_up` and reads the raw from `LP_TSENS.ctrl.out`
/// (hal/esp32p4 temperature_sensor_ll.h:67-70,122-126). Host seam mirrors the S31
/// model: non-finite refused, clamp -40..125 C, raw8 inverted from the IDF guest
/// conversion at DAC offset 0 (identical factor triple hal/esp32p4
/// temperature_sensor_ll.h:38-40; attribute table soc/esp32p4
/// temperature_sensor_periph.c:9-16; deltaT = 0 for an unprogrammed eFuse,
/// efuse/esp32p4/esp_efuse_rtc_calib.c:197-210). READY asserts when POWER_UP is set
/// and a seam value exists; a POWER_UP rising edge with INT_EN set raises the wake
/// INT_RAW bit. Unset, every register reads back the stored word verbatim (the
/// misc-RAM stub this block served before mounting) — no hardware defaults seeded.
pub struct TsensP4 {
    ram: RegRam,
    raw_int: u32,
    temperature_celsius: Option<f32>,
}
impl Default for TsensP4 { fn default() -> Self { Self::new() } }
impl TsensP4 {
    pub fn new() -> Self { Self { ram: RegRam::new(), raw_int: 0, temperature_celsius: None } }
    /// Host temperature input in C, mirroring classic `set_temperature_celsius`.
    pub fn set_temperature_celsius(&mut self, celsius: f32) -> bool {
        if !celsius.is_finite() { return false; }
        self.temperature_celsius = Some(celsius.clamp(-40.0, 125.0));
        true
    }
    /// The host temperature currently stored, if any (chip reboot carries it
    /// across, like the analog host seams).
    pub fn temperature_celsius(&self) -> Option<f32> { self.temperature_celsius }
    fn temp_raw(&self) -> Option<u32> {
        // Inverse of the IDF guest conversion at DAC offset 0; see struct doc.
        self.temperature_celsius.map(|t| ((t + 20.52) / 0.4386).round().clamp(0.0, 255.0) as u32)
    }
}
impl Device for TsensP4 {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x08 => self.raw_int,
            0x0c => self.raw_int & self.ram.read(0x10),
            0x14 => 0,
            0x00 => {
                let stored = self.ram.read(off);
                match self.temp_raw() {
                    None => stored,
                    Some(raw) => {
                        let ready = stored & (1 << 22) != 0;
                        let out = if stored & (1 << 13) != 0 { raw ^ 0xff } else { raw };
                        (stored & !0x1ff) | out | u32::from(ready) << 8
                    }
                }
            }
            0x24 => {
                let stored = self.ram.read(off);
                match self.temp_raw() {
                    None => stored,
                    Some(raw) => (stored & !(1 << 29)) | u32::from(raw > ((stored >> 14) & 0xff)) << 29,
                }
            }
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x00 => {
                let rising = v & !self.ram.read(off) & (1 << 22) != 0;
                self.ram.write(off, v);
                if rising && v & (1 << 12) != 0 && self.temperature_celsius.is_some() { self.raw_int |= 1; }
            }
            0x08 => { self.raw_int &= !v; } // INT_RAW is WTC
            0x0c => {}
            0x14 => { self.raw_int &= !v; }
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
}

/// ASSIST_DEBUG (0x3FF06000): the ROM prints each core's recorded PC as `CoreN Saved PC` after a
/// reset, and nothing for a core whose register reads 0. IDF v5.5.4 register/hw_ver1/soc/
/// assist_debug_reg.h: CORE_0_RCD_PDEBUGPC at 0x48, CORE_1_RCD_PDEBUGPC at 0xC8; the ECO0 ROM's
/// `main` reads both (0x4fc028e4-0x4fc02918).
#[derive(Default)]
pub struct AssistDebug { pub saved_pc: [u32; 2], ram: RegRam }
impl Device for AssistDebug {
    fn read(&mut self, off: u32) -> u32 { match off { 0x48 => self.saved_pc[0], 0xc8 => self.saved_pc[1], _ => self.ram.read(off) } }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.ram.write(off, v); WriteEffect::NONE }
}

/// The systimer counts XTAL / 2.5 = 16 MHz (IDF v5.5.3 include/soc/soc_caps.h
/// SOC_SYSTIMER_FIXED_DIVIDER), which is 22.5 CPU cycles at 360 MHz: it is fed XTAL ticks (9
/// cycles) and steps two counts per five of them, so it keeps exact time.
#[derive(Default)]
pub struct SystimerP4 { pub st: Systimer, frac: u64 }
impl Device for SystimerP4 {
    fn read(&mut self, off: u32) -> u32 { self.st.read(off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.st.write(off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { Device::irq_sources(&self.st) }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Xtal) }
    fn tick(&mut self, xtal: u64) {
        self.frac += xtal * 2;
        let n = self.frac / 5;
        self.frac %= 5;
        if n > 0 { self.st.tick(n); }
    }
    fn has_deadline(&self) -> bool { true }
    fn next_deadline(&self) -> Option<u64> { self.st.next_deadline().map(|t| (t * 5).saturating_sub(self.frac).div_ceil(2)) }
}

/// The cache side of a memory controller (SPI_MEM_C for flash, SPI_MEM_S for PSRAM):
/// SMEM_AXI_ADDR_CTRL (0x178) reports its AXI FIFOs empty, which the ROM's `SPI_init` and IDF's
/// `psram_ctrlr_ll_wait_all_transaction_done` wait for; the rest is the shared model or register RAM.
/// IDF v5.5.3 register/hw_ver1/soc/spi_mem_c_reg.h:1675-1720, spi_mem_s_reg.h:2168-2200.
pub struct MspiCache<D: Device>(pub D);
impl<D: Device> Device for MspiCache<D> {
    fn read(&mut self, off: u32) -> u32 { match off { 0x178 => self.0.read(off) | 0xfc00_0000, _ => self.0.read(off) } }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.0.write(off, v) }
    fn debug(&mut self, on: bool) { self.0.debug(on) }
}

/// The efuse block as this P4 reads it: wafer and block revision in RD_MAC_SYS_2 (0x4C), the MAC
/// in RD_MAC_SYS_0/1 (0x44/0x48), every security efuse zero.
/// IDF v5.5.3 register/hw_ver1/soc/efuse_struct.h:553-624, hal/esp32p4/include/hal/efuse_ll.h:80-110.
pub fn efuse_p4(mac: [u8; 6], wafer: (u32, u32), blk: (u32, u32)) -> Efuse {
    let mut e = Efuse::new(mac);
    e.write(0x48, (mac[0] as u32) << 8 | mac[1] as u32);
    e.write(0x4c, (wafer.1 & 0xf) | (wafer.0 & 3) << 4 | (blk.1 & 7) << 8 | (blk.0 & 3) << 11 | (wafer.0 >> 2 & 1) << 23);
    e.write(0x6c, 0);
    // STATUS.STATE = 1 (idle): `pmu_sleep_finish` polls
    // `efuse_ll_get_controller_state() == EFUSE_CONTROLLER_STATE_IDLE` (1,
    // hal/esp32p4/include/hal/efuse_ll.h:24) before returning from sleep;
    // the shared model's STATUS resets to 0, which spins that poll forever.
    e.write(0x1d0, 1);
    e
}

/// A flash controller with the reference board's GigaDevice part answering RDID: manufacturer
/// 0xC8, memory type 0x40 (its console prints `detected chip: gd`); the capacity byte follows
/// the flash size. PSRAM has a controller of its own on this chip.
fn flash_controller(spi1: bool) -> SpiMem {
    let mut s = SpiMem::new(spi1);
    s.has_psram = false;
    s.jedec = [0xc8, 0x40, 0x18];
    s
}

/// The PSRAM controller's command side with an AP Memory hex (x16) PSRAM on CS1, which the
/// shared controller model already speaks: register read 0x4040 and write 0xC0C0, sync read
/// 0x0000 and write 0x8080 (IDF v5.5.3 components/esp_psram/device/esp_psram_impl_ap_hex.c:20-30).
/// The mode registers read what the reference board's 32 MB part reports after IDF has set it
/// up: MR0 0x30 (fixed latency, read latency 4, drive 0), MR1 vendor 0x0D, MR2 0xDF (256 Mbit,
/// generation 4, good die), MR3 0x20 (slow refresh), MR8 0x4B (2048-byte wrapped bursts, x16);
/// the bits the board's console does not show are zero. MR2's density field is
/// reprogrammed to the fitted array by `SocBus::resize_psram` (the guest sizes
/// the chip from MR2 alone, `esp_psram_impl_ap_hex.c`:466-470).
fn psram_controller() -> SpiMem {
    let mut s = SpiMem::new(true);
    s.psram_mr = [0x30, 0x0d, 0xdf, 0x20, 0, 0, 0, 0, 0x4b];
    s
}

/// The P4's GPIO matrix on the shared model, which has the C6's layout and 49 pins. The P4's 57
/// PIN registers from 0x74 put FUNCn_IN_SEL_CFG at 0x158 and FUNCn_OUT_SEL_CFG at 0x558, four
/// bytes above the C6's, so both arrays move down four bytes into the model; PIN49-56 and
/// OUT_SEL49-56 are register RAM. FUNCn_IN_SEL resets to 0x3F (constant high), or to 0x3E
/// (constant low) for the signals in `IN_SEL_LOW`.
/// IDF v5.5.3 register/hw_ver1/soc/gpio_reg.h, include/soc/gpio_pins.h.
pub struct GpioP4 { pub g: Gpio }
const IN_SEL_LOW: [(usize, usize); 10] = [(10, 45), (47, 66), (74, 78), (89, 114), (117, 118), (126, 127), (130, 133), (138, 156), (158, 203), (214, 255)];
impl Default for GpioP4 { fn default() -> Self { Self::new() } }
impl GpioP4 {
    pub fn new() -> Self {
        let mut g = Gpio::with_pins(57);
        g.etm = true;
        g.strap = 0x30f;
        g.func_in_sel = [0x3f; 256];
        for (lo, hi) in IN_SEL_LOW { g.func_in_sel[lo..=hi].fill(0x3e); }
        GpioP4 { g }
    }
    /// The level an input signal sees: FUNCn_IN_SEL bits 5:0 pick a pin or a constant (0x3F
    /// high, 0x3E low), bit 6 inverts.
    pub fn in_signal(&self, sig: usize) -> bool {
        let v = self.g.func_in_sel[sig];
        let level = match v & 0x3f { 0x3f => true, 0x3e => false, p => self.g.level(p as u8) };
        level ^ (v & 0x40 != 0)
    }
    /// FUNCn_OUT_SEL bits 8:0 of a pin: the output signal on it, 256 for GPIO_OUT.
    pub fn out_signal(&self, pin: u8) -> u32 { self.g.func_out_sel.get(pin as usize).map_or(0x100, |v| v & 0x1ff) }
    /// The level a pin's GPIO_OUT drives while its output is enabled, through pin 63. The
    /// W1TS/W1TC registers reach every bit of OUT1 and ENABLE1 (pins 32-56, gpio_reg.h:65-161);
    /// the IO MUX function of pins 49-56 is not checked.
    pub fn drive(&self, pin: u8) -> Option<bool> {
        let bit = 1u64.checked_shl(pin as u32)?;
        (self.g.enable & bit != 0).then_some(self.g.out & bit != 0)
    }
}
impl Device for GpioP4 {
    /// The P4's 57 pins: PIN49-56 (0x138-0x154) past the shared S3 map, which stops at PIN48, and
    /// the matrix tables one word later than the S3's (FUNC0_IN_SEL 0x158, FUNC0_OUT_SEL 0x558),
    /// FUNC49-56_OUT_SEL at 0x61C-0x638 (register/hw_ver3/soc/gpio_reg.h). The interrupt status
    /// is INTR_0 / INTR1_0 (0x5C, 0x60: pins 0-31, 32-56) for interrupt 0 and INTR_1 / INTR1_1
    /// (0x64, 0x68) for interrupt 1, which `gpio_ll_get_intr_status(_high)` reads (hal/gpio_ll.h:157-174);
    /// both show the latched status, as the shared model's PCPU_INT does.
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x5c | 0x64 => self.g.read(0x44),
            0x60 | 0x68 => self.g.read(0x50),
            0x138..=0x154 => self.g.pin[((off - 0x74) / 4) as usize],
            0x61c..=0x638 => self.g.func_out_sel[((off - 0x558) / 4) as usize],
            0x158..=0x618 => self.g.read(off - 4),
            _ => self.g.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x138..=0x154 => self.g.set_pin_config(((off - 0x74) / 4) as usize, v),
            0x61c..=0x638 => self.g.func_out_sel[((off - 0x558) / 4) as usize] = v,
            0x158..=0x618 => self.g.write(off - 4, v),
            _ => self.g.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { self.g.irq() as u64 }
}

/// The AXI-GDMA (0x5008A000): `esp_periph::gdma::AxiDma`, shared with the ESP32-S31.
pub use esp_periph::gdma::AxiDma;

/// The AHB-GDMA (0x50085000): the C6's GDMA layout (each channel's IN and OUT interrupt blocks
/// at 0x10 * n and 0x30 + 0x10 * n, MISC_CONF 0x64, the channel blocks from 0x70 every 0xC0, OUT
/// at +0x60), with the LINK registers' start/stop bits placed as on the AXI-GDMA and the
/// descriptor address in its own word: IN_LINK_ADDR 0x3AC + 4n, OUT_LINK_ADDR 0x3B8 + 4n (IDF
/// v5.5.4 register/hw_ver3/soc/ahb_dma_reg.h). I2S0-2 are its peripherals (triggers 3-5).
pub struct AhbDma { pub gdma: Gdma, link_addr: [[u32; 3]; 2], ram: RegRam }
impl Default for AhbDma { fn default() -> Self { Self::new() } }
impl AhbDma {
    pub fn new() -> Self { AhbDma { gdma: Gdma::new(), link_addr: [[0; 3]; 2], ram: RegRam::new() } }
    /// The shared model's offset in the C6 layout; None for the LINK registers, which `write` translates.
    fn map(off: u32) -> Option<u32> { esp_periph::gdma::GdmaAhb::map_c6(off) }
    /// (out, channel) of a LINK register
    fn link(off: u32) -> Option<(bool, usize)> {
        if !(0x70..0x70 + 3 * 0xc0).contains(&off) { return None; }
        let rel = off - 0x70; let (n, k) = ((rel / 0xc0) as usize, rel % 0xc0);
        match k { 0x10 => Some((false, n)), 0x70 => Some((true, n)), _ => None }
    }
}
impl Device for AhbDma {
    fn read(&mut self, off: u32) -> u32 {
        if let Some((out, ch)) = Self::link(off) {
            let running = if out { self.gdma.out[ch].running } else { self.gdma.inp[ch].running };
            return if running { 0 } else if out { 1 << 3 } else { 1 << 4 };                  // PARK: the link is idle
        }
        match off {
            0x3ac..=0x3b4 => self.link_addr[0][((off - 0x3ac) / 4) as usize],
            0x3b8..=0x3c0 => self.link_addr[1][((off - 0x3b8) / 4) as usize],
            _ => match Self::map(off) { Some(o) => self.gdma.read(o), None => self.ram.read(off) },
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if let Some((out, ch)) = Self::link(off) {
            let (stop, start, restart) = if out { (v & 1, v >> 1 & 1, v >> 2 & 1) } else { (v >> 1 & 1, v >> 2 & 1, v >> 3 & 1) };
            let addr = self.link_addr[out as usize][ch];
            self.gdma.addr_base = addr & 0xfff0_0000;
            let s = if out { 20 } else { 21 };
            self.gdma.write(ch as u32 * 0xc0 + if out { 0x80 } else { 0x20 }, (addr & 0xf_ffff) | stop << s | start << (s + 1) | restart << (s + 2));
            return WriteEffect::NONE;
        }
        match off {
            0x3ac..=0x3b4 => self.link_addr[0][((off - 0x3ac) / 4) as usize] = v,
            0x3b8..=0x3c0 => self.link_addr[1][((off - 0x3b8) / 4) as usize] = v,
            _ => match Self::map(off) { Some(o) => self.gdma.write(o, v), None => self.ram.write(off, v) },
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { Device::irq_sources(&self.gdma) }
    fn debug(&mut self, on: bool) { self.gdma.dbg = on; }
}

/// The ESP32-P4 RMT (0x500A2000, DR_REG_RMT_BASE = HPPERIPH0 + 0xA2000,
/// register/hw_ver1/soc/reg_base.h:66, the same in hw_ver3): one group of 4 TX + 4 RX
/// channels, 48 memory words per channel (soc/esp32p4/include/soc/soc_caps.h:440-444).
/// Its register map is the full layout the shared `esp_periph::Rmt` implements (unlike the
/// C5/H2 compact map): CHnDATA +0x0 (rmt_reg.h:17-101), TX CONF0 +0x20 (div_cnt [15:8]
/// :173-179, mem_size [19:16] :180-187), RX CONF0 +0x30 (div_cnt [7:0] :593-599,
/// idle_thres [22:8] :600-607, mem_size [27:24] :608-615) and CONF1 +0x34 (:636-702),
/// TX/RX STATUS +0x50/+0x60 (:1059/:1231), INT_RAW +0x70 (TX_END 0-3 :1428-1455, ERR 4-7,
/// TX_THR 8-11, TX_LOOP 12-15 :1520-1547, RX_END 16-19 :1551-1575, RX_ERR 20-23, RX_THR
/// 24-27 :1608-1631), CARRIER_DUTY +0x80 (low [15:0], high [31:16] :2299-2319), RX_CARRIER_RM
/// +0x90 (:2383), TX_LIM +0xa0 (:2467), RX_LIM [8:0] +0xb0 (:2635), SYS_CONF +0xc0 (:2683),
/// TX_SIM +0xc4 (:2760), REF_CNT_RST +0xc8 (:2805) and the memory window +0x800 of 384 words
/// (8 x 48, RX blocks from word 192 per rmt_struct.h). DATE (+0xcc, default 35655953 =
/// 0x0220_1111, rmt_reg.h:2866-2873) is overridden here because the shared model returns the
/// S3 DATE. The clock base is PLL_F80M at 80 MHz, the IDF default RMT source
/// (soc/esp32p4/include/soc/clk_tree_defs.h:238,247); the group prescale in HP_SYS_CLKRST
/// PERI_CLK_CTRL22 (register/hw_ver1/soc/hp_sys_clkrst_reg.h:2484-2553) is not decoded, as on
/// the C5/S31: the guest driver keeps it at 1 for channel resolutions of ~314 kHz and up and
/// puts the ratio in the channel div_cnt (esp_driver_rmt/src/rmt_common.c
/// s_rmt_set_group_prescale). Matrix signals RMT_SIG_PAD_IN/OUT0..3 are 246..249
/// (soc/esp32p4/include/soc/gpio_sig_map.h:461-468).
pub struct RmtP4 { pub rmt: esp_periph::Rmt }
impl RmtP4 {
    pub fn new() -> Self { RmtP4 { rmt: esp_periph::Rmt::new_with_clock(CPU_HZ, 80_000_000) } }
    /// Feed routed-pin levels per RX channel (index 0 = hardware channel 4).
    pub fn set_rx_levels(&mut self, levels: [Option<bool>; 4]) { self.rmt.set_rx_levels(levels) }
}
impl Default for RmtP4 { fn default() -> Self { Self::new() } }
impl Device for RmtP4 {
    fn read(&mut self, off: u32) -> u32 { if off == 0xcc { 0x0220_1111 } else { self.rmt.read(off) } }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.rmt.write(off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.rmt.irq() as u64 }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Cpu) }
    fn tick(&mut self, cycles: u64) { self.rmt.tick(cycles) }
    /// A channel mid-transmission/reception may only be skipped one symbol at a time (the
    /// shortest WS2812 symbol is 0.4 us; 32 cycles is under that at any divider the
    /// led_strip driver uses), as on the C5/H2 compact model.
    fn has_deadline(&self) -> bool { true }
    fn next_deadline(&self) -> Option<u64> { Some(if self.rmt.is_running() { 32 } else { u64::MAX }) }
}

/// The pins an SD bus device hangs on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SdPins { pub clk: u8, pub cmd: u8, pub data: [u8; 4] }
impl SdPins {
    /// The SD socket of the reference board (Waveshare ESP32-P4-WIFI6), on slot 0's IO MUX
    /// pins: SDMMC_SLOT0_IOMUX_PIN_NUM_CLK 43, CMD 44, D0-D3 39-42
    /// (IDF v5.5.3 components/soc/esp32p4/include/soc/sdmmc_pins.h).
    pub const SOCKET: SdPins = SdPins { clk: 43, cmd: 44, data: [39, 40, 41, 42] };
    /// ESP-Hosted's co-processor link on slot 1 through the GPIO matrix: CLK 18, CMD 19, D0-D3
    /// 14-17, the defaults esp_hosted 2.12.13 gives the ESP32-P4 (Kconfig,
    /// ESP_HOSTED_PRIV_SDIO_PIN_*_SLOT_1) and the reference board's wiring.
    pub const HOSTED: SdPins = SdPins { clk: 18, cmd: 19, data: [14, 15, 16, 17] };
}

/// GPIO matrix signals of the SDMMC host (IDF v5.5.3 include/soc/gpio_sig_map.h): slot 1's
/// clock output, and per slot the card-detect and write-protect inputs.
pub const SIG_SD_CCLK_2: u32 = 0;
pub const SIG_SD_CARD_DETECT_N: [usize; SLOTS] = [126, 127];
pub const SIG_SD_WRITE_PRT: [usize; SLOTS] = [130, 131];
/// IO_MUX pad register of a pin (0x500E1000 + 4 + 4n), MCU_SEL in bits 14:12; function 0 of
/// slot 0's clock pad is SD1_CCLK_PAD, function 1 is the GPIO (register/hw_ver1/soc/io_mux_reg.h).
fn pad_function(io_mux: &RegRam, pin: u8) -> u32 { io_mux.read(4 + 4 * pin as u32) >> 12 & 7 }

/// Key manager (0x50089000, DR_REG_KEYMNG_BASE = HPPERIPH0 + 0x89000): register model and
/// derivation engine for both P4 layouts (rev < 3 = hw_ver1, rev >= 3 = hw_ver3, selected
/// from the wafer in `Peripherals::new`), following the C5/S31 synchronous pattern. The
/// storage-only mount's BLOCKED rationale (IDF v5.5.4
/// `SOC_KEY_MANAGER_SUPPORTED 0`) is lifted at IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643:
/// `SOC_KEY_MANAGER_SUPPORTED 1` (soc/esp32p4/include/soc/soc_caps.h:80, deploy caps :598-604)
/// builds `esp_key_mgr.c` and `key_mgr_hal.c` (esp_security/CMakeLists.txt:26-27,
/// esp_hal_security/CMakeLists.txt:75-76), and the ll sequence is fully sourced
/// (esp_hal_security/esp32p4/include/hal/key_mgr_ll.h: start/continue, CONF purpose/mode,
/// assist/public/sw-init-key writes, RESULT/KEY_VLD reads; esp_key_mgr.c AES deploy steps
/// 1-3). The HAL test-generator vectors are target-agnostic and present
/// (gen_key_manager_test_cases.py + key_manager_test_cases.h; deployed keys are verified
/// against them in the tests below). Layout (hw_ver1 keymng_reg.h): CONF purposes are
/// 1 ECDSA / 2 XTS-256_1 / 3 XTS-256_2 / 4 XTS-128, KEY_VLD (+0x30) bit0 ECDSA / bit1 XTS
/// (purpose 4 alone or purposes 2+3), STATIC (+0x18) carries RND_SWITCH_CYCLE [8:4],
/// USE_SW_INIT_KEY bit 9 and XTS_AES_KEY_LEN bit 10 with its LOCK map (+0x1c: bits 0/1 the
/// USE_EFUSE_KEY bits, 4 RND, 5 SW_INIT, 6 XTS_LEN). The rev >= 3 layout (hw_ver3
/// keymng_reg.h at v6.1) diverges — at v5.5.4 the two headers were still identical: CONF
/// purposes 1 ECDSA-192 / 2 ECDSA-256 / 3 FLASH-256_1 / 4 FLASH-256_2 / 5 FLASH-128 /
/// 6 HMAC / 7 DS / 8 PSRAM-256_1 / 9 PSRAM-256_2 / 10 PSRAM-128 / 11 ECDSA-384_H /
/// 12 ECDSA-384_L (key_mgr_types.h), KEY_VLD bits 0..6 in that grouping, STATIC carries
/// RND_SWITCH_CYCLE [9:5], USE_SW_INIT_KEY bit 10, FLASH_KEY_LEN bit 11 and
/// PSRAM_KEY_LEN bit 12 with LOCK bits 0..4 per-key + 5 RND + 6 SW_INIT + 7 FLASH_LEN +
/// 8 PSRAM_LEN, DATE 37781824. This is also the only layout whose v6.1 ll reports
/// supported (`key_mgr_ll_is_supported` is false below rev 300, gating every
/// esp_key_mgr deploy API); PSRAM purposes are accepted at register level (KEY_VLD bit5
/// is in the hw3 register map) although soc_caps.h advertises no PSRAM deploy cap.
/// Engine (synchronous): START bit0 at
/// IDLE -> LOAD (PREP_DONE); CONTINUE bit1 at LOAD computes -> GAIN (PROC_DONE, RESULT
/// valid), writing the recovery blob to PUBLIC_INFO (+0x140); CONTINUE at GAIN -> IDLE
/// (POST_DONE). AES mode (1) unwraps k2 from ASSIST_INFO (+0x100, 64 B) under the init key
/// (SW_INIT_KEY mem +0x180 if STATIC USE_SW_INIT_KEY is set, else the eFuse KM_INIT_KEY
/// block via the `set_efuse_init_key` host seam — no P4 EfuseSecurityLayout exists in
/// esp-periph yet, so bus seeding is deferred) and deploys PUBLIC_INFO[..32]
/// AES-256-ECB-decrypted under k2, byte-reversed except the hw_ver3 HMAC purpose (the
/// gen-script construction).
/// RANDOM (0) draws modelled RNG (per-device counter SHA-256; silicon values are
/// unknowable by construction). ECDH0 (2)/ECDH1 (3) deploy BE x(k2*k1_G) on P-256 (gen
/// script `compute_ecdh1_x`), ECDH0 exporting k2_G (xLE||yLE) to ASSIST_INFO at GAIN.
/// RECOVER (4) opens the C5/S31 placeholder blob — NOT the silicon HUK-bound format; no
/// HUK device is mounted on this bus, so HUK_VLD stays 0 and esp_key_mgr.c's HUK-first
/// wrapper still cannot complete (same stance as C5/S31). EXPORT (5) and reserved
/// purposes/modes refuse (RESULT 0, nothing deployed). Deployed flash keys
/// (`flash_key_km()`/`km_owns_flash_key()`) feed flash encryption through
/// `Peripherals::xts_flash_key` precedence (FORCE_USE_KEY_MANAGER_KEY, then
/// KM-own, then the direct eFuse key), synced into `flash_enc` in
/// `pre_access` ahead of every XTS access. The clock gate is HP_SYS_CLKRST CLK_EN0.KEY_MANAGER_SYS_CLK_EN bit 27
/// (default 1, hp_sys_clkrst_reg.h:566-572), fed by the `write32` hook like `mcpwm_clock`;
/// while gated, reads return 0 and writes are dropped.
pub struct KeyManager { ram: RegRam, raw: u32, state: u32, result: u32, slots: [Option<[u8; 32]>; 16], counter: u64, efuse_init_key: Option<[u8; 32]>, rev3: bool, pub clock_enabled: bool }
impl Default for KeyManager { fn default() -> Self { Self::new() } }
const KM_P256_N_BE: [u8; 32] = [0xff,0xff,0xff,0xff,0x00,0x00,0x00,0x00,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xbc,0xe6,0xfa,0xad,0xa7,0x17,0x9e,0x84,0xf3,0xb9,0xca,0xc2,0x3c,0x63,0x25,0x51];
fn km_aes256_ecb(key: &[u8; 32], data: &[u8], decrypt: bool) -> Vec<u8> {
    data.as_chunks::<16>().0.iter().flat_map(|b| esp_periph::crypto::aes_block(key, b, decrypt)).collect()
}
fn km_recovery_blob(purpose: u8, key: &[u8; 32]) -> [u8; 64] {
    let mut plain = [0u8; 64];
    plain[..32].copy_from_slice(key); plain[32] = purpose;
    let mut mask_in = b"esp32sim-km-recovery-placeholder-v1".to_vec(); mask_in.push(purpose);
    let mask = esp_periph::crypto::sha256(&mask_in);
    km_aes256_ecb(&mask, &plain, false).try_into().unwrap()
}
fn km_recovery_open(purpose: u8, blob: &[u8; 64]) -> Option<[u8; 32]> {
    let mut mask_in = b"esp32sim-km-recovery-placeholder-v1".to_vec(); mask_in.push(purpose);
    let mask = esp_periph::crypto::sha256(&mask_in);
    let plain = km_aes256_ecb(&mask, blob, true);
    if plain[32] == purpose && plain[33..].iter().all(|&b| b == 0) { plain[..32].try_into().ok() } else { None }
}
impl KeyManager {
    pub fn new() -> Self { Self::with_layout(false) }
    /// Rev >= 3 (hw_ver3) layout instance; `Peripherals::new` selects it from the wafer.
    pub fn new_rev3() -> Self { Self::with_layout(true) }
    fn with_layout(rev3: bool) -> Self {
        let mut ram = RegRam::new();
        ram.write(0x04, 1);                    // CLK: KEYMNG_CLK_EN default 1 (keymng_reg.h:18)
        if rev3 {
            ram.write(0x18, 15 << 5);          // STATIC: RND_SWITCH_CYCLE [9:5] default 15 (hw_ver3)
            ram.write(0xfc, 37781824);         // DATE default, hw_ver3 keymng_reg.h
        } else {
            ram.write(0x18, 15 << 4);          // STATIC: RND_SWITCH_CYCLE [8:4] default 15
            ram.write(0xfc, 36720704);         // DATE default (keymng_reg.h:338)
        }
        KeyManager { ram, raw: 0, state: 0, result: 0, slots: [None; 16], counter: 0, efuse_init_key: None, rev3, clock_enabled: true }
    }
    fn ena(&self) -> u32 { self.ram.read(0x10) & 7 }
    fn purpose(&self) -> u32 { (self.ram.read(0x20) >> 3) & 0xf }
    fn kgen_mode(&self) -> u32 { self.ram.read(0x20) & 7 }
    fn mem_bytes(&self, off: u32, len: usize) -> Vec<u8> {
        (0..len).map(|i| (self.ram.read(off + 4 * (i as u32 / 4)) >> (8 * (i as u32 % 4))) as u8).collect()
    }
    fn write_mem(&mut self, off: u32, data: &[u8]) {
        for (i, w) in data.as_chunks::<4>().0.iter().enumerate() {
            self.ram.write(off + 4 * i as u32, u32::from_le_bytes(*w));
        }
    }
    fn key_vld(&self) -> u32 {
        let has = |p: usize| self.slots[p].is_some();
        let mut v = 0;
        if self.rev3 {
            // hw_ver3 KEY_VLD: ECDSA-192/256/384 bits 0/1/6, flash bit2, HMAC bit3, DS bit4, PSRAM bit5
            if has(1) { v |= 1; }
            if has(2) { v |= 2; }
            if has(5) || (has(3) && has(4)) { v |= 4; }
            if has(6) { v |= 8; }
            if has(7) { v |= 16; }
            if has(10) || (has(8) && has(9)) { v |= 32; }
            if has(11) && has(12) { v |= 64; }
        } else {
            if has(1) { v |= 1; }                              // KEY_ECDSA_VLD
            if has(4) || (has(2) && has(3)) { v |= 2; }        // KEY_XTS_VLD
        }
        v
    }
    /// STATIC USE_SW_INIT_KEY bit: 9 on hw_ver1, 10 on hw_ver3.
    fn sw_init_bit(&self) -> u32 { if self.rev3 { 1 << 10 } else { 1 << 9 } }
    /// Host seam: eFuse KM_INIT_KEY block bytes as stored, used when STATIC
    /// USE_SW_INIT_KEY is clear. Bus seeding is deferred (no P4
    /// EfuseSecurityLayout in esp-periph yet — see the struct doc).
    pub fn set_efuse_init_key(&mut self, key: Option<[u8; 32]>) { self.efuse_init_key = key; }
    /// Deployed flash key for a future FE sync: the 128-bit slot (hw_ver1 purpose 4,
    /// hw_ver3 purpose 5, 32 B) or the 256 pair (hw_ver1 purposes 2||3, hw_ver3 purposes
    /// 3||4, 64 B), the XTS/FLASH key-len STATIC bit (hw_ver1 bit 10, hw_ver3 bit 11)
    /// preferring the 256-bit form when both are deployed.
    pub fn flash_key_km(&self) -> Option<Vec<u8>> {
        let (lo, hi, single, len_bit) = if self.rev3 { (3, 4, 5, 1 << 11) } else { (2, 3, 4, 1 << 10) };
        let pair = match (self.slots[lo], self.slots[hi]) { (Some(a), Some(b)) => { let mut k = a.to_vec(); k.extend_from_slice(&b); Some(k) }, _ => None };
        if self.ram.read(0x18) & len_bit != 0 && pair.is_some() { return pair; }
        if let Some(k) = self.slots[single] { return Some(k.to_vec()); }
        pair
    }
    /// STATIC USE_EFUSE_KEY_XTS bit1: 0 = KM-deployed key selected
    /// (esp_key_mgr.c clears it after a deploy).
    pub fn km_owns_flash_key(&self) -> bool { self.ram.read(0x18) & 2 == 0 }
    fn modelled_key(&mut self, purpose: u8, ctx: &[u8]) -> [u8; 32] {
        let mut inp = b"esp32sim-km-random-v1".to_vec();
        inp.push(purpose); inp.extend_from_slice(&self.counter.to_le_bytes()); inp.extend_from_slice(ctx);
        self.counter += 1;
        esp_periph::crypto::sha256(&inp)
    }
    fn ephemeral_scalar(&mut self, purpose: u8, ctx: &[u8]) -> [u8; 32] {
        loop {
            let c = self.modelled_key(purpose, ctx);
            if c != [0; 32] && c.as_slice() < KM_P256_N_BE.as_slice() { return c; }
        }
    }
    /// AES-mode `k2` unwrap shared by modes 1 and 3: init key from SW mem
    /// (STATIC USE_SW_INIT_KEY bit) or the seeded eFuse block, then
    /// `k2 = AES_dec(wrap, AES_dec(init, k2_info)[..32])`.
    fn unwrap_k2(&self) -> Option<[u8; 32]> {
        let init: [u8; 32] = if self.ram.read(0x18) & self.sw_init_bit() != 0 {
            self.mem_bytes(0x180, 32).try_into().ok()?
        } else {
            self.efuse_init_key?
        };
        let dec = km_aes256_ecb(&init, &self.mem_bytes(0x100, 64), true);
        let (inner, wrap): (&[u8], &[u8]) = dec.split_at(32);
        let mut k2 = [0u8; 32];
        k2.copy_from_slice(&km_aes256_ecb(wrap.try_into().ok()?, inner, true));
        Some(k2)
    }
    fn gain_compute(&mut self) -> bool {
        let purpose = self.purpose();
        // hw_ver1 purposes 1..=4; hw_ver3 purposes 1..=12 (key_mgr_types.h enum).
        if self.rev3 { if !(1..=12).contains(&purpose) { return false; } }
        else if !(1..=4).contains(&purpose) { return false; }
        let key: [u8; 32] = match self.kgen_mode() {
            0 => self.modelled_key(purpose as u8, &[]),
            1 => {
                let Some(k2) = self.unwrap_k2() else { return false };
                let dec = km_aes256_ecb(&k2, &self.mem_bytes(0x140, 32), true);
                // Byte-reversed except the hw_ver3 HMAC purpose (gen script).
                if self.rev3 && purpose == 6 { dec.try_into().unwrap() }
                else { dec.iter().rev().copied().collect::<Vec<u8>>().try_into().unwrap() }
            }
            2 | 3 => {
                // ECDH is P-256 only: hw_ver3 purposes 2..=10 (192/384 purposes refuse, as on
                // C5/S31); every hw_ver1 purpose is a 256-bit-compatible slot.
                if self.rev3 && !(2..=10).contains(&purpose) { return false; }
                let point = self.mem_bytes(0x140, 64);
                let (x_le, y_le) = point.split_at(32);
                let mut x_be = [0u8; 32]; x_be.copy_from_slice(x_le); x_be.reverse();
                let mut y_be = [0u8; 32]; y_be.copy_from_slice(y_le); y_be.reverse();
                let scalar: [u8; 32] = if self.kgen_mode() == 2 {
                    self.ephemeral_scalar(purpose as u8, &point)
                } else {
                    let Some(k2) = self.unwrap_k2() else { return false };
                    let mut s = k2; s.reverse(); s   // k2 scalar is little-endian (gen script)
                };
                let Some((sx, _)) = esp_periph::crypto::p256_scalar_mul_point_be(&scalar, &x_be, &y_be) else { return false };
                if self.kgen_mode() == 2 {
                    // Export k2_G (xLE||yLE) to ASSIST_INFO at GAIN (esp_key_mgr.c ECDH0).
                    let Some((gx, gy)) = esp_periph::crypto::p256_scalar_mul_g_be(&scalar) else { return false };
                    let mut out = [0u8; 64];
                    out[..32].copy_from_slice(&gx.iter().rev().copied().collect::<Vec<u8>>());
                    out[32..].copy_from_slice(&gy.iter().rev().copied().collect::<Vec<u8>>());
                    self.write_mem(0x100, &out);
                }
                sx
            }
            4 => {
                let blob: [u8; 64] = self.mem_bytes(0x100, 64).try_into().unwrap();
                let Some(k) = km_recovery_open(purpose as u8, &blob) else { return false };
                k
            }
            _ => return false,   // EXPORT (5) / reserved: no sourced derivation
        };
        self.slots[purpose as usize] = Some(key);
        let blob = km_recovery_blob(purpose as u8, &key);
        self.write_mem(0x140, &blob);
        true
    }
    fn start_op(&mut self) {
        if self.state == 0 { self.state = 1; self.raw |= 1; self.result = 0; }
    }
    fn continue_op(&mut self) {
        match self.state {
            1 => { self.result = u32::from(self.gain_compute()); self.state = 2; self.raw |= 2; }
            2 => { self.state = 0; self.raw |= 4; }
            _ => {}
        }
    }
}
impl Device for KeyManager {
    fn read(&mut self, off: u32) -> u32 {
        if !self.clock_enabled { return 0; }
        match off {
            0x08 => self.raw, 0x0c => self.raw & self.ena(), 0x14 => 0,
            0x24 => 0,                    // START is WT
            0x28 => self.state,           // STATE: IDLE/LOAD/GAIN (BUSY is transient on silicon)
            0x2c => self.result,          // RESULT, valid at GAIN
            0x30 => self.key_vld(),       // KEY_VLD
            0x34 => 0,                    // HUK_VLD: no HUK device mounted (see doc)
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if !self.clock_enabled { return WriteEffect::NONE; }
        match off {
            0x04 => self.ram.write(off, v & 3),
            0x10 => self.ram.write(off, v & 7),
            0x14 => self.raw &= !(v & 7),
            0x18 => {
                let lock = self.ram.read(0x1c);
                let (prot, mask) = if self.rev3 {
                    // hw_ver3: USE_EFUSE_KEY bits 0..4 under LOCK 0..4, RND [9:5] under 5,
                    // USE_SW_INIT_KEY bit10 under 6, FLASH_KEY_LEN bit11 under 7, PSRAM_KEY_LEN bit12 under 8
                    let mut p = lock & 0x1f;
                    if lock & 32 != 0 { p |= 0x3e0; }
                    if lock & 64 != 0 { p |= 1 << 10; }
                    if lock & 128 != 0 { p |= 1 << 11; }
                    if lock & 256 != 0 { p |= 1 << 12; }
                    (p, 0x1fff)
                } else {
                    let mut p = lock & 3;                      // USE_EFUSE_KEY_ECDSA/XTS locks
                    if lock & 16 != 0 { p |= 0x1f0; }          // RND_SWITCH_CYCLE_LOCK
                    if lock & 32 != 0 { p |= 1 << 9; }         // USE_SW_INIT_KEY_LOCK
                    if lock & 64 != 0 { p |= 1 << 10; }        // XTS_AES_KEY_LEN_LOCK
                    (p, 0x7ff)
                };
                let old = self.ram.read(off);
                self.ram.write(off, (old & prot) | (v & mask & !prot));
            }
            0x1c => { let old = self.ram.read(off); self.ram.write(off, old | (v & if self.rev3 { 0x1ff } else { 0x7f })); }
            0x20 => self.ram.write(off, v & 0x7f),
            0x24 => {
                if v & 1 != 0 { self.start_op(); }
                if v & 2 != 0 { self.continue_op(); }
            }
            0xfc => self.ram.write(off, v & 0x0fff_ffff),
            0x08 | 0x0c | 0x28 | 0x2c | 0x30 | 0x34 => {}   // RO
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { u64::from(self.clock_enabled && self.raw & self.ena() != 0) }
}

pub struct Peripherals {
    pub uart: [Uart; 2],
    pub usb: UsbSerialJtag,
    pub systimer: SystimerP4,
    pub timg: [TimerGroup; 2],
    pub gpio: GpioP4,
    pub io_mux: RegRam,
    /// the SD/MMC host (0x50083000) and the pins of each device on its bus
    pub sdmmc: Sdmmc,
    /// the high-speed USB-OTG core (0x50000000) and the cable to a host, if one is attached
    pub usb_otg: Dwc2,
    pub sd_pins: Vec<SdPins>,
    /// an SDIO function is on the bus: its DAT1 is sampled after each command (`sync_sdio`)
    pub has_sdio: bool,
    pub efuse: Efuse,
    /// SPI_MEM_C: the flash controller's cache side (the MMU registers are the bus's)
    pub spi0: MspiCache<SpiMem>,
    /// SPI_MEM_S: the PSRAM controller's cache side (its MMU registers are the bus's)
    pub psram0: MspiCache<RegRam>,
    /// SPI1_MEM_S: the PSRAM controller's command side, the hex PSRAM on its CS1
    pub psram1: SpiMem,
    /// SPI1_MEM_C: the flash controller's command side
    pub spi1: SpiMem,
    /// Manual flash encryption (XTS-AES carved out of FLASH_SPI0/SPI_MEM_C at
    /// +0x300 plain / +0x340 control, IDF v5.5.4
    /// `register/hw_ver1/soc/spi_mem_c_reg.h:2507,2520` on DR_REG_FLASH_SPI0_BASE
    /// 0x5008C000, `reg_base.h:52`); key/enable synced in `pre_access` per
    /// `xts_flash_key` precedence (FORCE_USE_KEY_MANAGER_KEY, then KM-own
    /// deployed key, then the direct eFuse key).
    /// The range entry in the table below routes +0x300..=0x35f here and the
    /// rest of FLASH_SPI0 to `spi0` (there is no FLASH_SPI0 APB clock-gate word
    /// in this crate's model, so the carve-out inherits SPI0's dispatch, the
    /// C6 pattern; the MMU words at +0x37c/+0x380 stay with the bus).
    pub flash_enc: FlashEncrypt,
    /// SHA accelerator: the ROM checks the bootloader's appended SHA-256 with it
    pub sha: Sha,
    /// AES accelerator (DR_REG_AES_BASE = DR_REG_CRYPTO_BASE + 0, 0x50090000, IDF v5.5.4
    /// register/hw_ver1/soc/reg_base.h:187; register offsets identical on hw_ver1/hw_ver3,
    /// aes_reg.h): the shared model. IDF builds the DMA port here
    /// (SOC_AES_SUPPORT_DMA/SOC_AES_GDMA, soc_caps.h:115,119), so the guest drives it through
    /// the AXI-GDMA at trigger 4 (SOC_GDMA_TRIG_PERIPH_AES0 4, include/soc/gdma_channel.h:23);
    /// the bus services `dma_pending` in `aes_dma_step`.
    pub aes: Aes,
    /// Key manager (0x50089000): register model plus derivation engine, see `KeyManager`
    pub keymgr: KeyManager,
    pub intmtx: IntMatrix,
    pub clic: Clic,
    pub cache: Cache,
    pub hp_sys: HpSys,
    pub hp_clkrst: HpClkRst,
    pub lp: LpAon,
    /// PMU (0x50115000): the HP sleep FSM's wakeup block (see `Pmu`); entry/wake in sleep.rs
    pub pmu: Pmu,
    pub ana_mst: AnaMst,
    /// GPSPI2 (0x500D0000): the shared model, the C6's register map
    pub spi2: GpSpi,
    /// I2C1 (0x500C5000), the bus Waveshare's BSP puts its touch controller and codec on: the
    /// shared model, the C6's register map less CLK_CONF, which is HP_SYS_CLKRST's here
    pub i2c1: esp_periph::i2c::I2c,
    /// I2C0 (0x500C4000, DR_REG_I2C0_BASE, reg_base.h; SOC_HP_I2C_NUM 2, soc_caps.h:311):
    /// board bus 1 (bus 0 stays I2C1, the convention existing P4 boards return).
    pub i2c0: esp_periph::i2c::I2c,
    /// The SAR ADCs: HP DIGI controller (0x500DE000) and the LP one-shot block
    /// (0x50127000, alias), sharing one host analog input set (`analog_set`/`adc_set_raw`).
    pub adc: SarAdcP4,
    /// LP_TSENSOR (0x5012F000): the LP-domain temperature sensor (see `TsensP4`).
    pub tsens: TsensP4,
    /// AXI-GDMA: GPSPI2's DMA (trigger 1) and the AES accelerator's (trigger 4,
    /// SOC_GDMA_TRIG_PERIPH_AES0, include/soc/gdma_channel.h:23)
    pub axi_dma: AxiDma,
    /// AHB-GDMA: the I2S controllers' DMA (triggers 3-5) and the ADC DIGI
    /// controller's (trigger 8, SOC_GDMA_TRIG_PERIPH_ADC0, gdma_channel.h:16,36)
    pub ahb_dma: AhbDma,
    /// I2S0-2 (0x500C6000/7000/8000, register/hw_ver3/soc/reg_base.h:87-89; I2S1 is the BSP's
    /// codec port, CONFIG_BSP_I2S_NUM 1): the shared model in the P4/S31 field layout (IDF v5.5.4
    /// register/hw_ver3/soc/i2s_reg.h: TX_CONF1 BITS_MOD 18:14, TX_CONF MONO bit 6), their TX and
    /// RX clocks from HP_SYS_CLKRST PERI_CLK_CTRL11-19 (`i2s_clocks`).
    pub i2s0: esp_periph::I2s,
    pub i2s1: esp_periph::I2s,
    pub i2s2: esp_periph::I2s,
    /// LEDC (0x500D3000); its clock is HP_SYS_CLKRST PERI_CLK_CTRL22's (`ledc_clock`)
    pub ledc: Ledc,
    /// PCNT at 0x500C_9000 (IDF v5.5.4 soc/esp32p4/register/hw_ver3/soc/reg_base.h DR_REG_PCNT_BASE;
    /// hw_ver1 has the same registers).
    pub pcnt: esp_periph::Pcnt,
    /// TWAI0/1/2 at DR_REG_TWAI0/1/2_BASE 0x500D_7000/8000/9000 (IDF v5.5.4
    /// soc/esp32p4/register/hw_ver1/soc/reg_base.h:103-105, the same hw_ver3;
    /// SOC_TWAI_CONTROLLER_NUM 3).
    pub twai: [esp_periph::Twai; 3],
    /// MCPWM0/1 at 0x500C_0000/1000 (reg_base.h DR_REG_MCPWM0_BASE/MCPWM1_BASE; register/hw_ver3 and
    /// hw_ver1 soc/mcpwm_reg.h have the S3's offsets), output signals PWM0_CH0_A_PAD_OUT_IDX 89 and
    /// PWM1_CH0_A_PAD_OUT_IDX 95 (gpio_sig_map.h); their clock is PERI_CLK_CTRL20's (`mcpwm_clock`).
    pub mcpwm: [esp_periph::Mcpwm; 2],
    /// RMT at 0x500A_2000 (DR_REG_RMT_BASE, reg_base.h:66; see `RmtP4`).
    pub rmt: RmtP4,
    /// ETM at 0x500D_5000 (DR_REG_SOC_ETM_BASE = HPPERIPH1 + 0x15000, reg_base.h hw_ver3:101,183).
    pub etm: Etm,
    /// Ethernet MAC/GMAC at 0x50098000 (DR_REG_EMAC_BASE, reg_base.h hw_ver3:57;
    /// EMAC_MAC/EMAC_PTP/EMAC_DMA, esp32p4.peripherals.ld:121-123): see eth.rs.
    pub emac: crate::eth::P4Emac,
    pub assist_debug: AssistDebug,
    /// PPA pixel-processing accelerator (0x50087000) + 2D-DMA (0x50088000): the shared
    /// models (same IP as S31, `esp_periph::ppa`/`dma2d`); serviced by the bus's
    /// `run_dma2d` on PPA/DMA2D writes and in the tick round (see bus.rs).
    pub ppa: esp_periph::ppa::Ppa,
    pub dma2d: esp_periph::dma2d::Dma2d,
    /// JPEG codec (0x50086000): register + DONE-interrupt model; the codec data
    /// plane is not modelled (see `esp_periph::jpeg`).
    pub jpeg: esp_periph::jpeg::Jpeg,
    /// WDEV_RND_REG: LP_SYSTEM_REG_RNG_DATA (0x501101A4) on rev < 3, LP_TRNG's RNG_DATA
    /// (0x50126004) on rev >= 3 (IDF v5.5.4 register/hw_ver1/soc/wdev_reg.h:16,
    /// lp_system_reg.h:1251; hw_ver3/soc/wdev_reg.h:16, trng_reg.h:52). Both read this one generator.
    pub rng: Rng,
    /// register RAM behind unmodelled blocks, first-touch logging, pc attribution
    pub misc: Misc,
    pub spi_exec: bool,
    pub psram_exec: bool,
    clock: ClockTree<4>,
    /// CPU cycles from power-on to the start of this peripheral set: the device clock restarts at a
    /// chip reset, and the SD bus's time (its card's busy period, a co-processor's clock) does not
    pub cycle_base: u64,
    last_status: [u32; 4],
}

// Every peripheral, its 4 KB block (address >> 12) and its interrupt sources.
// Clocks: XTAL 40 MHz for the systimer and the timer groups (TIMG clock source XTAL,
// include/soc/clk_tree_defs.h), RC_SLOW 136 kHz (SOC_CLK_RC_SLOW_FREQ_APPROX) for the LP timer.
device_set! { Peripherals; clock: (clock) CPU_HZ, [(ClockDomain::Xtal, 9), (ClockDomain::Apb, 9), (ClockDomain::RtcSlow, 2647), (ClockDomain::Cpu, 1)];
    0x20800 "CLIC" (clic) => [];
    0x50000 "USB_OTG" optional (usb_otg) => [src::USB_OTG];
    // the data FIFOs (0x1000..0xffff) alias-dispatch into the same core: fifo[ep] at +0x1000 ep
    0x50001 "USB_OTG" alias (usb_otg) delta 0x1000 => [];
    0x50002 "USB_OTG" alias (usb_otg) delta 0x2000 => [];
    0x50003 "USB_OTG" alias (usb_otg) delta 0x3000 => [];
    0x50004 "USB_OTG" alias (usb_otg) delta 0x4000 => [];
    0x50005 "USB_OTG" alias (usb_otg) delta 0x5000 => [];
    0x50006 "USB_OTG" alias (usb_otg) delta 0x6000 => [];
    0x50007 "USB_OTG" alias (usb_otg) delta 0x7000 => [];
    0x50008 "USB_OTG" alias (usb_otg) delta 0x8000 => [];
    0x50009 "USB_OTG" alias (usb_otg) delta 0x9000 => [];
    0x5000a "USB_OTG" alias (usb_otg) delta 0xa000 => [];
    0x5000b "USB_OTG" alias (usb_otg) delta 0xb000 => [];
    0x5000c "USB_OTG" alias (usb_otg) delta 0xc000 => [];
    0x5000d "USB_OTG" alias (usb_otg) delta 0xd000 => [];
    0x5000e "USB_OTG" alias (usb_otg) delta 0xe000 => [];
    0x5000f "USB_OTG" alias (usb_otg) delta 0xf000 => [];
    0x20801 "CLIC_CTRL" alias (clic) delta 0x1000 => [];
    0x20810 "CLIC_OTHER" alias (clic) delta 0x10000 => [];
    0x20811 "CLIC_OTHER_CTRL" alias (clic) delta 0x11000 => [];
    0x3ff06 "ASSIST_DEBUG" (assist_debug) => [];
    0x3ff10 "CACHE" (cache) => [];
    0x50083 "SDMMC" (sdmmc) => [src::SDIO_HOST];
    0x50087 "PPA" (ppa) => [src::PPA];
    0x50088 "DMA2D" (dma2d) => [src::DMA2D_IN_CH0, src::DMA2D_IN_CH1, src::DMA2D_OUT_CH0, src::DMA2D_OUT_CH1, src::DMA2D_OUT_CH2];
    0x50086 "JPEG" (jpeg) => [src::JPEG];
    0x50085 "AHB_DMA" (ahb_dma) => [src::AHB_DMA_OUT_CH0, src::AHB_DMA_OUT_CH0 + 1, src::AHB_DMA_OUT_CH0 + 2, NO_SOURCE, NO_SOURCE,
                                    src::AHB_DMA_IN_CH0, src::AHB_DMA_IN_CH0 + 1, src::AHB_DMA_IN_CH0 + 2, NO_SOURCE, NO_SOURCE];
    0x5008a "AXI_DMA" (axi_dma) => [src::AXI_DMA_OUT_CH0, src::AXI_DMA_OUT_CH0 + 1, src::AXI_DMA_OUT_CH0 + 2, NO_SOURCE, NO_SOURCE,
                                    src::AXI_DMA_IN_CH0, src::AXI_DMA_IN_CH0 + 1, src::AXI_DMA_IN_CH0 + 2, NO_SOURCE, NO_SOURCE];
    0x5008c "XTS_AES" (flash_enc) @ 0x300..=0x35f => [];
    0x5008c "FLASH_SPI0" (spi0) => [];
    0x5008d "FLASH_SPI1" (spi1) => [];
    0x5008e "PSRAM_MSPI0" (psram0) => [];
    0x5008f "PSRAM_MSPI1" (psram1) => [];
    0x50089 "KEYMNG" (keymgr) => [src::KM];
    0x50090 "AES" (aes) => [src::AES];
    0x50091 "SHA" (sha) => [];
    0x500c2 "TIMG0" (timg[0]) => [src::TG0_T0, src::TG0_T1, src::TG0_WDT];
    0x500c4 "I2C0" (i2c0) => [src::I2C0];
    0x500c5 "I2C1" (i2c1) => [src::I2C1];
    0x500de "ADC" (adc) => [src::ADC];
    0x50127 "LP_ADC" alias (adc) delta 0x10000 => [];
    0x5012f "LP_TSENSOR" (tsens) => [];
    0x500c6 "I2S0" (i2s0) => [src::I2S0];
    0x500c7 "I2S1" (i2s1) => [src::I2S1];
    0x500c8 "I2S2" (i2s2) => [src::I2S2];
    0x500c3 "TIMG1" (timg[1]) => [src::TG1_T0, src::TG1_T1, src::TG1_WDT];
    0x500ca "UART0" (uart[0]) => [src::UART0];
    0x500cb "UART1" (uart[1]) => [src::UART1];
    0x500d0 "SPI2" (spi2) => [src::GPSPI2];
    0x500d2 "USB_SERIAL_JTAG" (usb) => [src::USB_SERIAL_JTAG];
    0x500d3 "LEDC" (ledc) => [src::LEDC];
    0x500c9 "PCNT" optional (pcnt) => [src::PCNT];
    0x500a2 "RMT" (rmt) => [src::RMT];
    0x500d7 "TWAI0" (twai[0]) => [src::TWAI0];
    0x500d8 "TWAI1" (twai[1]) => [src::TWAI1];
    0x500d9 "TWAI2" (twai[2]) => [src::TWAI2];
    0x500c0 "MCPWM0" optional (mcpwm[0]) => [src::PWM0];
    0x500c1 "MCPWM1" optional (mcpwm[1]) => [src::PWM0 + 1];
    0x500d5 "SOC_ETM" (etm) => [];
    // EMAC: MAC block (PTP at +0x700 inside it) then DMA channel 0 at +0x1000, the
    // one device addressed from DR_REG_EMAC_BASE (emac_reg.h; eth.rs).
    0x50098 "EMAC" (emac) => [src::ETH_MAC];
    0x50099 "EMAC" alias (emac) delta 0x1000 => [];
    0x500d6 "INTMTX" (intmtx) => [];
    0x500e0 "GPIO" (gpio) => [src::GPIO_INTR0];
    0x500e1 "IO_MUX" (io_mux) => [];
    0x500e2 "SYSTIMER" (systimer) => [src::SYSTIMER_TARGET0, src::SYSTIMER_TARGET0 + 1, src::SYSTIMER_TARGET0 + 2];
    0x500e5 "HP_SYS" (hp_sys) => [src::FROM_CPU0, src::FROM_CPU0 + 1, src::FROM_CPU0 + 2, src::FROM_CPU0 + 3];
    0x500e6 "HP_SYS_CLKRST" (hp_clkrst) => [];
    0x50110 "LP_RNG" (rng) @ 0x1a4..=0x1a7 => [];
    // LP_TRNG, rev >= 3's random source. hw_ver1 has no block here and its IDF never reads it, so
    // it is mounted on both revisions; CFG, RSTN and DATE stay register RAM.
    0x50126 "LP_TRNG" (rng) @ 0x4..=0x7 => [];
    0x50110 "LP_SYS" (lp) => [];
    0x50111 "LP_CLKRST" alias (lp) delta 0x1000 => [];
    0x50112 "LP_TIMER" alias (lp) delta 0x2000 => [];
    0x50115 "PMU" (pmu) => [src::PMU0];
    0x50124 "I2C_ANA_MST" (ana_mst) => [];
    0x5012d "EFUSE" (efuse) => [];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = 0;
    fn block_name(block: u32) -> &'static str { Peripherals::block_name(block) }
    fn misc(&self) -> &Misc { &self.misc }
    fn misc_mut(&mut self) -> &mut Misc { &mut self.misc }
    fn pre_access(&mut self, block: u32, off: u32, write: bool) {
        // INTR_STATUS_0..3 read the source state.
        if block == 0x500d6 && !write && (0x200..=0x20c).contains(&(off & 0x7ff)) { self.intmtx.status = self.source_status(); }
        if (block == 0x50110 && off == 0x1a4 || block == 0x50126 && off == 0x4) && !write { self.rng.now = self.clock.cycles() as u32; }
        // I2C1's clock: HP_SYS_CLKRST PERI_CLK_CTRL10 I2C1_CLK_SRC_SEL bit 26 (1 = RC_FAST),
        // PERI_CLK_CTRL11 I2C1_CLK_DIV_NUM 7:0, NUMERATOR 15:8, DENOMINATOR 23:16
        // (register/hw_ver3/soc/hp_sys_clkrst_reg.h:1443-1470; hal/i2c_ll.h:186-226 writes div_a to
        // the numerator), repacked into the shared S3 CLK_CONF layout.
        if block == 0x500c5 {
            let (c10, c11) = (self.hp_clkrst.read(0x40), self.hp_clkrst.read(0x44));
            self.i2c1.set_external_clock_config(Some((c11 & 255) | (c11 >> 8 & 63) << 8 | (c11 >> 16 & 63) << 14 | (c10 >> 26 & 1) << 20));
        }
        // I2C0's clock lives in PERI_CLK_CTRL10 alone: SRC_SEL bit 0, DIV_NUM [9:2],
        // DIV_NUMERATOR [17:10], DIV_DENOMINATOR [25:18] (hp_sys_clkrst_reg.h:1379-1413),
        // repacked into the shared layout as I2C1's above.
        if block == 0x500c4 {
            let c10 = self.hp_clkrst.read(0x40);
            self.i2c0.set_external_clock_config(Some(((c10 >> 2) & 255) | (((c10 >> 10) & 63) << 8) | (((c10 >> 18) & 63) << 14) | ((c10 & 1) << 20)));
        }
        if block == 0x500de || block == 0x50127 { self.adc.now_cycles = self.clock.cycles(); }
        if block == 0x50083 { self.sdmmc.now_ns = self.now_ns(); if self.sdmmc.timed { self.sdmmc.ciu_hz = self.hp_clkrst.sdio_ls_hz(); } }
        // EMAC clock gate: HP_SYS_CLKRST SOC_CLK_CTRL1 REG_EMAC_SYS_CLK_EN bit13
        // (hp_sys_clkrst_reg.h:468-474; emac_ll_enable_bus_clock, emac_ll.h:831-837).
        if block == 0x50098 || block == 0x50099 { self.sync_emac_clock(); }
        if block == 0x5008c && (0x300..=0x35f).contains(&off) {
            let key = self.xts_flash_key().unwrap_or_default();
            self.flash_enc.set_key(key, efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT));
        }
        // CDETECT and WRTPRT read the card-detect and write-protect signals of the GPIO matrix.
        if block == 0x50083 && (off == 0x50 || off == 0x54) && !write {
            let (cd, wp) = (0..SLOTS).fold((0, 0), |(cd, wp), s| (cd | (self.gpio.in_signal(SIG_SD_CARD_DETECT_N[s]) as u32) << s, wp | (self.gpio.in_signal(SIG_SD_WRITE_PRT[s]) as u32) << s));
            self.sdmmc.card_detect_n = cd;
            self.sdmmc.write_protect = wp;
        }
    }
}

impl Peripherals {
    /// The UART has the C6's register map (IDF v5.5.3 register/hw_ver1/soc/uart_reg.h: RXFIFO_CNT
    /// 7:0, CONF0_SYNC.RXFIFO_RST bit 22, CONF1 thresholds 7:0), as do the systimer and TIMG.
    /// GPIO_STRAP_REG reads 0x30F, SPI fast flash boot (include/soc/boot_mode.h).
    pub fn new(mac: [u8; 6], wafer: (u32, u32)) -> Self {
        Peripherals {
            uart: [Uart::new(UartLayout::C6), Uart::new(UartLayout::C6)], usb: UsbSerialJtag::new(CPU_HZ), systimer: SystimerP4::default(),
            // TIMG cali: XTAL is the shared 40 MHz default; RC_SLOW nominal is 136 kHz
            // (soc/esp32p4/include/soc/clk_tree_defs.h:56), not the shared 150 kHz.
            timg: { let mut t = [TimerGroup::new(), TimerGroup::new()]; for g in &mut t { g.cali_rtc_slow_hz = 136_000; } t }, gpio: GpioP4::new(), io_mux: RegRam::new(),
            sdmmc: Sdmmc::new(SdmmcLayout::Esp32p4), sd_pins: Vec::new(), has_sdio: false, usb_otg: Dwc2::new(Dwc2Config::esp32p4_hs(CPU_HZ)),
            efuse: efuse_p4(mac, wafer, (0, 3)),
            spi0: MspiCache(flash_controller(false)), psram0: MspiCache(RegRam::new()), spi1: flash_controller(true), flash_enc: FlashEncrypt::new(XTS_LAYOUT_SPI_MEM), psram1: psram_controller(),
            sha: Sha::new(), aes: Aes::new(), keymgr: KeyManager::with_layout(wafer.0 >= 3), intmtx: IntMatrix::new(), clic: Clic::default(), cache: Cache::new(), hp_sys: HpSys::default(), hp_clkrst: HpClkRst::new(),
            lp: LpAon::new(), pmu: Pmu::new(), ana_mst: AnaMst::default(), assist_debug: AssistDebug::default(), rng: Rng::new(),
            ppa: esp_periph::ppa::Ppa::new(), dma2d: esp_periph::dma2d::Dma2d::new(), jpeg: esp_periph::jpeg::Jpeg::new(),
            spi2: GpSpi::new(), i2c1: esp_periph::i2c::I2c::new(), i2c0: esp_periph::i2c::I2c::new(), adc: SarAdcP4::new(CPU_HZ), tsens: TsensP4::new(), axi_dma: AxiDma::new(), ahb_dma: AhbDma::new(), i2s0: esp_periph::I2s::new_v2_p4(CPU_HZ), i2s1: esp_periph::I2s::new_v2_p4(CPU_HZ), i2s2: esp_periph::I2s::new_v2_p4(CPU_HZ), ledc: Ledc::new(LedcLayout::P4), pcnt: esp_periph::Pcnt::new(esp_periph::PcntLayout::P4), twai: [esp_periph::Twai::new(false), esp_periph::Twai::new(false), esp_periph::Twai::new(false)], mcpwm: [Self::new_mcpwm(89), Self::new_mcpwm(95)], rmt: RmtP4::new(), etm: Etm::new(EtmLayout::P4), emac: crate::eth::P4Emac::new(),
            misc: Misc::new(), spi_exec: false, psram_exec: false, clock: Self::new_clock(), cycle_base: 0, last_status: [0; 4],
        }
    }

    /// Flash encryption enabled: SPI_BOOT_CRYPT_CNT [20:18] in
    /// RD_REPEAT_DATA1 (efuse +0x34) has odd parity (IDF v5.5.4
    /// `soc/esp32p4/register/hw_ver1/soc/efuse_reg.h:294-297,359-366`; the
    /// hw_ver3 header carries the same field at [20:18]). Boot-path
    /// enforcement itself is guest-ROM territory.
    pub fn flash_encryption_enabled(&self) -> bool {
        efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    /// SECURE_BOOT_EN: RD_REPEAT_DATA2 (+0x38) bit 20
    /// (`efuse_reg.h:406-409,460-466`). On the P4 this is the Secure Boot V2
    /// enable (SOC_SECURE_BOOT_V2_RSA/ECC, `soc_caps.h:702-704`); there is no
    /// V1 enable field, so `secure_boot_v1_enabled` is permanently false.
    pub fn secure_boot_v2_enabled(&self) -> bool {
        efuse_secure_boot_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    pub fn secure_boot_v1_enabled(&self) -> bool { false }

    /// Effective hardware XTS key for flash encryption, in silicon
    /// selection order (mirroring the C5 `xts_flash_key`): a
    /// Key-Manager-deployed key wins when FORCE_USE_KEY_MANAGER_KEY's flash
    /// subfield is burned (the key then *must* come from the KM, so an
    /// absent deployment yields `None`, never the direct key), or when the
    /// KM STATIC use-efuse flash bit is 0 (`km_owns_flash_key`, cleared by
    /// esp_key_mgr after a deploy) and a flash key is deployed; otherwise
    /// the direct eFuse key: the KEY block whose purpose is
    /// XTS_AES_128_KEY (4) or the XTS_AES_256_KEY_1/_2 pair (2/3) (IDF
    /// v5.5.4 `efuse/esp32p4/include/esp_efuse_chip.h:73-75`; KEY_PURPOSE
    /// fields are 4-bit at the shifts `EFUSE_SEC_LAYOUT_4BIT` decodes
    /// (`efuse_reg.h:391-437`), extended on rev >= 3 by the KEY_PURPOSE_n_H
    /// 5th bits (hw_ver3 `efuse_reg.h:627-661` in RD_REPEAT_DATA3, slot 5
    /// at `:689-695` in RD_REPEAT_DATA4) — purposes 16+ exist only there
    /// (`esp_efuse_chip.h:89-94`), so the direct-key decode is rev3-aware
    /// (see the body); storage-reversed,
    /// see `esp_periph::efuse_xts_key`. The KM-deployed forms follow the
    /// wafer-selected layout in `KeyManager::flash_key_km` (hw_ver1
    /// purposes 2||3 / 4; hw_ver3 purposes 3||4 / 5).
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        if self.efuse_force_use_km_flash() { return self.keymgr.flash_key_km(); }
        if self.keymgr.km_owns_flash_key() {
            if let Some(k) = self.keymgr.flash_key_km() { return Some(k); }
        }
        // Rev >= 3 (wafer-selected, mirroring the KeyManager layout choice
        // in `Peripherals::new`): 5-bit purposes via the hw_ver3 `_H` bits,
        // so a combined purpose >= 16 (e.g. 18 = ECDSA_KEY_P384_H, low4 2)
        // never aliases onto a direct XTS purpose. Rev < 3 keeps the
        // legacy 4-bit decode byte-identically (no `_H` fields exist).
        if self.keymgr.rev3 {
            esp_periph::flash_encrypt::efuse_xts_key_rev3(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
        } else {
            efuse_xts_key(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
        }
    }

    /// EFUSE_FORCE_USE_KEY_MANAGER_KEY flash subfield: RD_REPEAT_DATA1
    /// (+0x34 in the shared map) field [12:9], subfield bit1 (xts) =
    /// overall bit10 (IDF v5.5.4 hw_ver1 `efuse_reg.h:322-329`, register
    /// at `:294-297`; hw_ver3 carries the same low field at `:332-342` —
    /// its `_H` extension bit at RD_REPEAT_DATA2 bit23, `:501-511`, is
    /// subfield bit4 (psram), not xts, so bit10 is the xts force on both
    /// layouts).
    pub fn efuse_force_use_km_flash(&self) -> bool { self.efuse.ram.read(0x34) & (1 << 10) != 0 }

    /// Block names for `--log-periph`, from IDF v5.5.3 register/hw_ver1/soc/reg_base.h.
    pub fn block_name(block: u32) -> &'static str {
        match block {
            0x20800 | 0x20801 => "CLIC", 0x20810 | 0x20811 => "CLIC_OTHER", 0x20000..=0x2ffff => "CPU_SUBSYSTEM",
            0x3ff04 => "TRACE0", 0x3ff05 => "TRACE1", 0x3ff06 => "ASSIST_DEBUG", 0x3ff0e => "L2MEM_MON", 0x3ff0f => "TCM_MON", 0x3ff10 => "CACHE",
            0x50000..=0x5003f => "USB_OTG_HS", 0x50040..=0x5007f => "USB_OTG_FS", 0x50080 => "USB_WRAP", 0x50081 => "DW_GDMA", 0x50082 => "REGDMA",
            0x50083 => "SDMMC", 0x50084 => "H264", 0x50085 => "AHB_DMA", 0x50086 => "JPEG", 0x50087 => "PPA", 0x50088 => "DMA2D",
            0x50089 => "KEYMNG", 0x5008a => "AXI_DMA", 0x5008c => "FLASH_SPI0", 0x5008d => "FLASH_SPI1", 0x5008e => "PSRAM_MSPI0",
            0x5008f => "PSRAM_MSPI1", 0x50090 => "AES", 0x50091 => "SHA", 0x50092 => "RSA", 0x50093 => "ECC", 0x50094 => "DS",
            0x50095 => "HMAC", 0x50096 => "ECDSA", 0x50098..=0x5009b => "EMAC", 0x5009c => "USBPHY", 0x5009d => "DDRPHY", 0x5009e => "PVT",
            0x5009f => "CSI", 0x500a0 => "DSI", 0x500a1 => "ISP", 0x500a2 => "RMT", 0x500a3 => "BITSCRAMBLER", 0x500a4 => "AXI_ICM",
            0x500a5 => "HP_PERI_PMS", 0x500a6 => "DMA_PMS", 0x500a7 => "H264_DMA2D",
            0x500c0 => "MCPWM0", 0x500c1 => "MCPWM1", 0x500c2 => "TIMG0", 0x500c3 => "TIMG1", 0x500c4 => "I2C0", 0x500c5 => "I2C1",
            0x500c6 => "I2S0", 0x500c7 => "I2S1", 0x500c8 => "I2S2", 0x500c9 => "PCNT", 0x500ca => "UART0", 0x500cb => "UART1",
            0x500cc => "UART2", 0x500cd => "UART3", 0x500ce => "UART4", 0x500cf => "PARL_IO", 0x500d0 => "SPI2", 0x500d1 => "SPI3",
            0x500d2 => "USB_SERIAL_JTAG", 0x500d3 => "LEDC", 0x500d5 => "SOC_ETM", 0x500d6 => "INTMTX", 0x500d7 => "TWAI0",
            0x500d8 => "TWAI1", 0x500d9 => "TWAI2", 0x500da => "I3C_MST", 0x500db => "I3C_SLV", 0x500dc => "LCD_CAM", 0x500de => "ADC",
            0x500df => "UHCI", 0x500e0 => "GPIO", 0x500e1 => "IO_MUX", 0x500e2 => "SYSTIMER", 0x500e3 => "MEM_MON",
            0x500e4 => "AUDIO_ADDC", 0x500e5 => "HP_SYS", 0x500e6 => "HP_SYS_CLKRST",
            0x50110 => "LP_SYS", 0x50111 => "LP_CLKRST", 0x50112 => "LP_TIMER", 0x50113 => "LP_ANA_PERI", 0x50114 => "LP_HUK",
            0x50115 => "PMU", 0x50116 => "LP_WDT", 0x50118 => "LP_MAILBOX", 0x50119 => "RTC", 0x50120 => "LP_PERI",
            0x50121 => "LP_UART", 0x50122 => "LP_I2C", 0x50123 => "LP_SPI", 0x50124 => "I2C_ANA_MST", 0x50125 => "LP_I2S", 0x50126 => "LP_TRNG",
            0x50127 => "LP_ADC", 0x50128 => "LP_TOUCH", 0x5012a => "LP_GPIO", 0x5012b => "LP_IOMUX", 0x5012c => "LP_INTR",
            0x5012d => "EFUSE", 0x5012e => "LP_PERI_PMS", 0x5012f => "LP_TSENSOR",
            _ => "?",
        }
    }

    pub fn read32(&mut self, addr: u32) -> u32 { mmio::read32(self, addr) }

    pub fn write32(&mut self, addr: u32, v: u32) {
        let fx = mmio::write32(self, addr, v);
        // HP_RST_EN1.REG_RST_EN_ETM (bit 31, hp_sys_clkrst_reg.h:3541) resets the ETM; enabling
        // a channel discards fires from before it was enabled (0x500d5000 + enable words).
        if addr == 0x500e_60c4 && v & (1 << 31) != 0 { self.etm.reset(); self.etm_drain_counters(); }
        if (0x500d_5000..=0x500d_5014).contains(&addr) { self.etm_drain_counters(); }
        // HP_SYS_CLKRST CLK_EN0 (base 0x500E6000, reg_base.h:120) KEY_MANAGER_SYS_CLK_EN bit 27
        // gates the key manager, the `mcpwm_clock` pattern.
        if addr == 0x500e_6000 { self.keymgr.clock_enabled = v & (1 << 27) != 0; }
        // HP_SYS_CLKRST SOC_CLK_CTRL1 (0x500E6018, hp_sys_clkrst_reg.h:376):
        // REG_EMAC_SYS_CLK_EN bit13 gates the EMAC (emac_ll_enable_bus_clock).
        if addr == 0x500e_6018 { self.emac.sync_clock(v); }
        // LP_CLKRST HP_SDMMC_EMAC_RST_CTRL (0x5011104c, lp_clkrst_reg.h:992):
        // RST_EN_EMAC bit30 is the pulse emac_ll_reset_register drives
        // (emac_ll.h:855-861); SDMMC on bit28 is the PERIPH_RESET match below.
        if addr == 0x5011_104c && v & (1 << 30) != 0 { self.emac.reset(); }
        if addr == 0x500e_609c { self.ledc_clock(v); }
        if addr == 0x500e_6094 { self.mcpwm_clock(v); }
        if (0x500e_6044..=0x500e_6064).contains(&addr) { self.i2s_clocks(); }
        if fx.contains(WriteEffect::SPI_EXEC | WriteEffect::PERIPH_RESET) {
            if fx.contains(WriteEffect::PERIPH_RESET) {
                match addr {
                    0x5011_1048 => { self.usb_otg.set_reset(v & (1 << 2) != 0); Dispatch::refresh_optional(self, USB_OTG_BLOCK); }
                    0x5011_104c => self.sdmmc.reset_registers(),
                    _ => {}
                }
            }
            if fx.contains(WriteEffect::SPI_EXEC) { if addr >> 12 == 0x5008f { self.psram_exec = true; } else { self.spi_exec = true; } }
        }
    }

    /// HP_SYS_CLKRST PERI_CLK_CTRL11-19, I2S0-2's TX and RX clocks (register/hw_ver3/soc/
    /// hp_sys_clkrst_reg.h: CTRL11 I2S0_RX_CLK_EN bit 24, SRC_SEL 26:25 at :1477-1490; CTRL12
    /// I2S0_RX_DIV_N/X/Y at :1496-1516; CTRL13 I2S0_RX_DIV_Z/YN1, I2S0_TX_CLK_EN bit 10,
    /// SRC_SEL 12:11, DIV_N 20:13, DIV_X 29:21 at :1522-1563; CTRL14 I2S0_TX_DIV_Y/Z/YN1,
    /// I2S1_RX_CLK_EN bit 20, SRC_SEL 22:21, DIV_N 30:23 at :1569-1617; CTRL15 I2S1_RX_DIV_X/Y/Z/
    /// YN1, I2S1_TX_CLK_EN bit 28, SRC_SEL 30:29 at :1623-1664; CTRL16 I2S1_TX_DIV_N/X/Y at
    /// :1670-1690; CTRL17 I2S1_TX_DIV_Z/YN1, I2S2_RX_CLK_EN bit 11, SRC_SEL 13:12, DIV_N 21:14,
    /// DIV_X 30:22 at :1696-1744; CTRL18 I2S2_RX_DIV_Y/Z/YN1, I2S2_TX_CLK_EN bit 19, SRC_SEL
    /// 21:20, DIV_N 29:22 at :1750-1791; CTRL19 I2S2_TX_DIV_X/Y/Z/YN1 at :1797-1824), each
    /// (enable, source, integer and fractional divider) handed to the I2S model in the S31's
    /// word layout (`I2s::set_v2_clock`, `set_v2_rx_clock`; hal/i2s_ll.h
    /// `i2s_ll_tx_set_raw_clk_div`).
    fn i2s_clocks(&mut self) {
        let c: [u32; 9] = [0x44, 0x48, 0x4c, 0x50, 0x54, 0x58, 0x5c, 0x60, 0x64].map(|off| Device::read(&mut self.hp_clkrst, off));
        let pack = |e: u32, s: u32, n: u32, x: u32, y: u32, z: u32, yn: u32| (e | s << 1 | n << 3, x | y << 9 | z << 18 | yn << 27);
        let (tx0, rx0) = (pack(c[2] >> 10 & 1, c[2] >> 11 & 3, c[2] >> 13 & 0xff, c[2] >> 21 & 0x1ff, c[3] & 0x1ff, c[3] >> 9 & 0x1ff, c[3] >> 18 & 1),
                           pack(c[0] >> 24 & 1, c[0] >> 25 & 3, c[1] & 0xff, c[1] >> 8 & 0x1ff, c[1] >> 17 & 0x1ff, c[2] & 0x1ff, c[2] >> 9 & 1));
        let (tx1, rx1) = (pack(c[4] >> 28 & 1, c[4] >> 29 & 3, c[5] & 0xff, c[5] >> 8 & 0x1ff, c[5] >> 17 & 0x1ff, c[6] & 0x1ff, c[6] >> 9 & 1),
                           pack(c[3] >> 20 & 1, c[3] >> 21 & 3, c[3] >> 23 & 0xff, c[4] & 0x1ff, c[4] >> 9 & 0x1ff, c[4] >> 18 & 0x1ff, c[4] >> 27 & 1));
        let (tx2, rx2) = (pack(c[7] >> 19 & 1, c[7] >> 20 & 3, c[7] >> 22 & 0xff, c[8] & 0x1ff, c[8] >> 9 & 0x1ff, c[8] >> 18 & 0x1ff, c[8] >> 27 & 1),
                           pack(c[6] >> 11 & 1, c[6] >> 12 & 3, c[6] >> 14 & 0xff, c[6] >> 22 & 0x1ff, c[7] & 0x1ff, c[7] >> 9 & 0x1ff, c[7] >> 18 & 1));
        self.i2s0.set_v2_clock(tx0.0, tx0.1); self.i2s0.set_v2_rx_clock(rx0.0, rx0.1);
        self.i2s1.set_v2_clock(tx1.0, tx1.1); self.i2s1.set_v2_rx_clock(rx1.0, rx1.1);
        self.i2s2.set_v2_clock(tx2.0, tx2.1); self.i2s2.set_v2_rx_clock(rx2.0, rx2.1);
    }
    /// HP_SYS_CLKRST PERI_CLK_CTRL22: LEDC_CLK_SRC_SEL 1:0 (0 XTAL, 1 RC_FAST, 2 PLL_F80M),
    /// LEDC_CLK_EN bit 2 (register/hw_ver3/soc/hp_sys_clkrst_reg.h:2510-2524, hal/ledc_ll.h:98-115;
    /// RC_FAST is SOC_CLK_RC_FAST_FREQ_APPROX, 17.5 MHz in IDF v5.5.4 include/soc/clk_tree_defs.h:55).
    /// An MCPWM group on the P4's 40 MHz Apb ticks.
    fn new_mcpwm(signal_base: u32) -> esp_periph::Mcpwm { let mut m = esp_periph::Mcpwm::new(signal_base, 9); m.tick_hz = 40_000_000; m }
    /// HP_SYS_CLKRST PERI_CLK_CTRL20: MCPWM0_CLK_SRC_SEL 1:0 (0 XTAL, 1 RC_FAST, 2 PLL_F160M),
    /// MCPWM0_CLK_EN bit 2, MCPWM0_CLK_DIV_NUM 10:3, MCPWM1's at 12:11, 13 and 21:14
    /// (register/hw_ver3/soc/hp_sys_clkrst_reg.h:2336-2381, hal/mcpwm_ll.h:154-215; RC_FAST is
    /// SOC_CLK_RC_FAST_FREQ_APPROX, 17.5 MHz in include/soc/clk_tree_defs.h).
    fn mcpwm_clock(&mut self, v: u32) {
        for (g, shift) in [0, 11].into_iter().enumerate() {
            let source = match (v >> shift) & 3 { 0 => 40_000_000, 1 => 17_500_000, 2 => 160_000_000, _ => 0 };
            self.mcpwm[g].source_hz = source / (((v >> (shift + 3)) & 0xff) + 1) as u64;
            self.mcpwm[g].clock_enabled = v & (1 << (shift + 2)) != 0 && source != 0;
            Dispatch::refresh_optional(self, 0x500c0 + g as u32);
        }
    }
    /// Sync the EMAC clock gate from HP_SYS_CLKRST SOC_CLK_CTRL1 (+0x18,
    /// REG_EMAC_SYS_CLK_EN bit13, hp_sys_clkrst_reg.h:376,468-474). Called on
    /// EMAC accesses (pre_access), on the clock-register write (write32), and
    /// from the bus tick before the descriptor-walk gate.
    pub(crate) fn sync_emac_clock(&mut self) {
        let w = Device::read(&mut self.hp_clkrst, 0x18);
        self.emac.sync_clock(w);
    }

    fn ledc_clock(&mut self, v: u32) {
        self.ledc.external_clock_hz = if v & (1 << 2) == 0 { 0 } else { match v & 3 { 0 => 40_000_000, 1 => 17_500_000, 2 => 80_000_000, _ => 0 } };
    }

    /// The level each RMT RX channel's matrix input (RMT_SIG_PAD_IN0..3 = 246..249,
    /// gpio_sig_map.h:461-468) carries, or None while its FUNCn_IN_SEL_CFG has not set
    /// SIG_IN_SEL (bit 7 in the shared model's `input_select`, gpio_reg.h GPIO_SIGn_IN_SEL
    /// :3732-3743). `GpioP4::in_signal` applies the pin/constant select and IN_INV_SEL (bit 6).
    pub fn rmt_rx_levels(&self) -> [Option<bool>; 4] {
        std::array::from_fn(|i| { let s = 246 + i; (self.gpio.g.func_in_sel[s] & self.gpio.g.input_select == self.gpio.g.input_select).then(|| self.gpio.in_signal(s)) })
    }

    /// The pins a completed RMT TX channel's frame reaches, with each pin's OUT_INV_SEL
    /// (FUNCn_OUT_SEL_CFG bit 9, gpio_reg.h:9778-9784) state: the pad selects GPIO function 1,
    /// FUNC_OUT_SEL bits [8:0] name RMT_SIG_PAD_OUTn (246+ch), and the output is enabled by
    /// the peripheral (OEN_SEL bit 10 clear) or by GPIO_ENABLE.
    pub fn rmt_tx_pins(&self, ch: usize) -> Vec<(u8, bool)> {
        (0..self.gpio.g.pins).filter_map(|pin| {
            let sel = self.gpio.g.func_out_sel[pin as usize];
            (sel & 0x1ff == 246 + ch as u32 && pad_function(&self.io_mux, pin) == 1 && (sel >> 10 & 1 == 0 || self.gpio.g.enable >> pin & 1 != 0)).then_some((pin, sel >> 9 & 1 != 0))
        }).collect()
    }

    /// Which device each SDMMC slot reaches. Slot 0 is wired to its IO MUX pins: a device on
    /// them is on slot 0 while the clock pad selects function 0. Slot 1 goes through the GPIO
    /// matrix: a device is on it when its clock pad is a GPIO (function 1) driving slot 1's
    /// SD_CARD_CCLK_2 signal.
    pub fn sd_routes(&self) -> [Option<usize>; SLOTS] {
        let mut r = [None; SLOTS];
        for (i, p) in self.sd_pins.iter().enumerate() {
            match pad_function(&self.io_mux, p.clk) {
                0 if *p == SdPins::SOCKET => r[0] = Some(i),
                1 if self.gpio.out_signal(p.clk) == SIG_SD_CCLK_2 => r[1] = Some(i),
                _ => {}
            }
        }
        r
    }

    /// Put a device on the SD bus at `pins`, in place of one already there.
    pub fn attach_sd(&mut self, pins: SdPins, mut dev: Box<dyn esp_periph::sdmmc::SdDevice>) {
        dev.set_log(self.sdmmc.logging());
        self.has_sdio |= dev.io();
        match self.sd_pins.iter().position(|&p| p == pins) {
            Some(i) => self.sdmmc.devices[i] = dev,
            None => { self.sdmmc.attach(dev); self.sd_pins.push(pins); }
        }
    }

    /// DAT1 of each SDIO function on the bus: its D1 pin's input level (low while it interrupts,
    /// which `sdmmc_host_io_int_wait` reads first) and the slot's RINTSTS SDIO bit. True when an
    /// interrupt line may have moved.
    pub fn sync_sdio(&mut self) -> bool {
        self.sdmmc.route = self.sd_routes();
        let mut changed = self.sdmmc.poll_sdio();
        for (i, pins) in self.sd_pins.iter().enumerate() {
            if let Some(d) = self.sdmmc.devices.get(i).filter(|d| d.io()) { changed |= self.gpio.g.set_input(pins.data[1], !d.interrupt()); }
        }
        changed
    }

    /// Emulated time in nanoseconds since power-on, from the device clock.
    pub fn now_ns(&self) -> u64 { ((self.cycle_base + self.clock.cycles()) as u128 * 1_000_000_000 / CPU_HZ as u128) as u64 }

    /// Drain every ETM source counter without firing (events predate the channel enable).
    fn etm_drain_counters(&mut self) {
        for g in &mut self.timg { for t in &mut g.t { t.alarm_fires = 0; } }
        self.systimer.st.etm_fires = [0; 3];
        for m in &mut self.mcpwm { m.etm_fires = [0; 12]; }
    }

    /// Run the tasks of every channel wired to `event`; true if a task may have moved a line.
    fn etm_fire(&mut self, event: u16) -> bool {
        let (tasks, n) = self.etm.take_tasks(event);
        let mut changed = false;
        for &tid in &tasks[..n] {
            if let Some(task) = self.etm.decode_task(tid) { changed |= self.run_etm_task(task); }
        }
        changed
    }

    fn run_etm_task(&mut self, task: EtmTask) -> bool {
        match task {
            EtmTask::GpioSet(ch) => self.gpio.g.etm_gpio_task(ch, 0),
            EtmTask::GpioClear(ch) => self.gpio.g.etm_gpio_task(ch, 1),
            EtmTask::GpioToggle(ch) => self.gpio.g.etm_gpio_task(ch, 2),
            EtmTask::GptimerStart { group, timer } => { self.timg[group as usize].t[timer as usize].config |= 1 << 31; false }
            EtmTask::GptimerStop { group, timer } => { self.timg[group as usize].t[timer as usize].config &= !(1 << 31); false }
            EtmTask::GptimerEnAlarm { group, timer } => { self.timg[group as usize].t[timer as usize].config |= 1 << 10; false }
            EtmTask::GptimerReload { group, timer } => { let t = &mut self.timg[group as usize].t[timer as usize]; t.count = t.load; false }
            EtmTask::GptimerCapture { group, timer } => { let t = &mut self.timg[group as usize].t[timer as usize]; t.latch = t.count; false }
            EtmTask::McpwmGenStop { group } => { self.mcpwm[group as usize].etm_gen_stop(); false }
            EtmTask::McpwmSync { group, timer } => { self.mcpwm[group as usize].etm_sync(timer as usize); false }
            EtmTask::McpwmPeriodUp { group, timer } => { self.mcpwm[group as usize].etm_period_up(timer as usize); false }
            EtmTask::McpwmCmprUp { group, oper, cmp } => { self.mcpwm[group as usize].etm_cmpr_up(oper as usize, cmp as usize); false }
            // The P4 layout decodes no ADC or DMA tasks (the SAR ADC model is mounted but
            // drives no ETM events, and DMA blocks do not run a bare LINK start here).
            EtmTask::AdcSample(_) | EtmTask::AdcStart(_) | EtmTask::AdcStop(_) => false,
            EtmTask::GdmaInStart(_) | EtmTask::GdmaOutStart(_) => false,
            _ => false, // S31-only tasks (LEDC timer, AXI/AHB starts, systimer CNT_UPD) never decode here
        }
    }

    /// Fire every event the sources raised since the last dispatch: timer-group alarms (both
    /// timers, every autoreload match counted), systimer compares, MCPWM matches, then GPIO
    /// edges still queued for the pulse counter (peeked, not drained — `bus.rs` drains them
    /// for PCNT right after). Runs in the bus tick round that delivered the events.
    pub fn etm_dispatch(&mut self) -> bool {
        let mut changed = false;
        let on = self.etm.any_enabled();
        for g in 0..2usize {
            for t in 0..2usize {
                let fires = std::mem::take(&mut self.timg[g].t[t].alarm_fires);
                if on { for _ in 0..fires { changed |= self.etm_fire((53 + g * 2 + t) as u16); } }
            }
        }
        let sys = std::mem::take(&mut self.systimer.st.etm_fires);
        if on { for (c, &fires) in sys.iter().enumerate() { for _ in 0..fires { changed |= self.etm_fire((57 + c) as u16); } } }
        let mp = [std::mem::take(&mut self.mcpwm[0].etm_fires), std::mem::take(&mut self.mcpwm[1].etm_fires)];
        if on {
            for (g, mpg) in mp.iter().enumerate() {
                for (t, &fires) in mpg[..3].iter().enumerate() {
                    for _ in 0..fires { changed |= self.etm_fire((63 + 36 * g + t) as u16); }
                }
                for (t, &fires) in mpg[3..6].iter().enumerate() {
                    for _ in 0..fires { changed |= self.etm_fire((66 + 36 * g + t) as u16); }
                }
                for oper in 0..3usize { for cmp in 0..2usize { for _ in 0..mpg[6 + oper * 2 + cmp] { changed |= self.etm_fire((69 + 36 * g + oper + 3 * cmp) as u16); } } }
            }
        }
        if on && !self.gpio.g.input_changes.is_empty() {
            let mut ids: Vec<u8> = Vec::new();
            for &(pin, level) in &self.gpio.g.input_changes {
                let (evts, n) = self.gpio.g.etm_event_ids(pin, level);
                ids.extend_from_slice(&evts[..n]);
            }
            for id in ids { changed |= self.etm_fire(u16::from(id)); }
        }
        changed
    }

    /// Advance every clocked device by `cycles` CPU cycles; true if any device's
    /// interrupt sources changed while ticking (`Dispatch::tick`).
    pub fn tick(&mut self, cycles: u64) -> bool { Dispatch::tick(self, cycles) }
    /// CPU cycles until the earliest device deadline, `u32::MAX` when nothing is armed.
    pub fn cycles_until_timer(&self) -> u32 { Dispatch::cycles_until_deadline(self) }
    pub fn source_status(&self) -> [u32; 4] { Dispatch::source_status(self) }

    /// Present the asserted sources to each core's CLIC through its matrix. Returns true if any
    /// source changed.
    pub fn refresh_lines(&mut self) -> bool {
        let st = self.source_status();
        let changed = st != self.last_status;
        self.last_status = st;
        for core in 0..2 {
            let mut input = 0u64;
            for (w, &word) in st.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let s = w * 32 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let id = self.intmtx.map[core][s] as usize;
                    if id < CLIC_IDS { input |= 1 << id; }
                }
            }
            self.clic.core[core].set_input(input);
        }
        changed
    }

    /// Sources routed to a core's CLIC ID.
    pub fn sources_of(&self, core: usize, id: u32) -> Vec<usize> { (0..src::COUNT).filter(|&s| self.intmtx.map[core & 1][s] == id).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// I2S1 TX on the P4's field layout and clock: 16-bit mono (BITS_MOD 18:14, MONO bit 6) is 2
    /// bytes a frame, not 4; the rate comes from HP_SYS_CLKRST PERI_CLK_CTRL15-17. 16 kHz from
    /// XTAL as the S31 test programs it (MCLK = 40 MHz / (9 + 49/64), BCK = MCLK / 8, 32-bit
    /// frames), then the same divider from PLL_F160M (SRC_SEL 3) runs four times as fast.
    #[test]
    fn i2s1_reads_the_p4_fields_and_its_hp_sys_clkrst_clock() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        let i2s = 0x500c_7000;
        p.write32(i2s + 0x2c, (15 << 14) | (15 << 19));                  // TX_CONF1: 16-bit, half frame 16
        p.write32(i2s + 0x54, (1 << 16) | 1);                             // TX_TDM_CTRL: two slots, the first active
        p.write32(i2s + 0x24, (7 << 21) | (1 << 6) | (1 << 2));           // TX_CONF: BCK_DIV_NUM 8, MONO, TX_START
        assert_eq!((p.i2s1.sample_bytes(), p.i2s1.bytes_per_frame), (2, 2));
        p.write32(0x500e_6058, 9 | (3 << 8) | (4 << 17));                 // CTRL16: DIV_N 9, X 3, Y 4
        p.write32(0x500e_605c, 15 | (1 << 9));                            // CTRL17: Z 15, YN1
        assert_eq!(p.i2s1.sample_rate, 44100, "no clock yet: the default");
        p.write32(0x500e_6054, 1 << 28);                                  // CTRL15: I2S1_TX_CLK_EN, XTAL
        assert_eq!(p.i2s1.sample_rate, 16000);
        p.write32(0x500e_6054, (1 << 28) | (3 << 29));                    // PLL_F160M
        assert_eq!(p.i2s1.sample_rate, 64000);
    }

    /// KEYMNG (0x50089000) reset readbacks per hw_ver1 keymng_reg.h (CLK 1, STATIC
    /// RND_SWITCH_CYCLE 15 << 4, DATE 36720704), cumulative LOCK protection on STATIC, the
    /// +0x100 memories store, a purpose-0 START|CONTINUE runs LOAD->GAIN with RESULT 0 and
    /// deploys nothing, and clearing HP_SYS_CLKRST CLK_EN0 bit 27 refuses accesses until it
    /// is set again. The derivation sequences proper are the km_* tests below.
    #[test]
    fn keymgr_storage_reset_locks_and_clock_gate() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        assert_eq!(p.read32(km + 0x04), 1, "CLK_EN reset");
        assert_eq!(p.read32(km + 0x18), 15 << 4, "STATIC reset");
        assert_eq!(p.read32(km + 0xfc), 36720704, "DATE reset");
        assert_eq!(p.read32(km + 0x28), 0, "STATE reset IDLE");
        assert_eq!(p.read32(km + 0x30), 0, "KEY_VLD reset");
        p.write32(km + 0x100, 0xdead_beef);
        assert_eq!(p.read32(km + 0x100), 0xdead_beef, "assist memory stores");
        p.write32(km + 0x18, (15 << 4) | 1);                 // USE_EFUSE_KEY_ECDSA
        p.write32(km + 0x1c, 1);                             // lock it (cumulative)
        p.write32(km + 0x18, 15 << 4);                       // try to clear it
        assert_eq!(p.read32(km + 0x18) & 1, 1, "LOCK protects STATIC bit 0");
        p.write32(km + 0x24, 3);                             // START | CONTINUE in one write
        assert_eq!(p.read32(km + 0x28), 2, "purpose 0: LOAD runs through to GAIN");
        assert_eq!(p.read32(km + 0x2c), 0, "purpose 0 is reserved: RESULT refuses");
        assert_eq!(p.read32(km + 0x30), 0, "nothing deployed");
        p.write32(km + 0x24, 2);                             // CONTINUE at GAIN
        assert_eq!(p.read32(km + 0x28), 0, "back to IDLE");
        p.write32(0x500e_6000, 0);                           // CLK_EN0.KEY_MANAGER_SYS_CLK_EN = 0
        assert_eq!(p.read32(km + 0xfc), 0, "clock gated: reads refused");
        p.write32(km + 0xfc, 0);
        p.write32(0x500e_6000, 1 << 27);                     // gate back on
        assert_eq!(p.read32(km + 0xfc), 36720704, "clock restored: reset DATE intact");
    }

    // IDF v6.1 HAL test-generator KATs (key_manager_test_cases.h, target-agnostic;
    // the deployed keys below were verified against the gen script's AES
    // construction): the XTS-AES-128 / ECDSA-P256 k1_encrypted decrypts under the
    // unwrapped k2 to K1_128, and the XTS-AES-256 second half to the K1_256 tail.
    const KM_INIT_KEY: &str = "ee8995da3c8a4383a94b255b047ef157b8e806458776ee1b4e2e55a71f25e194";
    const KM_K2_INFO: &str = "8f963347e1a557e92a51a9be4884254e6f501c45dbb6faeb35d227913f6757d9cb55e42b1816e7ce6cf2587117762a8605e737457134caaf6007dff4d2ee3d4b";
    const KM_K1_ENC_128: &str = "37cf5b9e08263631d7513c330d5d03ad486ebe82cea9c8d5981124cc83f8f953";
    const KM_K1_ENC_256_H2: &str = "84f70906a3f2c75f0843fde92eab32f331d44ff4f61da1c71f2c11ca9f2126aa";
    const KM_K1_ENC_HMAC: &str = "9209e1b9455638986c83e2ffc78284690ab4c74884a4a0f65cef4ad57033fe7c";
    const KM_K1_128: &str = "35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c2227478003";
    const KM_K1_256: &str = "35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c22274780035e111aaf8a97b029d6b69bc1a35f576f3e52091e00a1b95dac6a8ccc8655c02c";
    const KM_ECDH1_K1_G: &str = "0ed7047e9e6a06a1bf8d9dc74566b89dc441a60e7afbac697f550a892facadb4152103b6565c634afbd1a87e2fe6b36ec82e6011ce43d6d35d530122ef21b517";
    const KM_ECDH1_X_BE: &str = "c27bf57fa7972769e338ec630004e160a10f64eb714929b18cc1fac9388feecb";

    fn km_hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
    fn km_wr_mem(p: &mut Peripherals, off: u32, data: &[u8]) {
        let km = 0x5008_9000;
        for (i, w) in data.as_chunks::<4>().0.iter().enumerate() { p.write32(km + off + 4 * i as u32, u32::from_le_bytes(*w)); }
    }
    fn km_rd_mem(p: &mut Peripherals, off: u32, len: usize) -> Vec<u8> {
        let km = 0x5008_9000;
        (0..len).map(|i| (p.read32(km + off + 4 * (i as u32 / 4)) >> (8 * (i as u32 % 4))) as u8).collect()
    }
    /// esp_key_mgr.c AES-deploy register sequence (minus the HUK step, which no
    /// HUK device on this bus can complete — see the KeyManager doc): CONF,
    /// STATIC sw-init selection (+ XTS_AES_KEY_LEN for the 256 halves), START ->
    /// LOAD, write sw-init/assist/public, CONTINUE -> GAIN, CONTINUE -> IDLE.
    /// Returns the GAIN-state recovery blob read from PUBLIC_INFO.
    fn km_deploy_aes(p: &mut Peripherals, purpose: u32, k1_enc: &[u8], use_sw_init: bool) -> Vec<u8> {
        let km = 0x5008_9000;
        p.write32(km + 0x20, 1 | purpose << 3);              // KGEN_MODE=AES, KEY_PURPOSE
        let mut statik = p.read32(km + 0x18);
        // Layout bits: hw_ver1 sw-init bit9 / XTS_AES_KEY_LEN bit10 / 256 purposes 2,3;
        // hw_ver3 sw-init bit10 / FLASH_KEY_LEN bit11 / 256 purposes 3,4.
        let (sw_bit, len_bit, is256) = if p.keymgr.rev3 {
            (1 << 10, 1 << 11, purpose == 3 || purpose == 4)
        } else {
            (1 << 9, 1 << 10, purpose == 2 || purpose == 3)
        };
        if is256 { statik |= len_bit; }
        if use_sw_init { statik |= sw_bit; } else { statik &= !sw_bit; }
        p.write32(km + 0x18, statik);
        p.write32(km + 0x24, 1);                             // START at IDLE
        assert_eq!(p.read32(km + 0x28), 1, "LOAD after START");
        if use_sw_init { km_wr_mem(p, 0x180, &km_hx(KM_INIT_KEY)); }
        km_wr_mem(p, 0x100, &km_hx(KM_K2_INFO));             // assist = k2_info
        km_wr_mem(p, 0x140, k1_enc);                         // public = k1_encrypted
        p.write32(km + 0x24, 2);                             // CONTINUE at LOAD
        assert_eq!(p.read32(km + 0x28), 2, "GAIN after CONTINUE");
        let blob = km_rd_mem(p, 0x140, 64);
        p.write32(km + 0x24, 2);                             // CONTINUE at GAIN
        assert_eq!(p.read32(km + 0x28), 0, "IDLE after completion");
        blob
    }

    #[test]
    fn keymgr_aes128_xts_deploy_matches_idf_kat() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        let blob = km_deploy_aes(&mut p, 4, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p.read32(km + 0x2c), 1, "RESULT success (sticky after IDLE)");
        assert_eq!(p.read32(km + 0x30) & 2, 2, "KEY_VLD XTS bit (purpose 4 alone)");
        assert_eq!(p.read32(km + 0x08), 7, "PREP|PROC|POST raw interrupts latched");
        assert_ne!(blob, km_hx(KM_K1_ENC_128), "recovery blob replaced the k1_encrypted input");
        assert!(blob.iter().any(|&b| b != 0));
        p.write32(km + 0x14, 7); assert_eq!(p.read32(km + 0x08), 0, "INT_CLR clears raw");
        assert_eq!(p.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_128), "deployed key is the KAT k1");
        assert!(p.keymgr.km_owns_flash_key(), "STATIC USE_EFUSE_KEY_XTS clear: KM key selected");
    }

    #[test]
    fn keymgr_aes256_two_stage_xts_deploy_matches_kat() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        // First half (purpose 2 = XTS-256_1): the XTS KEY_VLD bit waits for the
        // second stage (the esp_key_mgr first-half exemption).
        let _ = km_deploy_aes(&mut p, 2, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p.read32(km + 0x2c), 1, "first half RESULT");
        assert_eq!(p.read32(km + 0x30) & 2, 0, "XTS KEY_VLD waits for purpose 3");
        let _ = km_deploy_aes(&mut p, 3, &km_hx(KM_K1_ENC_256_H2), true);
        assert_eq!(p.read32(km + 0x30) & 2, 2, "KEY_VLD XTS after purpose 3");
        assert_eq!(p.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_256), "assembled 64-byte XTS key");
    }

    #[test]
    fn keymgr_ecdsa_purpose_deploys_and_sets_key_vld() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        let _ = km_deploy_aes(&mut p, 1, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p.read32(km + 0x2c), 1, "ECDSA purpose RESULT");
        assert_eq!(p.read32(km + 0x30) & 1, 1, "KEY_VLD ECDSA bit");
        assert_eq!(p.keymgr.slots[1].unwrap().to_vec(), km_hx(KM_K1_128), "deployed ECDSA scalar is the KAT k1");
    }

    #[test]
    fn keymgr_ecdh1_deploy_matches_idf_kat() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        p.write32(km + 0x20, 3 | 4 << 3);                    // ECDH1, purpose XTS-128
        let statik = p.read32(km + 0x18);
        p.write32(km + 0x18, statik | (1 << 9));             // USE_SW_INIT_KEY
        p.write32(km + 0x24, 1);
        assert_eq!(p.read32(km + 0x28), 1, "LOAD");
        km_wr_mem(&mut p, 0x180, &km_hx(KM_INIT_KEY));
        km_wr_mem(&mut p, 0x100, &km_hx(KM_K2_INFO));        // assist = k2_info
        km_wr_mem(&mut p, 0x140, &km_hx(KM_ECDH1_K1_G));     // public = k1_G (xLE||yLE)
        p.write32(km + 0x24, 2);
        assert_eq!(p.read32(km + 0x2c), 1, "ECDH1 RESULT");
        p.write32(km + 0x24, 2);
        assert_eq!(p.keymgr.flash_key_km().unwrap(), km_hx(KM_ECDH1_X_BE), "deployed key is BE x(k1*k2*G)");
    }

    #[test]
    fn keymgr_aes_deploy_via_seeded_efuse_init_key() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        let km = 0x5008_9000;
        // Seeded eFuse KM_INIT_KEY (STATIC bit9 clear at reset): deploy succeeds.
        p.keymgr.set_efuse_init_key(Some(km_hx(KM_INIT_KEY).try_into().unwrap()));
        let _ = km_deploy_aes(&mut p, 4, &km_hx(KM_K1_ENC_128), false);
        assert_eq!(p.read32(km + 0x2c), 1, "eFuse-init AES deploy succeeded");
        assert_eq!(p.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_128));
        // Without any init-key source the same flow refuses at GAIN.
        let mut p2 = Peripherals::new([0; 6], (1, 0));
        let _ = km_deploy_aes(&mut p2, 4, &km_hx(KM_K1_ENC_128), false);
        assert_eq!(p2.read32(km + 0x2c), 0, "no init key: RESULT refuses");
        assert_eq!(p2.keymgr.flash_key_km(), None);
    }

    #[test]
    fn keymgr_recover_roundtrip_and_mode_refusals() {
        let km = 0x5008_9000;
        let mut p = Peripherals::new([0; 6], (1, 0));
        let blob = km_deploy_aes(&mut p, 4, &km_hx(KM_K1_ENC_128), true);
        // RECOVER (4) reopens the placeholder blob written at deploy GAIN.
        let mut p2 = Peripherals::new([0; 6], (1, 0));
        p2.write32(km + 0x20, 4 | 4 << 3);
        p2.write32(km + 0x24, 1);
        km_wr_mem(&mut p2, 0x100, &blob);
        p2.write32(km + 0x24, 2);
        assert_eq!(p2.read32(km + 0x2c), 1, "recovery RESULT");
        p2.write32(km + 0x24, 2);
        assert_eq!(p2.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_128), "recovered key equals the deployed key");
        // A blob bound to purpose 4 must not open as purpose 1.
        let mut p3 = Peripherals::new([0; 6], (1, 0));
        p3.write32(km + 0x20, 4 | 1 << 3);
        p3.write32(km + 0x24, 1);
        km_wr_mem(&mut p3, 0x100, &blob);
        p3.write32(km + 0x24, 2);
        assert_eq!(p3.read32(km + 0x2c), 0, "purpose-mismatched blob refused");
        // EXPORT (5) has no sourced derivation; RANDOM (0) deploys modelled key material.
        let mut p4 = Peripherals::new([0; 6], (1, 0));
        p4.write32(km + 0x20, 5 | 4 << 3);
        p4.write32(km + 0x24, 1); p4.write32(km + 0x24, 2);
        assert_eq!(p4.read32(km + 0x2c), 0, "EXPORT refuses");
        assert_eq!(p4.keymgr.flash_key_km(), None);
        let mut p5 = Peripherals::new([0; 6], (1, 0));
        p5.write32(km + 0x20, 4 << 3);                       // RANDOM, purpose XTS-128
        p5.write32(km + 0x24, 1); p5.write32(km + 0x24, 2);
        assert_eq!(p5.read32(km + 0x2c), 1, "RANDOM RESULT");
        assert_eq!(p5.keymgr.flash_key_km().unwrap().len(), 32, "modelled 128-bit key");
    }

    /// Rev >= 3 (hw_ver3) defaults and LOCK map: STATIC RND_SWITCH_CYCLE 15 << 5, DATE
    /// 37781824, LOCK accepts bits 0..8, LOCK bit7 protects FLASH_KEY_LEN (bit11) and
    /// LOCK bit5 protects the RND field [9:5].
    #[test]
    fn keymgr_rev3_defaults_and_lock_map() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        let km = 0x5008_9000;
        assert_eq!(p.read32(km + 0x04), 1, "CLK_EN reset");
        assert_eq!(p.read32(km + 0x18), 15 << 5, "STATIC reset (hw_ver3)");
        assert_eq!(p.read32(km + 0xfc), 37781824, "DATE reset (hw_ver3)");
        let statik = p.read32(km + 0x18);
        p.write32(km + 0x18, statik | (1 << 11));            // FLASH_KEY_LEN=256
        p.write32(km + 0x1c, 128);                           // FLASH_KEY_LEN_LOCK
        let statik = p.read32(km + 0x18);
        p.write32(km + 0x18, statik & !(1 << 11));            // try to clear it
        assert_eq!(p.read32(km + 0x18) & (1 << 11), 1 << 11, "LOCK bit7 protects FLASH_KEY_LEN");
        p.write32(km + 0x1c, 32);                            // RND_SWITCH_CYCLE_LOCK
        p.write32(km + 0x1c, u32::MAX);
        assert_eq!(p.read32(km + 0x1c), 0x1ff, "hw_ver3 LOCK mask is bits 0..8, cumulative");
        p.write32(km + 0x18, 0);                             // try to clear everything
        assert_eq!(p.read32(km + 0x18), (15 << 5) | (1 << 11), "RND field + FLASH_KEY_LEN locked");
    }

    #[test]
    fn keymgr_rev3_aes128_and_two_stage_256_match_kat() {
        let km = 0x5008_9000;
        // FLASH-128 is purpose 5 on hw_ver3; KEY_VLD flash bit is bit2.
        let mut p = Peripherals::new([0; 6], (3, 1));
        let _ = km_deploy_aes(&mut p, 5, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p.read32(km + 0x2c), 1, "RESULT");
        assert_eq!(p.read32(km + 0x30) & 4, 4, "KEY_VLD flash bit");
        assert_eq!(p.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_128), "deployed key is the KAT k1");
        // FLASH-256 needs purposes 3+4; the flash bit waits for the second stage.
        let mut p2 = Peripherals::new([0; 6], (3, 1));
        let _ = km_deploy_aes(&mut p2, 3, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p2.read32(km + 0x30) & 4, 0, "flash KEY_VLD waits for purpose 4");
        let _ = km_deploy_aes(&mut p2, 4, &km_hx(KM_K1_ENC_256_H2), true);
        assert_eq!(p2.read32(km + 0x30) & 4, 4, "KEY_VLD flash after purpose 4");
        assert_eq!(p2.keymgr.flash_key_km().unwrap(), km_hx(KM_K1_256), "assembled 64-byte XTS key");
    }

    #[test]
    fn keymgr_rev3_ecdsa256_and_hmac_purposes() {
        let km = 0x5008_9000;
        // ECDSA-256 is purpose 2 on hw_ver3 (KEY_VLD bit1); k1_encrypted[1] of the gen
        // header carries the same bytes as the XTS-128 vector.
        let mut p = Peripherals::new([0; 6], (3, 1));
        let _ = km_deploy_aes(&mut p, 2, &km_hx(KM_K1_ENC_128), true);
        assert_eq!(p.read32(km + 0x2c), 1, "ECDSA-256 RESULT");
        assert_eq!(p.read32(km + 0x30) & 2, 2, "KEY_VLD ECDSA-256 bit");
        assert_eq!(p.keymgr.slots[2].unwrap().to_vec(), km_hx(KM_K1_128), "deployed ECDSA scalar is the KAT k1");
        // HMAC purpose 6 deploys byte-plain (the gen script's non-reversed variant):
        // the slot must equal k1 as-is, not its reverse.
        let mut p2 = Peripherals::new([0; 6], (3, 1));
        let _ = km_deploy_aes(&mut p2, 6, &km_hx(KM_K1_ENC_HMAC), true);
        assert_eq!(p2.read32(km + 0x2c), 1, "HMAC RESULT");
        assert_eq!(p2.read32(km + 0x30) & 8, 8, "KEY_VLD HMAC bit");
        assert_eq!(p2.keymgr.slots[6].unwrap().to_vec(), km_hx(KM_K1_128), "HMAC key deployed un-reversed");
    }

    #[test]
    fn keymgr_rev3_ecdh_refuses_ecdsa192_purpose() {
        let km = 0x5008_9000;
        let mut p = Peripherals::new([0; 6], (3, 1));
        p.write32(km + 0x20, 3 | 1 << 3);                    // ECDH1, purpose ECDSA-192
        let statik = p.read32(km + 0x18);
        p.write32(km + 0x18, statik | (1 << 10));            // USE_SW_INIT_KEY (hw_ver3 bit10)
        p.write32(km + 0x24, 1);
        km_wr_mem(&mut p, 0x180, &km_hx(KM_INIT_KEY));
        km_wr_mem(&mut p, 0x100, &km_hx(KM_K2_INFO));
        km_wr_mem(&mut p, 0x140, &km_hx(KM_ECDH1_K1_G));
        p.write32(km + 0x24, 2);
        assert_eq!(p.read32(km + 0x2c), 0, "P-192 purpose cannot ECDH on the P-256 KM");
        assert_eq!(p.read32(km + 0x30), 0, "nothing deployed");
    }

    /// PERI_CLK_CTRL22 picks the LEDC source: RC_FAST is 17.5 MHz (IDF v5.5.4 clk_tree_defs.h:55), so
    /// an 8-bit timer at divider 1 counts 17500 in a millisecond and runs at 17.5 MHz / 256.
    #[test]
    fn ledc_rc_fast_is_seventeen_and_a_half_megahertz() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        for (sel, hz) in [(0, 40_000_000u64), (1, 17_500_000), (2, 80_000_000)] {
            p.write32(0x500e_609c, (1 << 2) | sel);                       // LEDC_CLK_EN, LEDC_CLK_SRC_SEL
            assert_eq!(p.ledc.external_clock_hz, hz);
        }
        p.write32(0x500e_609c, (1 << 2) | 1);                             // RC_FAST
        p.write32(0x500d_30a0, 8 | (256 << 5) | (1 << 26));               // timer 0: 8-bit, divider 1, PARA_UP
        p.write32(0x500d_3000, 4 | (1 << 4));                             // channel 0 on timer 0
        p.tick(CPU_HZ / 1000);                                            // 1 ms: 17500 counts, 17500 % 256 = 92
        assert_eq!(p.read32(0x500d_30a4), 92);
        let mut gpio = esp_periph::Gpio::with_pins(57);
        gpio.enable = 1 << 28;
        gpio.func_out_sel[28] = 126;
        assert_eq!(p.ledc.output(&gpio, 28).unwrap().0, 17_500_000.0 / 256.0);
        p.write32(0x500e_609c, 0);
        assert!(p.ledc.output(&gpio, 28).is_none(), "LEDC_CLK_EN off");
    }

    /// MCPWM1 clocked by PERI_CLK_CTRL20 (PLL_F160M / 2), the servo example's 1 MHz timer and 50 Hz
    /// period on the P4's 40 MHz Apb ticks: the compare loads at the first wrap, 20 ms in.
    #[test]
    fn mcpwm_takes_its_clock_from_hp_sys_clkrst() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        let pwm = 0x500c_1000;
        p.write32(pwm + 0x004, (19999 << 8) | 79);
        p.write32(pwm + 0x03c, 1);
        p.write32(pwm + 0x040, 1500);
        p.write32(pwm + 0x050, 2 | (1 << 4));
        p.write32(pwm + 0x008, 2 | (1 << 3));
        let mut gpio = esp_periph::Gpio::with_pins(57);
        gpio.enable = 1 << 7;
        gpio.func_out_sel[7] = 95;
        assert!(p.mcpwm[1].output(&gpio, 7).is_none(), "unclocked");
        p.write32(0x500e_6094, (2 << 11) | (1 << 13) | (1 << 14));        // MCPWM1: PLL_F160M, enabled, divider 2
        assert_eq!(p.mcpwm[1].output(&gpio, 7), Some((50.0, 0)));
        p.tick(CPU_HZ / 50);
        assert_eq!(p.mcpwm[1].output(&gpio, 7), Some((50.0, 4915)));
    }

    /// AXI-GDMA OUT channel 2: a whole-word descriptor address in LINK2, START in LINK1 bit 1, the
    /// peripheral select and interrupt words of its block at 0x138 + 2 * 0x68 (axi_dma_reg.h).
    #[test]
    fn axi_dma_starts_an_out_link_from_link2() {
        let mut d = AxiDma::new();
        let base = 0x138 + 2 * 0x68;
        d.write(base + 0x44, 1);                                      // PERI_SEL: GPSPI2
        d.write(base + 0x24, 0x4ff1_2340);                            // LINK2
        assert_eq!(d.read(base + 0x20), 1 << 3);                      // parked
        d.write(base + 0x20, 1 << 1);                                 // START
        assert_eq!(d.gdma.out_channel_for(1), Some(2));
        assert_eq!(d.gdma.out[2].desc, 0x4ff1_2340);
        assert_eq!((d.read(base + 0x20), d.read(base + 0x24)), (0, 0x4ff1_2340));
        d.write(base + 0x08, 1 << 3);                                 // INT_ENA: TOTAL_EOF
        d.gdma.out[2].int_raw |= 1 << 3;
        assert_eq!((d.read(base + 0x04), Device::irq_sources(&d)), (1 << 3, 1 << 2));
        d.write(base + 0x0c, 1 << 3);
        assert_eq!(d.read(base), 0);
        d.write(base + 0x20, 1);                                      // STOP
        assert_eq!(d.gdma.out_channel_for(1), None);
    }

    /// AHB-GDMA: the C6's layout, the address in OUT_LINK_ADDR (0x3B8 + 4n) and START in
    /// OUT_LINK bit 1 (0x70 + 0xC0 n + 0x70), I2S1 its trigger 4 (ahb_dma_reg.h, gdma_channel.h).
    #[test]
    fn ahb_dma_starts_an_out_link_from_its_address_word() {
        let mut d = AhbDma::new();
        let ch = 0x70 + 0xc0;
        d.write(ch + 0x90, 4);                                        // OUT_PERI_SEL_CH1
        d.write(0x3bc, 0x4ffa_0000);                                  // OUT_LINK_ADDR_CH1
        d.write(ch + 0x70, 1 << 1);                                   // OUT_LINK_CH1: START
        assert_eq!((d.gdma.out_channel_for(4), d.gdma.out[1].desc), (Some(1), 0x4ffa_0000));
        assert_eq!((d.read(0x3bc), d.read(ch + 0x70)), (0x4ffa_0000, 0));
        d.gdma.out[1].int_raw |= 1;
        assert_eq!(d.read(0x40), 1);                                  // OUT_INT_RAW_CH1
    }

    #[test]
    fn systimer_keeps_16_mhz_on_xtal_ticks() {
        let mut t = SystimerP4::default();
        t.st.write(0x0, 1 << 30);                                     // unit 0 counting
        for _ in 0..1000 { Device::tick(&mut t, 7); }                 // 7000 XTAL ticks at 40 MHz = 175 us
        assert_eq!(t.st.unit[0], 2800);                               // 175 us at 16 MHz
        t.st.write(0x34, 0); t.st.write(0x20, 2810); t.st.write(0x50, 1); t.st.write(0x0, 1 << 30 | 1 << 24);
        assert_eq!(t.next_deadline(), Some(25));                      // 10 counts = 25 XTAL ticks
        Device::tick(&mut t, 24);
        assert_eq!(t.st.unit[0], 2809);
        Device::tick(&mut t, 1);
        assert_eq!(t.st.unit[0], 2810);
        t.st.write(0x64, 1);
        assert_eq!(Device::irq_sources(&t), 1);
    }

    #[test]
    fn clic_takes_strictly_above_threshold_and_latches_edges() {
        let mut c = ClicCore::default();
        let id = 16 + 6;
        c.write(0x1000 + 4 * id as u32, 1 << 8 | 1 << 29, 0xf);            // IE, level 1, level-triggered
        c.set_input(1 << id);
        assert_eq!(c.read(0x1000 + 4 * id as u32) & 1, 1);
        assert_eq!(c.candidate(), Some((id, 0x3f)));
        c.write(0x8, 0x3f << 24, 0xf);                                     // threshold level 1 masks level 1
        assert_eq!(c.candidate(), None);
        c.write(0x8, 0x1f << 24, 0xf);
        assert_eq!(c.candidate(), Some((id, 0x3f)));
        c.set_input(0);
        assert_eq!(c.candidate(), None);
        let e = 16 + 7;
        c.write(0x1000 + 4 * e as u32, 1 << 8 | 1 << 17 | 3 << 29, 0xf);   // edge-triggered, level 3
        c.set_input(1 << e);
        c.set_input(0);
        assert_eq!(c.candidate(), Some((e, 0x7f)));
        c.write(0x1000 + 4 * e as u32, 1 << 8, 0x2);                         // IE byte alone keeps IP
        assert_eq!(c.candidate(), Some((e, 0x7f)));
        let word = c.read(0x1000 + 4 * e as u32);
        c.write(0x1000 + 4 * e as u32, word | 1 << 16, 0xf);                 // set SHV by read-modify-write
        assert_eq!(c.candidate(), Some((e, 0x7f)), "a reconfiguring RMW keeps the pending edge");
        let word = c.read(0x1000 + 4 * e as u32);
        assert_eq!(word & 1, 1);
        c.write(0x1000 + 4 * e as u32, word, 0xf);                           // IDF's acknowledge: REG_SET_BIT(IP)
        assert_eq!(c.candidate(), None);
        c.set_input(1 << e); c.set_input(0);
        c.write(0x1000 + 4 * e as u32, 1, 0x1);                              // a byte write of IP = 1
        assert_eq!(c.candidate(), None);
        c.set_input(1 << e);
        c.write(0x1000 + 4 * e as u32, 1 << 16 | 1 << 17, 0x4);              // hardware-vectored
        c.taken(e);
        assert_eq!(c.candidate(), None, "a vectored edge interrupt clears when it is taken");
        assert_eq!(c.read(0x0), 1);
        assert_eq!(c.read(0x4), 48 | 3 << 21);
        assert_eq!(c.read(0x1000) >> 22, 0x1f << 2 | 3, "CTL resets to 0x1F, MODE reads machine");
    }

    #[test]
    fn matrix_routes_sources_to_clic_ids_per_core() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.write32(0x500d_6000 + 4 * src::FROM_CPU0 as u32, 16 + 9);
        p.write32(0x2080_1000 + 4 * 25, 1 << 8 | 1 << 29);
        p.write32(0x500e_5010, 1);
        assert!(p.refresh_lines());
        assert_eq!(p.clic.core[0].candidate(), Some((25, 0x3f)));
        assert_eq!(p.clic.core[1].candidate(), None);
        assert_eq!(p.read32(0x500d_6200 + 4 * (src::FROM_CPU0 as u32 / 32)) >> (src::FROM_CPU0 % 32) & 1, 1);
        assert_eq!(p.sources_of(0, 25), [src::FROM_CPU0]);
        p.write32(0x500e_5010, 0);
        p.refresh_lines();
        assert_eq!(p.clic.core[0].candidate(), None);
    }

    #[test]
    fn both_revisions_random_sources_read_the_generator() {
        // WDEV_RND_REG: LP_SYSTEM RNG_DATA on rev < 3, LP_TRNG RNG_DATA on rev >= 3.
        let mut p = Peripherals::new([0; 6], (3, 1));
        for addr in [0x5011_01a4, 0x5012_6004] {
            let (a, b) = (p.read32(addr), p.read32(addr));
            assert!(a != 0 && b != 0 && a != b, "{addr:#x}: {a:#x} {b:#x}");
        }
        p.write32(0x5012_6000, 1);                                    // CFG stays register RAM
        assert_eq!(p.read32(0x5012_6000), 1);
    }

    #[test]
    fn cache_operations_finish_at_once() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.write32(0x3ff1_0098, 1);                                    // invalidate
        assert_eq!(p.read32(0x3ff1_0098), 1 << 4);
        p.write32(0x3ff1_028c, 1 << 20);
        assert_eq!(p.read32(0x3ff1_028c), 1 << 20 | 1 << 22);
        p.write32(0x3ff1_002c, 1 << 16);
        assert_eq!(p.read32(0x3ff1_002c), 1 << 16 | 1 << 18);
        assert_eq!(p.read32(0x3ff1_0278), 0x400);
    }

    #[test]
    fn efuse_reports_v1_0_and_block_v0_3() {
        let e = efuse_p4([0x30, 0xed, 0xa0, 0x00, 0x11, 0x22], (1, 0), (0, 3));
        assert_eq!(e.read(0x4c), 0x310);
        assert_eq!(e.read(0x44), 0xa000_1122);
        assert_eq!(e.read(0x48), 0x30ed);
    }

    #[test]
    fn core1_starts_held_in_reset() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        assert!(!p.hp_clkrst.core1_released());
        let clk = p.read32(0x500e_6014);
        p.write32(0x500e_6014, clk | 1 << 4);
        assert!(!p.hp_clkrst.core1_released());
        p.write32(0x500e_60c0, 0);
        assert!(p.hp_clkrst.core1_released());
    }

    fn card() -> Box<esp_periph::sdmmc::SdCard> { Box::new(esp_periph::sdmmc::SdCard::new(Box::new(esp_periph::sdmmc::MemStore(vec![0; 1 << 20]))).unwrap()) }

    #[test]
    fn gpio_selects_sit_four_bytes_above_the_c6s() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        assert_eq!(p.read32(0x500e_0158 + 4 * 126), 0x3e, "SD_CARD_DETECT_N_1 resets to constant low");
        assert_eq!(p.read32(0x500e_0158 + 4 * 2), 0x3f, "most inputs to constant high");
        p.write32(0x500e_0158 + 4 * 2, 0x80 | 40);
        assert_eq!(p.gpio.g.func_in_sel[2], 0x80 | 40, "FUNC2_IN_SEL is the model's entry 2");
        p.write32(0x500e_0558 + 4 * 43, SIG_SD_CCLK_2);
        assert_eq!((p.gpio.out_signal(43), p.read32(0x500e_0558 + 4 * 43)), (0, 0));
        assert_eq!(p.gpio.out_signal(42), 0x100, "the others still drive GPIO_OUT");
        p.write32(0x500e_0154, 0x1234);
        assert_eq!(p.read32(0x500e_0154), 0x1234, "PIN56 is register RAM");
        assert_eq!(p.gpio.g.func_in_sel[0], 0x3f, "and not FUNC0_IN_SEL");
    }

    /// Slot 0 takes the socket on its IO MUX pins, slot 1 through the GPIO matrix; card detect
    /// and write protect come from the matrix inputs.
    #[test]
    fn sd_slots_follow_the_pad_and_matrix_routing() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.attach_sd(SdPins::SOCKET, card());
        assert_eq!(p.sd_routes(), [Some(0), None], "at reset the clock pad is SD1_CCLK");
        p.write32(0x500e_1000 + 4 + 4 * 43, 1 << 12);
        assert_eq!(p.sd_routes(), [None, None], "a GPIO driving GPIO_OUT");
        p.write32(0x500e_0558 + 4 * 43, SIG_SD_CCLK_2);
        assert_eq!(p.sd_routes(), [None, Some(0)], "a GPIO driving slot 1's clock");
        assert_eq!(p.read32(0x5008_3050), 0, "card detect resets to constant low on both slots: present");
        p.write32(0x500e_0158 + 4 * 127, 0x80 | 0x3f);
        assert_eq!(p.read32(0x5008_3050), 2);
        p.write32(0x500e_0158 + 4 * 131, 0x80 | 0x40 | 0x3f);
        assert_eq!(p.read32(0x5008_3054), 0, "constant high inverted: not write protected");
        p.gpio.g.set_input(5, true);
        p.write32(0x500e_0158 + 4 * 130, 0x80 | 5);
        assert_eq!(p.read32(0x5008_3054), 1, "a pin's level");
    }

    /// A card put in an occupied socket replaces the one there; one on other pins is another device.
    #[test]
    fn attaching_twice_replaces_the_card() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.attach_sd(SdPins::SOCKET, card());
        p.attach_sd(SdPins::SOCKET, card());
        assert_eq!((p.sdmmc.devices.len(), p.sd_pins.len()), (1, 1));
        p.attach_sd(SdPins { clk: 18, cmd: 19, data: [14, 15, 16, 17] }, card());
        assert_eq!(p.sdmmc.devices.len(), 2);
        p.write32(0x500e_1000 + 4 + 4 * 18, 1 << 12);
        p.write32(0x500e_0558 + 4 * 18, SIG_SD_CCLK_2);
        assert_eq!(p.sd_routes(), [Some(0), Some(1)], "the socket on slot 0, the other device on slot 1");
    }

    #[test]
    fn lp_clkrst_resets_the_sdmmc_host() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.attach_sd(SdPins::SOCKET, card());
        p.write32(0x5008_3024, 0xffff);
        assert_eq!(p.read32(0x5008_3024), 0xffff);
        p.write32(0x5011_104c, 1 << 28);
        p.write32(0x5011_104c, 0);
        assert_eq!(p.read32(0x5008_3024), 0, "INTMASK back to its reset value");
        assert_eq!(p.sdmmc.devices.len(), 1, "the card stays in its socket");
        assert_eq!(p.read32(0x5011_104c), 0);
    }

    /// HP_USB_CLKRST_CTRL1.RST_EN_USB_OTG20 holds the USB-OTG core in reset while set; other bits
    /// of the register leave it alone.
    #[test]
    fn lp_clkrst_holds_the_usb_otg_core_in_reset() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.write32(0x5000_0008, 1);
        assert_eq!(p.read32(0x5000_0008), 1);
        p.write32(0x5011_1048, 1 << 2);
        assert_eq!(p.read32(0x5000_0008), 0, "GAHBCFG back to its reset value");
        p.write32(0x5000_0008, 1);
        assert_eq!(p.read32(0x5000_0008), 0, "writes are ignored while the reset is held");
        p.write32(0x5011_1048, 0);
        p.write32(0x5000_0008, 1);
        p.write32(0x5011_1048, 1 << 30);
        assert_eq!(p.read32(0x5000_0008), 1, "the PHY clock bit is not a reset");
    }

    #[test]
    fn lp_reset_cause_and_software_reset() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        assert_eq!(p.read32(0x5011_1010) >> 7 & 0x3f, RST_POWERON);
        p.write32(0x5011_1014, 1 << 13);
        assert!(p.lp.sw_reset);
        assert_eq!(p.lp.reset_cause, RST_SW_CPU);
        assert_eq!(p.read32(0x5011_1014) & 1 << 13, 0);
    }
}

#[cfg(test)]
mod etm_tests {
    use super::*;

    const ETM: u32 = 0x500d_5000;
    const GPIO: u32 = 0x500e_0000;
    const TIMG1: u32 = 0x500c_3000;

    fn wire(p: &mut Peripherals, ch: u32, evt: u32, task: u32) {
        p.write32(ETM + 0x18 + 8 * ch, evt);
        p.write32(ETM + 0x18 + 8 * ch + 4, task);
        p.write32(ETM + 0x04, 1 << ch);
    }

    #[test]
    fn tg1_timer1_alarm_toggles_gpio_and_sets_status() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        // TIMG1 T1 (offset 0x24): EN|INC|AUTORELOAD|ALARM_EN, prescaler 80, alarm 100, load 0.
        // APB ticks are 9 CPU cycles here, so a counter step is 720 CPU cycles.
        p.write32(TIMG1 + 0x24, (1 << 31) | (1 << 30) | (1 << 29) | (1 << 10) | (80 << 13));
        p.write32(TIMG1 + 0x34, 100);
        p.write32(TIMG1 + 0x3c, 0);
        p.write32(TIMG1 + 0x44, 0);
        p.write32(GPIO + 0xfa0, 1 << 8);                     // pin 1 -> task channel 0
        p.write32(GPIO + 0x24, 1 << 1);
        wire(&mut p, 0, 56, 17);                             // TG1 T1 alarm -> GPIO toggle ch0
        p.tick(720 * 350);                                   // alarms at 100/200/300 steps
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "three toggles");
        assert_ne!(p.read32(ETM + 0x1b0) & (1 << 24), 0, "EVT_ST1 bit for event 56");
        assert_ne!(p.read32(ETM + 0x1e8) & (1 << 17), 0, "TASK_ST0 bit for task 17");
        p.write32(ETM + 0x1b4, 1 << 24);                     // EVT_ST1_CLR
        assert_eq!(p.read32(ETM + 0x1b0), 0);
    }

    #[test]
    fn gpio_edge_captures_tg0_timer1() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.write32(0x500c_2000 + 0x24, (1 << 31) | (1 << 30) | (80 << 13));   // TG0 T1 running
        p.write32(0x500c_2000 + 0x3c, 0);
        p.write32(0x500c_2000 + 0x44, 0);
        p.write32(GPIO + 0xf60, 0x80);                       // event ch0 <- pin 0
        wire(&mut p, 0, 1, 102);                             // rise -> TG0 T1 capture
        p.tick(720 * 500);                                   // 500 counter steps
        assert!(p.gpio.g.set_input(0, false));
        assert!(p.gpio.g.set_input(0, true));
        p.etm_dispatch();
        assert_eq!(p.timg[0].t[1].latch, 500);
        p.gpio.g.input_changes.clear();
    }

    #[test]
    fn mcpwm1_tez_stops_tg1_timer1() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        p.write32(TIMG1 + 0x24, (1 << 31) | (1 << 30) | (80 << 13));
        p.mcpwm[1].clock_enabled = true;
        p.mcpwm[1].source_hz = 40_000_000;
        Device::write(&mut p.mcpwm[1], 0, 15);
        Device::write(&mut p.mcpwm[1], 4, (99 << 8) | 9);
        Device::write(&mut p.mcpwm[1], 8, 2 | (1 << 3));
        wire(&mut p, 0, 99, 110);                            // MCPWM1 TEZ t0 -> TG1 T1 stop
        Device::tick(&mut p.mcpwm[1], 16_000);
        p.etm_dispatch();
        assert_eq!(p.timg[1].t[1].config & (1 << 31), 0);
    }

    #[test]
    fn disabled_and_unmodelled_channels() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        wire(&mut p, 2, 25, 17);                             // P4 LEDC duty-end: unmodelled
        assert_eq!(p.etm.warned >> 2 & 1, 1);
        wire(&mut p, 3, 53, 17);
        assert_eq!(p.etm.warned >> 3 & 1, 0);
        p.write32(ETM + 0x08, 1 << 3);
        assert_eq!(p.etm.take_tasks(53).1, 0);
    }
}

#[cfg(test)]
mod flash_encryption_tests {
    use super::*;

    /// Mounted-path proof: guest burns KEY0 (XTS_AES_128_KEY purpose),
    /// SPI_BOOT_CRYPT_CNT and SECURE_BOOT_EN through the eFuse PGM window
    /// at DR_REG_EFUSE_BASE 0x5012D000 (IDF v5.5.4
    /// `soc/esp32p4/register/hw_ver1/soc/reg_base.h:12,159`; PGM_DATA0
    /// +0x0, CMD +0x1d4 in `efuse_reg.h:18,2834-2856`, KEY0 at +0x9c,
    /// `:1269`), then drives the XTS-AES registers carved out of
    /// FLASH_SPI0 at 0x5008C000+0x300 (`spi_mem_c_reg.h:2507,2520-2618`;
    /// block_max 64, linesize [1:0], `soc_caps.h:709-713`). The key/enable
    /// reach the device only via the `pre_access` eFuse sync. Ciphertext
    /// is the espsecure AES-XTS vector for keyfile 0x00..0x1f at 0x1000
    /// (pinned in `esp-periph/src/flash_encrypt.rs`).
    #[test]
    fn xts_flash_encryption_mounts_and_secure_boot_en_reads_back() {
        const EFUSE: u32 = 0x5012_d000;
        const FLASH_SPI0: u32 = 0x5008_c000; // XTS plain at +0x300
        let mut p = Peripherals::new([0; 6], (3, 1));
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_eq!(p.xts_flash_key(), None);
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d4, (4 << 2) | 2); // PGM_CMD block 4 (KEY0)
        p.write32(EFUSE + 8, (1 << 18) | (4 << 24)); // CNT=001, KEY_PURPOSE_0=XTS_AES_128_KEY
        p.write32(EFUSE + 12, 1 << 20); // SECURE_BOOT_EN
        // Zero the remaining window words: the block-0 burn ORs all six, and
        // stale KEY0 storage in PGM_DATA4 would set RD_REPEAT_DATA3 bit27 —
        // _H0 on this rev3 wafer — aliasing purpose 4 to combined 20.
        for off in [0u32, 4, 16, 20] { p.write32(EFUSE + off, 0); }
        p.write32(EFUSE + 0x1d4, 2); // PGM_CMD block 0
        assert!(p.flash_encryption_enabled() && p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_ne!(p.read32(EFUSE + 0x38) & (1 << 20), 0, "SECURE_BOOT_EN guest readback");
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        p.write32(FLASH_SPI0 + 0x340, 1); // LINESIZE: 32 bytes
        p.write32(FLASH_SPI0 + 0x344, 0); // DESTINATION: flash
        p.write32(FLASH_SPI0 + 0x348, 0x1000);
        let plain: Vec<u8> = (0..32).collect();
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(FLASH_SPI0 + 0x300 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(FLASH_SPI0 + 0x34c, 1); // TRIGGER
        assert_eq!(p.read32(FLASH_SPI0 + 0x358), 2, "STATE RELEASE");
        p.write32(FLASH_SPI0 + 0x350, 1); // RELEASE
        assert_eq!(p.read32(FLASH_SPI0 + 0x358), 3, "STATE USE");
        let mut cipher = [0u8; 32];
        for (i, slot) in cipher.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&p.read32(FLASH_SPI0 + 0x300 + 4 * i as u32).to_le_bytes());
        }
        assert_eq!(cipher.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3", "espsecure AES-XTS vector via the mount");
        let key = p.xts_flash_key().unwrap();
        esp_periph::xts_aes_crypt(&key, 0x1000, &mut cipher, false);
        assert_eq!(cipher.to_vec(), plain, "decrypt(encrypt(x)) == x");
        // The rest of FLASH_SPI0 still reaches the flash controller (shared
        // SpiMem DATE readback is the dispatch proof; +0x3fc is outside the
        // XTS range).
        assert_eq!(p.read32(FLASH_SPI0 + 0x3fc), 0x2101040, "SPI_MEM DATE at +0x3fc via spi0");
        // Even CNT parity refuses TRIGGER.
        p.write32(EFUSE + 0x1d4, 1); // READ_CMD clears PGM window
        p.write32(EFUSE + 8, 1 << 19);
        p.write32(EFUSE + 0x1d4, 2);
        assert!(!p.flash_encryption_enabled(), "even SPI_BOOT_CRYPT_CNT parity");
        p.write32(FLASH_SPI0 + 0x354, 1); // DESTROY
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(FLASH_SPI0 + 0x300 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(FLASH_SPI0 + 0x34c, 1);
        assert_eq!(p.read32(FLASH_SPI0 + 0x358), 0, "STATE stays IDLE on even parity");
        assert_eq!(p.read32(FLASH_SPI0 + 0x300), u32::from_le_bytes([0, 1, 2, 3]), "plaintext window unchanged");
    }

    // KM-derived FE key (mirrors the esp32s31 bus test pattern): the same
    // IDF HAL gen-script KATs as the keymgr tests above deploy K1_128, and
    // the pinned ciphertext is the IDF v6.1 XTS-AES-128 vector
    // (test_data_xts_aes_128, plain 1..=32 at 0x160000 under K1_128).
    const EFUSE: u32 = 0x5012_d000;
    const FLASH_SPI0: u32 = 0x5008_c000;
    const KM: u32 = 0x5008_9000;
    const KM_K1_128: &str = "35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c2227478003";
    const KM_FE_KAT_CIPHER: &str = "baa3a48f77acb596c29c76c30f0ec5f1a8444e05790ea41f720aa5a9d87ce8f5";

    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    /// Burns KEY0 as a direct XTS_AES_128_KEY (storage reversed, keyfile
    /// 0x00..0x1f) with odd SPI_BOOT_CRYPT_CNT, plus FORCE xts (DATA1
    /// bit10) when `force`, through the eFuse PGM window (the sequence the
    /// mounted-path test above uses).
    fn burn_direct(p: &mut Peripherals, force: bool) {
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d4, (4 << 2) | 2); // PGM_CMD block 4 (KEY0)
        let mut data1 = (1 << 18) | (4 << 24);  // CNT=001, KEY_PURPOSE_0=XTS_AES_128_KEY
        if force { data1 |= 1 << 10; }          // FORCE_USE_KEY_MANAGER_KEY xts subfield
        p.write32(EFUSE + 8, data1);
        // Zero stale window words so the block-0 burn cannot OR KEY0
        // storage into RD_REPEAT_DATA3 (_H0 on rev3 wafers) — see the
        // mounted-path test above.
        for off in [0u32, 4, 12, 16, 20] { p.write32(EFUSE + off, 0); }
        p.write32(EFUSE + 0x1d4, 2);            // PGM_CMD block 0
    }

    /// esp_key_mgr.c AES-deploy sequence with the SW init key (the
    /// `km_deploy_aes` shape from the keymgr tests): CONF, STATIC sw-init
    /// bit, START -> LOAD, init/assist/public mems, CONTINUE -> GAIN
    /// (RESULT asserted), CONTINUE -> IDLE.
    fn km_deploy_xts128(p: &mut Peripherals, purpose: u32, sw_bit: u32) {
        fn wr(p: &mut Peripherals, off: u32, data: &[u8]) {
            for (i, w) in data.as_chunks::<4>().0.iter().enumerate() {
                p.write32(KM + off + 4 * i as u32, u32::from_le_bytes(*w));
            }
        }
        p.write32(KM + 0x20, 1 | purpose << 3); // KGEN_MODE=AES, KEY_PURPOSE
        let statik = p.read32(KM + 0x18);
        p.write32(KM + 0x18, statik | sw_bit);
        p.write32(KM + 0x24, 1);                // START
        assert_eq!(p.read32(KM + 0x28), 1, "LOAD after START");
        wr(p, 0x180, &hx("ee8995da3c8a4383a94b255b047ef157b8e806458776ee1b4e2e55a71f25e194"));
        wr(p, 0x100, &hx("8f963347e1a557e92a51a9be4884254e6f501c45dbb6faeb35d227913f6757d9cb55e42b1816e7ce6cf2587117762a8605e737457134caaf6007dff4d2ee3d4b"));
        wr(p, 0x140, &hx("37cf5b9e08263631d7513c330d5d03ad486ebe82cea9c8d5981124cc83f8f953"));
        p.write32(KM + 0x24, 2);                // CONTINUE at LOAD
        assert_eq!(p.read32(KM + 0x2c), 1, "deploy RESULT");
        p.write32(KM + 0x24, 2);                // CONTINUE at GAIN
        assert_eq!(p.read32(KM + 0x28), 0, "IDLE after completion");
    }

    /// One manual XTS operation (32-byte line): DESTROY, configure, write
    /// the plaintext window, TRIGGER. `None` when TRIGGER is refused
    /// (STATE never reaches RELEASE).
    fn xts_drive(p: &mut Peripherals, addr: u32, plain: &[u8]) -> Option<Vec<u8>> {
        p.write32(FLASH_SPI0 + 0x354, 1); // DESTROY
        p.write32(FLASH_SPI0 + 0x340, 1); // LINESIZE: 32 bytes
        p.write32(FLASH_SPI0 + 0x344, 0); // DESTINATION: flash
        p.write32(FLASH_SPI0 + 0x348, addr);
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(FLASH_SPI0 + 0x300 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(FLASH_SPI0 + 0x34c, 1); // TRIGGER
        if p.read32(FLASH_SPI0 + 0x358) != 2 { return None; }
        p.write32(FLASH_SPI0 + 0x350, 1); // RELEASE
        assert_eq!(p.read32(FLASH_SPI0 + 0x358), 3, "STATE USE");
        Some((0..plain.len()).map(|i| (p.read32(FLASH_SPI0 + 0x300 + 4 * (i as u32 / 4)) >> (8 * (i as u32 % 4))) as u8).collect())
    }

    /// Forced KM path (hw_ver1, wafer (1,0)): with FORCE burned the direct
    /// key must not be selected pre-deploy (TRIGGER refused, window kept);
    /// after the AES KAT deploy the FE ciphertext is the pinned vector
    /// under the deployed key, not the direct key.
    #[test]
    fn km_deployed_key_feeds_flash_encryption_when_forced() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        burn_direct(&mut p, true);
        assert!(p.flash_encryption_enabled() && p.efuse_force_use_km_flash());
        assert_eq!(p.xts_flash_key(), None, "forced KM key absent: no direct fallback");
        let plain: Vec<u8> = (1..=32).collect();
        assert_eq!(xts_drive(&mut p, 0x160000, &plain), None, "forced KM path: direct key not used pre-deploy");
        assert_eq!(p.read32(FLASH_SPI0 + 0x300), u32::from_le_bytes([1, 2, 3, 4]), "plaintext window unchanged");
        km_deploy_xts128(&mut p, 4, 1 << 9); // hw_ver1 XTS-128 purpose 4, USE_SW_INIT_KEY bit9
        assert_eq!(p.keymgr.flash_key_km().unwrap(), hx(KM_K1_128), "deployed key is the KAT k1");
        assert_eq!(p.xts_flash_key().unwrap(), hx(KM_K1_128), "forced selection returns the KM key");
        let cipher = xts_drive(&mut p, 0x160000, &plain).expect("TRIGGER accepted under the deployed key");
        assert_eq!(cipher.iter().map(|b| format!("{b:02x}")).collect::<String>(), KM_FE_KAT_CIPHER,
            "IDF v6.1 XTS-AES-128 KAT ciphertext via the KM key");
        let mut direct_cipher = plain.clone();
        esp_periph::xts_aes_crypt(&(0..32u8).collect::<Vec<_>>(), 0x160000, &mut direct_cipher, true);
        assert_ne!(cipher, direct_cipher, "ciphertext is not under the direct key");
        let mut round = cipher.clone();
        esp_periph::xts_aes_crypt(&hx(KM_K1_128), 0x160000, &mut round, false);
        assert_eq!(round, plain, "decrypt under the deployed key round-trips");
    }

    /// Precedence without FORCE (hw_ver1): KM-own (STATIC bit1=0) beats
    /// the direct key after deploy; setting the use-efuse bit reselects
    /// the direct key; clearing it reselects KM. With FORCE burned, the
    /// use-efuse bit cannot reselect the direct key.
    #[test]
    fn km_preference_both_ways_and_force_overrides_use_efuse() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        burn_direct(&mut p, false);
        assert!(!p.efuse_force_use_km_flash());
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "direct key before KM deploy");
        km_deploy_xts128(&mut p, 4, 1 << 9);
        assert_eq!(p.xts_flash_key().unwrap(), hx(KM_K1_128), "KM-own selected by default (STATIC bit1=0)");
        let plain: Vec<u8> = (1..=32).collect();
        assert_eq!(xts_drive(&mut p, 0x160000, &plain).unwrap().iter().map(|b| format!("{b:02x}")).collect::<String>(),
            KM_FE_KAT_CIPHER, "KM-own key drives the FE mount");
        let statik = p.read32(KM + 0x18);
        p.write32(KM + 0x18, statik | 2);       // USE_EFUSE_KEY_XTS
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "use-efuse bit selects the direct key");
        let statik = p.read32(KM + 0x18);
        p.write32(KM + 0x18, statik & !2);
        assert_eq!(p.xts_flash_key().unwrap(), hx(KM_K1_128), "clearing use-efuse reselects the KM key");

        let mut p2 = Peripherals::new([0; 6], (1, 0));
        burn_direct(&mut p2, true);
        km_deploy_xts128(&mut p2, 4, 1 << 9);
        let statik = p2.read32(KM + 0x18);
        p2.write32(KM + 0x18, statik | 2);      // USE_EFUSE_KEY_XTS under FORCE
        assert_eq!(p2.xts_flash_key().unwrap(), hx(KM_K1_128), "FORCE selects KM regardless of the use-efuse bit");
    }

    /// Rev3 layout (wafer (3,1) -> hw_ver3 KeyManager): FLASH-128 is
    /// purpose 5 with USE_SW_INIT_KEY bit10; the forced-KM refusal and
    /// deployed-key ciphertext hold under the rev3 slot map.
    #[test]
    fn km_deployed_key_feeds_flash_encryption_rev3_when_forced() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        assert!(p.keymgr.rev3, "wafer (3,1) selects the hw_ver3 layout");
        burn_direct(&mut p, true);
        assert!(p.efuse_force_use_km_flash(), "FORCE xts is DATA1 bit10 on hw_ver3 too");
        assert_eq!(p.xts_flash_key(), None, "forced KM key absent on rev3: no direct fallback");
        let plain: Vec<u8> = (1..=32).collect();
        assert_eq!(xts_drive(&mut p, 0x160000, &plain), None, "rev3 forced path refuses pre-deploy");
        km_deploy_xts128(&mut p, 5, 1 << 10); // hw_ver3 FLASH-128 purpose 5, USE_SW_INIT_KEY bit10
        assert_eq!(p.keymgr.flash_key_km().unwrap(), hx(KM_K1_128), "rev3 deployed key is the KAT k1");
        assert_eq!(p.xts_flash_key().unwrap(), hx(KM_K1_128));
        assert_eq!(xts_drive(&mut p, 0x160000, &plain).unwrap().iter().map(|b| format!("{b:02x}")).collect::<String>(),
            KM_FE_KAT_CIPHER, "IDF v6.1 XTS-AES-128 KAT ciphertext via the rev3 KM key");
    }

    /// Burns one KEY block (storage reversed) through the PGM window.
    fn burn_key(p: &mut Peripherals, blk_num: u32, keyfile: &[u8]) {
        let storage: Vec<u8> = keyfile.iter().rev().copied().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d4, (blk_num << 2) | 2);
    }

    /// Burns RD_REPEAT_DATA1/2/3 (PGM_DATA2/3/4) via block 0, zeroing the
    /// other window words first so no stale key word ORs into WR_DIS/DATA4.
    fn burn_data_words(p: &mut Peripherals, data1: u32, data2: u32, data3: u32) {
        for off in [0u32, 4, 20] { p.write32(EFUSE + off, 0); }
        p.write32(EFUSE + 8, data1);
        p.write32(EFUSE + 12, data2);
        p.write32(EFUSE + 16, data3);
        p.write32(EFUSE + 0x1d4, 2); // PGM_CMD block 0
    }

    /// Rev3 `_H` extension (wafer (3,1)): KEY0 burned as combined purpose
    /// 18 (low4=2 + _H0, ECDSA_KEY_P384_H per esp_efuse_chip.h:91) must not
    /// alias to XTS_AES_256_KEY_1 — with KEY1=3 alone there is no direct
    /// key (pre-fix decode returned the 64-byte pair), and once KEY2 is
    /// burned as purpose 4 the FE sync selects KEY2, never the trap pair.
    #[test]
    fn rev3_h_bit_purpose18_does_not_alias_to_xts256() {
        let mut p = Peripherals::new([0; 6], (3, 1));
        assert!(p.keymgr.rev3, "wafer (3,1) selects rev3");
        let (a, b, c): (Vec<u8>, Vec<u8>, Vec<u8>) = ((0..32).collect(), (32..64).collect(), (64..96).collect());
        burn_key(&mut p, 4, &a); // KEY0
        burn_key(&mut p, 5, &b); // KEY1
        // DATA1: CNT=001, KP0 low=2, KP1 low=3. DATA3: _H0 (bit27).
        burn_data_words(&mut p, (1 << 18) | (2 << 24) | (3 << 28), 0, 1 << 27);
        assert_eq!(p.read32(EFUSE + 0x3c), 1 << 27, "_H0 burned in RD_REPEAT_DATA3");
        assert_eq!(esp_periph::flash_encrypt::efuse_key_purpose_rev3(&p.efuse, &EFUSE_SEC_LAYOUT_4BIT, 0), 18,
            "combined purpose 18 = low2 | _H<<4");
        assert_eq!(esp_periph::flash_encrypt::efuse_key_purpose_rev3(&p.efuse, &EFUSE_SEC_LAYOUT_4BIT, 1), 3);
        assert!(p.flash_encryption_enabled());
        assert_eq!(p.xts_flash_key(), None, "purpose 18 + 3: no XTS pair under rev3 decode");
        let plain: Vec<u8> = (1..=32).collect();
        assert_eq!(xts_drive(&mut p, 0x160000, &plain), None, "FE sync refuses: trap key not used");
        assert_eq!(p.read32(FLASH_SPI0 + 0x300), u32::from_le_bytes([1, 2, 3, 4]), "plaintext window unchanged");
        // Burn KEY2 as genuine XTS_AES_128 (KP2 low=4, DATA2[3:0], _H2=0):
        // FE sync must select KEY2 storage, not the KEY0+KEY1 trap pair.
        burn_key(&mut p, 6, &c);
        burn_data_words(&mut p, (1 << 18) | (2 << 24) | (3 << 28), 4, 1 << 27);
        assert_eq!(esp_periph::flash_encrypt::efuse_key_purpose_rev3(&p.efuse, &EFUSE_SEC_LAYOUT_4BIT, 2), 4);
        assert_eq!(p.xts_flash_key().unwrap(), c, "FE sync selects the purpose-4 slot");
        let cipher = xts_drive(&mut p, 0x160000, &plain).expect("TRIGGER accepted under KEY2");
        let mut round = cipher.clone();
        esp_periph::xts_aes_crypt(&c, 0x160000, &mut round, false);
        assert_eq!(round, plain, "ciphertext is under KEY2");
        let mut trap = plain.clone();
        let mut pair = a.clone();
        pair.extend_from_slice(&b);
        esp_periph::xts_aes_crypt(&pair, 0x160000, &mut trap, true);
        assert_ne!(cipher, trap, "ciphertext is not under the aliased trap pair");
    }

    /// hw_ver1 (wafer (1,0)): the same physical image (DATA3 _H0 bit set)
    /// is treated per the pre-existing rules — the 4-bit decode ignores
    /// the _H word, purposes read 2/3, and the pair is selected exactly
    /// as before this change.
    #[test]
    fn rev1_wafer_path_ignores_h_bits_legacy_pair_selected() {
        let mut p = Peripherals::new([0; 6], (1, 0));
        assert!(!p.keymgr.rev3, "wafer (1,0) selects hw_ver1");
        let (a, b): (Vec<u8>, Vec<u8>) = ((0..32).collect(), (32..64).collect());
        burn_key(&mut p, 4, &a);
        burn_key(&mut p, 5, &b);
        burn_data_words(&mut p, (1 << 18) | (2 << 24) | (3 << 28), 0, 1 << 27);
        assert_eq!(esp_periph::efuse_key_purpose(&p.efuse, &EFUSE_SEC_LAYOUT_4BIT, 0), 2,
            "legacy decode unchanged on the 4-bit path");
        let mut pair = a.clone();
        pair.extend_from_slice(&b);
        assert_eq!(p.xts_flash_key().unwrap(), pair, "hw_ver1 selects the 2+3 pair per existing rules");
        let plain: Vec<u8> = (1..=32).collect();
        let cipher = xts_drive(&mut p, 0x160000, &plain).expect("TRIGGER accepted under the pair");
        let mut round = cipher;
        esp_periph::xts_aes_crypt(&pair, 0x160000, &mut round, false);
        assert_eq!(round, plain, "decrypt under the pair round-trips");
    }
}
