//! ESP32-C5 peripherals.
//!
//! The data-path IP is the C3's — UART, USB-Serial/JTAG, systimer, timer groups, GPIO, the SPI
//! flash controller, SHA/AES/RSA have the same register layouts — so those models come from
//! `esp-periph`. Written here: the address map, the interrupt matrix feeding the CLIC (the
//! standard-CLIC core's `mintthresh` CSR gates what the CLIC presents; see `Soc::irqs`), the
//! L1 cache controller, the always-on LP blocks (reset cause, software reset,
//! RTC timer, store registers, watchdog), PCR, PMU and the RNG.

use crate::radio::Ieee802154;
use crate::wifi::{ModemBb, WifiMac};
use emu_core::{ClockDomain, ClockTree};
use esp_periph::{device_set, mmio, Device, DeviceSet, Dispatch, Misc, RegRam, WriteEffect, NO_SOURCE};
use esp_periph::{Aes, Efuse, Etm, EtmLayout, EtmTask, FlashEncrypt, Gpio, GpioLayout, GpSpi, Ledc, LedcLayout, Mcpwm, Rsa, Sha, SpiMem, Systimer, TimerGroup, Uart, UartLayout, UsbSerialJtag};
use esp_periph::{efuse_flash_encryption_enabled, efuse_secure_boot_enabled, efuse_secure_boot_sha384_enabled, efuse_xts_key, EFUSE_SEC_LAYOUT_C5, XTS_LAYOUT_SPI_MEM};
use esp_periph::{RST_POWERON, RST_SW_CPU, RST_SW_SYS};

/// Modelled CPU rate: 240 MHz, the IDF default (`default ESP_DEFAULT_CPU_FREQ_MHZ_240`,
/// IDF v5.5.4 components/esp_system/port/soc/esp32c5/Kconfig.cpu:5) =
/// `SOC_CPU_CLK_SRC_PLL_F240M`, SPLL 480 MHz ÷ 2 (soc/esp32c5/include/soc/clk_tree_defs.h:89-90,107;
/// rtc_clk_cpu_freq_to_pll_240_mhz, components/esp_hw_support/port/esp32c5/rtc_clk.c:207-226).
/// The clock-domain ratios in the device set keep the peripheral rates the 160 MHz clone
/// had: systimer 16 MHz (÷15), APB 80 MHz (÷3), RTC slow ~150 kHz (÷1600). Remaining PCR
/// gaps are named in C5-DELTA.md.
pub const CPU_HZ: u64 = 240_000_000;
/// Modelled CLINT_M `mtime` rate. Neither `clint_reg.h` nor TRM §2.8.3 publishes a separate
/// timer-counter clock for this block, so the counter advances 1:1 with CPU (bus) cycles —
/// unverified against silicon and named as such in C5-DELTA.md. `ClintM::tick` takes CPU
/// cycles and relies on this equality; change both together.
pub const MTIME_HZ: u64 = CPU_HZ;
pub const PERIPH_BASE: u32 = 0x6000_0000;
pub const PERIPH_END: u32 = 0x6010_0000;
/// The CLIC window (IDF v5.5.4 soc/esp32c5/include/soc/clic_reg.h:16-17): configuration at
/// 0x2080_0000 (cliccfg/clicinfo/mintthresh mirror) and one control word per ID at
/// 0x2080_1000 (`CLIC_INT_CTRL_REG(i)`, :74); 48 IDs (`RV_TOTAL_INT_COUNT`,
/// components/hal/include/hal/interrupt_clic_ll.h:22) end the window at +0xc0.
pub const CLIC_BASE: u32 = 0x2080_0000;
pub const CLIC_END: u32 = 0x2080_1100;
/// CLINT_M (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:118): software/timer sources on
/// CLIC IDs 3/7, modelled by `ClintM`. The window is 64 KB (ESP32-C5 TRM §2.7 address
/// decoding: CLINT 0x2000_0000..0x2000_FFFF) — mtimecmp at +0x4000 and mtime at +0xbff8 lie
/// beyond the first 4 KB the C6 PLIC clone mapped. There is no PLIC window at 0x2000_1000
/// on this chip.
pub const CLINT_BASE: u32 = 0x2000_0000;
pub const CLINT_END: u32 = 0x2001_0000;

/// Boot-mode strapping (IDF v5.5.4): the five boot-select pads are MTMS/GPIO2,
/// MTDI/GPIO3, GPIO27, GPIO28 and GPIO26 (`soc/esp32c5/register/soc/io_mux_reg.h:163,169,268-279`,
/// each annotated "Strapping: Boot Mode select"). Their latched levels appear in
/// `GPIO_STRAP_REG` at `DR_REG_GPIO_BASE + 0x0` = 0x6009_1000 (`gpio_reg.h:17`,
/// `reg_base.h:63`), whose defined bits are bit1=MTMS, bit2=MTDI, bit3=GPIO27,
/// bit4=GPIO28, bit5=GPIO7 (`gpio_reg.h:18-33`); GPIO26's level is in the mode
/// field but has no strap-reg bit. The mode table itself is at
/// `io_mux_reg.h:284-293`: `1XXXX` SPI boot, `01XXX` UART0/USB joint download,
/// `00XX0` UART0/SDIO download, then diag/test/analog patterns. The mask ROM
/// (`detect`/`main` in esp32c5_rev0_rom.elf) reads this register repeatedly and
/// branches on bit4 (SPI_FAST_FLASH_BOOT), `(S & 30) == 4` (UART0_BOOT),
/// `(S & 31) == 0` (USB_BOOT), `(S & 24) == 8` (DOWNLOAD(USB/UART0/SPI)),
/// `(S & 30) == 2` (SPI_DOWNLOAD_BOOT) and `(S & 30) == 6` (assert) — the decode
/// below mirrors those masks in that order.
pub const GPIO_STRAP_REG: u32 = 0x6009_1000;
/// (pad, GPIO_STRAPPING bit) pairs, `gpio_reg.h:24-30` (bit0 and bits15:6 invalid).
pub const STRAP_PINS: [(u8, u32); 5] = [(2, 1), (3, 2), (27, 3), (28, 4), (7, 5)];
/// The strap word latched from pad levels (`input` is the GPIO model's resolved
/// pin levels): unbonded pads retain high in this model (esp-periph gpio reset
/// input all-ones, floating pins resolve high), which is the `1XXXX` SPI-boot
/// row of the `io_mux_reg.h:284-293` table.
pub fn strap_word_from_levels(input: u64) -> u32 {
    STRAP_PINS.iter().fold(0, |w, &(pin, bit)| w | (((input >> pin) & 1) as u32) << bit)
}
/// Boot mode decoded from a strap word, per the mask ROM's own branches above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootMode { SpiFlash, Uart0Download, UsbDownload, JointDownload, SpiDownload, Invalid }
pub fn decode_boot_mode(strap: u32) -> BootMode {
    if strap & 16 != 0 { BootMode::SpiFlash }
    else if strap & 30 == 4 { BootMode::Uart0Download }
    else if strap & 31 == 0 { BootMode::UsbDownload }
    else if strap & 24 == 8 { BootMode::JointDownload }
    else if strap & 30 == 2 { BootMode::SpiDownload }
    else if strap & 30 == 6 { BootMode::Invalid }
    else { BootMode::JointDownload }
}

/// Interrupt sources, numbered by the order of the `INTERRUPT_CORE0_*_MAP_REG` registers (which
/// is also `soc/interrupts.h`'s order on this chip). Only the sources we can assert are listed.
/// C5 numbering (IDF v5.5.4 soc/esp32c5/include/soc/interrupts.h): the C6 clone's FROM_CPU
/// block starts at 23 not 22 (ETS_HUK_INTR_SOURCE inserted at :40), GPIO is 31 (:49), MSPI
/// 44 (:62), UART0/1 are 47/48 (:65-66), TWAI0/1 are 50/52 with TWAI timer sources at
/// 51/53 (:68-71), USB/RMT/I2C_EXT0 are 54/55/56 (:72-74), the timer groups have no T1
/// source (:75-78; one timer per group, soc_caps.h:509), systimer is 61..63 (:79-81),
/// MCPWM0 is 65 (:84), PCNT 66 (:85), PARLIO is split TX 67 / RX 68 (:86-87), SLC0/1 are
/// 69/70 (:88-89), DMA_IN/OUT_CH0 are 71/74 (:90-95), GPSPI2 77 (:96) and AES/SHA/RSA/ECC
/// are 78..81 (:97-100), followed by ECDSA 82 and KM 83 (:101-102); HUK is 22 (:40).
pub mod src {
    pub const WIFI_MAC: usize = 0; pub const WIFI_PWR: usize = 2;
    pub const LP_TIMER: usize = 7; pub const ZB_MAC: usize = 12; pub const PMU: usize = 13; pub const EFUSE: usize = 14;
    pub const LP_RTC_TIMER: usize = 15; pub const LP_WDT: usize = 18; pub const HUK: usize = 22;
    /// software interrupts, raised by writing `INTPRI_CPU_INTR_FROM_CPU_n`: the FreeRTOS yield
    pub const FROM_CPU0: usize = 23;
    pub const CACHE: usize = 29; // ETS_CACHE_INTR_SOURCE (interrupts.h:47)
    pub const GPIO: usize = 31; pub const GPIO_EXT: usize = 32; pub const MSPI: usize = 44; pub const I2S: usize = 45;
    pub const UART0: usize = 47; pub const UART1: usize = 48; pub const LEDC: usize = 49;
    pub const USB_SERIAL_JTAG: usize = 54; pub const RMT: usize = 55; pub const I2C_EXT0: usize = 56;
    pub const TG0_T0: usize = 57; pub const TG0_WDT: usize = 58;
    pub const TG1_T0: usize = 59; pub const TG1_WDT: usize = 60;
    pub const SYSTIMER_T0: usize = 61; pub const SYSTIMER_T1: usize = 62; pub const SYSTIMER_T2: usize = 63;
    pub const MCPWM0: usize = 65;
    pub const PCNT: usize = 66;
    // INTERRUPT_CORE0_TWAI0_INTR_MAP_REG at +0xc8 (IDF v5.5.4
    // soc/esp32c5/register/soc/interrupt_matrix_reg.h; interrupts.h:68,70 for 50/52).
    pub const TWAI0: usize = 50; pub const TWAI1: usize = 52;
    // PARLIO TX (the modelled direction); RX is source 68 with no modelled device.
    pub const PARLIO: usize = 67;
    pub const SLC0: usize = 69;
    pub const DMA_IN_CH0: usize = 71; pub const DMA_OUT_CH0: usize = 74; pub const GPSPI2: usize = 77;
    pub const AES: usize = 78; pub const SHA: usize = 79; pub const RSA: usize = 80; pub const ECC: usize = 81;
    pub const ECDSA: usize = 82; pub const KM: usize = 83;
    /// ETS_MAX_INTR_SOURCE (interrupts.h:103): the map registers end at KM (+0x14c) and the
    /// status registers begin at +0x150 (interrupt_matrix_reg.h:1593,1612), i.e. 84 sources.
    pub const COUNT: usize = 84;
}

/// The interrupt matrix (`INTMTX`, 0x60010000): 84 peripheral sources, each mapped to one of the
/// 31 CPU interrupt lines, then the three read-only status registers.
pub struct IntMatrix {
    pub map: [u32; src::COUNT],
    /// `INTMTX_CORE0_INT_STATUS_REG_0..2`: the asserted sources, published by
    /// `Peripherals::refresh_lines`, which also uses it as its change-detection baseline.
    pub status: [u32; 4],
    ram: RegRam,
}
impl Default for IntMatrix { fn default() -> Self { Self::new() } }
impl IntMatrix {
    pub fn new() -> Self { IntMatrix { map: [0; src::COUNT], status: [0; 4], ram: RegRam::new() } }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            off if off < src::COUNT as u32 * 4 => self.map[(off / 4) as usize],
            // INTERRUPT_CORE0_INT_STATUS_REG_0..2. The last map register is KM_INTR_MAP at
            // 0x14c, so the source map ends exactly where these begin (src::COUNT * 4 == 0x150;
            // interrupt_matrix_reg.h:1593,1612 in IDF v5.5.4) and without this arm they fall
            // through to register RAM and read zero -- leaving esp-hal's vectored handler
            // unable to tell which source fired, so it never clears the latch and a
            // level-triggered line re-fires forever.
            0x150..=0x158 => self.status[((off - 0x150) / 4) as usize],
            _ => self.ram.read(off),
        }
    }
    /// The status registers are read-only: a write to them lands in register RAM that
    /// `read` shadows.
    pub fn write(&mut self, off: u32, v: u32) {
        // The routed value is the CLIC interrupt ID itself: IDF's `intr_matrix_route`
        // writes `intr_num + RV_EXTERNAL_INT_OFFSET` (16) into the map register (IDF
        // v5.5.4 components/riscv/interrupt_clic.c:17, include/esp_private/
        // interrupt_clic.h:41), masked to 6 bits (`RV_INT_MASK`, components/hal/
        // include/hal/interrupt_clic_ll.h:25,46). External lines 0..31 therefore route
        // as IDs 16..47; 0 (`ETS_INVALID_INUM`, soc/esp32c5/include/soc/soc.h:230) is
        // unrouted, so `refresh_lines` drops IDs below 16.
        match off { off if off < src::COUNT as u32 * 4 => self.map[(off / 4) as usize] = v & 0x3f, _ => self.ram.write(off, v) }
    }
}
impl Device for IntMatrix {
    fn read(&mut self, off: u32) -> u32 { IntMatrix::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { IntMatrix::write(self, off, v); WriteEffect::NONE }
}

/// INTPRI (0x600C5000, reg_base.h:116): on the C5 this block is only the four
/// software-interrupt latches `CPU_INTR_FROM_CPU_0..3` at +0x90..=+0x9c
/// (register/soc/intpri_reg.h:17,29,41,53), each raising its `FROM_CPU` source through the
/// matrix like any peripheral. The C6 clone's PLIC-mirror registers here and at 0x2000_1000
/// do not exist on the C5 (the CLIC replaced them); priority/threshold live in the CLIC
/// (`esp_periph::clic::ClicCore`, configured at 0x2080_0000) and the core's `mintthresh` CSR.
pub struct IntPri {
    /// INTPRI_CPU_INTR_FROM_CPU_0..3
    pub sw_int: u32,
    ram: RegRam,
}
impl Default for IntPri { fn default() -> Self { Self::new() } }
impl IntPri {
    pub fn new() -> Self { IntPri { sw_int: 0, ram: RegRam::new() } }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x90..=0x9c => (self.sw_int >> ((off - 0x90) / 4)) & 1,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x90..=0x9c => { let b = (off - 0x90) / 4; if v & 1 != 0 { self.sw_int |= 1 << b } else { self.sw_int &= !(1 << b) } }
            _ => self.ram.write(off, v),
        }
    }
}
impl Device for IntPri {
    fn read(&mut self, off: u32) -> u32 { IntPri::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { IntPri::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { (self.sw_int & 0xf) as u64 }
}

/// CLINT_M: the core-local software/timer sources. IDs 3 (msip) and 7 (mtip) — ESP32-C5
/// TRM §2.8.2.3 Table 2.8-1 and §2.8.3.1 Table 2.8-4 (the CLIC specification retains the
/// basic IDs). Registers (IDF v5.5.4 soc/esp32c5/include/soc/clint_reg.h:14,22,30,38,58,66):
/// msip +0x0, mtimecmplo/hi +0x4000/+0x4004, mtimectl +0x4010, mtimelo/hi +0xbff8/+0xbffc.
/// Both halves of mtimecmp are R/W and mtimelo/hi are RO in the TRM (Register 2.69/2.70 and
/// 2.74/2.75), where the generated header marks hi RO and lo R/W; the mtimeloadlo/hi pair at
/// +0x4008/+0x400c (TRM Register 2.71/2.72) is absent from the header — a write to either
/// half loads the full counter from the pair. mtimectl resets with MTIME_EN set (TRM
/// Register 2.73; the header's template default 0 is not applied), MTIME_OVF sets when the
/// counter reaches MAX and software clears it by writing 0 (writing 1 has no effect), and
/// MTIME_SAM latches the other half on a read for an atomic 64-bit readback. Both sources
/// are level-type (TRM §2.8.3.2) and gated by the CLIC words for IDs 3/7 — `clicintie[3]`
/// enables msip (§2.8.3.3), the timer pending is `clicintip[7]` and de-asserts by clearing
/// `clicintie[7]` or writing mtimecmp ahead (§2.8.3.4) — so pending here only feeds the
/// CLIC input (`refresh_lines`); arbitration stays in `ClicCore`/`Soc::irqs`.
pub struct ClintM {
    pub msip: bool,
    pub mtime: u64,
    pub cmp: u64,
    load: u64,
    ctl: u32,   // MTIME_SAM (bits 5:4) + MTIME_EN (bit 0), as written; OVF is `ovf`
    ovf: bool,
    samp: [u32; 2],
    samp_ok: [bool; 2],
    ram: RegRam,   // unmodelled offsets below +0x1000 keep the old storage behaviour
}
impl Default for ClintM { fn default() -> Self { Self::new() } }
impl ClintM {
    pub fn new() -> Self { ClintM { msip: false, mtime: 0, cmp: u64::MAX, load: 0, ctl: 1, ovf: false, samp: [0; 2], samp_ok: [false; 2], ram: RegRam::new() } }
    /// Timer pending: the comparator is combinational (`mtime >= mtimecmp`, the standard
    /// CLINT expiry the TRM §2.8.3.4 "exceeds" wording is read as), independent of MTIME_EN.
    pub fn mtip(&self) -> bool { self.mtime >= self.cmp }
    /// Pending bits in CLIC-input positions: msip -> ID 3, mtip -> ID 7.
    pub fn input_bits(&self) -> u64 { (self.msip as u64) << 3 | (self.mtip() as u64) << 7 }
    /// Advance `mtime` by `cycles` CPU cycles (bus cycles; MTIME_HZ == CPU_HZ modelled —
    /// see `MTIME_HZ`). True when the timer pending bit moved. No allocation, and with no
    /// compare armed (`cmp == MAX`) the work is the counter add and two compares.
    pub fn tick(&mut self, cycles: u64) -> bool {
        if self.ctl & 1 == 0 { return false; }
        let was = self.mtip();
        self.mtime = self.mtime.wrapping_add(cycles);
        if self.mtime == u64::MAX { self.ovf = true; }
        was != self.mtip()
    }
    /// CPU cycles until `mtime` reaches `cmp`; `u32::MAX` when the counter is stopped or no
    /// compare is armed. Bounds an idle skip the way a systimer deadline does.
    pub fn cycles_until_cmp(&self) -> u32 {
        if self.ctl & 1 == 0 || self.cmp == u64::MAX { return u32::MAX; }
        self.cmp.saturating_sub(self.mtime).min(u32::MAX as u64) as u32
    }
    pub fn read(&mut self, off: u32) -> u32 {
        let (lo, hi) = (self.mtime as u32, (self.mtime >> 32) as u32);
        let sam = (self.ctl >> 4) & 3;
        match off & !3 {
            0x0000 => self.msip as u32,
            0x4000 => self.cmp as u32,
            0x4004 => (self.cmp >> 32) as u32,
            0x4008 => self.load as u32,
            0x400c => (self.load >> 32) as u32,
            0x4010 => self.ctl | (self.ovf as u32) << 3,
            // MTIME_SAM: mode 1/3 sample the upper half on a MTIMELO read, mode 2/3 sample
            // the lower half on a MTIMEHI read; the sampled half then reads back latched.
            0xbff8 => {
                if sam == 1 || sam == 3 { self.samp[1] = hi; self.samp_ok[1] = true; }
                if (sam == 2 || sam == 3) && self.samp_ok[0] { self.samp[0] } else { lo }
            }
            0xbffc => {
                if sam == 2 || sam == 3 { self.samp[0] = lo; self.samp_ok[0] = true; }
                if (sam == 1 || sam == 3) && self.samp_ok[1] { self.samp[1] } else { hi }
            }
            off if off < 0x1000 => self.ram.read(off),
            _ => 0,
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off & !3 {
            0x0000 => self.msip = v & 1 != 0,
            0x4000 => self.cmp = (self.cmp & !0xffff_ffff) | v as u64,
            0x4004 => self.cmp = (self.cmp & 0xffff_ffff) | ((v as u64) << 32),
            0x4008 => { self.load = (self.load & !0xffff_ffff) | v as u64; self.load_counter(); }
            0x400c => { self.load = (self.load & 0xffff_ffff) | ((v as u64) << 32); self.load_counter(); }
            0x4010 => { self.ctl = v & 0x31; if v & 8 == 0 { self.ovf = false; } }
            0xbff8 | 0xbffc => {}   // RO counter halves (TRM Register 2.74/2.75)
            off if off < 0x1000 => self.ram.write(off, v),
            _ => {}
        }
    }
    fn load_counter(&mut self) {
        self.mtime = self.load;
        self.samp_ok = [false; 2];
        if self.mtime == u64::MAX { self.ovf = true; }
    }
}

/// The L1 cache controller (0x600C8000). The emulator resolves SRAM/flash
/// directly, so a sync writes no data back; what is guest-visible is the register contract:
/// every operation finishes at once, its start bit (R/W/SC) self-clears and its DONE bit
/// reads 1. Offsets are the C5 `cache_reg.h` ones — 4 below the C6 extmem map the clone
/// carried (FREEZE_CTRL +0x28 not +0x2c, LOCK_CTRL +0x84 not +0x88, SYNC_CTRL +0x94 not
/// +0x98, PRELOAD_CTRL +0xd4 not the +0xd8 address reg, AUTOLOAD_CTRL +0x130 not +0x134).
/// Cache writeback is a first-class sync bit here (`SOC_CACHE_WRITEBACK_SUPPORTED`,
/// soc_caps.h:156): WRITEBACK_ENA is SYNC_CTRL bit 2 and WRITEBACK_INVALIDATE_ENA bit 3
/// alongside INVALIDATE/CLEAN (cache_reg.h:480-519, all R/W/SC, mutually exclusive).
/// IDF drives them through `cache_ll_writeback_addr` -> `Cache_WriteBack_Addr`
/// (hal/esp32c5 cache_ll.h:157-160); with no dirty lines to flush, completion is instant.
/// Interrupt blocks (cache_reg.h): ACS_FAIL (+0x164 CTRL check-mode bits 2/4 :1067-1082,
/// +0x168 ENA, +0x16c CLR, +0x170 RAW, +0x174 ST — bits 2/4 :1087-1200) never asserts: no
/// fail-tracer/parity source is modelled, so RAW reads 0 and the RO fail addr/id-attr
/// regs (+0x21c/+0x220/+0x22c/+0x230 :1444-1504) read 0. SYNC_PRELOAD (+0x234 ENA, +0x238
/// CLR, +0x23c RAW, +0x240 ST — bits 2 icache-pld-done / 4 cache-pld-done / 6 sync-done /
/// 9,11,13 *-err :1506-1700) asserts its DONE bits on the instant completions above
/// (ICache2 preload +0xbc -> bit 2, Cache preload +0xd4 -> bit 4, any SYNC_CTRL start ->
/// bit 6); the ERR bits never assert (no sync/preload error source — EXCEPTION +0x244
/// :1702-1730 reads 0). SYNC_RST/PRELLOAD_RST (+0x248/+0x24c) clear their raw bits.
/// Source ETS_CACHE_INTR_SOURCE = 29 (interrupts.h:47). The tag/data debug-object window
/// (+0x258 OBJECT_CTRL / +0x25c WAY / +0x260 ADDR / +0x264 DEBUG_BUS, :1814-1889) is plain
/// storage (all sourced defaults 0 except DEBUG_BUS 612, seeded in `new`).
pub struct Cache { ram: RegRam, raw_acs: u32, raw_sp: u32 }
impl Default for Cache { fn default() -> Self { Self::new() } }
impl Cache {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        // Sourced reset defaults (cache_reg.h `default:` fields): HRO size/blocksize one-hots,
        // SYNC_MAP 63 (:540-552), the debug-bus constant 612 (:1871-1889), DATE (:1897-1908).
        for (off, v) in [(0x010, 1 << 4), (0x014, 1 << 3), (0x018, 1 << 7), (0x01c, 1 << 2), (0x098, 0x3f), (0x264, 612), (0x3fc, 0x0231_2050)] { ram.write(off, v); }
        Cache { ram, raw_acs: 0, raw_sp: 0 }
    }
    fn acs_ena(&self) -> u32 { self.ram.read(0x168) & 0x14 }
    fn sp_ena(&self) -> u32 { self.ram.read(0x234) & 0x2a54 }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x028 => if v & (1 << 16) != 0 { v | (1 << 18) } else { v & !(1 << 18) },   // FREEZE_CTRL: DONE follows ENA (:145-186)
            0x084 => v | (1 << 2),                 // LOCK_CTRL: LOCK_DONE, header default 1 (:404-430)
            0x094 => v | (1 << 4),                 // SYNC_CTRL: SYNC_DONE (:520-528)
            0x0bc | 0x0d4 => v | (1 << 1),         // PRELOAD_CTRL (ICache2 + Cache): PRELOAD_DONE default 1 (:579,641)
            0x108 | 0x130 => v | (1 << 1),         // AUTOLOAD_CTRL (ICache2 + Cache): AUTOLOAD_DONE default 1 (:703,817)
            0x170 => self.raw_acs,                 // ACS_FAIL_INT_RAW (:1124-1141)
            0x174 => self.raw_acs & self.acs_ena(), // ACS_FAIL_INT_ST (:1143-1160)
            0x23c => self.raw_sp,                  // SYNC_PRELOAD_INT_RAW (:1603-1651)
            0x240 => self.raw_sp & self.sp_ena(),  // SYNC_PRELOAD_INT_ST (:1653-1700)
            0x164 | 0x168 | 0x234 => v,            // CTRL / ENA storage (masked on write)
            0x16c | 0x238 | 0x244 | 0x21c | 0x220 | 0x22c | 0x230 => 0, // CLR (WT), EXCEPTION and RO fail-info read 0
            _ => v,
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        // Instant completions raise their SYNC_PRELOAD DONE raw bits (see struct doc).
        match off {
            0x094 if v & 0xf != 0 => self.raw_sp |= 1 << 6,   // SYNC_DONE
            0x0bc if v & 1 != 0 => self.raw_sp |= 1 << 2,     // ICACHE2_PLD_DONE
            0x0d4 if v & 1 != 0 => self.raw_sp |= 1 << 4,     // CACHE_PLD_DONE
            0x248 if v & (1 << 4) != 0 => self.raw_sp &= !((1 << 6) | (1 << 13)), // SYNC_RST resets sync logic
            0x24c => {                                        // PRELOAD_RST resets preload logic
                if v & (1 << 2) != 0 { self.raw_sp &= !((1 << 2) | (1 << 9)); }
                if v & (1 << 4) != 0 { self.raw_sp &= !((1 << 4) | (1 << 11)); }
            }
            0x16c => self.raw_acs &= !(v & 0x14),            // ACS_FAIL_INT_CLR
            0x170 => self.raw_acs &= !(v & 0x14),            // ACS_FAIL_INT_RAW is WTC
            0x238 => self.raw_sp &= !(v & 0x2a54),           // SYNC_PRELOAD_INT_CLR
            0x23c => self.raw_sp &= !(v & 0x2a54),           // SYNC_PRELOAD_INT_RAW is WTC
            0x174 | 0x240 | 0x244 | 0x21c | 0x220 | 0x22c | 0x230 => return, // ST / EXCEPTION / RO fail-info
            _ => {}
        }
        // Start bits are R/W/SC: hardware clears them on completion, and completion is instant.
        let v = match off {
            0x084 => v & !3,                       // LOCK_ENA | UNLOCK_ENA
            0x094 => v & !0xf,                     // INVALIDATE | CLEAN | WRITEBACK | WRITEBACK_INVALIDATE ENA
            0x0bc | 0x0d4 => v & !1,               // PRELOAD_ENA
            0x164 => v & 0x14,                     // ACS_FAIL_CTRL check modes
            0x168 => v & 0x14,                     // ACS_FAIL_INT_ENA
            0x234 => v & 0x2a54,                   // SYNC_PRELOAD_INT_ENA
            _ => v,
        };
        self.ram.write(off, v);
    }
}
impl Device for Cache {
    fn read(&mut self, off: u32) -> u32 { Cache::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Cache::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { u64::from((self.raw_acs & self.acs_ena()) | (self.raw_sp & self.sp_ena()) != 0) }
}

/// Bitscrambler (0x60082000, `reg_base.h:48`): a programmable bitstream transform in the
/// peripheral datapath. Register model from `bitscrambler_reg.h` + `bitscrambler_ll.h`:
/// the instruction and LUT memories are indirect — INST_CFG0 [2:0]=inst idx, [6:3]=word pos
/// selects an INST_CFG1 word (8 instructions x 16 words per direction, matching the LL's
/// `instmem_write/read`); LUT_CFG0 [10:0]=lut idx, [12:11]=lut mode selects a LUT_CFG1 word
/// (2K words; the driver loads with 32-bit mode where idx is the word index). CTRL
/// FIFO_RST bit 8 is WT and never stores; STATE is the reset RO picture (IN_IDLE, TX
/// FIFO_EMPTY). The bitstream *engine* (executing the loaded program on a peripheral
/// stream) is not modelled — see C5-DELTA.md.
pub struct Bitscrambler { ram: RegRam, inst: [[u32; 128]; 2], lut: [[u32; 2048]; 2] }
impl Default for Bitscrambler { fn default() -> Self { Self::new() } }
impl Bitscrambler {
    pub fn new() -> Self {
        let mut b = Bitscrambler { ram: RegRam::new(), inst: [[0; 128]; 2], lut: [[0; 2048]; 2] };
        // Sourced defaults: INST/LUT_CFG1 ports read idx0's word (TX inst 4, RX inst 12,
        // TX lut 20, RX lut 28), CTRL HALT bit 2 = 1, VERSION 36766257 (bitscrambler_reg.h).
        b.inst[0][0] = 4; b.inst[1][0] = 12; b.lut[0][0] = 20; b.lut[1][0] = 28;
        b.ram.write(0x28, 4); b.ram.write(0x2c, 4); b.ram.write(0xfc, 36766257);
        b
    }
    fn inst_idx(&self, dir: usize) -> usize { let cfg = self.ram.read(dir as u32 * 8); ((cfg & 7) * 16 + ((cfg >> 3) & 15)) as usize }
    fn lut_idx(&self, dir: usize) -> usize { (self.ram.read(0x10 + dir as u32 * 8) & 0x7ff) as usize }
}
impl Device for Bitscrambler {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x04 => self.inst[0][self.inst_idx(0)], 0x0c => self.inst[1][self.inst_idx(1)],
            0x14 => self.lut[0][self.lut_idx(0)], 0x1c => self.lut[1][self.lut_idx(1)],
            0x30 => 0x11,   // TX_STATE: IN_IDLE | FIFO_EMPTY (RO defaults)
            0x34 => 0x01,   // RX_STATE: IN_IDLE (FIFO_FULL default 0)
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x04 => self.inst[0][self.inst_idx(0)] = v, 0x0c => self.inst[1][self.inst_idx(1)] = v,
            0x14 => self.lut[0][self.lut_idx(0)] = v, 0x1c => self.lut[1][self.lut_idx(1)] = v,
            0x00 | 0x08 => self.ram.write(off, v & 0x7f),
            0x10 | 0x18 => self.ram.write(off, v & 0x1fff),
            0x20 | 0x24 => self.ram.write(off, v & 0xffff),
            0x28 | 0x2c => self.ram.write(off, v & 0xff),   // FIFO_RST (bit 8) is WT
            0x30 | 0x34 => {}   // STATE is RO; EOF_TRACE_CLR (bit 31) is WT on an idle FIFO
            0xf8 => self.ram.write(off, v & 0x8000_0001),
            0xfc => self.ram.write(off, v & 0x0fff_ffff),
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
}

/// Key manager (0x60087000, `reg_base.h:49`): derives/deploys keys from eFuse or a
/// software init key. Register model from `keymng_reg.h` + `key_mgr_ll.h` following the
/// esp32s31 key-manager pattern: STATIC (+0x18) fields store under cumulative R/W1 LOCK
/// (+0x1c) protection — lock bits 0..4 guard the per-key USE_EFUSE_KEY bits, bit 5 the
/// RND_SWITCH_CYCLE field [9:5], bit 6 USE_SW_INIT_KEY, bit 7/8 the flash/PSRAM key-len
/// bits (names per `keymng_reg.h`); assist/public/sw-init-key memories (+0x100..) are
/// storage and read back. The INT_ENA/CLR register semantics hold as before.
///
/// Engine (synchronous, the `FlashEncrypt` precedent): the IDLE/LOAD/GAIN state
/// machine `esp_key_mgr.c` drives (IDF v5.5.4 `components/esp_security/src/
/// esp_key_mgr.c` — AES deploy :265-348, recover :428-496, ECDH0 :595-678, random
/// :768-844). START bit0 at IDLE enters LOAD (PREP_DONE); CONTINUE bit1 at LOAD
/// computes and enters GAIN (PROC_DONE, RESULT valid — `keymng_reg.h:359-366`),
/// writing the recovery blob to PUBLIC_INFO (+0x140); CONTINUE at GAIN completes
/// the deployment to IDLE (POST_DONE). Deployed keys land in per-purpose slots;
/// KEY_VLD bits follow `keymng_reg.h:372-427` (flash bit2 needs purpose 5 alone
/// or purposes 3+4, the esp_key_mgr first-half exemption at :321-328/:485-491).
/// Modes (CONF `keymng_reg.h:305-322`):
/// - AES (1): `k2_info` (ASSIST_INFO, 64 B) is AES-256-ECB-decrypted with the init
///   key (SW_INIT_KEY mem if STATIC bit10, else the eFuse KM_INIT_KEY block the
///   bus layer seeds via `set_efuse_init_key`), giving `inner||wrap`; the AES key
///   `k2` is `inner` decrypted under `wrap`. The deployed key is PUBLIC_INFO's
///   first 32 B AES-decrypted under `k2`, byte-reversed except for the HMAC
///   purpose — the exact construction of IDF's HAL test generator
///   (`gen_key_manager_test_cases.py:446-464` in v5.5.4; reversed variants for
///   XTS/ECDSA/DS, plain for HMAC).
/// - RANDOM (0): key material is drawn from a modelled RNG (SHA-256 of a
///   per-device counter; deterministic per instance sequence, like the seeded
///   `Rng` block). Silicon draws hardware randomness (`key_manager.rst` Random
///   Deploy Mode) — the *value* is unknowable by construction on both.
/// - ECDH0 (2): PUBLIC_INFO holds `k1_G` as `xLE||yLE` (IDF v6.1
///   `km_ecdh0_verify.h:29-31`, verified against v5.5.4's own test vectors); the
///   KM draws an ephemeral scalar (modelled RNG as above), writes `k2_G` in the
///   same layout to ASSIST_INFO at GAIN, and deploys `x_be(k2 * k1_G)`.
/// - ECDH1 (3): as AES for the `k2` unwrap (k2 scalar read little-endian), then
///   deploys `x_be(k2 * k1_G)` with `k1_G` from PUBLIC_INFO (IDF v6.1
///   `esp_key_mgr.c:803-890`, `gen_key_manager_test_cases.py:149-161,583-593`;
///   the v5.5.4 C5 esp_key_mgr had no ECDH1 API but the hardware mode is in
///   `keymng_reg.h:306-308`). Off-curve points and P-192/384 purposes refuse
///   (RESULT stays 0, nothing deployed).
/// - RECOVER (4): ASSIST_INFO carries the 64 B recovery blob written at deploy
///   GAIN. That blob's *format* is an emulator placeholder (AES-256 under a
///   purpose-bound SHA-256 mask over `key||purpose||0 padding`): silicon binds
///   the key to the per-chip HUK from PUF recovery info (TRM territory, named
///   in `docs/.../key_manager.rst:45,120`), and the HUK generator beside this
///   block is still storage-only, so HUK_VLD stays 0 and esp_key_mgr.c's
///   wrapper — which deploys/recovers the HUK first (`esp_key_mgr.c:252-263`)
///   — still cannot complete a deploy through that API. The KM register
///   sequence itself (what the wrapper drives after the HUK step) is modelled.
/// - EXPORT (5) and reserved modes: no sourced derivation (no esp_key_mgr API,
///   no test generator); RESULT stays 0, nothing is deployed.
pub struct KeyManager { ram: RegRam, raw: u32, state: u32, result: u32, slots: [Option<[u8; 32]>; 16], counter: u64, efuse_init_key: Option<[u8; 32]> }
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
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0x04, 1);            // CLK: REG_CG_FORCE_ON default 1
        ram.write(0x18, 15 << 5);      // STATIC: RND_SWITCH_CYCLE default 15
        ram.write(0xfc, 37781824);     // DATE default
        KeyManager { ram, raw: 0, state: 0, result: 0, slots: [None; 16], counter: 0, efuse_init_key: None }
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
        if has(1) { v |= 1; }
        if has(2) { v |= 2; }
        if has(5) || (has(3) && has(4)) { v |= 4; }
        if has(6) { v |= 8; }
        if has(7) { v |= 16; }
        if has(10) || (has(8) && has(9)) { v |= 32; }
        if has(11) && has(12) { v |= 64; }
        v
    }
    /// Host seam: the eFuse KM_INIT_KEY block (purpose 12) bytes as stored —
    /// espefuse does not reverse this purpose (`esp32c5/fields.py:354`), so the
    /// hardware init key is the storage image. Seeded by `Peripherals::pre_access`
    /// on KEYMNG-block accesses; never guest-readable as a register.
    pub fn set_efuse_init_key(&mut self, key: Option<[u8; 32]>) { self.efuse_init_key = key; }
    /// Deployed flash key for the FE sync: purpose-5 slot (32 B) or the
    /// purpose-3||4 pair (64 B), STATIC FLASH_KEY_LEN (bit 11) preferring the
    /// 256-bit form when both are deployed (`keymng_reg.h:206-213`).
    pub fn flash_key_km(&self) -> Option<Vec<u8>> {
        let pair = match (self.slots[3], self.slots[4]) { (Some(a), Some(b)) => { let mut k = a.to_vec(); k.extend_from_slice(&b); Some(k) }, _ => None };
        if self.ram.read(0x18) & (1 << 11) != 0 && pair.is_some() { return pair; }
        if let Some(k) = self.slots[5] { return Some(k.to_vec()); }
        pair
    }
    /// STATIC USE_EFUSE_KEY bit1 (flash): 0 = KM-deployed key selected
    /// (`keymng_reg.h:159-165`; esp_key_mgr clears it after a deploy).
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
    /// (STATIC bit10) or the seeded eFuse block, then
    /// `k2 = AES_dec(wrap, AES_dec(init, k2_info)[..32])`.
    fn unwrap_k2(&self) -> Option<[u8; 32]> {
        let init: [u8; 32] = if self.ram.read(0x18) & (1 << 10) != 0 {
            self.mem_bytes(0x180, 32).try_into().ok()?
        } else {
            self.efuse_init_key?
        };
        let k2_info = self.mem_bytes(0x100, 64);
        let dec = km_aes256_ecb(&init, &k2_info, true);
        let (inner, wrap): (&[u8], &[u8]) = dec.split_at(32);
        let mut k2 = [0u8; 32];
        k2.copy_from_slice(&km_aes256_ecb(wrap.try_into().ok()?, inner, true));
        Some(k2)
    }
    fn gain_compute(&mut self) -> bool {
        let purpose = self.purpose();
        if purpose == 0 || purpose > 12 { return false; }
        let p256_purpose = matches!(purpose, 2..=10);
        let key: [u8; 32] = match self.kgen_mode() {
            0 => self.modelled_key(purpose as u8, &[]),
            1 => {
                let Some(k2) = self.unwrap_k2() else { return false };
                let enc = self.mem_bytes(0x140, 32);
                let dec = km_aes256_ecb(&k2, &enc, true);
                if purpose == 6 { dec.try_into().unwrap() } else { dec.iter().rev().copied().collect::<Vec<u8>>().try_into().unwrap() }
            }
            2 | 3 => {
                if !p256_purpose { return false; }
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
                    // Export k2_G (xLE||yLE) to ASSIST_INFO at GAIN (esp_key_mgr.c:646-647).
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
        match off {
            0x08 => self.raw, 0x0c => self.raw & self.ena(), 0x14 => 0,
            0x24 => 0,                    // START is WT
            0x28 => self.state,           // STATE: IDLE/LOAD/GAIN (BUSY is transient on silicon)
            0x2c => self.result,          // RESULT, valid at GAIN
            0x30 => self.key_vld(),       // KEY_VLD
            0x34 => 0,                    // HUK_VLD: HUK generation not modelled (see doc)
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x04 => self.ram.write(off, v & 3),
            0x10 => self.ram.write(off, v & 7),
            0x14 => self.raw &= !(v & 7),
            0x18 => {
                let lock = self.ram.read(0x1c);
                let mut prot = lock & 0x1f;
                if lock & 32 != 0 { prot |= 0x3e0; }
                if lock & 64 != 0 { prot |= 1 << 10; }
                if lock & 128 != 0 { prot |= 1 << 11; }
                if lock & 256 != 0 { prot |= 1 << 12; }
                let old = self.ram.read(off);
                self.ram.write(off, (old & prot) | (v & 0x1fff & !prot));
            }
            0x1c => { let old = self.ram.read(off); self.ram.write(off, old | (v & 0x1ff)); }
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
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.ena() != 0) }
}

/// HUK generator (0x600B3000, `reg_base.h:102`): hardware-unique-key generation from the
/// PUF. Register model from `huk_reg.h` + `huk_ll.h`: CONF mode stores, INFO_MEM (+0x100)
/// is storage, INT_ENA/CLR semantics as on the key manager. START/CONTINUE are WT with no
/// engine (BLOCKED, C5-DELTA.md): STATE stays IDLE and STATUS (gen status/risk/update
/// req) stays at its reset 0 — no HUK material is fabricated.
pub struct Huk { ram: RegRam, raw: u32 }
impl Default for Huk { fn default() -> Self { Self::new() } }
impl Huk {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0x04, 1);            // CLK_EN default 1
        ram.write(0xfc, 37765232);     // DATE default
        Huk { ram, raw: 0 }
    }
    fn ena(&self) -> u32 { self.ram.read(0x10) & 7 }
}
impl Device for Huk {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x08 => self.raw, 0x0c => self.raw & self.ena(), 0x14 => 0,
            0x24 | 0x28 | 0x34 => 0,   // START(WT)/STATE(IDLE)/STATUS reset RO picture
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x04 => self.ram.write(off, v & 3),
            0x10 => self.ram.write(off, v & 7),
            0x14 => self.raw &= !(v & 7),
            0x20 => self.ram.write(off, v & 1),
            0xfc => self.ram.write(off, v & 0x0fff_ffff),
            0x08 | 0x0c | 0x24 | 0x28 | 0x34 => {}
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.ena() != 0) }
}

/// ECDSA accelerator (0x6008E000, `reg_base.h:56`). The programming model is fully sourced
/// in-tree (`ecdsa_reg.h` + `ecdsa_ll.h`: CONF work-mode/curve/k/z flags, CLK gate, the
/// four-bit INT block, START stage bits, the SHA sub-block at +0x200 and the
/// MESSAGE/R/S/Z/QAX/QAY parameter memories at +0x280..), so the register block is
/// modelled: CONF/CLK/SHA_MODE store masked, parameter memories are storage and read
/// back (the LL's `ecdsa_ll_write_param`/`read_param` memcpy them). The elliptic-curve
/// *engine* is not modelled (BLOCKED, C5-DELTA.md): START/SHA_START writes are WT and
/// ignored, STATE.BUSY and SHA_BUSY read 0, RESULT reads 0 and no raw interrupt asserts —
/// firmware that waits for PROC_DONE will not complete on this model.
pub struct Ecdsa { ram: RegRam, raw: u32 }
impl Default for Ecdsa { fn default() -> Self { Self::new() } }
impl Ecdsa {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0xfc, 37785984);     // DATE default
        Ecdsa { ram, raw: 0 }
    }
    fn ena(&self) -> u32 { self.ram.read(0x14) & 0xf }
}
impl Device for Ecdsa {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x0c => self.raw, 0x10 => self.raw & self.ena(), 0x18 => 0,
            0x1c | 0x20 | 0x24 | 0x210 | 0x214 | 0x218 => 0,   // START/SHA_START/CONTINUE (WT), STATE, RESULT, SHA_BUSY
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x04 => self.ram.write(off, v & 0x7f),
            0x08 => self.ram.write(off, v & 1),
            0x14 => self.ram.write(off, v & 0xf),
            0x18 => self.raw &= !(v & 0xf),
            0x200 => self.ram.write(off, v & 0xf),
            0xfc => self.ram.write(off, v & 0x0fff_ffff),
            0x0c | 0x10 | 0x1c | 0x20 | 0x24 | 0x210 | 0x214 | 0x218 => {}
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.ena() != 0) }
}

/// Analog comparator (GPIO_EXT +0x58/+0x5c config/filter, +0x1d0..0x1dc interrupt block;
/// `gpio_ext_reg.h`, base `DR_REG_GPIO_EXT_BASE 0x6009_1e00`, reg_base.h:64): unit 0 compares
/// the GPIO9 pad (`ANA_CMPR0_SRC_GPIO`, ana_cmpr_pins.h) against the internal DREF level
/// (0..7 x 0.1 VDDPST) or the GPIO8 pad. Config is XPD_COMP_0 bit 0, MODE_COMP_0 bit 1,
/// DREF_COMP_0 [4:2] (`gpio_ext_reg.h:105-143`); PAD_COMP_FILTER_0 (+0x5c) is
/// ZERO_DET_FILTER_CNT, the zero-cross masking period in IO MUX clock cycles (:145-153):
/// a new level must survive that many APB-domain ticks (the model cadence for IO MUX
/// cycles) before its cross latches — a pulse that returns within the period is rejected
/// and latches nothing, CNT=0 latches at once. The interrupt block is
/// NEG bit 0 / POS bit 1 / ANY bit 2 (`ana_cmpr_ll.h` masks; INT_ENA header default 1 each),
/// INT_ST = raw & ena, INT_CLR write-1 clears raw; source ETS_GPIO_EXT_SOURCE = 32
/// (interrupts.h:50). A latched cross also fires its ETM event (POS0 = 25 / NEG0 = 26,
/// soc_etm_source.h:33-34; `ana_cmpr_ll.h:29` macro), drained by `etm_dispatch`. There is
/// no output-level register in the header: the host seam `set_input` (mirroring
/// `set_touch_input`'s shape, accepted = comparator enabled) drives the compared level,
/// and a sustained low->high cross sets POS|ANY, high->low sets NEG|ANY. The first call
/// only establishes the baseline level, it is not a cross.
pub struct AnaCmpr { ram: RegRam, raw: u32, level: bool, seen: bool, pend_level: bool, pend_left: u32, has_pend: bool, cyc_frac: u32,
    /// Latched crosses awaiting ETM dispatch: [rising (POS0), falling (NEG0)].
    pub etm_fires: [u32; 2] }
impl Default for AnaCmpr { fn default() -> Self { Self::new() } }
impl AnaCmpr {
    pub fn new() -> Self { let mut ram = RegRam::new(); ram.write(0x1d8, 7); AnaCmpr { ram, raw: 0, level: false, seen: false, pend_level: false, pend_left: 0, has_pend: false, cyc_frac: 0, etm_fires: [0; 2] } }
    fn latch(&mut self, high: bool) {
        self.raw |= if high { 0b110 } else { 0b101 };
        self.etm_fires[usize::from(!high)] += 1; // [0]=POS (rising), [1]=NEG (falling)
    }
    /// Host seam: drive the compared pad level. Returns true when the comparator is powered
    /// (XPD_COMP_0 set); a sustained cross while enabled latches the raw bits (after the
    /// ZERO_DET_FILTER_CNT masking period — see the struct doc). While disabled the driven
    /// level becomes the baseline, as before.
    pub fn set_input(&mut self, high: bool) -> bool {
        let enabled = self.ram.read(0x58) & 1 != 0;
        if !enabled {
            self.level = high; self.seen = true; self.has_pend = false;
            return false;
        }
        if !self.seen { self.level = high; self.seen = true; return true; }
        if self.has_pend && high == self.pend_level { return true; } // still pending this direction
        if high == self.level { self.has_pend = false; return true; } // pulse ended inside the period: rejected
        let cnt = self.ram.read(0x5c);
        if cnt == 0 {
            self.latch(high);
            self.level = high; self.has_pend = false;
        } else {
            self.pend_level = high; self.pend_left = cnt; self.has_pend = true;
        }
        true
    }
    /// Advance the filter period by `cycles` CPU cycles (APB ticks = cycles / 3 at the
    /// 240 MHz point, remainder carried). Called once per bus tick round from the SoC
    /// tick paths (`bus::devices` / `Peripherals::tick`), not via `Device::tick`: this
    /// device has two device-set entries (config + interrupt ranges) over one field, so
    /// the dispatch tick would deliver every batch twice. The cross latches when the
    /// period expires with the new level still driven. No-op without a pending cross.
    pub fn step(&mut self, cycles: u64) {
        if !self.has_pend { return; }
        let total = self.cyc_frac as u64 + cycles;
        let ticks = total / 3;
        self.cyc_frac = (total % 3) as u32;
        if ticks >= self.pend_left as u64 {
            let level = self.pend_level;
            self.has_pend = false;
            self.level = level;
            self.latch(level);
        } else {
            self.pend_left -= ticks as u32;
        }
    }
    /// The last confirmed level through the seam (the compared pad's logic state); a
    /// level still inside its filter period does not replace it.
    pub fn level(&self) -> bool { self.level }
    fn ena(&self) -> u32 { self.ram.read(0x1d8) & 7 }
}
impl Device for AnaCmpr {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x1d0 => self.raw, 0x1d4 => self.raw & self.ena(), 0x1dc => 0,
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x58 => self.ram.write(off, v & 0x1f),
            0x1d8 => self.ram.write(off, v & 7),
            0x1dc => self.raw &= !(v & 7),
            0x1d0 | 0x1d4 => {}   // raw is RO/WTC, st is RO; the documented clear path is INT_CLR
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.ena() != 0) }
    // No Device::clock/tick: the filter period steps once per tick round from the SoC
    // tick paths (see `AnaCmpr::step` — two device-set entries share this field).
}

/// The always-on LP system blocks, one device: LP_CLKRST at 0x000 (reset cause, CPU reset),
/// LP_AON at 0x400 (the ten STORE registers, the software-reset bits), LP_WDT at 0x800, LP_TIMER
/// at 0xc00 (the RTC counter both cores read; its alarms interrupt the HP core on source 7 and
/// the LP core through its own LP_INT_* registers). All of it survives a CPU reset.
/// LP_TIMER register offsets and bits: IDF v5.5.4
/// components/soc/esp32c5/register/soc/lp_timer_reg.h (TAR0/1 at +0x00/+0x08 with EN in TARn_HI
/// bit 31, UPDATE +0x10 bit 27, BUF0/1 at +0x14/+0x1c, INT_* at +0x28, LP_INT_* at +0x38; alarm
/// bit 31, overflow bit 30 on both sides), values 48 bits wide.
pub struct LpSys {
    pub ram: RegRam,
    pub reset_cause: u32,
    pub sw_reset: bool,
    /// LP_TIMER: RTC slow-clock ticks since power-on and the value latched by an UPDATE
    pub slow_ticks: u64,
    pub time_latch: u64,
    /// LP_TIMER alarm targets (48-bit) and their enables (TARn_HI bit 31)
    pub tar: [u64; 2],
    pub tar_en: [bool; 2],
    /// LP_TIMER raw interrupt latches: HP side (SOC_WAKEUP bit 31, OVERFLOW bit 30) and LP side
    /// (MAIN_TIMER_LP bit 31, OVERFLOW bit 30), each cleared through its own INT_CLR.
    pub lp_timer_hp_raw: u32,
    pub lp_raw: u32,
}
impl Default for LpSys { fn default() -> Self { Self::new() } }
impl LpSys {
    pub const CLKRST: u32 = 0x000; pub const AON: u32 = 0x400; pub const WDT: u32 = 0x800; pub const TIMER: u32 = 0xc00;
    pub fn new() -> Self { LpSys { ram: RegRam::new(), reset_cause: RST_POWERON, sw_reset: false, slow_ticks: 0, time_latch: 0, tar: [0; 2], tar_en: [false; 2], lp_timer_hp_raw: 0, lp_raw: 0 } }
    fn request_reset(&mut self, cause: u32) { self.reset_cause = cause; self.sw_reset = true; }
    /// LP_TIMER LP_INT_ST: raw bits enabled in LP_INT_ENA (stored at +0xc40).
    pub fn lp_timer_st(&self) -> u32 { self.lp_raw & self.ram.read(0xc40) }
    /// LP_TIMER INT_ST (HP side) nonzero: enables stored at +0xc30.
    pub fn lp_timer_hp_pending(&self) -> bool { self.lp_timer_hp_raw & self.ram.read(0xc30) != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x010 => (self.ram.read(off) & !0x1f) | (self.reset_cause & 0x1f),   // LP_CLKRST_RESET_CAUSE
            0xc00 => self.tar[0] as u32, 0xc04 => ((self.tar[0] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[0]) << 31),   // TAR0
            0xc08 => self.tar[1] as u32, 0xc0c => ((self.tar[1] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[1]) << 31),   // TAR1
            0xc14 => self.time_latch as u32, 0xc18 => (self.time_latch >> 32) as u32,   // LP_TIMER_MAIN_BUF0
            0xc1c => self.time_latch as u32, 0xc20 => (self.time_latch >> 32) as u32,   // LP_TIMER_MAIN_BUF1 (same latch)
            0xc10 => self.ram.read(off) & !(1 << 27),                                   // MAIN_TIMER_UPDATE (bit 27) self-clears
            0xc28 => self.lp_timer_hp_raw, 0xc2c => self.lp_timer_hp_raw & self.ram.read(0xc30),   // INT_RAW / INT_ST
            0xc38 => self.lp_raw, 0xc3c => self.lp_timer_st(),                          // LP_INT_RAW / LP_INT_ST
            0xc34 | 0xc44 => 0,                                                         // INT_CLR / LP_INT_CLR are write-only
            0x3fc | 0x7fc | 0xbfc | 0xffc => 0x2207_0400,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x434 => { if v & (1 << 31) != 0 { self.request_reset(RST_SW_SYS); } self.ram.write(off, v & !(1 << 31)); }   // LP_AON_SYS_CFG.HPSYS_SW_RESET
            0x438 => { if v & (1 << 28) != 0 { self.request_reset(RST_SW_CPU); } self.ram.write(off, v & !(1 << 28)); }   // LP_AON_CPUCORE0_CFG.CPU_CORE0_SW_RESET
            0xc00 => self.tar[0] = (self.tar[0] & !0xffff_ffff) | v as u64,
            0xc08 => self.tar[1] = (self.tar[1] & !0xffff_ffff) | v as u64,
            0xc04 => { self.tar[0] = (self.tar[0] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[0] = v & (1 << 31) != 0; }
            0xc0c => { self.tar[1] = (self.tar[1] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[1] = v & (1 << 31) != 0; }
            0xc10 => { if v & (1 << 27) != 0 { self.time_latch = self.slow_ticks; } self.ram.write(off, v); } // MAIN_TIMER_UPDATE is bit 27 (lp_timer_reg.h:80-86; bit 28 is REGDMA_WORK)
            0xc34 => self.lp_timer_hp_raw &= !v,
            0xc44 => self.lp_raw &= !v,
            0xc28 | 0xc38 => {}   // raw latches are hardware-set; INT_CLR clears them
            _ => self.ram.write(off, v),
        }
    }
    fn tick(&mut self, ticks: u64) {
        const MASK48: u64 = (1 << 48) - 1;
        let prev = self.slow_ticks;
        self.slow_ticks += ticks;
        // An alarm fires when the (48-bit) counter crosses its target in this tick. Tick deltas
        // delivered here are one slow tick at a time in practice, but the crossing test is
        // written for any delta: the target is ahead of the previous value by 1..=delta.
        let delta = ticks & MASK48;
        for i in 0..2 {
            if self.tar_en[i] {
                let ahead = (self.tar[i] & MASK48).wrapping_sub(prev & MASK48) & MASK48;
                if ahead != 0 && ahead <= delta { self.lp_timer_hp_raw |= 1 << 31; self.lp_raw |= 1 << 31; }
            }
        }
        if self.slow_ticks >> 48 != prev >> 48 { self.lp_timer_hp_raw |= 1 << 30; self.lp_raw |= 1 << 30; }
    }
}
impl Device for LpSys {
    fn read(&mut self, off: u32) -> u32 { LpSys::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { LpSys::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { u64::from(self.lp_timer_hp_pending()) }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::RtcSlow) }
    fn tick(&mut self, ticks: u64) { LpSys::tick(self, ticks) }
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

/// The PMU (`0x600B0000`, offsets in `pmu_reg.h`): only the pieces the LP core lives by are
/// modelled — both interrupt sets, the LP CPU power registers and the HP<->LP trigger register
/// (offset +0x188, HP_TRIGGER_LP bit 31 / LP_TRIGGER_HP bit 30, both write-only pulses).
/// HP side (+0x160 INT_RAW, +0x164 ST, +0x168 ENA, +0x16c CLR; pmu_reg.h:2662,2702,
/// 2742,2782 — 4 bytes above the C6's): SW bit 29 is what an LP
/// trigger raises; LP side (+0x170, bit 31 HP_SW_TRIGGER, pmu_reg.h:2822) is what an HP trigger raises and
/// also wakes a sleeping LP core when enabled in LP_CPU_PWR1.wakeup_en (+0x184, pmu_reg.h:3246, bit 0 = HP
/// CPU, bit 4 = LP timer, matching `LP_CORE_LL_WAKEUP_SOURCE_*` in hal/lp_core_ll.h).
/// LP_CPU_PWR0 (+0x180, pmu_reg.h:3178): slp_stall_en bit 29 and slp_reset_en bit 30 gate the sleep_req
/// (PWR1 bit 31) behaviour; bits 0/1 are the RO WAITI_RDY / STALL_RDY status the bus pump
/// maintains. Everything else (power-mode tables the sleep code writes) is register RAM.
/// IDF v5.5.4 components/soc/esp32c5/register/soc/pmu_reg.h.
pub struct Pmu {
    ram: RegRam,
    pub hp_int_raw: u32,
    pub lp_int_raw: u32,
    hp_int_ena: u32,
    lp_int_ena: u32,
    lp_pwr0: u32,
    /// LP_CPU_PWR1.wakeup_en bits 15:0
    pub lp_wakeup_en: u32,
    /// PWR1.sleep_req written: the bus pump puts the LP core to sleep if it is stalled-enabled
    pub sleep_req: bool,
    /// HP_LP_CPU_COMM pulses written, consumed by the bus (`periph_write`)
    pub hp_trigger: bool,
    pub lp_trigger: bool,
    /// LP core state for the RO PWR0 status bits, maintained by the bus pump
    pub lp_waiti: bool,
    pub lp_stall: bool,
}
impl Default for Pmu { fn default() -> Self { Self::new() } }
impl Pmu {
    pub fn new() -> Self { Pmu { ram: RegRam::new(), hp_int_raw: 0, lp_int_raw: 0, hp_int_ena: 0, lp_int_ena: 0, lp_pwr0: 0, lp_wakeup_en: 0, sleep_req: false, hp_trigger: false, lp_trigger: false, lp_waiti: false, lp_stall: false } }
    /// PMU_LP_INT_ST: LP-side raw bits enabled in INT_ENA.
    pub fn lp_st(&self) -> u32 { self.lp_int_raw & self.lp_int_ena }
    pub fn slp_stall_en(&self) -> bool { self.lp_pwr0 & (1 << 29) != 0 }
    pub fn slp_reset_en(&self) -> bool { self.lp_pwr0 & (1 << 30) != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x160 => self.hp_int_raw, 0x164 => self.hp_int_raw & self.hp_int_ena, 0x168 => self.hp_int_ena,
            0x16c | 0x17c | 0x188 => 0,   // INT_CLRs and the trigger register are write-only
            0x170 => self.lp_int_raw, 0x174 => self.lp_st(), 0x178 => self.lp_int_ena,
            0x180 => (self.lp_pwr0 & !3) | u32::from(self.lp_waiti) | u32::from(self.lp_stall) << 1,
            0x184 => self.lp_wakeup_en,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x168 => self.hp_int_ena = v & 0xf800_0000,
            0x16c => self.hp_int_raw &= !v,
            0x178 => self.lp_int_ena = v & 0xfff0_0000,
            0x17c => self.lp_int_raw &= !v,
            0x160 | 0x170 => {}   // INT_RAW latches are hardware-set; INT_CLR clears them
            0x180 => self.lp_pwr0 = v,
            0x184 => { self.lp_wakeup_en = v & 0xffff; if v & (1 << 31) != 0 { self.sleep_req = true; } }
            0x188 => { if v & (1 << 31) != 0 { self.hp_trigger = true; }
                       if v & (1 << 30) != 0 { self.lp_trigger = true; } }
            _ => self.ram.write(off, v),
        }
    }
}
impl Device for Pmu {
    fn read(&mut self, off: u32) -> u32 { Pmu::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Pmu::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { u64::from(self.hp_int_raw & self.hp_int_ena != 0) }
}

/// The LP UART (`0x600B1400`): a transmit-only model. FIFO writes leave straight for the
/// console (the TX FIFO never fills, so `lp_core_uart_tx_chars` always accepts the byte and
/// STATUS reports empty with the idle pin levels), TX_DONE latches on every write like the
/// instant-drain hardware path the polling drivers wait on, and the INT_* registers follow the
/// usual raw/st/ena/clr shape (INT_ENA stored at +0x0c). Receive is empty (reads 0): no host
/// input is routed here, so LP-UART RX wakeup is not modelled. Offsets: IDF v5.5.4
/// components/soc/esp32c5/register/soc/lp_uart_struct.h (FIFO +0x00, INT_RAW +0x04, STATUS
/// +0x1c with ctsn/rxd/dtrn/rtsn/txd idle-high and txfifo_cnt at [23:19]).
pub struct LpUart {
    ram: RegRam,
    pub tx_out: Vec<u8>,
    raw: u32,
}
impl Default for LpUart { fn default() -> Self { Self::new() } }
impl LpUart {
    pub fn new() -> Self { LpUart { ram: RegRam::new(), tx_out: Vec::new(), raw: 0 } }
    fn int_raw(&self) -> u32 { self.raw | (1 << 1) }   // TXFIFO_EMPTY: the FIFO is always empty
    /// LP_UART INT_ST, for the LPPERI interrupt-source bit.
    pub fn int_st(&self) -> u32 { self.int_raw() & self.ram.read(0x0c) }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x00 => 0,   // RX FIFO empty
            0x04 => self.int_raw(), 0x08 => self.int_st(),
            0x10 => 0,
            0x1c => 0xe000_c000,   // STATUS: txfifo_cnt 0, idle levels
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => { self.tx_out.push(v as u8); self.raw |= 1 << 14; }   // FIFO byte, TX_DONE
            0x10 => self.raw &= !v,
            _ => self.ram.write(off, v),
        }
    }
}
impl Device for LpUart {
    fn read(&mut self, off: u32) -> u32 { LpUart::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { LpUart::write(self, off, v); WriteEffect::NONE }
}

/// LPPERI (`0x600B2800`, device offsets here are after the mount delta): register RAM for the
/// clock/reset enables and the CPU debug gate, plus `interrupt_source` at +0x20 — the six RO
/// bits the LP core's single-vector handler dispatches on (bit 0 LP IO, 1 LP I2C, 2 LP UART,
/// 3 LP timer, 4 modem, 5 PMU). `Peripherals::pre_access` refreshes it from the LP interrupt
/// enables before every read, so it is always the current raw&ena union. Bits 0, 1 and 4 have
/// no modelled source yet and read 0. IDF v5.5.4
/// components/soc/esp32c5/register/soc/lpperi_struct.h (interrupt_source "BIT5~BIT0:
/// pmu_lp_int, modem_lp_int, lp_timer_lp_int, lp_uart_int, lp_i2c_int, lp_io_int").
pub struct LpPeri {
    ram: RegRam,
    pub int_source: u32,
}
impl Default for LpPeri { fn default() -> Self { Self::new() } }
impl LpPeri {
    pub fn new() -> Self { LpPeri { ram: RegRam::new(), int_source: 0 } }
    pub fn read(&self, off: u32) -> u32 { match off { 0x20 => self.int_source, _ => self.ram.read(off) } }
    pub fn write(&mut self, off: u32, v: u32) { self.ram.write(off, v); }
}
impl Device for LpPeri {
    fn read(&mut self, off: u32) -> u32 { LpPeri::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { LpPeri::write(self, off, v); WriteEffect::NONE }
}

/// The C5's SPI flash controller is the shared `SpiMem` plus a few status registers of its own:
/// the ROM's `SPI_init` (esp32c5_rev0_rom.elf 0x40027b00) polls bit31 of
/// `SPI_SMEM_AXI_ADDR_CTRL` (+0x178, spi_mem_c_reg.h:2205) — ALL_AXI_TRANS_AFIFO_EMPTY,
/// header default 1 with the five AFIFO-empty bits at [30:26] (:2208-2256) — before
/// touching the flash. (The C6 clone this was copied from reads these bits at +0x170;
/// on the C5 +0x170 is SPI_MEM_AXI_ERR_ADDR, default 0, :2161.)
pub struct SpiMemC5(pub SpiMem);
impl Device for SpiMemC5 {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x178 => 0xfc00_0000,                  // ALL_AXI_TRANS_AFIFO_EMPTY and every AFIFO empty/idle bit
            _ => Device::read(&mut self.0, off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Device::write(&mut self.0, off, v) }
    fn debug(&mut self, on: bool) { Device::debug(&mut self.0, on) }
}

/// The analog I2C master (regi2c): two hosts, each a CTRL word — [7:0] slave block, [15:8]
/// register, [23:16] data, [24] write, [25] busy — through which the ROM, IDF and the PHY blob
/// reach the PLL, bias, ADC and RF trim registers. Written values read back per (block,
/// register), like the S3 model. Three things the blobs poll for must come back set:
/// `ANA_CONF0.BBPLL_CAL_DONE`; the RF block's (0x63) status bits — its registers read as
/// 0xff until written, which is what the PHY's calibration loops wait for; and the RF PLL
/// charge-pump calibration done: libphy's `rfpll_chgp_cal` pulses block 0x62 register 15
/// bit 5 (after clearing bits 6/5) through the ROM write-mask helper and polls register 14
/// bit 7 for done (100 x 20 us, then `chgp_cal no done`). The start write completes
/// synchronously here (the ModemBb pattern): register 14 reads back with bit 7 set, its
/// result bits 4:0 as stored (0, the value the timeout path used).
pub struct AnaMst { ram: RegRam, pub ana: esp_periph::Regi2c, chgp_done: bool }
impl Default for AnaMst { fn default() -> Self { Self::new() } }
impl AnaMst {
    pub fn new() -> Self { AnaMst { ram: RegRam::new(), ana: Default::default(), chgp_done: false } }
    fn ctrl_read(&self, off: u32) -> u32 {
        let c = self.ram.read(off);
        // the RF block (0x63): register 0 is the sigma-delta modulator status the PHY's
        // `wait_i2c_sdm_stable` polls for 0x5b; the other status registers read all-ones
        let v = self.ana.read(0, c, |key| match key { 0x0063 => &0x5b, k if k & 0xff == 0x63 => &0xff, _ => &0 });
        if self.chgp_done && c & 0xffff == 0x0e62 { v | (0x80 << 16) } else { v }
    }
}
impl Device for AnaMst {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 | 0x04 => self.ctrl_read(off),
            0x18 => self.ram.read(off) | (1 << 24),
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off == 0x00 || off == 0x04 {
            self.ana.write(0, v);
            // block 0x62 register 15 bit 5 is the chgp_cal start (see the struct docs)
            if v & (1 << 24) != 0 && v & 0xffff == 0x0f62 { self.chgp_done = v & (0x20 << 16) != 0; }
        }
        self.ram.write(off, v);
        WriteEffect::NONE
    }
}

#[cfg(test)]
mod ana_mst_chgp_cal_tests {
    use super::*;

    /// The ROM's regi2c helpers (`esp_rom_hp_regi2c_esp32c5.c` in IDF 5.5.4) drive this
    /// block with CTRL words: a read is a bare `(reg << 8) | block` write, the byte comes
    /// back in [23:16]; a masked write is read-modify-write with bit 24 set. Replay
    /// `rfpll_chgp_cal`'s sequence (as disassembled on the C6, docs/evidence/c6-radio-cca;
    /// the S31 model implements the same done bit from IDF v6.1 headers): block 0x62,
    /// register 15 bits 6/5 <- 0, bit 5 <- 1 (start), then poll register 14 bit 7.
    /// Before the start write the done bit reads 0; after it, 1 — synchronously, with
    /// the result bits 4:0 reading as stored (0), as on the old timeout path.
    #[test]
    fn chgp_cal_done_follows_the_register15_start_write() {
        let mut a = AnaMst::new();
        let rd = |a: &mut AnaMst, key: u32| { a.write(0, key); (a.read(0) >> 16) as u8 };
        let wr_mask = |a: &mut AnaMst, key: u32, bit: u32, val: bool| {
            let cur = rd(a, key);
            let byte = if val { cur | (1 << bit) } else { cur & !(1 << bit) };
            a.write(0, (1 << 24) | ((byte as u32) << 16) | key);
        };
        assert_eq!(rd(&mut a, 0x0e62) & 0x80, 0);
        wr_mask(&mut a, 0x0f62, 6, false);
        wr_mask(&mut a, 0x0f62, 5, false);
        assert_eq!(rd(&mut a, 0x0e62) & 0x80, 0);   // cleared, not started yet
        wr_mask(&mut a, 0x0f62, 5, true);          // start
        let status = rd(&mut a, 0x0e62);
        assert_eq!(status & 0x80, 0x80);           // done, first poll
        assert_eq!(status & 0x1f, 0);              // result field, as stored
        wr_mask(&mut a, 0x0f62, 5, false);
        assert_eq!(rd(&mut a, 0x0e62) & 0x80, 0);   // a later clear disarms it again
    }
}

/// ASSIST_DEBUG: the ROM enables PC recording at boot and, after a reset, prints the last
/// recorded PC as `Saved PC` — the instruction after the store that requested the reset.
pub struct AssistDebug { pub saved_pc: u32, ram: RegRam }
impl Default for AssistDebug { fn default() -> Self { Self::new() } }
impl AssistDebug {
    pub fn new() -> Self { AssistDebug { saved_pc: 0, ram: RegRam::new() } }
}
impl Device for AssistDebug {
    fn read(&mut self, off: u32) -> u32 { match off { 0x48 => self.saved_pc, _ => self.ram.read(off) } }   // CORE_0_RCD_PDEBUGPC
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { self.ram.write(off, v); WriteEffect::NONE }
}

pub use esp_periph::rmt_compact::RmtCompact as RmtC5;

/// The C5's GDMA: three channels in the AHB-GDMA v2 layout (`AhbLayout::C5`: LINK_ADDR +
/// low LINK control bits, `soc_caps.h:193`), descriptors in SRAM.
pub use esp_periph::gdma::GdmaAhb as GdmaC5;

/// PCR: peripheral clock and reset control. Configuration reads back; the hardware-fixed clock
/// tree fields read their C5 silicon values at the 240 MHz point, because the clock code derives
/// the current CPU frequency from them and asserts on a divider it cannot explain. Field layout
/// is the C5 `pcr_reg.h` (IDF v5.5.4): `SYSCLK_CONF` +0x110 (HS_DIV_NUM [15:8] default 2,
/// SOC_CLK_SEL [17:16], CLK_XTAL_FREQ [30:24] :1901-1944), `CPU_WAITI_CONF` +0x114
/// (WAIT_MODE_FORCE_ON bit 3 default 1 :1950-1965), `CPU_FREQ_CONF` +0x118 (CPU_DIV_NUM = div−1),
/// `AHB_FREQ_CONF` +0x11c (AHB_DIV_NUM [7:0] = div−1 :1984-1998), `APB_FREQ_CONF` +0x120,
/// `SYSCLK_FREQ_QUERY_0` +0x124 (FOSC_FREQ [7:0], PLL_FREQ [17:8] :2022-2041).
pub struct Pcr { ram: RegRam }
impl Default for Pcr { fn default() -> Self { Self::new() } }
impl Pcr {
    pub fn new() -> Self {
        let mut p = Pcr { ram: RegRam::new() };
        // AHB_FREQ_CONF seeded for the 240 MHz point: rtc_clk_cpu_freq_to_pll_240_mhz sets
        // ahb_divider 6 (f_ahb 40 MHz, rtc_clk.c:215-223), encoded div−1 = 5 (clk_tree_ll.h
        // clk_ll_ahb_set_divider). The clone's 0x300 was the C6 field layout.
        p.ram.write(0x11c, 5);
        // PLL_DIV_CLK_EN +0x128: PLL_{240,160,120,80,60,48,40,20,12}M_CLK_EN bits 0..8 each
        // default 1 (pcr_reg.h:2045,2053,2061,2069,2077,2085,2093,2101,2109), so 0x1ff.
        p.ram.write(0x128, 0x1ff);
        p
    }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            // CLK_XTAL_FREQ updates from EFUSE_XTAL_48M_SEL (hal/esp32c5 clk_tree_ll.h:216):
            // the C5's XTAL is the 48 MHz part (clk_tree_defs.h:143 SOC_XTAL_FREQ_48M=48,
            // soc_caps.h:94 SOC_XTAL_SUPPORT_48M), and `efuse_c5` seeds that bit (below).
            // HS_DIV_NUM is HRO (pcr_reg.h:1913, default 2): hardware reports the SPLL
            // divider-1 of the selected root — SOC_CLK_SEL 3 (PLL_F240M, SPLL/2,
            // clk_tree_defs.h:89) reads 1, sel 2 (PLL_F160M, SPLL/3, :87) reads 2, and the
            // low-speed sels 0/1 (XTAL/RC_FAST, clk_ll_cpu_set_src clk_tree_ll.h:314-331)
            // keep the header default 2. SOC_CLK_SEL itself is the guest's write, preserved.
            0x110 => (v & 0x00ff_0000) | 48 << 24 | (match (v >> 16) & 3 { 3 => 1, _ => 2 }) << 8,
            0x114 => v | 1 << 3,                                  // CPU_WAITI_CONF: WAIT_MODE_FORCE_ON default 1
            // SYSCLK_FREQ_QUERY_0: SPLL is fixed 480 MHz (clk_tree_defs.h:90). FOSC 20 is
            // kept: the header's template default 8 (pcr_reg.h:2026) contradicts FOSC being
            // RC_FAST at 17.5 MHz (clk_tree_defs.h:16,44-45; rtc_clk.c:195 ticks_per_us(20)
            // at the RC_FAST point), and its sibling PLL_FREQ default 96 (:2033) is stale
            // against the fixed 480 — see C5-DELTA.md.
            0x124 => 480 << 8 | 20,
            // *_READY bits (RO, default 1, "query after reset"): the mask ROM's
            // uart_hal_init_reset polls UART0_READY bit 2 after its reset pulse, so a plain
            // RegRam readback hangs boot there; every peripheral conf block has the same
            // shape (pcr_reg.h UART0:32, UART1:120, MSPI bit3:215, TWAI0:340, TWAI1:387,
            // UHCI:434, LEDC:541, TG0:608-628, TG1:692-706, SYSTIMER:776, I2S:823,830,
            // USB:1106, INTMTX:1132, PCNT:1158, ETM:1184, PWM:1210, PARL:1265, SPI2:1452,
            // AES:1508, SHA:1534, RSA:1560, ECC:1612, DS:1664, HMAC:1690, ECDSA:1716,
            // KM:2457, TCM_MEM_MONITOR:2502, PSRAM_MEM_MONITOR:2528), always ready here
            // because peripheral resets complete synchronously in this model.
            0x18 => v | 1 << 3,                                   // MSPI_READY bit 3
            0x54 | 0x60 => v | 0b1_1100,                          // TGn WDT/TIMER0/TIMER1 READY bits 2,3,4
            0x74 => v | 0b1100,                                   // I2S RX/TX READY bits 2,3
            0x00 | 0x0c | 0x28 | 0x30 | 0x38 | 0x48 | 0x6c | 0x94 | 0x98 | 0x9c | 0xa0 | 0xa4 | 0xac | 0xc4 | 0xcc | 0xd0 | 0xd4 | 0xdc | 0xe4 | 0xe8 | 0xec | 0x164 | 0x16c | 0x170 => v | 1 << 2,
            0xffc => 0x2207_0400,
            _ => v,
        }
    }
}
impl Device for Pcr {
    fn read(&mut self, off: u32) -> u32 { Pcr::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        // BUS_CLK_UPDATE +0x144 bit 0 (R/W/WTC, pcr_reg.h:2306): written 1 to apply the
        // pending SOC_CLK_SEL/CPU/AHB divider writes, then automatically cleared by
        // hardware; clk_ll_bus_update (clk_tree_ll.h:303-307) polls it until 0, so the
        // applied update reads back cleared (this model's updates are instantaneous).
        self.ram.write(off, if off == 0x144 { v & !1 } else { v });
        // IDF v5.5.5 soc/esp32c5/register/soc/pcr_reg.h:1322-1336: ECC_CONF 0xd8, ECC_RST_EN bit 1.
        if off == 0xd8 && v & 2 != 0 { WriteEffect::PERIPH_RESET } else { WriteEffect::NONE }
    }
}

/// LPPERI + 0x8 is the hardware RNG (`WDEV_RND_REG` on this chip). The model is the shared
/// xorshift32 in `esp_periph::rng`; re-exported here so `esp32c5::periph::Rng` keeps working.
pub use esp_periph::Rng;

/// Seed the efuse block: package 1, block revision v0.3, embedded flash present, in the
/// C5-native RD_MAC_SYS2 word. Per IDF v5.5.4 `soc/esp32c5/register/soc/efuse_reg.h`,
/// RD_MAC_SYS2 (`:836`, DR_REG_EFUSE_BASE + 0x4C) holds WAFER_VERSION_MINOR [3:0] (`_S` 0,
/// `:843`), WAFER_VERSION_MAJOR [5:4] (`_S` 4, `:850`), BLK_VERSION_MINOR [10:8] (`_S` 8,
/// `:871`), BLK_VERSION_MAJOR [12:11] (`_S` 11, `:878`), FLASH_CAP [15:13] (`_S` 13, `:885`),
/// FLASH_VENDOR [18:16] (`_S` 16, `:892`) and PKG_VERSION [28:26] (`_S` 26, `:920`). The
/// bootloader prints the wafer and block revisions on every boot and refuses an app whose
/// `min_chip_rev` is above the wafer version, so packing this word in the C6 layout at
/// +0x50/+0x54 (the previous seeding, which landed in RD_MAC_SYS3 trim fields and
/// RD_REPEAT_DATA0 on this chip) left the real word at zero and stock REV_MIN_100 images
/// read wafer v0.0 (evidence: `docs/evidence/c5h2-thread-zigbee-boot/README.md`
/// divergence 4).
pub fn efuse_c5(mac: [u8; 6], rev_major: u32, rev_minor: u32, pkg: u32, blk_major: u32, blk_minor: u32) -> Efuse {
    let mut e = Efuse::new(mac);
    // C5 efuse layout (efuse_reg.h): STATUS at guest +0x1d4, CMD at +0x1d8;
    // this mount's delta maps them to ram 0x1d4/0x1d8. Tell the shared model
    // where CMD lives (else its S3-layout intercept at ram 0x1d4 shadows
    // STATUS) and seed STATUS.STATE=IDLE (1) as silicon reads at rest:
    // pmu_sleep_finish spins on it after every light sleep (pmu_sleep.c:415).
    e.cmd_off = 0x1d8;
    e.ram.write(0x1d4, 1);
    e.write(0x48, (mac[0] as u32) << 8 | mac[1] as u32 | 0xfffe << 16);       // BLK1 word 1: MAC high, MAC_EXT ff:fe
    e.write(0x4c, (rev_minor & 0xf) | (rev_major & 3) << 4 | (blk_minor & 7) << 8 | (blk_major & 3) << 11 | 1 << 13 | 1 << 16 | (pkg & 7) << 26); // RD_MAC_SYS2: FLASH_CAP = 1 (4 MB), FLASH_VENDOR = 1
    e.write(0x6c, 0);                                                          // (the S3 layout's BLK_VERSION_MAJOR lives elsewhere here)
    // EFUSE_XTAL_48M_SEL (efuse_reg.h:750-761): RD_REPEAT_DATA4 (+0x40, :740) bits [11:9]=001
    // — an odd bit count selects the 48 MHz XTAL (:750-756; field BLK0 bit 169, 3 bits,
    // esp_efuse_table.c:678-680), matching the 48 in PCR CLK_XTAL_FREQ (clk_tree_ll.h:216).
    e.write(0x40, e.ram.read(0x40) | 1 << 9);
    e
}

/// The HW-RNG seed for a node with this MAC (see `Peripherals::new`): folded so distinct MACs
/// diverge, and never zero (xorshift's fixed point).
pub(crate) fn mac_rng_seed(mac: [u8; 6]) -> u32 {
    let s = mac.iter().fold(esp_periph::rng::DEFAULT_SEED, |acc, &b| (acc ^ b as u32).wrapping_mul(0x0100_0193));
    if s == 0 { esp_periph::rng::DEFAULT_SEED } else { s }
}

/// One CAN FD controller: the shared `TwaiFd` register model behind the C5 PCR
/// clock gates (the S31 `TwaiS31` pattern, C5 words). IDF v5.5.4
/// `soc/esp32c5/register/soc/pcr_reg.h`: TWAI0_CONF at PCR+0x28 (:325-346:
/// CLK_EN bit 0, RST_EN bit 1, READY bit 2 RO) and TWAI0_FUNC_CLK_CONF at
/// PCR+0x2c (:351-367: FUNC_CLK_SEL bit 20, FUNC_CLK_EN bit 22); TWAI1_CONF/
/// FUNC at +0x30/+0x34 (:372-414). The driver sequence
/// (esp_driver_twai/esp_twai_onchip.c _twai_rcc_clock_ctrl/_sel ->
/// hal/esp32c5/include/hal/twaifd_ll.h:77-127) sets the source, enables the
/// bus clock, pulses RST_EN, then enables the function clock and polls
/// READY; PCR storage owns the words (its read forces READY=1, periph.rs
/// Pcr::read), and `Peripherals` syncs them into this wrapper on PCR writes
/// and on TWAI-block accesses (`sync_twai_clock`). Deferred seams inherited
/// from the shared model: the timestamp-timer block is plain storage (its
/// overflow interrupt, sources 51/53, never fires) and transmissions
/// complete instantly (no bus timing/ACK arbitration). The function-clock
/// source selection (XTAL vs PLL_F80M) is storage only, as on the other
/// chips' non-controller PCR words.
pub struct TwaiC5 {
    pub fd: esp_periph::TwaiFd,
    conf: u32,
    func: u32,
}

impl Default for TwaiC5 {
    fn default() -> Self {
        Self { fd: esp_periph::TwaiFd::new(), conf: 0, func: 0 }
    }
}

impl TwaiC5 {
    /// Both gates the driver enables: PCR_TWAI*_CLK_EN (conf bit 0) and
    /// PCR_TWAI*_FUNC_CLK_EN (func bit 22).
    pub fn clock_on(&self) -> bool {
        self.conf & 1 != 0 && self.func & (1 << 22) != 0
    }

    /// Snapshot the PCR words (called on PCR writes and TWAI accesses): a
    /// held RST_EN (conf bit 1) resets the controller, as the driver's
    /// reset pulse expects (`twaifd_ll_reset_register`, twaifd_ll.h:87-91).
    pub fn sync_clock(&mut self, conf: u32, func: u32) {
        if conf & 2 != 0 {
            self.fd = esp_periph::TwaiFd::new();
        }
        self.conf = conf;
        self.func = func;
    }

    pub fn irq(&self) -> bool {
        self.clock_on() && Device::irq_sources(&self.fd) != 0
    }
}

impl Device for TwaiC5 {
    fn read(&mut self, off: u32) -> u32 {
        if !self.clock_on() {
            return 0;
        }
        self.fd.read(off)
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if !self.clock_on() {
            return WriteEffect::NONE;
        }
        self.fd.write(off, v)
    }

    fn irq_sources(&self) -> u64 {
        if self.clock_on() {
            Device::irq_sources(&self.fd)
        } else {
            0
        }
    }
}

/// Cold devices share one allocation so unused ECC/PARLIO do not grow the hot bus.
/// I2S stays at offset zero: its existing data path keeps the same indirection.
#[repr(C)]
pub struct OptionalPeripherals {
    pub i2s0: esp_periph::I2s,
    pub ecc: crate::ecc::Ecc,
    pub parlio: crate::parlio::Parlio,
    pub sdio: crate::sdio::SdioSlave,
}

pub struct Peripherals {
    pub adc: esp_periph::sar_adc::SarAdc,
    pub uart: [Uart; 2],
    pub usb: UsbSerialJtag,
    pub systimer: Systimer,
    pub timg: [TimerGroup; 2],
    pub gpio: Gpio,
    pub io_mux: RegRam,
    pub i2c: esp_periph::i2c::I2c,
    /// LP_I2C (0x600B1800, DR_REG_LP_I2C_BASE, reg_base.h; SOC_LP_I2C_NUM 1, soc_caps.h:288,
    /// beside the single HP I2C, SOC_HP_I2C_NUM 1, :269): board bus 1. Its register map
    /// carries the HP I2C offsets (lp_i2c_reg.h CTR 0x4/SR 0x8/FIFO_ST 0x14/DATA 0x1c/
    /// INT_RAW 0x20, as i2c_reg.h), so the shared model mounts unchanged. No HP interrupt
    /// source (it raises into the LP domain); no pin sync (fixed LP pads).
    pub lp_i2c: esp_periph::i2c::I2c,
    pub efuse: Efuse,
    pub spi0: SpiMemC5,
    pub spi1: SpiMemC5,
    pub sha: Sha,
    pub aes: Aes,
    pub rsa: Rsa,
    pub rmt: RmtC5,
    pub gdma: GdmaC5,
    pub spi2: GpSpi,
    pub radio: Ieee802154,
    /// the modem baseband block: the PHY library's channel-switch handshake (`wifi.rs`)
    pub modem_bb: ModemBb,
    /// the 802.11 MAC, as far as the WiFi library has asked for it (`wifi.rs`)
    pub wifi_mac: WifiMac,
    pub intmtx: IntMatrix,
    /// INTPRI (0x600C5000): the four software-interrupt latches only (see `IntPri`).
    pub intpri: IntPri,
    /// The CLIC register block at 0x2080_0000 (shared arbitration model,
    /// `esp_periph::clic::ClicCore`): configured through the bus window, presented to the
    /// core by `Soc::irqs`. Its memory-mapped threshold stays 0 on this standard-CLIC chip —
    /// the threshold firmware drives is the core's `mintthresh` CSR (see C5-DELTA.md).
    pub clic: esp_periph::clic::ClicCore,
    pub cache: Cache,
    /// Bitscrambler at 0x60082000 (`reg_base.h:48`): register + inst/LUT memory model.
    pub bitscrambler: Bitscrambler,
    /// Key manager at 0x60087000 (`reg_base.h:49`): see `KeyManager`.
    pub keymgr: KeyManager,
    /// ECDSA at 0x6008E000 (`reg_base.h:56`): register block only, no ECC engine.
    pub ecdsa: Ecdsa,
    /// HUK at 0x600B3000 (`reg_base.h:102`): see `Huk`.
    pub huk: Huk,
    /// Analog comparator inside GPIO_EXT (0x6009_1E00): see `AnaCmpr`. Carved out of the
    /// GPIO block by two range-limited device-set entries ahead of `gpio`.
    pub ana_cmpr: AnaCmpr,
    pub lpsys: LpSys,
    /// PMU at 0x600B0000: HP<->LP triggers, LP-core sleep/wake control (the LP core itself is
    /// pumped by `bus::SocBus`, which reads these fields)
    pub pmu: Pmu,
    pub lp_uart: LpUart,
    pub lpperi: LpPeri,
    pub pcr: Pcr,
    pub ana_mst: AnaMst,
    pub assist_debug: AssistDebug,
    pub rng: Rng,
    /// CLINT_M at 0x2000_0000 (see `ClintM`): msip drives CLIC ID 3, the mtime/mtimecmp
    /// timer drives ID 7. Fed into the CLIC input by `refresh_lines`, not the matrix.
    pub clint: ClintM,
    /// register RAM behind unmodelled blocks, first-touch logging, pc attribution
    pub misc: Misc,
    pub spi_exec: bool,
    clock: ClockTree<4>,
    pub ledc: Ledc,
    pub mcpwm: Mcpwm,
    /// PCNT at 0x6001_2000 (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h DR_REG_PCNT_BASE).
    pub pcnt: esp_periph::Pcnt,
    /// TWAI0/TWAI1 (CAN FD): DR_REG_TWAI0_BASE 0x6000B000 / DR_REG_TWAI1_BASE
    /// 0x6000D000 (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:24-26;
    /// SOC_TWAI_CONTROLLER_NUM 2, soc_caps.h:522; SOC_TWAI_SUPPORT_FD=1,
    /// :529 — the classic driver does not link on this chip, only the node
    /// API over the FD registers). Each controller is the shared `TwaiFd`
    /// model behind its PCR clock gates (`TwaiC5` above); interrupt sources
    /// ETS_TWAI0/1_INTR_SOURCE = 50/52 (soc/interrupts.h:68-71; the timer
    /// sources 51/53 belong to the unmodelled timer block).
    pub twai: [TwaiC5; 2],
    /// ETM at 0x6001_3000 (reg_base.h DR_REG_SOC_ETM_BASE; soc_etm_reg.h channel layout).
    pub etm: Etm,
    /// Boxed: these devices are cold unless firmware configures them.
    pub optional: Box<OptionalPeripherals>,
    /// SPI command or I2S RX pending, refreshed only when either changes.
    pub work_pending: bool,
    /// Manual flash encryption (XTS-AES inside SPIMEM0 at +0x300/+0x340,
    /// IDF v5.5.4 `soc/esp32c5/register/soc/spi_mem_c_reg.h:3627,3640`);
    /// key/enable synced in `pre_access` with the KM-derived key taking
    /// precedence per `xts_flash_key` (FORCE_USE_KEY_MANAGER_KEY, then the
    /// KM STATIC use-efuse flash bit, then the direct eFuse key).
    pub flash_enc: FlashEncrypt,
}

// Every peripheral, where it sits (4 KB block number from 0x60000000), and its interrupt sources.
device_set! { Peripherals; inline always; clock: (clock) CPU_HZ, [(ClockDomain::Systimer, 15), (ClockDomain::Apb, 3), (ClockDomain::RtcSlow, 1600), (ClockDomain::Cpu, 1)];
    0x04 "I2C0" optional (i2c) => [src::I2C_EXT0];
    0x0e "APB_SARADC" (adc) => [];
    0x00 "UART0" (uart[0]) => [src::UART0];
    0x01 "UART1" (uart[1]) => [src::UART1];
    0x02 "XTS_AES" (flash_enc) @ 0x300..=0x35f => [];
    0x02 "SPI0" (spi0) => [];
    0x03 "SPI1" (spi1) => [];
    0x06 "RMT" (rmt) => [src::RMT];
    0x15 "PARL_IO" optional (optional.parlio) => [src::PARLIO];
    // The SDIO slave: HINF, SLC and SLCHOST (IDF v5.5.3 soc/esp32c5/register/soc/reg_base.h:35-37), one device.
    0x17 "SDIO_SLC" optional (optional.sdio) delta 0x1000 => [src::SLC0];
    0x16 "SDIO_HINF" alias (optional.sdio) => [];
    0x18 "SDIO_SLCHOST" alias (optional.sdio) delta 0x2000 => [];
    0x07 "LEDC" optional (ledc) => [src::LEDC];
    // One timer per group (soc_caps.h:509): bit 1 is the dead T1 slot, WDT is register bit 2
    // (timer_group_reg.h TIMG_WDT_INT_ENA BIT(2) :483-489), hence NO_SOURCE at index 1.
    0x08 "TIMG0" (timg[0]) => [src::TG0_T0, NO_SOURCE, src::TG0_WDT];
    0x09 "TIMG1" (timg[1]) => [src::TG1_T0, NO_SOURCE, src::TG1_WDT];
    0x0a "SYSTIMER" (systimer) => [src::SYSTIMER_T0, src::SYSTIMER_T1, src::SYSTIMER_T2];
    0x0c "I2S" optional (optional.i2s0) => [src::I2S];
    0x0f "USB_SERIAL_JTAG" (usb) => [src::USB_SERIAL_JTAG];
    0x10 "INTMTX" (intmtx) => [];
    0x14 "MCPWM" optional (mcpwm) => [src::MCPWM0];
    0x12 "PCNT" (pcnt) => [src::PCNT];
    0x0b "TWAI0" (twai[0]) => [src::TWAI0];
    0x0d "TWAI1" (twai[1]) => [src::TWAI1];
    0x13 "SOC_ETM" (etm) => [];
    // three channels; the model numbers its sources out 0..4 then in 0..4
    0x80 "GDMA" (gdma) => [src::DMA_OUT_CH0, src::DMA_OUT_CH0 + 1, src::DMA_OUT_CH0 + 2, NO_SOURCE, NO_SOURCE, src::DMA_IN_CH0, src::DMA_IN_CH0 + 1, src::DMA_IN_CH0 + 2, NO_SOURCE, NO_SOURCE];
    0x81 "SPI2" (spi2) => [src::GPSPI2];
    // Bitscrambler 0x60082000 (reg_base.h:48): no interrupt source of its own.
    0x82 "BITSCRAMBLER" (bitscrambler) => [];
    // Key manager 0x60087000 (reg_base.h:49), source ETS_KM_INTR_SOURCE = 83 (interrupts.h:102).
    0x87 "KEYMNG" (keymgr) => [src::KM];
    0x88 "AES" (aes) => [src::AES];
    0x89 "SHA" (sha) => [];
    0x8a "RSA" (rsa) => [src::RSA];
    // IDF v5.5.5 soc/esp32c5/register/soc/reg_base.h:44; include/soc/interrupts.h:98.
    0x8b "ECC_MULT" optional (optional.ecc) => [src::ECC];
    // ECDSA 0x6008E000 (reg_base.h:56), source 82 (interrupts.h:101).
    0x8e "ECDSA" (ecdsa) => [src::ECDSA];
    0x90 "IO_MUX" (io_mux) => [];
    // Analog comparator: GPIO_EXT (0x6009_1E00) shares block 0x91 with GPIO. Only its two
    // register groups are carved (config/filter at block +0xe58, interrupt block at +0xfd0);
    // the sigma-delta/glitch/ETM_EVENT/ETM_TASK registers between them stay with `gpio`.
    // (On the C5 map +0xfd0 is INT_RAW; the shared model's canonical ETM_TASK word 12/13
    // aliases there refer to pins 48+ this chip does not have.)
    0x91 "ANA_CMPR" (ana_cmpr) delta -0xe00 @ 0xe58..=0xe5f => [src::GPIO_EXT];
    0x91 "ANA_CMPR" (ana_cmpr) delta -0xe00 @ 0xfd0..=0xfdf => [src::GPIO_EXT];
    0x91 "GPIO" (gpio) => [src::GPIO];
    0x96 "PCR" (pcr) => [];
    0xa0 "MODEM_BB" (modem_bb) => [];
    0xa3 "IEEE802154" (radio) => [src::ZB_MAC];
    0xa4 "WIFI_MAC" (wifi_mac) => [src::WIFI_MAC];
    0xaf "I2C_ANA_MST" (ana_mst) delta -0x800 @ 0x800..=0xfff => [];
    // the LP address space (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:61-74): PMU is its
    // own device; LP_CLKRST/LP_AON/LP_TIMER/LP_WDT share LpSys, whose HP-visible source is the
    // LP timer alarm (ETS_LP_TIMER_INTR_SOURCE = 7, soc/interrupts.h)
    0xb0 "PMU" (pmu) @ 0x000..=0x3ff => [src::PMU];
    0xb0 "LP_CLKRST" (lpsys) delta -0x400 @ 0x400..=0x7ff => [src::LP_TIMER];
    // C5 EFUSE is at 0x600B4800 (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:107), block
    // 0xb4 -- not inside the 0xb0 LP block as on the C6 (0x600B0800).
    0xb4 "EFUSE" (efuse) delta -0x800 @ 0x800..=0xbff => [];
    // HUK 0x600B3000 (reg_base.h:102) opens block 0xb3; LP_TEE/LP_APM follow at +0x3400/+0x3800
    // outside the modelled window (misc RAM), source ETS_HUK_INTR_SOURCE = 22 (interrupts.h:40).
    0xb3 "HUK" (huk) @ 0x000..=0x3ff => [src::HUK];
    0xb0 "LP_TIMER" alias (lpsys) @ 0xc00..=0xfff => [];
    0xb1 "LP_AON" alias (lpsys) delta 0x400 @ 0x000..=0x3ff => [];
    0xb1 "LP_UART" (lp_uart) delta -0x400 @ 0x400..=0x49f => [];
    0xb1 "LP_I2C" optional (lp_i2c) delta -0x800 @ 0x800..=0x9ff => [];
    0xb1 "LP_WDT" alias (lpsys) delta -0x400 @ 0xc00..=0xfff => [];
    0xb2 "LPPERI_RNG" (rng) @ 0x808..=0x80b => [];
    0xb2 "LPPERI" (lpperi) delta -0x800 @ 0x800..=0xbff => [];
    0xc2 "ASSIST_DEBUG" (assist_debug) => [];
    0xc5 "INTPRI" (intpri) => [src::FROM_CPU0, src::FROM_CPU0 + 1, src::FROM_CPU0 + 2, src::FROM_CPU0 + 3];
    0xc8 "CACHE" (cache) => [src::CACHE];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = PERIPH_BASE;
    fn block_name(block: u32) -> &'static str { Peripherals::block_name(block) }
    fn misc(&self) -> &Misc { &self.misc }
    fn misc_mut(&mut self) -> &mut Misc { &mut self.misc }
    fn pre_access(&mut self, block: u32, off: u32, _write: bool) {
        // IDF v5.5.4 components/soc/esp32c5/register/soc/pcr_reg.h:240-278.
        // Repack PCR's A/B/NUM/SEL fields into the shared S3/C3 layout.
        if block == 0x04 {
            let clock = self.pcr.read(0x24);
            self.i2c.set_external_clock_config(Some(((clock >> 12) & 255) | ((clock & 63) << 8) | (((clock >> 6) & 63) << 14) | (clock & (1 << 20))));
        }
        if block == 0x02 && (0x300..=0x35f).contains(&off) {
            let key = self.xts_flash_key().unwrap_or_default();
            self.flash_enc.set_key(key, efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C5));
        }
        if block == 0x87 { let k = self.efuse_km_init_key(); self.keymgr.set_efuse_init_key(k); }
        // TWAI FD clock gates (PCR TWAI0_CONF/FUNC +0x28/+0x2c, TWAI1 +0x30/+0x34,
        // pcr_reg.h:325-414): snapshot before dispatch so the wrapper gates on
        // the live PCR words however they were written.
        if block == 0x0b { self.sync_twai_clock(0); }
        if block == 0x0d { self.sync_twai_clock(1); }
        if block == 0x0e { self.adc.now_cycles = self.clock.cycles(); }
        if block == 0xb2 { self.rng.now = self.clock.cycles() as u32; }
        // LPPERI.interrupt_source (+0x820) is the live union of the LP-side interrupt enables.
        if block == 0xb2 && off == 0x820 { self.lpperi.int_source = self.lp_interrupt_source(); }
        if block == 0xa3 { self.radio.log_unknown = self.misc.log_unknown; }
    }
}

impl Peripherals {
    pub fn new(mac: [u8; 6]) -> Self {
        // Seed the hardware RNG from this node's MAC: silicon seeds it from radio noise per
        // instance, so motes on one medium must not walk the same stream (OpenThread draws its
        // extended address from it; identical streams made every mote a duplicate of itself and
        // MLE never attached). The same MAC after a reboot reproduces the same stream.
        Peripherals {
            adc: esp_periph::sar_adc::SarAdc::new_c5(CPU_HZ),
            uart: [Uart::new(UartLayout::C6), Uart::new(UartLayout::C6)], usb: UsbSerialJtag::new(CPU_HZ), systimer: Systimer::new(),
            // The C5 GPIO matrix at its own offsets (FUNCn_IN_SEL_CFG +0x2d4, FUNCn_OUT_SEL_CFG
            // +0xad4; gpio_reg.h:2787,6141) with the silicon reset fill 256 (software signal,
            // :6142) — `LedcLayout::C5` decodes OUT_SEL at the C5's 9 bits so 256 is not
            // LEDC channel 0. 29 pins (soc_caps.h:209,228). See C5-DELTA.md.
            // One timer per group, WDT on INT bit 2 (soc_caps.h:509; timer_group_reg.h:483-489).
            timg: [TimerGroup::with_timers_per_group(2, 1), TimerGroup::with_timers_per_group(2, 1)], gpio: { let mut g = Gpio::with_layout(29, GpioLayout::C5); g.etm = true; g.strap = strap_word_from_levels(g.input); g }, io_mux: RegRam::new(), i2c: esp_periph::i2c::I2c::new(), lp_i2c: esp_periph::i2c::I2c::new(), ledc: Ledc::new(LedcLayout::C5), mcpwm: Mcpwm::new(80, 9), pcnt: esp_periph::Pcnt::new(esp_periph::PcntLayout::C5), twai: [TwaiC5::default(), TwaiC5::default()], etm: Etm::new(EtmLayout::C5),
            efuse: efuse_c5(mac, 1, 0, 1, 0, 3),
            // No PSRAM fitted at power-on (`has_psram` false, empty backing in `SocBus::psram`):
            // `SocBus::set_psram_size` flips presence on both engines with the array it fits.
            // PSRAM on the C5: soc_caps.h:87,473 (IDF v5.5.4); see C5-DELTA.md.
            spi0: SpiMemC5({ let mut s = SpiMem::new(false); s.has_psram = false; s }),
            spi1: SpiMemC5({ let mut s = SpiMem::new(true); s.has_psram = false; s }),
            sha: Sha::new(), aes: Aes::new(), rsa: Rsa::new(),
            rmt: RmtC5::new(CPU_HZ), gdma: GdmaC5::new(esp_periph::gdma::AhbLayout::C5, 0x4080_0000), spi2: GpSpi::new().diverting_dma_rx(), radio: Ieee802154::new(), modem_bb: ModemBb::new(), wifi_mac: WifiMac::new(),
            intmtx: IntMatrix::new(), intpri: IntPri::new(), clic: Default::default(), cache: Cache::new(), bitscrambler: Bitscrambler::new(), keymgr: KeyManager::new(), ecdsa: Ecdsa::new(), huk: Huk::new(), ana_cmpr: AnaCmpr::new(), lpsys: LpSys::new(), pmu: Pmu::new(), lp_uart: LpUart::new(), lpperi: LpPeri::new(), pcr: Pcr::new(), ana_mst: AnaMst::new(), assist_debug: AssistDebug::new(),
            rng: Rng::with_seed(mac_rng_seed(mac)), clint: ClintM::new(),
            misc: Misc::new(), spi_exec: false, clock: Self::new_clock(),
            // C5 I2S0 is the v2 field layout (MONO bit 6, BITS_MOD [18:14], HALF_SAMPLE_BITS
            // [26:19], BCK_DIV_NUM in CONF [26:21]; i2s_reg.h:186,290,486,496) with its RX
            // clock in PCR (sources by SEL: XTAL 48M, PLL_F240M, PLL_F160M, external).
            optional: Box::new(OptionalPeripherals { i2s0: esp_periph::I2s::new_v2_pcr(CPU_HZ, [48_000_000, 240_000_000, 160_000_000, 0]), ecc: Default::default(), parlio: crate::parlio::Parlio::new(), sdio: Default::default() }), work_pending: false,
            flash_enc: FlashEncrypt::new(XTS_LAYOUT_SPI_MEM),
        }
    }

    pub fn block_name(block: u32) -> &'static str {
        match block {
            0x00 => "UART0", 0x01 => "UART1", 0x02 => "SPI0", 0x03 => "SPI1", 0x04 => "I2C0", 0x05 => "UHCI0",
            0x06 => "RMT", 0x07 => "LEDC", 0x08 => "TIMG0", 0x09 => "TIMG1", 0x0a => "SYSTIMER", 0x0b => "TWAI0",
            0x0c => "I2S", 0x0d => "TWAI1", 0x0e => "APB_SARADC", 0x0f => "USB_SERIAL_JTAG", 0x10 => "INTMTX",
            0x11 => "ATOMIC", 0x12 => "PCNT", 0x13 => "SOC_ETM", 0x14 => "MCPWM", 0x15 => "PARL_IO", 0x16 => "HINF",
            0x17 => "SLC", 0x18 => "SLCHOST", 0x19 => "PVT_MONITOR", 0x80 => "GDMA", 0x81 => "SPI2", 0x88 => "AES",
            0x89 => "SHA", 0x8a => "RSA", 0x8b => "ECC_MULT", 0x8c => "DS", 0x8d => "HMAC", 0x90 => "IO_MUX",
            0x91 => "GPIO", 0x92 => "MEM_MONITOR", 0x93 => "PAU", 0x95 => "HP_SYSTEM", 0x96 => "PCR", 0x98 => "TEE",
            0x99 => "HP_APM", 0x9f => "MISC", 0xa0 => "MODEM_BB", 0xa3 => "IEEE802154", 0xa4 => "WIFI_MAC", 0xa9 => "MODEM_SYSCON", 0xaf => "I2C_ANA_MST", 0xb0 => "PMU/LP_CLKRST/LP_TIMER", 0xb4 => "EFUSE",
            0xb1 => "LP_AON/LP_UART/LP_I2C/LP_WDT", 0xb2 => "LP_IO/LP_I2C_ANA/LPPERI/LP_ANA_PERI",
            0xb3 => "HUK/LP_TEE/LP_APM", 0xc0 => "TRACE", 0xc2 => "ASSIST_DEBUG", 0xc5 => "INTPRI", 0xc8 => "CACHE",
            0x82 => "BITSCRAMBLER", 0x87 => "KEYMNG", 0x8e => "ECDSA",
            _ => "?",
        }
    }

    /// Flash encryption enabled: SPI_BOOT_CRYPT_CNT [18:16] in
    /// RD_REPEAT_DATA1 (efuse +0x34) has odd parity (IDF v5.5.4
    /// `soc/esp32c5/register/soc/efuse_reg.h:448-456`). Boot-path
    /// enforcement itself is guest-ROM territory.
    pub fn flash_encryption_enabled(&self) -> bool {
        efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C5)
    }

    /// SECURE_BOOT_EN: RD_REPEAT_DATA2 (+0x38) bit 25 (`efuse_reg.h:556-564`).
    /// On the C5 this is the Secure Boot V2 enable; there is no V1 field, so
    /// `secure_boot_v1_enabled` is permanently false (SBV1 digest derivation
    /// remains the library-level `esp_periph::sbv1_abstract` helper).
    pub fn secure_boot_v2_enabled(&self) -> bool {
        efuse_secure_boot_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C5)
    }

    pub fn secure_boot_v1_enabled(&self) -> bool { false }

    /// SECURE_BOOT_SHA384_EN: RD_REPEAT_DATA3 (+0x3c) bit 31
    /// (`efuse_reg.h:732-735`) — the C5's ECDSA/SHA-384 secure-boot variant
    /// flag, read back only (boot enforcement is guest-ROM territory).
    pub fn secure_boot_sha384_enabled(&self) -> bool {
        efuse_secure_boot_sha384_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C5)
    }

    /// Effective hardware XTS key for flash encryption, in silicon
    /// selection order: a Key-Manager-deployed key wins when
    /// FORCE_USE_KEY_MANAGER_KEY's flash subfield is burned
    /// (RD_REPEAT_DATA1 [13:10] bit1, `efuse_reg.h:408-427` — the key then
    /// *must* come from the KM, so an absent deployment yields `None`, never
    /// the direct key), or when the KM STATIC use-efuse flash bit is 0
    /// (`keymng_reg.h:159-165`, cleared by esp_key_mgr after a deploy) and a
    /// flash key is deployed; otherwise the direct purpose-XTS_AES_128_KEY
    /// block (`esp_efuse_chip.h:67`, via `efuse_xts_key`).
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        if self.efuse_force_use_km_flash() { return self.keymgr.flash_key_km(); }
        if self.keymgr.km_owns_flash_key() {
            if let Some(k) = self.keymgr.flash_key_km() { return Some(k); }
        }
        efuse_xts_key(&self.efuse, &EFUSE_SEC_LAYOUT_C5)
    }

    /// EFUSE_FORCE_USE_KEY_MANAGER_KEY flash subfield: RD_REPEAT_DATA1
    /// (+0x34 in the shared map) field [13:10], subfield bit1 = overall
    /// bit11 (`soc/esp32c5/register/soc/efuse_reg.h:408-427`).
    pub fn efuse_force_use_km_flash(&self) -> bool { self.efuse.ram.read(0x34) & (1 << 11) != 0 }

    /// KM_INIT_KEY-purpose (12, `esp_efuse_chip.h:75`) eFuse block bytes as
    /// stored (espefuse does not reverse this purpose,
    /// `esp32c5/fields.py:354`), bypassing RD_DIS masking like the direct
    /// XTS key. `None` when no purpose-12 block is burned.
    pub fn efuse_km_init_key(&self) -> Option<[u8; 32]> {
        use esp_periph::KEY_BLOCK_BASES;
        for (i, &base) in KEY_BLOCK_BASES.iter().enumerate() {
            if esp_periph::efuse_key_purpose(&self.efuse, &EFUSE_SEC_LAYOUT_C5, i) == 12 {
                let mut out = [0u8; 32];
                for (j, chunk) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    chunk.copy_from_slice(&self.efuse.ram.read(base + 4 * j as u32).to_le_bytes());
                }
                return Some(out);
            }
        }
        None
    }

    pub fn uart_route(&self, port: usize) -> esp_soc::uart::UartRoute {
        let clock = self.pcr.read(4 + port as u32 * 12);
        esp_soc::uart::UartPins::C5.route(port, &self.gpio, &self.io_mux,
            self.uart[port].baud(clock, 20_000_000))
    }

    /// Host seam for the analog comparator's compared pad (GPIO9), mirroring
    /// `set_touch_input`'s shape: returns true when the comparator is powered
    /// (XPD_COMP_0 set). A cross while enabled latches the GPIO_EXT raw bits.
    pub fn set_analog_comparator_input(&mut self, high: bool) -> bool { self.ana_cmpr.set_input(high) }

    /// Advance the comparator's zero-det filter period by `cycles` CPU cycles; true when
    /// a cross latched (its raw bits moved). The bus tick calls this once per round
    /// beside the dispatch tick (see `AnaCmpr::step` for why not `Device::tick`).
    pub fn ana_cmpr_step(&mut self, cycles: u64) -> bool {
        let before = self.ana_cmpr.raw;
        self.ana_cmpr.step(cycles);
        before != self.ana_cmpr.raw
    }

    pub fn uart_pin_input(&mut self, input: &esp_soc::uart::UartInput) {
        let routes: [_; 2] = std::array::from_fn(|port| self.uart_route(port));
        esp_soc::uart::uart_pin_input(&mut self.uart, input, &routes);
    }

    pub fn read32(&mut self, addr: u32) -> u32 { mmio::read32(self, addr) }

    fn i2c_pin(&self, signal: usize) -> Option<u8> {
        esp_soc::pins::ChipPins::C5.routes(&self.gpio, &self.io_mux).i2c_pin(signal)
    }

    pub fn write32(&mut self, addr: u32, v: u32) {
        // C5 pads start at IO_MUX +0x0 (GPIO0 is PERIPHS_IO_MUX_U_PAD_XTAL_32K_P,
        // io_mux_reg.h:155; FUN_PD/PU :42-50), 29 pads through +0x70 — not the C6's +0x4 base.
        if (0x60090000..=0x60090070).contains(&addr) {
            self.gpio.set_pad(((addr - 0x60090000) / 4) as u8, v);
        }
        if addr == 0x6000_4004 && v & (1 << 5) != 0 && self.i2c.has_pinned_devices() {
            // (SDA, SCL): IDF v5.5.4 soc/esp32c5/include/soc/gpio_sig_map.h:82-83,80-81
            // (I2CEXT0_SDA 47, SCL 46; the C6's are 46/45).
            self.i2c.set_pins(self.i2c_pin(47).zip(self.i2c_pin(46)));
        }
        // PCR offsets are the C5's own (pcr_reg.h: LEDC_CONF +0x48, PWM_CONF
        // +0xa4, ETM_CONF +0xa0), not the C6 clone's +0x34/+0x9c/+0x98: with
        // the C6 offsets the guest's LEDC clock-enable writes never reached
        // the model, external_clock_hz stayed 0 and pwm_output never
        // snapshot a guest-programmed C5 channel (bridge_pwm buzzer cell).
        if addr == PERIPH_BASE + 0x96048 && v & 2 != 0 { self.ledc = Ledc::new(LedcLayout::C5); }
        // MCPWM0 output signals start at PWM0_OUT0A 80 on the C5 (gpio_sig_map.h:143; the
        // C6's base is 87), decoded at the C5's 9-bit OUT_SEL width.
        if addr == PERIPH_BASE + 0x960a4 && v & 2 != 0 { self.mcpwm = Mcpwm::new(80, 9); }
        if addr == PERIPH_BASE + 0x960a0 && v & 2 != 0 { self.etm.reset(); self.etm_drain_counters(); }
        let fx = mmio::write32(self, addr, v);
        // PCR TWAI clock words (TWAI0_CONF/FUNC at PCR+0x28/+0x2c, TWAI1 at
        // +0x30/+0x34, pcr_reg.h:325-414): snapshot after the write lands so
        // the driver's RST_EN pulse and clock enables reach the wrappers at
        // once (the reset itself completes in `sync_clock`).
        if matches!(addr, 0x6009_6028 | 0x6009_602c) { self.sync_twai_clock(0); }
        if matches!(addr, 0x6009_6030 | 0x6009_6034) { self.sync_twai_clock(1); }
        if (0x6001_3000..=0x6001_3014).contains(&addr) { self.etm_drain_counters(); }
        // One test covers every effect, as the SPI test alone did before RX existed.
        if fx.contains(WriteEffect::SPI_EXEC | WriteEffect::RX_CONF | WriteEffect::PERIPH_RESET) {
            if fx.contains(WriteEffect::PERIPH_RESET) { self.pcr_reset(); }
            self.spi_exec |= fx.contains(WriteEffect::SPI_EXEC);
            self.refresh_work();
        }
        // I2S TX_CONF (0x6000C000 + 0x24, reg_base.h:25, i2s_reg.h:301): the shared
        // model's write effect covers RX_CONF only, so a TX start refreshes here.
        if addr == 0x6000_c024 { self.refresh_work(); }
        if addr == PERIPH_BASE + 0x96048 || addr == PERIPH_BASE + 0x9604c {
            let conf = self.pcr.read(0x48); let clock = self.pcr.read(0x4c);
            // PCR_LEDC_SCLK_SEL (pcr_reg.h:552-562): 0=XTAL_CLK (48 MHz on
            // the C5), 1=RC_FAST_CLK, 2=PLL_F80M_CLK.
            self.ledc.external_clock_hz = if conf & 3 != 1 || clock & (1 << 22) == 0 { 0 } else { match (clock >> 20) & 3 { 0 => 48_000_000, 1 => 17_500_000, 2 => 80_000_000, _ => 0 } };
            self.refresh_optional(0x07);
        }
        if addr == PERIPH_BASE + 0x960a4 || addr == PERIPH_BASE + 0x960a8 {
            let conf = self.pcr.read(0xa4); let clock = self.pcr.read(0xa8);
            // PCR_PWM_CLKM_SEL (pcr_reg.h:1221+): 0=XTAL_CLK, 1=RC_FAST_CLK,
            // 2=PLL_F160M_CLK.
            let source = match (clock >> 20) & 3 { 0 => 48_000_000, 1 => 17_500_000, 2 => 160_000_000, _ => 0 };
            self.mcpwm.source_hz = source / (((clock >> 12) & 0xff) + 1) as u64;
            self.mcpwm.clock_enabled = conf & 3 == 1 && clock & (1 << 22) != 0 && source != 0;
            self.refresh_optional(0x14);
        }
    }

    /// Whether a device advances with time and neither `cycles_until_timer` nor the bounds of
    /// `idle_skip_limit` say when it next acts (EX283).
    pub(crate) fn untimed_activity(&self) -> bool {
        self.mcpwm.clock_enabled || self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running() || self.ledc.untimed_interrupt()
    }

    pub fn refresh_work(&mut self) { self.work_pending = self.spi_exec || self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running(); }

    /// Snapshot controller `ctrl`'s PCR clock words into its `TwaiC5`
    /// wrapper (TWAI0_CONF/FUNC at PCR+0x28/+0x2c, TWAI1 at +0x30/+0x34,
    /// pcr_reg.h:325-414). Called on PCR writes to those words and before
    /// every TWAI-block dispatch (`pre_access`).
    fn sync_twai_clock(&mut self, ctrl: usize) {
        let conf_off = 0x28 + 8 * ctrl as u32;
        let (conf, func) = (self.pcr.read(conf_off), self.pcr.read(conf_off + 4));
        self.twai[ctrl].sync_clock(conf, func);
    }

    /// PCR reset pulse for a peripheral modeled here; only ECC uses it so far.
    #[cold]
    #[inline(never)]
    fn pcr_reset(&mut self) {
        self.optional.ecc.reset();
        self.refresh_optional(0x8b);
    }

    /// The CLINT_M window (0x2000_0000..0x2000_FFFF, reg_base.h:118 + TRM §2.7): modelled
    /// registers in `ClintM`. The CLIC window beside it is served by the bus straight from
    /// `clic`.
    pub fn clint_read(&mut self, off: u32) -> u32 { self.clint.read(off) }
    pub fn clint_write(&mut self, off: u32, v: u32) { self.clint.write(off, v) }

    /// Advance CLINT_M `mtime` by `cycles` CPU cycles (MTIME_HZ == CPU_HZ modelled); true
    /// when the timer pending bit moved, so the caller marks the IRQ lines dirty. The bus
    /// calls this from its device tick, beside the dispatch tick.
    pub fn clint_tick(&mut self, cycles: u64) -> bool { self.clint.tick(cycles) }

    /// Drain every ETM source counter without firing (events predate the channel enable).
    fn etm_drain_counters(&mut self) {
        for g in &mut self.timg { for t in &mut g.t { t.alarm_fires = 0; } }
        self.systimer.etm_fires = [0; 3];
        self.mcpwm.etm_fires = [0; 12];
        self.ana_cmpr.etm_fires = [0; 2];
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

    /// A GPTimer an ETM task may touch: group/timer bounds-checked, and timer 1 refused on
    /// this single-timer-per-group chip (guest-controlled ids must never index `t[1]`).
    fn gptimer_mut(&mut self, group: u8, timer: u8) -> Option<&mut esp_periph::Timer> {
        self.timg.get_mut(group as usize).filter(|g| timer < g.timers_per_group)?.t.get_mut(timer as usize)
    }

    fn run_etm_task(&mut self, task: EtmTask) -> bool {
        match task {
            EtmTask::GpioSet(ch) => self.gpio.etm_gpio_task(ch, 0),
            EtmTask::GpioClear(ch) => self.gpio.etm_gpio_task(ch, 1),
            EtmTask::GpioToggle(ch) => self.gpio.etm_gpio_task(ch, 2),
            EtmTask::GptimerStart { group, timer } => { if let Some(t) = self.gptimer_mut(group, timer) { t.config |= 1 << 31; } false }
            EtmTask::GptimerStop { group, timer } => { if let Some(t) = self.gptimer_mut(group, timer) { t.config &= !(1 << 31); } false }
            EtmTask::GptimerEnAlarm { group, timer } => { if let Some(t) = self.gptimer_mut(group, timer) { t.config |= 1 << 10; } false }
            EtmTask::GptimerReload { group, timer } => { if let Some(t) = self.gptimer_mut(group, timer) { t.count = t.load; } false }
            EtmTask::GptimerCapture { group, timer } => { if let Some(t) = self.gptimer_mut(group, timer) { t.latch = t.count; } false }
            EtmTask::McpwmGenStop { .. } => { self.mcpwm.etm_gen_stop(); false }
            EtmTask::McpwmSync { timer, .. } => { self.mcpwm.etm_sync(timer as usize); false }
            EtmTask::McpwmPeriodUp { timer, .. } => { self.mcpwm.etm_period_up(timer as usize); false }
            EtmTask::McpwmCmprUp { oper, cmp, .. } => { self.mcpwm.etm_cmpr_up(oper as usize, cmp as usize); false }
            EtmTask::AdcSample(_) => {
                let ctrl = Device::read(&mut self.adc, 0x20);
                Device::write(&mut self.adc, 0x20, ctrl & !(1 << 29));
                Device::write(&mut self.adc, 0x20, ctrl | (1u32 << 29));
                false
            }
            EtmTask::AdcStart(_) => { let ctrl = Device::read(&mut self.adc, 0x20); Device::write(&mut self.adc, 0x20, ctrl | (1u32 << 29)); false }
            EtmTask::AdcStop(_) => { let ctrl = Device::read(&mut self.adc, 0x20); Device::write(&mut self.adc, 0x20, ctrl & !(1u32 << 29)); false }
            // C5 v2 start sequence: LINK_ADDR (whole word) then LINK START (IN bit 2, OUT bit 1).
            EtmTask::GdmaInStart(ch) => { let d = self.gdma.gdma.inp[ch as usize].desc; let b = 0x70 + ch as u32 * 0xc0; Device::write(&mut self.gdma, 0x3ac + ch as u32 * 4, d); let cur = Device::read(&mut self.gdma, b + 0x10); Device::write(&mut self.gdma, b + 0x10, cur | (1 << 2)); false }
            EtmTask::GdmaOutStart(ch) => { let d = self.gdma.gdma.out[ch as usize].desc; let b = 0x70 + ch as u32 * 0xc0; Device::write(&mut self.gdma, 0x3b8 + ch as u32 * 4, d); Device::write(&mut self.gdma, b + 0x70, 1 << 1); false }
            _ => false, // S31-only tasks (LEDC timer, AXI/AHB starts, systimer CNT_UPD) never decode here
        }
    }

    /// Fire every event the sources raised since the last dispatch, in source order: timer
    /// alarms (every autoreload match, counted in `Timer::alarm_fires`), systimer compares,
    /// MCPWM timer/compare matches, then GPIO edges still queued for the pulse counter (peeked,
    /// not drained — `bus.rs` drains them for PCNT right after). The bus calls this in the same
    /// tick round that delivered the events, and alarm deadlines bound that round, so a toggle
    /// lands at its alarm tick and a capture reads the count of that round.
    pub fn etm_dispatch(&mut self) -> bool {
        let mut changed = false;
        let on = self.etm.any_enabled();
        // C5 ids (IDF v5.5.4 soc_etm_source.h): TG{g}_EVT_CNT_CMP_TIMER0 at 47 + 2g
        // (:55-58; the TIMER1 ids 48/50 exist in the header but the model of this chip has
        // one timer per group — soc_caps.h TIMERS_PER_GROUP=1 — so t[1] stays drained),
        // SYSTIMER cmp at 51 + c (:59-61), MCPWM0 TEZ 57 + t / TEP 60 + t / OP TEA
        // 63 + oper / TEB 66 + oper (:65-76; TIMER_STOP 54..56 has no counter here).
        for g in 0..2 {
            let fires = std::mem::take(&mut self.timg[g].t[0].alarm_fires);
            self.timg[g].t[1].alarm_fires = 0;   // timer 1 not modelled on this chip (see above)
            if on { for _ in 0..fires { changed |= self.etm_fire((47 + 2 * g) as u16); } }
        }
        let sys = std::mem::take(&mut self.systimer.etm_fires);
        if on { for (c, &fires) in sys.iter().enumerate() { for _ in 0..fires { changed |= self.etm_fire((51 + c) as u16); } } }
        let mp = std::mem::take(&mut self.mcpwm.etm_fires);
        if on {
            for t in 0..3 {
                for _ in 0..mp[t] { changed |= self.etm_fire((57 + t) as u16); }
                for _ in 0..mp[3 + t] { changed |= self.etm_fire((60 + t) as u16); }
                for oper in 0..3 { for cmp in 0..2 { for _ in 0..mp[6 + oper * 2 + cmp] { changed |= self.etm_fire((63 + oper + 3 * cmp) as u16); } } }
            }
        }
        // Analog-comparator zero crosses: ZERO_DET_POS0 = 25 / NEG0 = 26
        // (soc_etm_source.h:33-34), counted when the cross latched (after its filter period).
        let cmpr = std::mem::take(&mut self.ana_cmpr.etm_fires);
        if on { for _ in 0..cmpr[0] { changed |= self.etm_fire(25); } for _ in 0..cmpr[1] { changed |= self.etm_fire(26); } }
        // SARADC DIGI monitor thresholds (91..94, soc_etm_source.h:99-102;
        // [above0, above1, below0, below1] from SarAdc::monitor_compare).
        let th = std::mem::take(&mut self.adc.etm_thres_fires);
        if on { for (i, &f) in th.iter().enumerate() { for _ in 0..f { changed |= self.etm_fire((91 + i) as u16); } } }
        // GDMA done family at the C5 ids (soc_etm_source.h:125-145): per
        // channel OUT_DONE 129+c, OUT_EOF 132+c, OUT_TOTAL_EOF 135+c;
        // IN_DONE 117+c, IN_SUC_EOF 120+c. Counters drain unconditionally.
        for ch in 0..3 {
            let f = std::mem::take(&mut self.gdma.gdma.out[ch].etm_fires);
            if on { for _ in 0..f[0] { changed |= self.etm_fire((129 + ch) as u16); } for _ in 0..f[1] { changed |= self.etm_fire((132 + ch) as u16); } for _ in 0..f[2] { changed |= self.etm_fire((135 + ch) as u16); } }
            let f = std::mem::take(&mut self.gdma.gdma.inp[ch].etm_fires);
            if on { for _ in 0..f[0] { changed |= self.etm_fire((117 + ch) as u16); } for _ in 0..f[1] { changed |= self.etm_fire((120 + ch) as u16); } }
        }
        if on && !self.gpio.input_changes.is_empty() {
            let mut ids: Vec<u8> = Vec::new();
            for &(pin, level) in &self.gpio.input_changes {
                let (evts, n) = self.gpio.etm_event_ids(pin, level);
                ids.extend_from_slice(&evts[..n]);
            }
            for id in ids { changed |= self.etm_fire(u16::from(id)); }
        }
        changed
    }

    /// Advance every clocked device by `cycles` CPU cycles (16 MHz systimer, 80 MHz APB-domain
    /// timers, the RTC slow clock), with delivered-tick accounting so a slow clock never drifts.
    /// CLINT_M `mtime` advances on the same budget (the bus tick calls `clint_tick` itself;
    /// this entry point is the direct-call twin unit tests use).
    pub fn tick(&mut self, cycles: u64) { self.clint.tick(cycles); Dispatch::tick(self, cycles); self.ana_cmpr_step(cycles); }

    /// Light-sleep tick (sleep.rs): silicon gates the HP/APB clocks for the
    /// whole sleep while the LP (RTC slow) clock keeps running (IDF
    /// re-adjusts esp_timer after wake because the APB timers stopped).
    /// Advance the clock tree's accounting but deliver only the RTC-slow
    /// delta, to LP system alone (the LP timer alarm and its watchdog);
    /// every APB-domain device freezes. Called only while
    /// `sleep_mode == SLEEP_LIGHT`, so the awake path is unchanged.
    /// Without the freeze TG0's interrupt watchdog fires inside the
    /// retention-masked wakeup poll (sweep-C2 browser: MCAUSE 0x18 panic
    /// in pmu_sleep_start's INT_RAW loop before the 500 ms timer wake).
    pub fn tick_rtc_slow(&mut self, cycles: u64) {
        let mut slow = 0u64;
        self.clock.advance(&Self::CLOCKS, cycles, |d, t| if d == ClockDomain::RtcSlow { slow = t; });
        if slow != 0 { Device::tick(&mut self.lpsys, slow); }
    }

    /// CPU cycles until the earliest device deadline (systimer, TIMG, the radio's air-time and
    /// timer countdowns, a running RMT channel, CLINT_M mtimecmp), conservative by one device
    /// tick; `u32::MAX` when nothing is armed. What a host that skips idle time may skip.
    pub fn cycles_until_timer(&self) -> u32 { Dispatch::cycles_until_deadline(self).min(self.clint.cycles_until_cmp()) }
    /// CPU cycles since this peripheral set was built.
    pub(crate) fn clock_cycles(&self) -> u64 { self.clock.cycles() }

    /// Which interrupt sources are asserted right now.
    pub fn source_status(&self) -> [u32; 4] { Dispatch::source_status(self) }

    /// LPPERI.interrupt_source[5:0] for the LP core: LP UART (bit 2), LP timer (bit 3) and PMU
    /// (bit 5) status, each already gated by its LP-side enable. LP IO / I2C / modem have no
    /// modelled source yet. The bus pump presents the LP core's single vector (line 30) while
    /// this is nonzero and the core has interrupt 30 locally enabled.
    pub fn lp_interrupt_source(&self) -> u32 {
        let mut s = 0u32;
        if self.lp_uart.int_st() != 0 { s |= 1 << 2; }
        if self.lpsys.lp_timer_st() != 0 { s |= 1 << 3; }
        if self.pmu.lp_st() != 0 { s |= 1 << 5; }
        s
    }

    /// Refresh the interrupt matrix and present the asserted sources to the CLIC through
    /// it; returns true if any source changed. Each source's map value is the CLIC ID
    /// it routes to (IDF's `intr_matrix_route` stores external line + 16, interrupt_clic.c:17;
    /// 0 = unrouted, `ETS_INVALID_INUM` soc.h:230), so external routes present at IDs
    /// 16..47 exactly as stored — adding the offset again (the C6-clone line semantics)
    /// shifted every routed source to a disabled ID and the FreeRTOS yield interrupt
    /// never fired, parking `start_cpu0_default` after `esp_startup_start_app` returned.
    pub fn refresh_lines(&mut self) -> bool {
        let st = self.source_status();
        let mut input = 0u64;
        for (w, &word) in st.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let s = w * 32 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if let Some(&id) = self.intmtx.map.get(s) {
                    if (16..48).contains(&id) { input |= 1u64 << id; }
                }
            }
        }
        // CLINT_M's level sources bypass the matrix: msip -> ID 3, mtip -> ID 7 (TRM
        // §2.8.3.3/§2.8.3.4). Their CLIC IE/level words gate them inside `ClicCore`.
        input |= self.clint.input_bits();
        let changed = st != self.intmtx.status || input != self.clic.input;
        self.intmtx.status = st;
        self.clic.set_input(input);
        changed
    }
}

#[cfg(test)]
mod parlio_layout_tests {
    use super::*;
    #[test]
    fn parlio_storage_shares_the_cold_i2s_allocation() {
        assert_eq!(std::mem::offset_of!(OptionalPeripherals, i2s0), 0);
        assert!(std::mem::offset_of!(OptionalPeripherals, parlio) >= size_of::<esp_periph::I2s>());
    }
}

#[cfg(test)]
mod rng_seed_tests {
    use super::*;

    /// Two motes drawing the same HW-RNG stream get the same OpenThread extended address and
    /// drop each other as duplicates of themselves; the seed comes from the node's MAC instead.
    #[test]
    fn rng_stream_depends_on_the_mac_and_reproduces_for_it() {
        let stream = |mac: [u8; 6]| { let mut p = Peripherals::new(mac); (0..3).map(|_| p.rng.read(0)).collect::<Vec<_>>() };
        let a = stream([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        assert_eq!(a, stream([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]), "same MAC, same stream after a reboot");
        assert_ne!(a, stream([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xfe]), "a different node diverges from the first word");
    }
}

#[cfg(test)]
mod intmtx_status_tests {
    use super::*;

    /// The source map ends exactly where the status registers begin, so either one being off by
    /// a register turns INTR_STATUS into scratch register RAM.
    #[test]
    fn status_registers_sit_directly_above_the_source_map() {
        let mut m = IntMatrix::new();
        assert_eq!(src::COUNT as u32 * 4, 0x150, "KM_INTR_MAP at 0x14c is the last map register");
        m.map[src::ECC] = 7;
        assert_eq!(m.read(u32::try_from(src::ECC * 4).unwrap()), 7);

        m.status = [1 << src::FROM_CPU0, 1 << (src::UART0 - 32), 1 << (src::ECC - 64), 0];
        assert_eq!(m.read(0x150), 1 << src::FROM_CPU0);
        assert_eq!(m.read(0x154), 1 << (src::UART0 - 32));
        assert_eq!(m.read(0x158), 1 << (src::ECC - 64));

        // Read-only, and nothing above them changes.
        m.write(0x150, u32::MAX);
        assert_eq!(m.read(0x150), 1 << src::FROM_CPU0);
        assert_eq!(m.read(0x160), 0);
    }

    /// esp-hal's vectored handler reads these to find the source behind a CPU line; a software
    /// interrupt is the FreeRTOS/embassy yield that exercises it first.
    #[test]
    fn refresh_lines_publishes_the_asserted_source_to_the_status_registers() {
        let mut p = Peripherals::new([0; 6]);
        // The map register holds the CLIC ID (external line 1 -> ID 17, interrupt_clic.c:17).
        p.intmtx.map[src::FROM_CPU0] = 17;
        assert_eq!(p.read32(0x6001_0150), 0);

        p.write32(0x600c_5090, 1); // INTPRI_CPU_INTR_FROM_CPU_0
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0150), 1 << src::FROM_CPU0);
        // The stored ID is the input bit, not a PLIC level bit.
        assert_eq!(p.clic.input, 1u64 << 17);
        assert!(!p.refresh_lines());

        p.write32(0x600c_5090, 0);
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0150), 0);
        assert_eq!(p.clic.input, 0);

        // A map value below the external ID range is unrouted (0 is ETS_INVALID_INUM):
        // the old line semantics presented it at ID 17 and double-shifted real routes.
        p.intmtx.map[src::FROM_CPU0] = 1;
        p.write32(0x600c_5090, 1);
        assert!(p.refresh_lines());
        assert_eq!(p.clic.input, 0);
    }
}

#[cfg(test)]
mod clic_tests {
    use esp_periph::clic::ClicCore;

    /// Program one ID's control word the way the ROM does: byte stores to IP/IE/ATTR/CTL
    /// (esp_rom `esprv_intc_int_enable/set_type/set_priority`, at CTRL + id*4 + 1/2/3).
    fn prog(c: &mut ClicCore, id: usize, prio: u32, trig: u32, shv: bool) {
        c.write(0x1000 + 4 * id as u32, (prio << 5) << 24 | (trig << 17) | u32::from(shv) << 16 | 1 << 8, 0xf);
    }

    #[test]
    fn claim_returns_highest_priority_pending_id() {
        let mut c = ClicCore::default();
        prog(&mut c, 19, 1, 0, false);
        prog(&mut c, 20, 2, 0, false);
        c.set_input((1u64 << 19) | (1 << 20));
        assert_eq!(c.candidate().map(|(id, _)| id), Some(20), "level-shifted priority 2 beats 1");
        c.set_input(1 << 19);
        assert_eq!(c.candidate().map(|(id, _)| id), Some(19), "level pending follows its input");
        c.set_input(0);
        assert_eq!(c.candidate(), None);
    }

    #[test]
    fn threshold_masks_at_and_below_its_level() {
        let mut c = ClicCore::default();
        prog(&mut c, 19, 1, 0, false);
        prog(&mut c, 20, 2, 0, false);
        // Threshold byte for level 1: (1 << 5) | 0x1f, at bits 31:24 (clic_reg.h:66-72;
        // the standard-CLIC CSR form is NLBITS_TO_BYTE, interrupt_clic.h NLBITS_TO_BYTE).
        c.write(0x8, ((1 << 5) | 0x1f) << 24, 0xf);
        c.set_input((1u64 << 19) | (1 << 20));
        assert_eq!(c.candidate().map(|(id, _)| id), Some(20), "level 2 is strictly above a level-1 threshold");
        c.set_input(1 << 19);
        assert_eq!(c.candidate(), None, "level 1 is not strictly above a level-1 threshold");
    }

    #[test]
    fn edge_latches_until_taken_then_rearms() {
        let mut c = ClicCore::default();
        prog(&mut c, 21, 1, 1, true); // rising-edge (TRIG=01), hardware-vectored
        c.set_input(1 << 21);
        assert_eq!(c.candidate().map(|(id, _)| id), Some(21));
        c.set_input(0);
        assert_eq!(c.candidate().map(|(id, _)| id), Some(21), "edge pending survives the input falling");
        c.taken(21); // the core took it hardware-vectored: complete
        assert_eq!(c.candidate(), None);
        c.set_input(1 << 21); // next rising edge re-arms
        assert_eq!(c.candidate().map(|(id, _)| id), Some(21));
    }

    #[test]
    fn config_and_info_readbacks_match_the_header() {
        let c = ClicCore::default();
        // INT_INFO: NUM_INT 48 at [12:0], VERSION 0 at [20:13], CTLBITS 3 at [24:21]
        // (clic_reg.h:45-64); INT_CONFIG: NVBITS reads 1 (esp_periph clic model).
        assert_eq!(c.read(0x4), 48 | 3 << 21);
        assert_eq!(c.read(0x0) & 1, 1);
    }
}

#[cfg(test)]
mod etm_tests {
    use super::*;

    const ETM: u32 = 0x6001_3000;
    const GPIO: u32 = 0x6009_1000;
    const TIMG0: u32 = 0x6000_8000;
    const SYSTIMER: u32 = 0x6000_a000;

    fn wire(p: &mut Peripherals, ch: u32, evt: u32, task: u32, enable: bool) {
        p.write32(ETM + 0x18 + 8 * ch, evt);
        p.write32(ETM + 0x18 + 8 * ch + 4, task);
        if enable { p.write32(ETM + 0x04, 1 << ch); }
    }

    /// TG0 T0 counting up at 1 MHz (80 MHz APB / 80), autoreload at 100, load 0.
    fn alarm_timer(p: &mut Peripherals) {
        p.write32(TIMG0, (1 << 31) | (1 << 30) | (1 << 29) | (1 << 10) | (80 << 13));
        p.write32(TIMG0 + 0x10, 100);
        p.write32(TIMG0 + 0x18, 0);
        p.write32(TIMG0 + 0x20, 0);
    }

    fn bind_gpio_task(p: &mut Peripherals, pin: u32) {
        // GPIO_EXT_ETM_TASK_P0_CFG (GPIO + 0xfa0): pin's byte = en | channel 0 << 1.
        p.write32(GPIO + 0xfa0, 1 << (8 * (pin % 4)));
        p.write32(GPIO + 0x38, 1 << pin);                    // ENABLE_W1TS (C5 +0x34 block, gpio_reg.h:152)
    }

    #[test]
    fn strap_decode_matches_the_mask_rom_branches() {
        // Default (unbonded) pads resolve high -> strap bits 1..5 set -> SPI boot
        // (io_mux_reg.h:287 `1XXXX`), and Peripherals::new seeds exactly that word.
        let all_high = (1u64 << 29) - 1;
        assert_eq!(strap_word_from_levels(all_high), 0x3e);
        assert_eq!(decode_boot_mode(strap_word_from_levels(all_high)), BootMode::SpiFlash);
        assert_eq!(Peripherals::new([0; 6]).gpio.strap, 0x3e, "seeded strap word");
        // ROM branch masks (esp32c5_rev0 main): bit4 SPI, (S&30)==4 UART0,
        // (S&31)==0 USB, (S&24)==8 joint DOWNLOAD, (S&30)==2 SPI download, ==6 assert.
        assert_eq!(decode_boot_mode(0x10), BootMode::SpiFlash);
        assert_eq!(decode_boot_mode(0x04), BootMode::Uart0Download);
        assert_eq!(decode_boot_mode(0x00), BootMode::UsbDownload);
        assert_eq!(decode_boot_mode(0x08), BootMode::JointDownload);
        assert_eq!(decode_boot_mode(0x02), BootMode::SpiDownload);
        assert_eq!(decode_boot_mode(0x06), BootMode::Invalid);
        // Pad-level seam: pulling GPIO28 (bit4) and GPIO27/GPIO3/GPIO2 low latches
        // the all-zero word the ROM reports as `boot:0x0 (USB_BOOT)`.
        let usb = all_high & !((1u64 << 28) | (1u64 << 27) | (1u64 << 3) | (1u64 << 2));
        assert_eq!(strap_word_from_levels(usb) & 0x1e, 0);
        assert_eq!(decode_boot_mode(strap_word_from_levels(usb)), BootMode::UsbDownload);
    }

    #[test]
    fn gptimer_alarm_toggles_gpio_exact_count() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 47, 17, true);                       // TG0_EVT_CNT_CMP_TIMER0=47 -> GPIO_TASK_CH0_TOGGLE=17
        // APB stays 80 MHz at the 240 MHz point (÷3), so the same 350 steps take ×3/2 cycles.
        p.tick(24_000 * 3 + 12_000);                          // 350 steps: alarms at 100/200/300
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "three toggles from low");
        p.tick(24_000);                                      // one more alarm
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0, "fourth toggle");
    }

    #[test]
    fn tg0_alarm_fires_idf_event_47_not_48() {
        // IDF v5.5.4 soc_etm_source.h:55-56: TG0_EVT_CNT_CMP_TIMER0 = 47, TIMER1 = 48
        // (timer 1 is not modelled on this chip, soc_caps.h TIMERS_PER_GROUP=1), so a
        // TG0 T0 alarm must drive event 47 channels only — wiring 48 (the C6 TIMER0 id)
        // must stay dead. Pins the header numbering end-to-end through dispatch.
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 48, 17, true);
        p.tick(24_000 * 3 + 12_000);                          // 350 steps: alarms at 100/200/300
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0, "event 48 is TG0 TIMER1 here; TG0 T0 alarms must not fire it");
        wire(&mut p, 0, 47, 17, true);
        p.tick(24_000);                                      // one more alarm
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "event 47 is TG0_EVT_CNT_CMP_TIMER0 (soc_etm_source.h:55)");
    }

    #[test]
    fn disabled_channel_does_not_fire() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 47, 17, true);
        p.write32(ETM + 0x08, 1);                            // CH_ENA_AD0_CLR ch0
        p.tick(32_000);
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0);
    }

    #[test]
    fn gpio_rising_edge_captures_gptimer_count() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(TIMG0, (1 << 31) | (1 << 30) | (80 << 13));   // EN|INC, no alarm
        p.write32(TIMG0 + 0x18, 0);
        p.write32(TIMG0 + 0x20, 0);
        p.write32(GPIO + 0xf60, 0x80);                       // event ch0 <- pin 0, enabled
        wire(&mut p, 0, 1, 85, true);                        // GPIO rise ch0=1 -> TG0_TASK_CNT_CAP_TIMER0=85
        p.tick(24_000 * 5);                                  // 500 counter steps (APB 80 MHz at ÷3)
        assert!(p.gpio.set_input(0, false));
        assert!(p.gpio.set_input(0, true));
        p.etm_dispatch();
        assert_eq!(p.timg[0].t[0].latch, 500);
        assert_eq!(p.read32(TIMG0 + 0x04), 500);
        p.gpio.input_changes.clear();                        // what the bus's PCNT drain does
    }

    #[test]
    fn systimer_compare_sets_gpio() {
        let mut p = Peripherals::new([0; 6]);
        bind_gpio_task(&mut p, 2);
        wire(&mut p, 0, 51, 1, true);                        // SYSTIMER_EVT_CNT_CMP0=51 -> GPIO_TASK_CH0_SET=1
        p.write32(SYSTIMER, (1 << 30) | (1 << 24));
        p.write32(SYSTIMER + 0x20, 1600);
        p.write32(SYSTIMER + 0x34, 0);
        p.write32(SYSTIMER + 0x50, 1);                       // COMP0_LOAD
        p.tick(24_000);                                      // 1600 systimer ticks at /15 (16 MHz)
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 4, 4);
    }

    #[test]
    fn mcpwm_tez_stops_gptimer() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        p.mcpwm.clock_enabled = true;
        p.mcpwm.source_hz = 80_000_000;
        Device::write(&mut p.mcpwm, 0, 15);
        Device::write(&mut p.mcpwm, 4, (99 << 8) | 9);
        Device::write(&mut p.mcpwm, 8, 2 | (1 << 3));
        wire(&mut p, 0, 57, 83, true);                       // MCPWM0_EVT_TIMER0_TEZ=57 -> TG0_TASK_CNT_STOP_TIMER0=83
        Device::tick(&mut p.mcpwm, 16_000);                  // one wrap
        assert_ne!(p.timg[0].t[0].config & (1 << 31), 0, "still running before dispatch");
        p.etm_dispatch();
        assert_eq!(p.timg[0].t[0].config & (1 << 31), 0, "TEZ stopped the timer at its tick");
    }

    #[test]
    fn unmodelled_enabled_channel_is_flagged() {
        let mut p = Peripherals::new([0; 6]);
        wire(&mut p, 5, 27, 17, true);                       // LEDC_EVT_DUTY_CHNG_END_CH0=27 (C5): unmodelled
        assert_eq!(p.etm.warned >> 5 & 1, 1);
        wire(&mut p, 6, 47, 17, true);                       // modelled pair (TG0 alarm 47) stays quiet
        assert_eq!(p.etm.warned >> 6 & 1, 0);
    }
}

#[cfg(test)]
mod flash_encryption_tests {
    use super::*;

    /// Mounted-path proof: guest burns KEY0, SPI_BOOT_CRYPT_CNT,
    /// SECURE_BOOT_EN and SECURE_BOOT_SHA384_EN through the eFuse PGM window
    /// at DR_REG_EFUSE_BASE 0x600B4800 (IDF v5.5.4
    /// `soc/esp32c5/register/soc/reg_base.h:107`; block 0xb4 +0x800 in the
    /// table above), then drives the XTS registers carved out of SPIMEM0 at
    /// 0x60002000+0x300 (`spi_mem_c_reg.h:3627,3640,3654,3667,3681`).
    /// Ciphertext is the espsecure AES-XTS vector for keyfile 0x00..0x1f at
    /// 0x1000 (pinned in `esp-periph`).
    #[test]
    fn xts_flash_encryption_mounts_and_secure_boot_en_reads_back() {
        const EFUSE: u32 = 0x600b_4800;
        const XTS: u32 = 0x6000_2000; // SPIMEM0; XTS plain at +0x300
        let mut p = Peripherals::new([0; 6]);
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled() && !p.secure_boot_sha384_enabled());
        assert_eq!(p.xts_flash_key(), None);
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d8, (4 << 2) | 2); // PGM_CMD block 4 (KEY0)
        p.write32(EFUSE + 8, (1 << 16) | (4 << 22)); // CNT=001 at [18:16], KEY_PURPOSE_0=XTS_AES_128_KEY at [26:22]
        p.write32(EFUSE + 12, 1 << 25); // SECURE_BOOT_EN at RD_REPEAT_DATA2 bit25
        p.write32(EFUSE + 16, 1 << 31); // SECURE_BOOT_SHA384_EN at RD_REPEAT_DATA3 bit31
        p.write32(EFUSE + 0x1d8, 2); // PGM_CMD block 0
        assert!(p.flash_encryption_enabled() && p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled() && p.secure_boot_sha384_enabled());
        assert_ne!(p.read32(EFUSE + 0x38) & (1 << 25), 0, "SECURE_BOOT_EN guest readback");
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        p.write32(XTS + 0x340, 1); // LINESIZE: 32 bytes
        p.write32(XTS + 0x344, 0); // DESTINATION: flash
        p.write32(XTS + 0x348, 0x1000);
        let plain: Vec<u8> = (0..32).collect();
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(XTS + 0x34c, 1); // TRIGGER
        assert_eq!(p.read32(XTS + 0x358), 2, "STATE RELEASE");
        p.write32(XTS + 0x350, 1); // RELEASE
        assert_eq!(p.read32(XTS + 0x358), 3, "STATE USE");
        let mut cipher = [0u8; 32];
        for (i, slot) in cipher.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&p.read32(XTS + 0x300 + 4 * i as u32).to_le_bytes());
        }
        assert_eq!(cipher.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3", "espsecure AES-XTS vector via the mount");
        let key = p.xts_flash_key().unwrap();
        esp_periph::xts_aes_crypt(&key, 0x1000, &mut cipher, false);
        assert_eq!(cipher.to_vec(), plain, "decrypt(encrypt(x)) == x");
        assert_eq!(p.read32(XTS + 0x3fc) & 0x7ff, 0x40, "SPIMEM DATE at +0x3fc via spi0");
        // Even CNT parity refuses TRIGGER.
        p.write32(EFUSE + 0x1d8, 1); // READ_CMD clears PGM window
        p.write32(EFUSE + 8, 1 << 17);
        p.write32(EFUSE + 0x1d8, 2);
        assert!(!p.flash_encryption_enabled(), "even SPI_BOOT_CRYPT_CNT parity");
        p.write32(XTS + 0x354, 1); // DESTROY
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(XTS + 0x34c, 1);
        assert_eq!(p.read32(XTS + 0x358), 0, "STATE stays IDLE on even parity");
        assert_eq!(p.read32(XTS + 0x300), u32::from_le_bytes([0, 1, 2, 3]), "plaintext window unchanged");
    }
}

#[cfg(test)]
mod key_manager_tests {
    use super::*;

    // Known-answer vectors from IDF v5.5.4's HAL key-manager test app
    // (`components/hal/test_apps/crypto/main/key_manager/key_manager_test_cases.h`,
    // generated by `gen_key_manager_test_cases.py` in the same directory):
    // AES-mode deployment of the XTS-AES-128/256 keys, plaintext 0x01..=0x80,
    // first XTS entry (32 bytes at flash 0x160000). The deployed keys are the
    // generator's k1_32 / k1_64 (committed k1.bin / k1_64.bin in v6.1's tree).
    const KM: u32 = 0x6008_7000;
    const XTS: u32 = 0x6000_2000;
    const EFUSE: u32 = 0x600b_4800;
    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
    const INIT_KEY: &str = "ee8995da3c8a4383a94b255b047ef157b8e806458776ee1b4e2e55a71f25e194";
    const K2_INFO: &str = "8f963347e1a557e92a51a9be4884254e6f501c45dbb6faeb35d227913f6757d9cb55e42b1816e7ce6cf2587117762a8605e737457134caaf6007dff4d2ee3d4b";
    const K1_ENC_128: &str = "e0e841e3d09271844b021eec14ddaff839f96a8d1bd7643b7ba6054201fbabe1";
    const K1_128: &str = "2c92b7f54210f162f7ad823ae40313e7170f7073f178d9cb63b948cd4bb07b06";
    const K1_ENC_256: [&str; 2] = ["37cf5b9e08263631d7513c330d5d03ad486ebe82cea9c8d5981124cc83f8f953", "84f70906a3f2c75f0843fde92eab32f331d44ff4f61da1c71f2c11ca9f2126aa"];
    const K1_256: &str = "35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c22274780035e111aaf8a97b029d6b69bc1a35f576f3e52091e00a1b95dac6a8ccc8655c02c";
    const XTS128_CT: &str = "0d0233692f0f6f3ed1f03d3863e345e101e2de88f24e94a222fe016ee0f5167c";
    const XTS256_CT: &str = "3dab5b968fa55b6fcb82cb3a94a0a63ec659de610eb48f9903ffaf24116e3b3b";
    const ECDH0_K1: &str = K1_128;
    const ECDH0_K1_G: &str = "258c484d0b4d3fbfdecf00c94b0bf114b43197795ad34872442dab7629b98b05f56bfbb4e4de8183a70a90e4334192aac5ed93e0762be24bdda28ee1c9e29450";

    fn km_wr_mem(p: &mut Peripherals, off: u32, data: &[u8]) {
        for (i, w) in data.as_chunks::<4>().0.iter().enumerate() { p.write32(KM + off + 4 * i as u32, u32::from_le_bytes(*w)); }
    }
    fn km_rd_mem(p: &mut Peripherals, off: u32, len: usize) -> Vec<u8> {
        (0..len).map(|i| (p.read32(KM + off + 4 * (i as u32 / 4)) >> (8 * (i as u32 % 4))) as u8).collect()
    }
    /// esp_key_mgr.c AES-deploy register sequence (minus the HUK step, which
    /// is the still-blocked HUK generator — see the KeyManager doc): CONF,
    /// flash-key-len, sw-init selection, START->LOAD, write memories,
    /// CONTINUE->GAIN, CONTINUE->IDLE. Returns the GAIN-state recovery blob.
    fn km_deploy_aes(p: &mut Peripherals, purpose: u32, k1_enc: &[u8], use_sw_init: bool) -> Vec<u8> {
        p.write32(KM + 0x20, 1 | purpose << 3); // KGEN_MODE=AES, KEY_PURPOSE
        let mut statik = p.read32(KM + 0x18);
        if purpose == 3 || purpose == 4 { statik |= 1 << 11; } // FLASH_KEY_LEN=256 (esp_key_mgr.c:283-285)
        if use_sw_init { statik |= 1 << 10; } else { statik &= !(1 << 10); }
        p.write32(KM + 0x18, statik);
        p.write32(KM + 0x24, 1); // START at IDLE
        assert_eq!(p.read32(KM + 0x28), 1, "LOAD after START");
        if use_sw_init { km_wr_mem(p, 0x180, &hx(INIT_KEY)); }
        km_wr_mem(p, 0x100, &hx(K2_INFO)); // assist = k2_info
        km_wr_mem(p, 0x140, k1_enc);       // public = k1_encrypted
        p.write32(KM + 0x24, 2); // CONTINUE at LOAD
        assert_eq!(p.read32(KM + 0x28), 2, "GAIN after CONTINUE");
        let blob = km_rd_mem(p, 0x140, 64);
        p.write32(KM + 0x24, 2); // CONTINUE at GAIN
        assert_eq!(p.read32(KM + 0x28), 0, "IDLE after completion");
        blob
    }
    fn enable_cnt(p: &mut Peripherals, data1: u32) {
        p.write32(EFUSE + 0x1d8, 1); // READ_CMD clears PGM window
        p.write32(EFUSE + 8, data1);
        p.write32(EFUSE + 0x1d8, 2); // PGM_CMD block 0 commits RD_REPEAT_DATA1
        assert!(p.flash_encryption_enabled());
    }
    fn xts_encrypt32(p: &mut Peripherals, addr: u32, plain: &[u8; 32]) -> Vec<u8> {
        p.write32(XTS + 0x340, 1); p.write32(XTS + 0x344, 0); p.write32(XTS + 0x348, addr);
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() { p.write32(XTS + 0x300 + 4 * i as u32, u32::from_le_bytes(*w)); }
        p.write32(XTS + 0x34c, 1);
        assert_eq!(p.read32(XTS + 0x358), 2, "STATE RELEASE");
        p.write32(XTS + 0x350, 1);
        assert_eq!(p.read32(XTS + 0x358), 3, "STATE USE");
        (0..32).map(|i| (p.read32(XTS + 0x300 + 4 * (i as u32 / 4)) >> (8 * (i as u32 % 4))) as u8).collect()
    }

    #[test]
    fn km_aes128_deploy_matches_idf_kat_and_feeds_flash_encryption() {
        let mut p = Peripherals::new([0; 6]);
        let blob = km_deploy_aes(&mut p, 5, &hx(K1_ENC_128), true);
        assert_eq!(p.read32(KM + 0x2c), 1, "RESULT success at GAIN (sticky through IDLE)");
        assert_ne!(p.read32(KM + 0x30) & 4, 0, "KEY_VLD flash bit (purpose 5)");
        assert_eq!(p.read32(KM + 0x08), 7, "PREP|PROC|POST raw interrupts latched");
        assert_ne!(blob, hx(K1_ENC_128), "recovery blob replaced the k1_encrypted input");
        assert!(blob.iter().any(|&b| b != 0));
        p.write32(KM + 0x14, 7); assert_eq!(p.read32(KM + 0x08), 0, "INT_CLR clears raw");
        assert_eq!(p.xts_flash_key().unwrap(), hx(K1_128), "deployed XTS key is the KAT k1");
        enable_cnt(&mut p, 1 << 16);
        let plain: [u8; 32] = (1..=32).collect::<Vec<u8>>().try_into().unwrap();
        assert_eq!(xts_encrypt32(&mut p, 0x160000, &plain), hx(XTS128_CT), "IDF XTS-AES-128 KAT ciphertext via the KM key");
    }

    #[test]
    fn km_aes256_two_stage_deploy_matches_kat() {
        let mut p = Peripherals::new([0; 6]);
        // First half: esp_key_mgr does not check KEY_VLD yet (its
        // FLASH_256_1 exemption); the flash bit sets only on completion.
        p.write32(KM + 0x20, 1 | 3 << 3);
        let statik = p.read32(KM + 0x18);
        p.write32(KM + 0x18, (statik & !(1 << 10)) | (1 << 11) | (1 << 10));
        p.write32(KM + 0x24, 1);
        km_wr_mem(&mut p, 0x180, &hx(INIT_KEY));
        km_wr_mem(&mut p, 0x100, &hx(K2_INFO));
        km_wr_mem(&mut p, 0x140, &hx(K1_ENC_256[0]));
        p.write32(KM + 0x24, 2);
        assert_eq!(p.read32(KM + 0x2c), 1, "first half RESULT");
        assert_eq!(p.read32(KM + 0x30) & 4, 0, "flash KEY_VLD waits for the second half");
        p.write32(KM + 0x24, 2);
        let blob2 = km_deploy_aes(&mut p, 4, &hx(K1_ENC_256[1]), true);
        assert_ne!(p.read32(KM + 0x30) & 4, 0, "flash KEY_VLD after purpose 4");
        assert!(blob2.iter().any(|&b| b != 0));
        assert_eq!(p.xts_flash_key().unwrap(), hx(K1_256), "assembled 64-byte XTS key");
        enable_cnt(&mut p, 1 << 16);
        let plain: [u8; 32] = (1..=32).collect::<Vec<u8>>().try_into().unwrap();
        assert_eq!(xts_encrypt32(&mut p, 0x160000, &plain), hx(XTS256_CT), "IDF XTS-AES-256 KAT ciphertext via the KM key");
    }

    #[test]
    fn km_aes_deploy_with_burned_km_init_key() {
        let mut p = Peripherals::new([0; 6]);
        // Burn KEY0 = INIT_KEY storage as-is (espefuse does not reverse
        // KM_INIT_KEY), purpose 12 at KEY_PURPOSE_0 [26:22] of RD_REPEAT_DATA1.
        for (i, w) in hx(INIT_KEY).as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d8, (4 << 2) | 2);
        p.write32(EFUSE + 8, 12 << 22);
        p.write32(EFUSE + 0x1d8, 2);
        assert_eq!(p.efuse_km_init_key().unwrap().to_vec(), hx(INIT_KEY));
        // STATIC bit10 = 0 (reset): KM must use the eFuse init key seeded by
        // pre_access on the KEYMNG block.
        let _ = km_deploy_aes(&mut p, 5, &hx(K1_ENC_128), false);
        assert_eq!(p.read32(KM + 0x2c), 1, "eFuse-init AES deploy succeeded");
        assert_eq!(p.xts_flash_key().unwrap(), hx(K1_128));
    }

    #[test]
    fn km_recover_mode_redeploys_the_same_key() {
        // Round-trip through the emulator's placeholder recovery format
        // (NOT the silicon HUK-bound format — see the KeyManager doc).
        let mut p = Peripherals::new([0; 6]);
        let blob = km_deploy_aes(&mut p, 5, &hx(K1_ENC_128), true);
        let mut p2 = Peripherals::new([0; 6]);
        p2.write32(KM + 0x20, 4 | 5 << 3); // RECOVER, purpose flash_128
        p2.write32(KM + 0x24, 1);
        assert_eq!(p2.read32(KM + 0x28), 1);
        km_wr_mem(&mut p2, 0x100, &blob); // assist = key_info from deploy
        p2.write32(KM + 0x24, 2);
        assert_eq!(p2.read32(KM + 0x2c), 1, "recovery RESULT");
        assert_ne!(p2.read32(KM + 0x30) & 4, 0, "recovered key valid");
        p2.write32(KM + 0x24, 2);
        assert_eq!(p2.xts_flash_key().unwrap(), hx(K1_128), "recovered key equals the deployed key");
        // A blob bound to purpose 5 must not open as purpose 4.
        let mut p3 = Peripherals::new([0; 6]);
        p3.write32(KM + 0x20, 4 | 4 << 3);
        p3.write32(KM + 0x24, 1);
        km_wr_mem(&mut p3, 0x100, &blob);
        p3.write32(KM + 0x24, 2);
        assert_eq!(p3.read32(KM + 0x2c), 0, "purpose-mismatched blob refused");
        assert_eq!(p3.keymgr.flash_key_km(), None);
    }

    #[test]
    fn km_ecdh0_deploy_derives_shared_x_and_exports_k2_g() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(KM + 0x20, 2 | 5 << 3); // ECDH0, purpose flash_128
        p.write32(KM + 0x24, 1);
        km_wr_mem(&mut p, 0x140, &hx(ECDH0_K1_G)); // public = k1_G (xLE||yLE)
        p.write32(KM + 0x24, 2);
        assert_eq!(p.read32(KM + 0x2c), 1, "ECDH0 RESULT");
        let k2_g = km_rd_mem(&mut p, 0x100, 64); // assist at GAIN = k2_G
        // Independent direction: host-side x(k1 * k2_G) (the IDF v6.1
        // km_ecdh0_verify computation) must equal the KM-deployed key.
        let (x_le, y_le) = k2_g.split_at(32);
        let mut xb = [0u8; 32]; xb.copy_from_slice(x_le); xb.reverse();
        let mut yb = [0u8; 32]; yb.copy_from_slice(y_le); yb.reverse();
        let k1: [u8; 32] = hx(ECDH0_K1).try_into().unwrap();
        let (expect_x, _) = esp_periph::crypto::p256_scalar_mul_point_be(&k1, &xb, &yb).expect("exported k2_G is on-curve");
        assert_eq!(p.keymgr.flash_key_km().unwrap(), expect_x.to_vec());
        p.write32(KM + 0x24, 2);
        // FE round-trip (labelled: the ephemeral scalar is modelled RNG,
        // so there is no fixed ciphertext KAT for ECDH0).
        enable_cnt(&mut p, 1 << 16);
        let plain: [u8; 32] = (1..=32).collect::<Vec<u8>>().try_into().unwrap();
        let mut ct = xts_encrypt32(&mut p, 0x160000, &plain);
        assert_ne!(ct, plain);
        esp_periph::xts_aes_crypt(&expect_x, 0x160000, &mut ct, false);
        assert_eq!(ct, plain, "FE encrypt/decrypt round-trip under the ECDH0 key");
        // Off-curve input point refuses.
        let mut p2 = Peripherals::new([0; 6]);
        let mut bad = hx(ECDH0_K1_G); let last = bad.len() - 1; bad[last] ^= 1;
        p2.write32(KM + 0x20, 2 | 5 << 3);
        p2.write32(KM + 0x24, 1);
        km_wr_mem(&mut p2, 0x140, &bad);
        p2.write32(KM + 0x24, 2);
        assert_eq!(p2.read32(KM + 0x2c), 0, "off-curve k1_G refused");
        assert_eq!(p2.keymgr.flash_key_km(), None);
    }

    #[test]
    fn km_force_use_and_use_efuse_precedence_over_direct_key() {
        let mut p = Peripherals::new([0; 6]);
        // Direct key: KEY0 storage reversed (0..31), purpose 4, CNT odd.
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() { p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w)); }
        p.write32(EFUSE + 0x1d8, (4 << 2) | 2);
        enable_cnt(&mut p, (1 << 16) | (4 << 22));
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "direct key before KM deploy");
        // FORCE_USE_KEY_MANAGER_KEY flash subfield (DATA1 bit11): the direct
        // key must no longer be selected while the KM holds no flash key.
        enable_cnt(&mut p, (1 << 16) | (1 << 11) | (4 << 22));
        assert!(p.efuse_force_use_km_flash());
        assert_eq!(p.xts_flash_key(), None, "forced KM key absent: no direct fallback");
        // RANDOM deploy purpose 5 (modelled RNG): forced selection now
        // returns the KM key, never the direct one.
        p.write32(KM + 0x20, 5 << 3);
        p.write32(KM + 0x24, 1); p.write32(KM + 0x24, 2); p.write32(KM + 0x24, 2);
        assert_eq!(p.read32(KM + 0x2c), 1);
        let km_key = p.xts_flash_key().unwrap();
        assert_eq!(km_key.len(), 32);
        assert_ne!(km_key, (0..32u8).collect::<Vec<_>>());
        // A fresh instance walks the same modelled-RNG sequence.
        let mut p2 = Peripherals::new([0; 6]);
        p2.write32(KM + 0x20, 5 << 3);
        p2.write32(KM + 0x24, 1); p2.write32(KM + 0x24, 2);
        assert_eq!(p2.keymgr.flash_key_km().unwrap(), km_key, "modelled RNG is deterministic per instance sequence");
        // Without FORCE (fresh instance; eFuse PGM bits only burn, they do
        // not clear), STATIC use-efuse-flash bit1 selects the direct key
        // even though the KM slot is populated — and clearing it reselects KM.
        let mut p4 = Peripherals::new([0; 6]);
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() { p4.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w)); }
        p4.write32(EFUSE + 0x1d8, (4 << 2) | 2);
        enable_cnt(&mut p4, (1 << 16) | (4 << 22));
        p4.write32(KM + 0x20, 5 << 3);
        p4.write32(KM + 0x24, 1); p4.write32(KM + 0x24, 2); p4.write32(KM + 0x24, 2);
        assert_eq!(p4.xts_flash_key().unwrap(), km_key, "KM-own selected by default (STATIC bit1=0)");
        let statik = p4.read32(KM + 0x18);
        p4.write32(KM + 0x18, statik | 2);
        assert_eq!(p4.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "use-efuse bit selects the direct key");
        let statik = p4.read32(KM + 0x18);
        p4.write32(KM + 0x18, statik & !2);
        assert_eq!(p4.xts_flash_key().unwrap(), km_key, "clearing use-efuse reselects the KM key");
    }

    #[test]
    fn km_start_continue_discipline_and_refusals() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(KM + 0x24, 2); // CONTINUE at IDLE: no-op
        assert_eq!(p.read32(KM + 0x28), 0);
        p.write32(KM + 0x24, 1); // START
        assert_eq!(p.read32(KM + 0x28), 1);
        p.write32(KM + 0x24, 1); // START again at LOAD: no-op
        assert_eq!(p.read32(KM + 0x28), 1);
        p.write32(KM + 0x24, 2); // purpose 0 / random: reserved purpose refuses
        assert_eq!(p.read32(KM + 0x2c), 0);
        assert_eq!(p.read32(KM + 0x30), 0);
        p.write32(KM + 0x24, 2);
        assert_eq!(p.read32(KM + 0x28), 0);
        // AES mode with neither SW init (STATIC bit10=0) nor a burned
        // KM_INIT_KEY refuses; EXPORT mode has no sourced derivation.
        for mode in [1u32, 5] {
            let mut q = Peripherals::new([0; 6]);
            q.write32(KM + 0x20, mode | 5 << 3);
            q.write32(KM + 0x24, 1); q.write32(KM + 0x24, 2);
            assert_eq!(q.read32(KM + 0x2c), 0, "mode {mode} refuses without its sourced inputs");
            assert_eq!(q.keymgr.flash_key_km(), None);
        }
        assert_eq!(p.read32(KM + 0x34), 0, "HUK_VLD stays 0 (HUK generation blocked)");
    }
}

#[cfg(test)]
mod efuse_c5_tests {
    use super::*;

    /// RD_MAC_SYS2 (EFUSE + 0x4C) packs per IDF v5.5.4 `soc/esp32c5/register/soc/
    /// efuse_reg.h` (`:836`): WAFER_MINOR [3:0] (`_S` 0), WAFER_MAJOR [5:4] (`_S` 4),
    /// BLK_MINOR [10:8] (`_S` 8), BLK_MAJOR [12:11] (`_S` 11), FLASH_CAP [15:13]
    /// (`_S` 13), FLASH_VENDOR [18:16] (`_S` 16), PKG_VERSION [28:26] (`_S` 26).
    /// Wafer v1.0 / blk v0.3 / flash-cap 1 / vendor 1 / pkg 1 is `0x0401_2310` — the
    /// word stock boots previously needed via `--efuse-regs`.
    #[test]
    fn efuse_c5_rd_mac_sys2_word_matches_header_layout() {
        let e = efuse_c5([0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdc], 1, 0, 1, 0, 3);
        let w = e.ram.read(0x4c);
        assert_eq!(w, 0x0401_2310);
        assert_eq!(w & 0xf, 0, "WAFER_MINOR [3:0]");
        assert_eq!((w >> 4) & 3, 1, "WAFER_MAJOR [5:4]");
        assert_eq!((w >> 8) & 7, 3, "BLK_MINOR [10:8]");
        assert_eq!((w >> 11) & 3, 0, "BLK_MAJOR [12:11]");
        assert_eq!((w >> 13) & 7, 1, "FLASH_CAP [15:13]");
        assert_eq!((w >> 16) & 7, 1, "FLASH_VENDOR [18:16]");
        assert_eq!((w >> 26) & 7, 1, "PKG_VERSION [28:26]");
    }

    /// The default `Peripherals` seed presents wafer v1.0 at RD_MAC_SYS2 through the
    /// bus (EFUSE base `0x600B4800`, `reg_base.h:107`, + 0x4C), so a stock
    /// `CONFIG_ESP32C5_REV_MIN_100` image passes the bootloader revision check with no
    /// `--efuse-regs` seam.
    #[test]
    fn peripherals_seed_wafer_v10_at_rd_mac_sys2() {
        let mut p = Peripherals::new([1, 2, 3, 4, 5, 6]);
        let w = p.read32(0x600b_484c);
        assert_eq!(w & 0xf, 0, "WAFER_MINOR must be 0 for v1.0");
        assert_eq!((w >> 4) & 3, 1, "WAFER_MAJOR must be 1 for v1.0");
        assert_eq!((w >> 8) & 7, 3, "BLK_MINOR v0.3");
    }
}
