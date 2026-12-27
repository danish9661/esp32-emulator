//! ESP32-C61 peripherals.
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
use esp_periph::{efuse_flash_encryption_enabled, efuse_secure_boot_aggressive_revoke_enabled, efuse_secure_boot_enabled, efuse_xts_key, EFUSE_SEC_LAYOUT_C61, XTS_LAYOUT_SPI_MEM};
use esp_periph::{RST_POWERON, RST_SW_CPU, RST_SW_SYS};

pub const CPU_HZ: u64 = 160_000_000;
/// Modelled CLINT_M `mtime` rate. Neither `clint_reg.h` nor the C61 headers publish a separate
/// timer-counter clock for this block, so the counter advances 1:1 with CPU (bus) cycles —
/// unverified against silicon and named as such in C61-DELTA.md. `ClintM::tick` takes CPU
/// cycles and relies on this equality; change both together.
pub const MTIME_HZ: u64 = CPU_HZ;
pub const PERIPH_BASE: u32 = 0x6000_0000;
pub const PERIPH_END: u32 = 0x6010_0000;
/// The CLIC window (IDF v5.5.4 soc/esp32c61/register/soc/clic_reg.h:16-17): configuration at
/// 0x2080_0000 (cliccfg/clicinfo/mintthresh mirror) and one control word per ID at
/// 0x2080_1000 (`CLIC_INT_CTRL_REG(i)`, :74); 48 IDs (`RV_TOTAL_INT_COUNT`,
/// components/hal/include/hal/interrupt_clic_ll.h:22) end the window at +0xc0.
pub const CLIC_BASE: u32 = 0x2080_0000;
pub const CLIC_END: u32 = 0x2080_1100;
/// CLINT_M (IDF v5.5.4 soc/esp32c61/register/soc/reg_base.h:63): software/timer sources on
/// CLIC IDs 3/7, modelled by `ClintM`. The window is 64 KB — mtimecmp at +0x4000 and mtime
/// at +0xbff8 lie beyond the first 4 KB. There is no PLIC window at 0x2000_1000 on this
/// chip (`SOC_INT_PLIC_SUPPORTED` 0, CLIC 1, soc_caps.h:132-133).
pub const CLINT_BASE: u32 = 0x2000_0000;
pub const CLINT_END: u32 = 0x2001_0000;

/// Boot-mode strapping (IDF v5.5.4): the latched strap pads appear in
/// `GPIO_STRAP_REG` at `DR_REG_GPIO_BASE + 0x0` = 0x6009_1000
/// (`soc/esp32c61/register/soc/gpio_reg.h:17`, `GPIO_STRAPPING` [15:0] at
/// :18-24; `reg_base.h:35`). The four boot-mode selects are MTMS/GPIO3
/// ("Boot Mode select 0", `io_mux_reg.h:135`), MTDI/GPIO4 (select 1, :141),
/// GPIO8 (select 2, :162) and GPIO9 (select 3, :168); GPIO7 is the JTAG
/// select (:156) and has no unnamed-in-header strap bit assigned here. The
/// select order lands on bits 0..3 of the strap word: `soc/boot_mode.h:13`
/// (`IS_1XXX(v)`: `(v & 0x08) == 0x08`, i.e. bit3/GPIO9) is
/// `ETS_IS_FAST_FLASH_BOOT` (:51), and the ESP32-C61 datasheet boot-mode
/// table (GPIO9=1 -> SPI boot at any GPIO8; GPIO8=1, GPIO9=0 -> joint
/// download) matches the mask ROM's own branches. The mask ROM
/// (`esp32c61_rev100_rom.elf` `main` at 0x4001cf3e: `lw` from 0x60091000,
/// `andi 8`/`bnez` to the flash-bootloader path, string selection on
/// `S & 15`/`S & 12`) branches on bit3 (SPI_FAST_FLASH_BOOT), `S & 15 == 2`
/// (UART0_BOOT), `S & 15 == 0` (USB_BOOT), `S & 12 == 4 && S & 15 == 6`
/// (DOWNLOAD(USB/UART0/SDIO_REI_FEO)), `S & 15` in {7,4,5} (the other
/// DOWNLOAD(USB/UART0/SDIO_*) joint-download strings), `S & 15 == 1`
/// (SDIO_REI_FEO_V1_BOOT) and `S & 15 == 3` (assert) — the decode below
/// mirrors those masks in ROM order.
pub const GPIO_STRAP_REG: u32 = 0x6009_1000;
/// (pad, GPIO_STRAPPING bit) pairs for the four boot-mode selects above.
pub const STRAP_PINS: [(u8, u32); 4] = [(3, 0), (4, 1), (8, 2), (9, 3)];
/// The strap word latched from pad levels (`input` is the GPIO model's resolved
/// pin levels): unbonded pads retain high in this model (esp-periph gpio reset
/// input all-ones, floating pins resolve high), so the default word is 0xf —
/// bit3 (GPIO9, the one strap pin with a datasheet pull-up default) set, the
/// `1XXX` SPI-fast-flash-boot row.
pub fn strap_word_from_levels(input: u64) -> u32 {
    STRAP_PINS.iter().fold(0, |w, &(pin, bit)| w | (((input >> pin) & 1) as u32) << bit)
}
/// Boot mode decoded from a strap word, per the mask ROM's own branches above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootMode { SpiFlash, Uart0Download, UsbDownload, JointDownload, SdioDownload, Invalid }
pub fn decode_boot_mode(strap: u32) -> BootMode {
    if strap & 8 != 0 { BootMode::SpiFlash }
    else if strap & 15 == 2 { BootMode::Uart0Download }
    else if strap & 15 == 0 { BootMode::UsbDownload }
    else if strap & 15 == 6 { BootMode::JointDownload }
    else if strap & 15 == 1 { BootMode::SdioDownload }
    else if strap & 15 == 3 { BootMode::Invalid }
    else { BootMode::JointDownload }
}

/// Interrupt sources, numbered by the order of the `INTMTX_CORE0_*_MAP_REG` registers (which is
/// also `soc/interrupts.h`'s order on this chip). Only the sources we can assert are listed.
pub mod src {
    // ESP32-C61 numbering (IDF v5.5.4 soc/esp32c61/include/soc/interrupts.h:19-86, implicit
    // enum order; see C61-DELTA.md). Sources the C6 had for MCPWM/PCNT/PARLIO/TWAI/RMT/UHCI/
    // LP_UART/LP_I2C/AES/RSA do not exist on the C61 and are not listed.
    pub const WIFI_MAC: usize = 0; pub const WIFI_PWR: usize = 2;
    pub const LP_TIMER: usize = 7; pub const ZB_MAC: usize = 12; pub const PMU: usize = 13; pub const EFUSE: usize = 14;
    pub const LP_RTC_TIMER: usize = 15; pub const LP_WDT: usize = 16;
    /// software interrupts, raised by writing `INTPRI_CPU_INTR_FROM_CPU_n`: the FreeRTOS yield
    pub const FROM_CPU0: usize = 19;
    pub const GPIO: usize = 27; pub const MSPI: usize = 38; pub const I2S: usize = 39;
    pub const UART0: usize = 40; pub const UART1: usize = 41; pub const UART2: usize = 42; pub const LEDC: usize = 43;
    pub const USB_SERIAL_JTAG: usize = 44; pub const I2C_EXT0: usize = 45;
    pub const TG0_T0: usize = 46; pub const TG0_T1: usize = 47; pub const TG0_WDT: usize = 48;
    pub const TG1_T0: usize = 49; pub const TG1_T1: usize = 50; pub const TG1_WDT: usize = 51;
    pub const SYSTIMER_T0: usize = 52; pub const SYSTIMER_T1: usize = 53; pub const SYSTIMER_T2: usize = 54;
    pub const SLC0: usize = 56;
    pub const DMA_IN_CH0: usize = 58; pub const DMA_OUT_CH0: usize = 60; pub const GPSPI2: usize = 62;
    pub const SHA: usize = 63; pub const ECC: usize = 64; pub const ECDSA: usize = 65;
    pub const COUNT: usize = 66;
}

/// The interrupt matrix (`INTMTX`, 0x60010000): 66 peripheral sources, each mapped to one CLIC
/// interrupt ID, then the three read-only status registers.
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
            // INTMTX_CORE0_INT_STATUS_REG_0..2. The last map register is ECDSA_INTR_MAP at
            // 0x104, so the source map ends exactly where these begin (src::COUNT * 4 == 0x108)
            // and without this arm they fall through to register RAM and read zero -- leaving
            // a vectored handler unable to tell which source fired, so it never clears
            // the latch and a level-triggered line re-fires forever. ESP-IDF v5.5.4,
            // components/soc/esp32c61/register/soc/interrupt_matrix_reg.h:1252,1271.
            0x108..=0x110 => self.status[((off - 0x108) / 4) as usize],
            _ => self.ram.read(off),
        }
    }
    /// The status registers are read-only: a write to them lands in register RAM that
    /// `read` shadows.
    pub fn write(&mut self, off: u32, v: u32) {
        // The routed value is the CLIC interrupt ID itself: IDF's `intr_matrix_route`
        // writes `intr_num + RV_EXTERNAL_INT_OFFSET` (16) into the map register (IDF
        // v5.5.4 components/riscv/interrupt_clic.c:17, include/esp_private/
        // interrupt_clic.h:60-66 for the C61 standard-CLIC target), masked to 6 bits
        // (`RV_INT_MASK`, components/hal/include/hal/interrupt_clic_ll.h:25,46; the C61
        // map field is [5:0], interrupt_matrix_reg.h ECDSA_INTR_MAP 0x3F). External
        // lines 0..31 therefore route as IDs 16..47; 0 (`ETS_INVALID_INUM`,
        // soc/esp32c61/include/soc/soc.h:224) is unrouted, so `refresh_lines` drops
        // IDs below 16.
        match off { off if off < src::COUNT as u32 * 4 => self.map[(off / 4) as usize] = v & 0x3f, _ => self.ram.write(off, v) }
    }
}
impl Device for IntMatrix {
    fn read(&mut self, off: u32) -> u32 { IntMatrix::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { IntMatrix::write(self, off, v); WriteEffect::NONE }
}

/// INTPRI (0x600C5000, reg_base.h:59): on the C61 this block is only the four
/// software-interrupt latches `CPU_INTR_FROM_CPU_0..3` at +0x90..=+0x9c
/// (register/soc/intpri_reg.h:17,29,41,53 — the file is identical to the C5's), each raising
/// its `FROM_CPU` source through the matrix like any peripheral. The C6 clone's PLIC-mirror
/// registers here and at 0x2000_1000 do not exist on the C61 (the CLIC replaced them;
/// `SOC_INT_PLIC_SUPPORTED` 0, soc_caps.h:132); priority/threshold live in the CLIC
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

/// CLINT_M: the core-local software/timer sources. IDs 3 (msip) and 7 (mtip) — the CLIC
/// specification's basic IDs, retained on this standard-CLIC chip (IDF v5.5.4
/// components/riscv/include/esp_private/interrupt_clic.h:60-66). Registers (IDF v5.5.4
/// soc/esp32c61/register/soc/clint_reg.h:14,22,30,38,58,66 — the file is identical to the
/// C5's): msip +0x0, mtimecmplo/hi +0x4000/+0x4004, mtimectl +0x4010, mtimelo/hi
/// +0xbff8/+0xbffc. Both halves of mtimecmp are R/W and mtimelo/hi are RO in the TRM
/// (the generated header marks hi RO and lo R/W); the mtimeloadlo/hi pair at
/// +0x4008/+0x400c is absent from the header — a write to either half loads the full
/// counter from the pair. mtimectl resets with MTIME_EN set (the header's template
/// default 0 is not applied), MTIME_OVF sets when the counter reaches MAX and software
/// clears it by writing 0 (writing 1 has no effect), and MTIME_SAM latches the other
/// half on a read for an atomic 64-bit readback. The mtimeload/SAM/OVF/EN-reset details
/// are carried from the esp32c5 `ClintM` pattern (its TRM §2.8.3) and are not re-sourced
/// from a C61 TRM here — see C61-DELTA.md. Both sources are level-type and gated by the
/// CLIC words for IDs 3/7 — `clicintie[3]` enables msip, the timer pending is
/// `clicintip[7]` and de-asserts by clearing `clicintie[7]` or writing mtimecmp ahead —
/// so pending here only feeds the CLIC input (`refresh_lines`); arbitration stays in
/// `ClicCore`/`Soc::irqs`.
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
    /// CLINT expiry), independent of MTIME_EN.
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
            0xbff8 | 0xbffc => {}   // RO counter halves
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

/// The L1 cache controller. As on the C3 only the "operation finished" bits matter: the ROM and
/// the bootloader kick a sync/lock/preload and poll for done.
pub struct Cache { ram: RegRam }
impl Default for Cache { fn default() -> Self { Self::new() } }
impl Cache {
    pub fn new() -> Self { Cache { ram: RegRam::new() } }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        // C61 offsets (IDF v5.5.4 cache_reg.h): FREEZE_CTRL +0x28 (:92, ENA bit16,
        // DONE bit18), LOCK_CTRL +0x84 (:244, DONE bit2), SYNC_CTRL +0x94 (:319,
        // DONE bit4), PRELOAD_CTRL +0xd4 (:414, DONE bit1), AUTOLOAD_CTRL +0x130
        // (:474, DONE bit1). The C6-clone arms (+0x2c/+0x88/+0x98/+0xd8/+0x134)
        // land on the neighbouring *_MAP/*_ADDR registers here, so the rev100
        // ROM's Cache_Suspend_Autoload poll of AUTOLOAD_DONE never completes.
        match off {
            0x028 => if v & (1 << 16) != 0 { v | (1 << 18) } else { v & !(1 << 18) },   // FREEZE_CTRL: DONE follows ENA
            0x084 => v | (1 << 2),                 // LOCK_CTRL: LOCK_DONE
            0x094 => v | (1 << 4),                 // SYNC_CTRL: SYNC_DONE
            0x0d4 => v | (1 << 1),                 // PRELOAD_CTRL: PRELOAD_DONE
            0x130 => v | (1 << 1),                 // AUTOLOAD_CTRL: AUTOLOAD_DONE
            0x3fc => 36774432,                     // DATE (IDF v5.5.4 soc/esp32c61/register/soc/cache_reg.h:1220)
            _ => v,
        }
    }
    pub fn write(&mut self, off: u32, v: u32) { self.ram.write(off, v); }
}
impl Device for Cache {
    fn read(&mut self, off: u32) -> u32 { Cache::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Cache::write(self, off, v); WriteEffect::NONE }
}

/// The always-on LP system blocks, one device: LP_CLKRST at 0x000 (reset cause, CPU reset),
/// LP_AON at 0x400 (the ten STORE registers, the software-reset bits), LP_WDT at 0x800, LP_TIMER
/// at 0xc00 (the RTC counter both cores read; its alarms interrupt the HP core on source 7 and
/// the LP core through its own LP_INT_* registers). All of it survives a CPU reset.
/// LP_TIMER register offsets and bits: IDF v5.5.4
/// components/soc/esp32c61/register/soc/lp_timer_reg.h (TAR0/1 at +0x00/+0x08 with EN in TARn_HI
/// bit 31, UPDATE +0x10 bit 28, BUF0/1 at +0x14/+0x1c, INT_* at +0x28, LP_INT_* at +0x38; alarm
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
            0xc10 => self.ram.read(off) & !(1 << 27),                                   // MAIN_TIMER_UPDATE self-clears (C61 bit 27, lp_timer_reg.h:83)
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
            0xc10 => { if v & (1 << 27) != 0 { self.time_latch = self.slow_ticks; } self.ram.write(off, v); }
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
/// HP side (+0x160 INT_RAW, +0x164 ST, +0x168 ENA, +0x16c CLR): SW bit 29 is what an LP
/// trigger raises; LP side (+0x170, bit 31 HP_SW_TRIGGER) is what an HP trigger raises and
/// also wakes a sleeping LP core when enabled in LP_CPU_PWR1.wakeup_en (+0x184, bit 0 = HP
/// CPU, bit 4 = LP timer, matching `LP_CORE_LL_WAKEUP_SOURCE_*` in hal/lp_core_ll.h).
/// LP_CPU_PWR0 (+0x180): slp_stall_en bit 29 and slp_reset_en bit 30 gate the sleep_req
/// (PWR1 bit 31) behaviour; bits 0/1 are the RO WAITI_RDY / STALL_RDY status the bus pump
/// maintains. Everything else (power-mode tables the sleep code writes) is register RAM.
/// IDF v5.5.4 components/soc/esp32c61/register/soc/pmu_reg.h (HP INT_RAW :2631,
/// ST :2671, ENA :2711, CLR :2751; LP RAW :2791, ST :2880, ENA :2969, CLR :3058;
/// LP_CPU_PWR0 :3147, PWR1 :3215, HP_LP_CPU_COMM :3234 — all +4 vs the C6 map).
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
/// components/soc/esp32c61/register/soc/lp_uart_struct.h (FIFO +0x00, INT_RAW +0x04, STATUS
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
/// components/soc/esp32c61/register/soc/lpperi_struct.h (interrupt_source "BIT5~BIT0:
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

/// The C61's SPI flash controller is the shared `SpiMem` plus a few status registers of its own:
/// the ROM's `SPI_init` (esp32c61_rev100_rom.elf pc 0x40027db0) polls
/// `SPI_SMEM_AXI_ADDR_CTRL` (+0x178, IDF v5.5.4 spi_mem_c_reg.h:2238) —
/// SPI_MEM_ALL_FIFO_EMPTY bit26 with the AFIFO-empty bits at [30:26], all header
/// default 1 — before touching the flash. (The C6 clone this was copied from reads
/// these bits at +0x170; on the C61 +0x170 is SPI_MEM_AXI_ERR_ADDR, default 0,
/// spi_mem_c_reg.h:2194. Same layout as the C5's SpiMemC5 arm.)
pub struct SpiMemC61(pub SpiMem);
impl Device for SpiMemC61 {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x178 => 0xfc00_0000,                  // ALL_FIFO_EMPTY and every AFIFO empty/idle bit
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
/// synchronously here (the ModemBb pattern in `wifi.rs`): register 14 reads back with
/// bit 7 set, its result bits 4:0 as stored (0, the value the timeout path used).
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

    /// The ROM's regi2c helpers (`esp_rom_hp_regi2c_esp32c61.c` in IDF 5.5.4) drive this
    /// block with CTRL words: a read is a bare `(reg << 8) | block` write, the byte comes
    /// back in [23:16]; a masked write is read-modify-write with bit 24 set. Replay
    /// `rfpll_chgp_cal`'s exact sequence (libphy disassembly, docs/evidence/c6-radio-cca):
    /// block 0x62, register 15 bits 6/5 <- 0, bit 5 <- 1 (start), then poll register 14
    /// bit 7. Before the start write the done bit reads 0; after it, 1 — synchronously,
    /// with the result bits 4:0 reading as stored (0), as on the old timeout path.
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

pub use esp_periph::rmt_compact::RmtCompact as RmtC61;

/// The C61's GDMA: two channels in the AHB-GDMA v2 layout (`AhbLayout::C61`:
/// LINK_ADDR + low LINK control bits, DONE_DES_ADDR in-block; `SOC_AHB_GDMA_VERSION 2`,
/// `SOC_GDMA_PAIRS_PER_GROUP_MAX 2`, IDF v5.5.4 soc/esp32c61 ahb_dma_reg.h),
/// descriptors in SRAM.
pub use esp_periph::gdma::GdmaAhb as GdmaC61;

/// PCR: peripheral clock and reset control. Configuration reads back; the hardware-fixed clock
/// tree fields read their silicon values, because the clock code derives the current CPU
/// frequency from them (SOC_ROOT → HP_ROOT is a fixed ÷3 on the PLL path, XTAL is 40 MHz, the
/// PLL is 480 MHz) and asserts on a divider it cannot explain.
pub struct Pcr { ram: RegRam }
impl Default for Pcr { fn default() -> Self { Self::new() } }
impl Pcr {
    pub fn new() -> Self {
        let mut p = Pcr { ram: RegRam::new() };
        // C61 offsets (IDF v5.5.4 soc/esp32c61/register/soc/pcr_reg.h): PLL_DIV_CLK_EN +0x100
        // (:1760). The C6 AHB seed at +0x11c dropped with its offset (AHB_FREQ_CONF is +0xf4
        // here, :1700; AHB_HS_DIV_NUM field default not re-derived — see C61-DELTA.md).
        p.ram.write(0x100, 0x1f);           // PLL_DIV_CLK_EN: every PLL-derived clock on
        p
    }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            // SYSCLK_CONF +0xe8 (pcr_reg.h:1621): CLK_XTAL_FREQ 40, HS_DIV_NUM 2, LS_DIV_NUM 0 (all HRO)
            0xe8 => (v & 0x00ff_0000) | 40 << 24 | 2 << 8,
            0xec => v | 0x5,                                  // CPU_WAITI_CONF +0xec (pcr_reg.h:1666): CPUPERIOD_SEL 1, PLL_FREQ_SEL 1 (HRO)
            0xfc => 480 << 8 | 20,                            // SYSCLK_FREQ_QUERY_0 +0xfc (pcr_reg.h:1741): PLL 480 MHz, FOSC 20 MHz
            // *_READY bits (RO, default 1, "query after reset"): the mask ROM's
            // uart_hal_init_reset polls PCR_UART0_READY bit 2 after its reset pulse
            // (ROM disassembly, 2026-12-15), so a plain RegRam readback hangs boot
            // there. Audited from the C61 pcr_reg.h (not the C5 offsets — MSPI is
            // +0x24 here, not +0x18 there): UART0:32, UART1:120, UART2:208,
            // LEDC:428, SYSTIMER:663, USB_DEVICE:993, INTMTX:1019, SPI2:1132,
            // AES:1187, SHA:1213, RSA:1239, ECC:1291, DS:1343, HMAC:1369,
            // ECDSA:1395, TCM_MEM_MONITOR:1462, PSRAM_MEM_MONITOR:1488, ETM:2137
            // (all bit 2); TG0:495-512 / TG1:579-596 bits 2,3,4; I2S RX/TX:710,717
            // bits 2,3; MSPI bit 3:303. Always ready here because peripheral resets
            // complete synchronously in this model.
            0x24 => v | 1 << 3,                                   // MSPI_READY bit 3
            0x40 | 0x4c => v | 0b1_1100,                          // TGn WDT/TIMER0/TIMER1 READY bits 2,3,4
            0x60 => v | 0b1100,                                   // I2S RX/TX READY bits 2,3
            0x00 | 0x0c | 0x18 | 0x34 | 0x58 | 0x80 | 0x84 | 0x94 | 0x9c | 0xa0 | 0xa4 | 0xac | 0xb4 | 0xb8 | 0xbc | 0xc8 | 0xcc | 0x13c => v | 1 << 2,
            0xffc => 0x2207_0400,
            _ => v,
        }
    }
}
impl Device for Pcr {
    fn read(&mut self, off: u32) -> u32 { Pcr::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        // PCR_BUS_CLK_UPDATE +0x120 (pcr_reg.h:1998): WTC — a written 1 applies the pending
        // SYSCLK/CPU_FREQ/AHB_FREQ writes and hardware clears it when the update lands. The
        // 2nd-stage bootloader polls this bit after its CPU-clock switch, so it must read 0.
        let v = if off == 0x120 { v & !1 } else { v };
        self.ram.write(off, v);
        // ECC_CONF +0xac (pcr_reg.h:1276), ECC_RST_EN bit 1.
        if off == 0xac && v & 2 != 0 { WriteEffect::PERIPH_RESET } else { WriteEffect::NONE }
    }
}

/// LPPERI + 0x8 is the hardware RNG (`WDEV_RND_REG` on this chip). The model is the shared
/// xorshift32 in `esp_periph::rng`; re-exported here so `esp32c61::periph::Rng` keeps working.
pub use esp_periph::Rng;

/// Seed the efuse block the way this C61 reads back: wafer v1.0, package 1, block
/// revision v0.3, embedded flash present. On the C61 all of these live in
/// EFUSE_RD_MAC_SYS2_REG (+0x4c, IDF v5.5.4 efuse_reg.h:605ff): WAFER_VERSION_MINOR
/// [3:0], WAFER_VERSION_MAJOR [5:4], BLK_VERSION_MINOR [10:8], BLK_VERSION_MAJOR
/// [12:11], FLASH_CAP [15:13], FLASH_VENDOR [18:16], PKG_VERSION [28:26]. (The
/// C6-clone seeding put them in the +0x50/+0x54 words at C6 bit positions; the
/// 2nd-stage bootloader's efuse_hal_chip_revision() reads SYS2, saw v0.0, and
/// refused every IDF v5.5.4 app image — min_chip_rev_full = v1.0 — in a reset
/// loop.)
pub fn efuse_c61(mac: [u8; 6], rev_major: u32, rev_minor: u32, pkg: u32, blk_major: u32, blk_minor: u32) -> Efuse {
    let mut e = Efuse::new(mac);
    // EFUSE_STATUS.STATE (0x1d0 bits [3:0]): the controller FSM sits in IDLE
    // (1, efuse_ll.h EFUSE_CONTROLLER_STATE_IDLE) at rest on silicon.
    // `pmu_sleep_finish` (pmu_sleep.c) spins on this state after every light
    // sleep; reading the reset value (0) hung the guest there until the
    // interrupt watchdog panicked (native C61 repro, MEPC in pmu_sleep_finish).
    e.ram.write(0x1d0, 1);
    e.write(0x48, (mac[0] as u32) << 8 | mac[1] as u32 | 0xfffe << 16);       // RD_MAC_SYS1: MAC_1 high bytes, MAC_EXT ff:fe
    e.write(0x4c, (rev_minor & 0xf) | (rev_major & 3) << 4 | (blk_minor & 7) << 8 | (blk_major & 3) << 11
        | 1 << 13 | 1 << 16 | (pkg & 7) << 26);                              // RD_MAC_SYS2: wafer/blk rev, FLASH_CAP=1, FLASH_VENDOR=1, PKG_VERSION
    e.write(0x6c, 0);                                                          // (the S3 layout's BLK_VERSION_MAJOR lives elsewhere here)
    e
}

/// The HW-RNG seed for a node with this MAC (see `Peripherals::new`): folded so distinct MACs
/// diverge, and never zero (xorshift's fixed point).
pub(crate) fn mac_rng_seed(mac: [u8; 6]) -> u32 {
    let s = mac.iter().fold(esp_periph::rng::DEFAULT_SEED, |acc, &b| (acc ^ b as u32).wrapping_mul(0x0100_0193));
    if s == 0 { esp_periph::rng::DEFAULT_SEED } else { s }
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
    pub uart: [Uart; 3],
    pub usb: UsbSerialJtag,
    pub systimer: Systimer,
    pub timg: [TimerGroup; 2],
    pub gpio: Gpio,
    pub io_mux: RegRam,
    pub i2c: esp_periph::i2c::I2c,
    pub efuse: Efuse,
    pub spi0: SpiMemC61,
    pub spi1: SpiMemC61,
    pub sha: Sha,
    pub aes: Aes,
    pub rsa: Rsa,
    pub rmt: RmtC61,
    pub gdma: GdmaC61,
    pub spi2: GpSpi,
    pub radio: Ieee802154,
    /// the modem baseband block: the PHY library's channel-switch handshake (`wifi.rs`)
    pub modem_bb: ModemBb,
    /// ECDSA accelerator at 0x6008_E000 (`ecdsa.rs`): HAL state FSM +
    /// signature-verify engine over the parameter memories.
    pub ecdsa: crate::ecdsa::Ecdsa,
    /// the 802.11 MAC, as far as the WiFi library has asked for it (`wifi.rs`)
    pub wifi_mac: WifiMac,
    pub intmtx: IntMatrix,
    /// INTPRI (0x600C5000): the four software-interrupt latches only (see `IntPri`).
    pub intpri: IntPri,
    /// The CLIC register block at 0x2080_0000 (shared arbitration model,
    /// `esp_periph::clic::ClicCore`): configured through the bus window, presented to the
    /// core by `Soc::irqs`. Its memory-mapped threshold stays 0 on this standard-CLIC chip —
    /// the threshold firmware drives is the core's `mintthresh` CSR (see C61-DELTA.md).
    pub clic: esp_periph::clic::ClicCore,
    pub cache: Cache,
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
    /// PCNT at 0x6001_2000 (IDF v5.5.4 soc/esp32c61/register/soc/reg_base.h DR_REG_PCNT_BASE).
    pub pcnt: esp_periph::Pcnt,
    /// TWAI0/TWAI1 at DR_REG_TWAI0_BASE 0x6000B000 / DR_REG_TWAI1_BASE 0x6000D000 (IDF v5.5.4
    /// soc/esp32c61/register/soc/reg_base.h:24-26; SOC_TWAI_CONTROLLER_NUM 2).
    pub twai: [esp_periph::Twai; 2],
    /// ETM at 0x6001_3000 (reg_base.h DR_REG_SOC_ETM_BASE; soc_etm_reg.h channel layout).
    pub etm: Etm,
    /// Boxed: these devices are cold unless firmware configures them.
    pub optional: Box<OptionalPeripherals>,
    /// SPI command or I2S RX pending, refreshed only when either changes.
    pub work_pending: bool,
    /// Manual flash encryption (XTS-AES inside SPI_MEM0 at +0x300/+0x340,
    /// IDF v5.5.4 `soc/esp32c61/register/soc/xts_aes_reg.h:14,23`);
    /// key/enable synced from eFuse in `pre_access`.
    pub flash_enc: FlashEncrypt,
}

// Every peripheral, where it sits (4 KB block number from 0x60000000), and its interrupt sources.
device_set! { Peripherals; inline always; clock: (clock) CPU_HZ, [(ClockDomain::Systimer, 10), (ClockDomain::Apb, 2), (ClockDomain::RtcSlow, 1067), (ClockDomain::Cpu, 1)];
    0x04 "I2C0" optional (i2c) => [src::I2C_EXT0];
    0x0e "APB_SARADC" (adc) => [];
    0x00 "UART0" (uart[0]) => [src::UART0];
    0x01 "UART1" (uart[1]) => [src::UART1];
    // C61: no XTS_AES block (no base macro/register file in IDF v5.5.4 esp32c61) — the
    // flash_enc field stays for the efuse-driven helpers but is not reachable.
    0x02 "SPI0" (spi0) => [];
    0x03 "SPI1" (spi1) => [];
    // C61: no RMT (caps/base/source/clock all absent, see C61-DELTA.md); block 0x06 is UART2.
    0x06 "UART2" (uart[2]) => [src::UART2];
    // C61: no PARLIO (absent as above); the optional.parlio field stays unmounted.
    // The SDIO slave: HINF, SLC and SLCHOST (IDF v5.5.3 soc/esp32c61/register/soc/reg_base.h:35-37), one device.
    0x17 "SDIO_SLC" optional (optional.sdio) delta 0x1000 => [src::SLC0];
    0x16 "SDIO_HINF" alias (optional.sdio) => [];
    0x18 "SDIO_SLCHOST" alias (optional.sdio) delta 0x2000 => [];
    0x07 "LEDC" optional (ledc) => [src::LEDC];
    0x08 "TIMG0" (timg[0]) => [src::TG0_T0, src::TG0_WDT];
    0x09 "TIMG1" (timg[1]) => [src::TG1_T0, src::TG1_WDT];
    0x0a "SYSTIMER" (systimer) => [src::SYSTIMER_T0, src::SYSTIMER_T1, src::SYSTIMER_T2];
    0x0c "I2S" optional (optional.i2s0) => [src::I2S];
    0x0f "USB_SERIAL_JTAG" (usb) => [src::USB_SERIAL_JTAG];
    0x10 "INTMTX" (intmtx) => [];
    // C61: no MCPWM/PCNT/TWAI0/TWAI1 (caps/base/source/clock all absent, see C61-DELTA.md);
    // their fields stay unmounted and the blocks fall to misc RAM.
    0x13 "SOC_ETM" (etm) => [];
    // GDMA: the C61 has 2 pairs (soc_caps.h:153); the model numbers its sources out 0..4 then in 0..4
    0x80 "GDMA" (gdma) => [src::DMA_OUT_CH0, src::DMA_OUT_CH0 + 1, NO_SOURCE, NO_SOURCE, NO_SOURCE, src::DMA_IN_CH0, src::DMA_IN_CH0 + 1, NO_SOURCE, NO_SOURCE, NO_SOURCE];
    0x81 "SPI2" (spi2) => [src::GPSPI2];
    // C61: no AES/RSA (absent as above); SHA stays.
    0x89 "SHA" (sha) => [];
    0x8e "ECDSA" (ecdsa) => [src::ECDSA];
    // IDF v5.5.5 soc/esp32c61/register/soc/reg_base.h:44; include/soc/interrupts.h:98.
    0x8b "ECC_MULT" optional (optional.ecc) => [src::ECC];
    0x90 "IO_MUX" (io_mux) => [];
    0x91 "GPIO" (gpio) => [src::GPIO];
    0x96 "PCR" (pcr) => [];
    0xa0 "MODEM_BB" (modem_bb) => [];
    0xa3 "IEEE802154" (radio) => [src::ZB_MAC];
    0xa4 "WIFI_MAC" (wifi_mac) => [src::WIFI_MAC];
    0xaf "I2C_ANA_MST" (ana_mst) delta -0x800 @ 0x800..=0xfff => [];
    // the LP address space (IDF v5.5.4 soc/esp32c61/register/soc/reg_base.h:61-74): PMU is its
    // own device; LP_CLKRST/LP_AON/LP_TIMER/LP_WDT share LpSys, whose HP-visible source is the
    // LP timer alarm (ETS_LP_TIMER_INTR_SOURCE = 7, soc/interrupts.h)
    0xb0 "PMU" (pmu) @ 0x000..=0x3ff => [src::PMU];
    0xb0 "LP_CLKRST" (lpsys) delta -0x400 @ 0x400..=0x7ff => [src::LP_TIMER];
    // EFUSE moved on the C61: DR_REG_EFUSE0_BASE 0x600B4800 (reg_base.h:55), block 0xb4 +0x800.
    0xb4 "EFUSE" (efuse) delta -0x800 @ 0x800..=0xbff => [];
    0xb0 "LP_TIMER" alias (lpsys) @ 0xc00..=0xfff => [];
    0xb1 "LP_AON" alias (lpsys) delta 0x400 @ 0x000..=0x3ff => [];
    // C61: no LP UART (SOC_UART_HP_NUM 3, soc_caps.h:424); the lp_uart field stays for the
    // LP-interrupt union below but is not reachable.
    0xb1 "LP_WDT" alias (lpsys) delta -0x400 @ 0xc00..=0xfff => [];
    0xb2 "LPPERI_RNG" (rng) @ 0x808..=0x80b => [];
    0xb2 "LPPERI" (lpperi) delta -0x800 @ 0x800..=0xbff => [];
    0xc2 "ASSIST_DEBUG" (assist_debug) => [];
    0xc5 "INTPRI" (intpri) => [src::FROM_CPU0, src::FROM_CPU0 + 1, src::FROM_CPU0 + 2, src::FROM_CPU0 + 3];
    0xc8 "CACHE" (cache) => [];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = PERIPH_BASE;
    fn block_name(block: u32) -> &'static str { Peripherals::block_name(block) }
    fn misc(&self) -> &Misc { &self.misc }
    fn misc_mut(&mut self) -> &mut Misc { &mut self.misc }
    fn pre_access(&mut self, block: u32, off: u32, _write: bool) {
        // IDF v5.5.4 components/soc/esp32c61/register/soc/pcr_reg.h:240-278.
        // Repack PCR's A/B/NUM/SEL fields into the shared S3/C3 layout.
        if block == 0x04 {
            let clock = self.pcr.read(0x24);
            self.i2c.set_external_clock_config(Some(((clock >> 12) & 255) | ((clock & 63) << 8) | (((clock >> 6) & 63) << 14) | (clock & (1 << 20))));
        }
        // (The C6 XTS_AES sync hook at block 0x02 +0x300 is gone with the block — see device_set!.)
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
            adc: esp_periph::sar_adc::SarAdc::new_c61(CPU_HZ),
            uart: [Uart::new(UartLayout::C6), Uart::new(UartLayout::C6), Uart::new(UartLayout::C6)], usb: UsbSerialJtag::new(CPU_HZ), systimer: Systimer::new(),
            // One timer per group on the C61 (soc_caps.h:373); WDT INT bit 1 as on C6.
            timg: [TimerGroup::with_timers_per_group(1, 1), TimerGroup::with_timers_per_group(1, 1)], gpio: { let mut g = Gpio::with_layout(30, GpioLayout::C61); g.etm = true; g.strap = strap_word_from_levels(g.input); g }, io_mux: RegRam::new(), i2c: esp_periph::i2c::I2c::new(), ledc: Ledc::new(LedcLayout::C6), mcpwm: Mcpwm::new(87, 8), pcnt: esp_periph::Pcnt::new(esp_periph::PcntLayout::C6), twai: [esp_periph::Twai::new(false), esp_periph::Twai::new(false)], etm: Etm::new(EtmLayout::C61),
            efuse: efuse_c61(mac, 1, 0, 1, 0, 3),
            // No PSRAM fitted at power-on (`has_psram` false, empty backing in `SocBus::psram`):
            // `SocBus::set_psram_size` flips presence on both engines with the array it fits.
            // PSRAM on the C61: soc_caps.h:68,340 (IDF v5.5.4); see C61-DELTA.md.
            spi0: SpiMemC61({ let mut s = SpiMem::new(false); s.has_psram = false; s }),
            spi1: SpiMemC61({ let mut s = SpiMem::new(true); s.has_psram = false; s }),
            sha: Sha::new(), aes: Aes::new(), rsa: Rsa::new(),
            rmt: RmtC61::new(CPU_HZ), gdma: GdmaC61::new(esp_periph::gdma::AhbLayout::C61, 0x4080_0000), spi2: GpSpi::new().diverting_dma_rx(), radio: Ieee802154::new(), modem_bb: ModemBb::new(), ecdsa: crate::ecdsa::Ecdsa::new(), wifi_mac: WifiMac::new(),
            intmtx: IntMatrix::new(), intpri: IntPri::new(), clic: Default::default(), cache: Cache::new(), lpsys: LpSys::new(), pmu: Pmu::new(), lp_uart: LpUart::new(), lpperi: LpPeri::new(), pcr: Pcr::new(), ana_mst: AnaMst::new(), assist_debug: AssistDebug::new(),
            rng: Rng::with_seed(mac_rng_seed(mac)), clint: ClintM::new(),
            misc: Misc::new(), spi_exec: false, clock: Self::new_clock(),
            optional: Box::new(OptionalPeripherals { i2s0: esp_periph::I2s::new_v2_pcr(CPU_HZ, [40_000_000, 120_000_000, 160_000_000, 0]), ecc: Default::default(), parlio: crate::parlio::Parlio::new(), sdio: Default::default() }), work_pending: false,
            flash_enc: FlashEncrypt::new(XTS_LAYOUT_SPI_MEM),
        }
    }

    pub fn block_name(block: u32) -> &'static str {
        match block {
            0x00 => "UART0", 0x01 => "UART1", 0x02 => "SPI0", 0x03 => "SPI1", 0x04 => "I2C0", 0x05 => "UHCI0",
            0x06 => "UART2", 0x07 => "LEDC", 0x08 => "TIMG0", 0x09 => "TIMG1", 0x0a => "SYSTIMER", 0x0b => "TWAI0",
            0x0c => "I2S", 0x0d => "TWAI1", 0x0e => "APB_SARADC", 0x0f => "USB_SERIAL_JTAG", 0x10 => "INTMTX",
            0x11 => "ATOMIC", 0x12 => "PCNT", 0x13 => "SOC_ETM", 0x14 => "MCPWM", 0x15 => "PARL_IO", 0x16 => "HINF",
            0x17 => "SLC", 0x18 => "SLCHOST", 0x19 => "PVT_MONITOR", 0x80 => "GDMA", 0x81 => "SPI2", 0x88 => "AES",
            0x89 => "SHA", 0x8a => "RSA", 0x8b => "ECC_MULT", 0x8e => "ECDSA", 0x90 => "IO_MUX",
            0x91 => "GPIO", 0x92 => "MEM_MONITOR", 0x93 => "PAU", 0x95 => "HP_SYSTEM", 0x96 => "PCR", 0x98 => "TEE",
            0x99 => "HP_APM", 0x9f => "MISC", 0xa0 => "MODEM_BB", 0xa3 => "IEEE802154", 0xa4 => "WIFI_MAC", 0xa9 => "MODEM_SYSCON", 0xaf => "I2C_ANA_MST", 0xb0 => "PMU/LP_CLKRST/EFUSE/LP_TIMER",
            0xb1 => "LP_AON/LP_WDT", 0xb4 => "LP_IO_MUX/LP_GPIO/EFUSE/OTP_DEBUG", 0xb2 => "LP_IO/LP_I2C_ANA/LPPERI/LP_ANA_PERI",
            0xb3 => "LP_TEE/LP_APM/OTP_DEBUG", 0xc0 => "TRACE", 0xc2 => "ASSIST_DEBUG", 0xc5 => "INTPRI", 0xc8 => "CACHE",
            _ => "?",
        }
    }

    /// Flash encryption enabled: SPI_BOOT_CRYPT_CNT [25:23] in
    /// RD_REPEAT_DATA0 (efuse +0x30) has odd parity (IDF v5.5.4
    /// `soc/esp32c61/register/soc/efuse_reg.h:275-282`; word at `:162`).
    /// Boot-path enforcement itself is guest-ROM territory.
    pub fn flash_encryption_enabled(&self) -> bool {
        efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C61)
    }

    /// SECURE_BOOT_EN: RD_REPEAT_DATA1 (+0x34) bit 26 (`efuse_reg.h:368-374`).
    /// On the C61 this is the Secure Boot V2 enable; there is no V1 field, so
    /// `secure_boot_v1_enabled` is permanently false (SBV1 digest derivation
    /// remains the library-level `esp_periph::sbv1_abstract` helper).
    pub fn secure_boot_v2_enabled(&self) -> bool {
        efuse_secure_boot_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C61)
    }

    pub fn secure_boot_v1_enabled(&self) -> bool { false }

    /// SECURE_BOOT_AGGRESSIVE_REVOKE: RD_REPEAT_DATA1 (+0x34) bit 27
    /// (`efuse_reg.h:375-382`).
    pub fn secure_boot_aggressive_revoke_enabled(&self) -> bool {
        efuse_secure_boot_aggressive_revoke_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_C61)
    }

    /// Hardware XTS key from the purpose-XTS_AES_128_KEY block (the only FE
    /// key purpose the C61 defines, `esp_efuse_chip.h:66`); see
    /// `esp_periph::efuse_xts_key`. KEY_PURPOSE_0 sits at RD_REPEAT_DATA1
    /// [3:0] on the C61 (`efuse_reg.h:319-325`).
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        efuse_xts_key(&self.efuse, &EFUSE_SEC_LAYOUT_C61)
    }

    pub fn uart_route(&self, port: usize) -> esp_soc::uart::UartRoute {
        let clock = self.pcr.read(4 + port as u32 * 12);
        esp_soc::uart::UartPins::C61.route(port, &self.gpio, &self.io_mux,
            self.uart[port].baud(clock, 20_000_000))
    }

    pub fn uart_pin_input(&mut self, input: &esp_soc::uart::UartInput) {
        let routes: [_; 3] = std::array::from_fn(|port| self.uart_route(port));
        esp_soc::uart::uart_pin_input(&mut self.uart, input, &routes);
    }

    pub fn read32(&mut self, addr: u32) -> u32 { mmio::read32(self, addr) }

    fn i2c_pin(&self, signal: usize) -> Option<u8> {
        esp_soc::pins::ChipPins::C61.routes(&self.gpio, &self.io_mux).i2c_pin(signal)
    }

    pub fn write32(&mut self, addr: u32, v: u32) {
        // IDF v5.5.4 components/soc/esp32c61/register/soc/io_mux_reg.h: GPIO0 pad at +0x0
        // (:122), 30 pads to +0x74 (FUN_PD/PU bits as on C6).
        if (0x60090000..=0x60090074).contains(&addr) {
            self.gpio.set_pad(((addr - 0x60090000) / 4) as u8, v);
        }
        if addr == 0x6000_4004 && v & (1 << 5) != 0 && self.i2c.has_pinned_devices() {
            self.i2c.set_pins(self.i2c_pin(46).zip(self.i2c_pin(45)));
        }
        if addr == PERIPH_BASE + 0x96034 && v & 2 != 0 { self.ledc = Ledc::new(LedcLayout::C6); }
        // (No PCR PWM_CONF on the C61 — the C6 MCPWM reset hook at +0x9c is gone with the device.)
        if addr == PERIPH_BASE + 0x9613c && v & 2 != 0 { self.etm.reset(); self.etm_drain_counters(); } // ETM_CONF +0x13c (pcr_reg.h:2122)
        // PCR_ECDSA_CONF +0xbc, ECDSA_RST_EN bit 1 (pcr_reg.h:1380): the pulse
        // ecdsa_ll_reset_register (ecdsa_ll.h:96-104) and the ROM's
        // ets_ecdsa_verify both drive before polling STATE==IDLE.
        if addr == PERIPH_BASE + 0x960bc && v & 2 != 0 { self.ecdsa.reset(); }
        let fx = mmio::write32(self, addr, v);
        if (0x6001_3000..=0x6001_3014).contains(&addr) { self.etm_drain_counters(); }
        // One test covers every effect, as the SPI test alone did before RX existed.
        if fx.contains(WriteEffect::SPI_EXEC | WriteEffect::RX_CONF | WriteEffect::PERIPH_RESET) {
            if fx.contains(WriteEffect::PERIPH_RESET) { self.pcr_reset(); }
            self.spi_exec |= fx.contains(WriteEffect::SPI_EXEC);
            self.refresh_work();
        }
        // I2S TX_CONF (0x6000C000 + 0x24, IDF v5.5.4 soc/esp32c61/register/soc/
        // reg_base.h:25, i2s_reg.h:279): the shared model's write effect covers
        // RX_CONF only, so a TX start refreshes here (as on the C5).
        if addr == 0x6000_c024 { self.refresh_work(); }
        if addr == PERIPH_BASE + 0x96034 || addr == PERIPH_BASE + 0x96038 {
            let conf = self.pcr.read(0x34); let clock = self.pcr.read(0x38);
            self.ledc.external_clock_hz = if conf & 3 != 1 || clock & (1 << 22) == 0 { 0 } else { match (clock >> 20) & 3 { 1 => 80_000_000, 2 => 17_500_000, 3 => 40_000_000, _ => 0 } };
            self.refresh_optional(0x07);
        }
        // C61: no MCPWM and no PCR PWM_CONF/PWM_CLK_CONF (pcr_reg.h has neither) — the C6 hook
        // at +0x9c/+0xa0 is removed with the device (see C61-DELTA.md).
    }

    /// Whether a device advances with time and neither `cycles_until_timer` nor the bounds of
    /// `idle_skip_limit` say when it next acts (EX283). C61 has no MCPWM.
    pub(crate) fn untimed_activity(&self) -> bool {
        self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running() || self.ledc.untimed_interrupt()
    }

    pub fn refresh_work(&mut self) { self.work_pending = self.spi_exec || self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running(); }

    /// PCR reset pulse for a peripheral modeled here; only ECC uses it so far.
    #[cold]
    #[inline(never)]
    fn pcr_reset(&mut self) {
        self.optional.ecc.reset();
        self.refresh_optional(0x8b);
    }

    /// The CLINT_M window (0x2000_0000..0x2000_FFFF, reg_base.h:63): modelled registers in
    /// `ClintM`. The CLIC window beside it is served by the bus straight from `clic`.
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
            EtmTask::GpioSet(ch) => self.gpio.etm_gpio_task(ch, 0),
            EtmTask::GpioClear(ch) => self.gpio.etm_gpio_task(ch, 1),
            EtmTask::GpioToggle(ch) => self.gpio.etm_gpio_task(ch, 2),
            EtmTask::GptimerStart { group, timer } => { self.timg[group as usize].t[timer as usize].config |= 1 << 31; false }
            EtmTask::GptimerStop { group, timer } => { self.timg[group as usize].t[timer as usize].config &= !(1 << 31); false }
            EtmTask::GptimerEnAlarm { group, timer } => { self.timg[group as usize].t[timer as usize].config |= 1 << 10; false }
            EtmTask::GptimerReload { group, timer } => { let t = &mut self.timg[group as usize].t[timer as usize]; t.count = t.load; false }
            EtmTask::GptimerCapture { group, timer } => { let t = &mut self.timg[group as usize].t[timer as usize]; t.latch = t.count; false }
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
            EtmTask::GdmaInStart(ch) => { let link = self.gdma.gdma.inp[ch as usize].link; Device::write(&mut self.gdma, 0x70 + ch as u32 * 0xc0 + 0x20, link | (1 << 22)); false }
            EtmTask::GdmaOutStart(ch) => { let link = self.gdma.gdma.out[ch as usize].link; Device::write(&mut self.gdma, 0x70 + ch as u32 * 0xc0 + 0x80, link | (1 << 21)); false }
            _ => false, // S31-only tasks (LEDC timer, AXI/AHB starts, systimer CNT_UPD) never decode here
        }
    }

    /// Fire every event the sources raised since the last dispatch, in source order: timer
    /// alarms (every autoreload match, counted in `Timer::alarm_fires`), systimer compares,
    /// then GPIO edges still queued for the pulse counter (peeked,
    /// not drained — `bus.rs` drains them for PCNT right after). The bus calls this in the same
    /// tick round that delivered the events, and alarm deadlines bound that round, so a toggle
    /// lands at its alarm tick and a capture reads the count of that round.
    pub fn etm_dispatch(&mut self) -> bool {
        let mut changed = false;
        let on = self.etm.any_enabled();
        // C61 ids (IDF v5.5.4 soc/esp32c61/include/soc/soc_etm_source.h):
        // TG{g}_EVT_CNT_CMP_TIMER0 at 49 + 2g (:57-60; the TIMER1 ids 50/52 exist in
        // the header but this chip has one timer per group — soc_caps.h:373 — and
        // TIMER_LL_ETM_EVENT_TABLE is [2][1], hal/esp32c61/include/hal/timer_ll.h:45-52 —
        // so t[1] stays drained), SYSTIMER cmp at 53 + c (:61-63).
        for g in 0..2 {
            let fires = std::mem::take(&mut self.timg[g].t[0].alarm_fires);
            self.timg[g].t[1].alarm_fires = 0;   // timer 1 not modelled on this chip (see above)
            if on { for _ in 0..fires { changed |= self.etm_fire((49 + 2 * g) as u16); } }
        }
        let sys = std::mem::take(&mut self.systimer.etm_fires);
        if on { for (c, &fires) in sys.iter().enumerate() { for _ in 0..fires { changed |= self.etm_fire((53 + c) as u16); } } }
        // The C61 has no MCPWM ETM ids (soc_etm_source.h defines none; no
        // SOC_MCPWM_SUPPORTED in soc_caps.h — see C61-DELTA.md), so the shared
        // model's counters are drained without firing: ids 61.. on this chip are
        // ADC/REGDMA events (:69-79), not C6 MCPWM TEZ/TEP/TEA/TEB.
        let _ = std::mem::take(&mut self.mcpwm.etm_fires);
        // SARADC DIGI monitor thresholds (57..60, soc_etm_source.h:65-68;
        // [above0, above1, below0, below1] from SarAdc::monitor_compare).
        let th = std::mem::take(&mut self.adc.etm_thres_fires);
        if on { for (i, &f) in th.iter().enumerate() { for _ in 0..f { changed |= self.etm_fire((57 + i) as u16); } } }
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
    pub fn tick(&mut self, cycles: u64) { self.clint.tick(cycles); Dispatch::tick(self, cycles); }

    /// Light-sleep tick (sleep.rs): silicon gates the HP/APB clocks for the
    /// whole sleep while the LP (RTC slow) clock keeps running (IDF
    /// re-adjusts esp_timer after wake because the APB timers stopped).
    /// Advance the clock tree's accounting but deliver only the RTC-slow
    /// delta, to LP system alone (the LP timer alarm and its watchdog);
    /// every APB-domain device freezes. Called only while
    /// `sleep_mode == SLEEP_LIGHT`, so the awake path is unchanged.
    pub fn tick_rtc_slow(&mut self, cycles: u64) {
        let mut slow = 0u64;
        self.clock.advance(&Self::CLOCKS, cycles, |d, t| if d == ClockDomain::RtcSlow { slow = t; });
        if slow != 0 { Device::tick(&mut self.lpsys, slow); }
    }

    /// CPU cycles until the earliest device deadline (systimer, TIMG, the radio's air-time and
    /// timer countdowns, a running RMT channel), conservative by one device tick;
    /// `u32::MAX` when nothing is armed. What a host that skips idle time may skip.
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
    /// 0 = unrouted, `ETS_INVALID_INUM` soc.h:224), so external routes present at IDs
    /// 16..47 exactly as stored — adding the offset again (the C6-clone line semantics)
    /// shifted every routed source to a disabled ID.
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
        // CLINT_M's level sources bypass the matrix: msip -> ID 3, mtip -> ID 7. Their
        // CLIC IE/level words gate them inside `ClicCore`.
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
        assert_eq!(src::COUNT as u32 * 4, 0x108, "ECDSA_INTR_MAP at 0x104 is the last map register");
        m.map[src::ECDSA] = 7;
        assert_eq!(m.read(0x104), 7);

        m.status = [1 << src::FROM_CPU0, 1 << (src::UART0 - 32), 1 << (src::ECC - 64), 0];
        assert_eq!(m.read(0x108), 1 << 19);
        assert_eq!(m.read(0x10c), 1 << 8);
        assert_eq!(m.read(0x110), 1 << 0);

        // Read-only, and nothing above them changes.
        m.write(0x108, u32::MAX);
        assert_eq!(m.read(0x108), 1 << 19);
        assert_eq!(m.read(0x114), 0);
    }

    /// esp-hal's vectored handler reads these to find the source behind a CPU line; a software
    /// interrupt is the FreeRTOS/embassy yield that exercises it first.
    #[test]
    fn refresh_lines_publishes_the_asserted_source_to_the_status_registers() {
        let mut p = Peripherals::new([0; 6]);
        // The map register holds the CLIC ID (external line 1 -> ID 17, interrupt_clic.c:17).
        p.intmtx.map[src::FROM_CPU0] = 17;
        assert_eq!(p.read32(0x6001_0108), 0);

        p.write32(0x600c_5090, 1); // INTPRI_CPU_INTR_FROM_CPU_0
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0108), 1 << src::FROM_CPU0);
        // The stored ID is the input bit, not a PLIC level bit.
        assert_eq!(p.clic.input, 1u64 << 17);
        assert!(!p.refresh_lines());

        p.write32(0x600c_5090, 0);
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0108), 0);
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
        // GPIO_EXT_ETM_TASK_Pn_CFG (DR_REG_GPIO_EXT_BASE 0x60091e00 + 0x158 + 4*(pin/5),
        // gpio_ext_reg.h:209; IDF hal gpio_etm_ll.h): five pins per word, pin%5 in a
        // 6-bit field — sel [2:0] at 6*k, enable at 6*k+5. Bind to channel 0.
        let k = pin % 5;
        p.write32(GPIO + 0xf58 + 4 * (pin / 5), 1 << (6 * k + 5));
        p.write32(GPIO + 0x24, 1 << pin);                    // ENABLE_W1TS
    }

    #[test]
    fn strap_decode_matches_the_mask_rom_branches() {
        // Default (unbonded) pads resolve high -> boot-select bits 0..3 set ->
        // word 0xf, bit3 (GPIO9) selecting SPI_FAST_FLASH_BOOT, and
        // Peripherals::new seeds exactly that word.
        let all_high = (1u64 << 30) - 1;
        assert_eq!(strap_word_from_levels(all_high), 0x0f);
        assert_eq!(decode_boot_mode(strap_word_from_levels(all_high)), BootMode::SpiFlash);
        assert_eq!(Peripherals::new([0; 6]).gpio.strap, 0x0f, "seeded strap word");
        // ROM branch masks (esp32c61_rev100 main @0x4001cf3e on): bit3 SPI,
        // (S&15)==2 UART0, ==0 USB, ==6 joint DOWNLOAD, ==1 SDIO V1, ==3 assert.
        assert_eq!(decode_boot_mode(0x08), BootMode::SpiFlash);
        assert_eq!(decode_boot_mode(0x0f), BootMode::SpiFlash);
        assert_eq!(decode_boot_mode(0x02), BootMode::Uart0Download);
        assert_eq!(decode_boot_mode(0x00), BootMode::UsbDownload);
        assert_eq!(decode_boot_mode(0x06), BootMode::JointDownload);
        assert_eq!(decode_boot_mode(0x04), BootMode::JointDownload);
        assert_eq!(decode_boot_mode(0x01), BootMode::SdioDownload);
        assert_eq!(decode_boot_mode(0x03), BootMode::Invalid);
        // Pad-level seam: pulling the boot-select pads (GPIO3/4/8/9) low latches
        // the all-zero word the ROM reports as `boot:0x0 (USB_BOOT)`.
        let usb = all_high & !((1u64 << 3) | (1u64 << 4) | (1u64 << 8) | (1u64 << 9));
        assert_eq!(strap_word_from_levels(usb), 0);
        assert_eq!(decode_boot_mode(strap_word_from_levels(usb)), BootMode::UsbDownload);
    }

    #[test]
    fn gptimer_alarm_toggles_gpio_exact_count() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 49, 17, true);                       // TG0 alarm (49, soc_etm_source.h:57) -> GPIO toggle ch0
        p.tick(16_000 * 3 + 8_000);                          // 350 steps: alarms at 100/200/300
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "three toggles from low");
        p.tick(16_000);                                      // one more alarm
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0, "fourth toggle");
    }

    #[test]
    fn c61_gptimer_alarm_toggles_gpio_at_event_49() {
        // C61 silicon: TG0_EVT_CNT_CMP_TIMER0 = 49 (IDF v5.5.4
        // soc/esp32c61/include/soc/soc_etm_source.h:57), not the C6's 48.
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 49, 17, true);                       // TG0 alarm -> GPIO toggle ch0
        p.tick(16_000 * 3 + 8_000);                          // 350 steps: alarms at 100/200/300
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "three toggles from low at C61 event 49");
    }

    #[test]
    fn c61_systimer_cmp_sets_gpio_at_event_53() {
        // C61 silicon: SYSTIMER_EVT_CNT_CMP0 = 53 (soc_etm_source.h:61), not the C6's 50.
        let mut p = Peripherals::new([0; 6]);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 53, 1, true);                        // SYSTIMER cmp0 -> GPIO set ch0
        p.write32(SYSTIMER, (1 << 30) | (1 << 24));
        p.write32(SYSTIMER + 0x20, 1600);
        p.write32(SYSTIMER + 0x34, 0);
        p.write32(SYSTIMER + 0x50, 1);                       // COMP0_LOAD
        p.tick(16_000);                                      // 1600 systimer ticks at /10
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "systimer cmp0 set GPIO at C61 event 53");
    }

    #[test]
    fn c61_guest_gpio_ext_binding_toggles_pin20_at_event_49() {
        // The c61-sec fixture's exact binding path (tools/c61-sec/main/main.c
        // stage_etm, pin 20): IDF gpio_etm_task_add_gpio writes GPIO_EXT
        // ETM_TASK_P4_CFG at 0x60091e00+0x168 (pin 20: group 4, field 0 —
        // enable bit 5, sel channel bits [2:0], gpio_ext_reg.h:509ff /
        // hal/esp32c61 gpio_etm_ll.h), NOT the canonical C6 word at GPIO+0xfa0.
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        p.write32(0x6009_1e00 + 0x168, 1 << 5);              // pin20 -> task ch0, enabled
        p.write32(GPIO + 0x24, 1 << 20);
        wire(&mut p, 0, 49, 17, true);                       // TG0 alarm -> GPIO toggle ch0
        p.tick(16_000 * 3 + 8_000);
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & (1 << 20), 1 << 20, "pin20 toggled via GPIO_EXT binding");
    }

    #[test]
    fn disabled_channel_does_not_fire() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 49, 17, true);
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
        p.write32(GPIO + 0xf18, 0x80);                       // GPIO_EXT_ETM_EVENT_CH0_CFG (EXT+0x118, gpio_ext_reg.h:57): pin 0, enabled
        wire(&mut p, 0, 1, 85, true);                        // rise ch0 -> TG0 capture (TG0_TASK_CNT_CAP_TIMER0=85, soc_etm_source.h:195)
        p.tick(16_000 * 5);                                  // 500 counter steps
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
        wire(&mut p, 0, 53, 1, true);                        // SYSTIMER cmp0 (53, soc_etm_source.h:61) -> GPIO set ch0
        p.write32(SYSTIMER, (1 << 30) | (1 << 24));
        p.write32(SYSTIMER + 0x20, 1600);
        p.write32(SYSTIMER + 0x34, 0);
        p.write32(SYSTIMER + 0x50, 1);                       // COMP0_LOAD
        p.tick(16_000);                                      // 1600 systimer ticks at /10
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 4, 4);
    }

    #[test]
    fn c61_mcpwm_counters_are_drained_not_fired() {
        // C61 soc_etm_source.h defines no MCPWM ids (C6 TEZ was 61; here 61 is
        // ADC_EVT_RESULT_DONE0, :69): a wrap counted by the shared model must not
        // fire channel traffic, and the channel warns as unmodelled.
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        p.mcpwm.clock_enabled = true;
        p.mcpwm.source_hz = 80_000_000;
        Device::write(&mut p.mcpwm, 0, 15);
        Device::write(&mut p.mcpwm, 4, (99 << 8) | 9);
        Device::write(&mut p.mcpwm, 8, 2 | (1 << 3));
        wire(&mut p, 0, 61, 17, true);                       // old C6 TEZ id -> GPIO toggle ch0
        assert_eq!(p.etm.warned & 1, 1, "event 61 unmodelled on C61");
        Device::tick(&mut p.mcpwm, 16_000);                  // one wrap
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0, "no toggle from drained MCPWM counters");
        assert_ne!(p.timg[0].t[0].config & (1 << 31), 0, "timer still running");
    }

    #[test]
    fn adc_monitor_above_thresh_sets_gpio() {
        // ADC_EVT_EQ_ABOVE_THRESH0 (57, soc_etm_source.h:65) -> GPIO0 set: mon0 watches unit0 ch0
        // (channel field (0<<3)|0), HIGH 0x700; DIGI item0 converts ch0=0x800.
        let mut p = Peripherals::new([0; 6]);
        bind_gpio_task(&mut p, 0);
        wire(&mut p, 0, 57, 1, true);
        Device::write(&mut p.adc, 0x18, 3 << 18); // item0: atten3 ch0 unit0
        p.adc.analog.set_raw(1, 0x800); // C61 ADC1 ch0 = GPIO1 (adc_channel.h:8-11)
        Device::write(&mut p.adc, 0x34, (0x700 << 5) | (0x100 << 18)); // THRES0_CTRL
        Device::write(&mut p.adc, 0x3c, 1 << 31); // THRES0_EN
        Device::write(&mut p.adc, 0x04, (1 << 24) | (2 << 12)); // TIMER_EN, target 2
        Device::tick(&mut p.adc, 2);
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 1, 1, "above-thresh event set GPIO0");
        assert_eq!(p.adc.etm_thres_fires, [0; 4], "counters drained by dispatch");
    }

    #[test]
    fn unmodelled_enabled_channel_is_flagged() {
        let mut p = Peripherals::new([0; 6]);
        wire(&mut p, 5, 25, 17, true);                       // ZERO_DET_POS0 event (25, soc_etm_source.h:33): unmodelled (no ana_cmpr model)
        assert_eq!(p.etm.warned >> 5 & 1, 1);
        wire(&mut p, 6, 49, 17, true);                       // modelled pair stays quiet
        assert_eq!(p.etm.warned >> 6 & 1, 0);
    }
}

#[cfg(test)]
mod flash_encryption_tests {
    use super::*;

    /// Mounted-path proof: guest burns KEY0, SPI_BOOT_CRYPT_CNT and
    /// SECURE_BOOT_EN through the eFuse PGM window at DR_REG_EFUSE0_BASE
    /// 0x600B4800 (IDF v5.5.4 `soc/esp32c61/register/soc/reg_base.h:55`;
    /// block 0xb4 +0x800 in the table above). The C61 has no XTS-AES
    /// register block in its headers, so the mounted-cipher half of the
    /// C6 test is dropped here (see C61-DELTA.md).
    #[test]
    fn xts_flash_encryption_mounts_and_secure_boot_en_reads_back() {
        const EFUSE: u32 = 0x600b_4800; // C61: DR_REG_EFUSE0_BASE (reg_base.h:55)
        const XTS: u32 = 0x6000_2000; // SPI_MEM0; XTS plain at +0x300
        let mut p = Peripherals::new([0; 6]);
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_eq!(p.xts_flash_key(), None);
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d4, (4 << 2) | 2); // PGM_CMD block 4 (KEY0)
        p.write32(EFUSE + 4, 1 << 23); // PGM_DATA1 -> RD_REPEAT_DATA0 (+0x30): CNT=001 [25:23]
        p.write32(EFUSE + 8, (1 << 26) | (1 << 27) | 4); // PGM_DATA2 -> RD_REPEAT_DATA1 (+0x34): SECURE_BOOT_EN|AGGRESSIVE|KP0=4
        p.write32(EFUSE + 0x1d4, 2); // PGM_CMD block 0
        assert!(p.flash_encryption_enabled() && p.secure_boot_v2_enabled() && p.secure_boot_aggressive_revoke_enabled() && !p.secure_boot_v1_enabled());
        assert_ne!(p.read32(EFUSE + 0x34) & (1 << 26), 0, "SECURE_BOOT_EN guest readback");
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        // C61: no XTS_AES register block in the IDF v5.5.4 esp32c61 headers (no base macro,
        // no xts_aes_reg.h) — the flash_enc device is unmounted, so the mounted-cipher part
        // of the C6 test does not run here. The efuse-derived helpers above still apply
        // (flash encryption itself is a caps feature, soc_caps.h:403).
        // SPI_MEM0 itself still reaches the flash controller at its DATE word.
        assert_eq!(p.read32(XTS + 0x3fc) & 0x7ff, 0x40, "SPI_MEM DATE at +0x3fc via spi0");
        // Even CNT parity refuses the helper-level enable.
        p.write32(EFUSE + 0x1d4, 1); // READ_CMD clears PGM window
        p.write32(EFUSE + 4, 0b011 << 23); // CNT=011 after the OR-burn: even parity
        p.write32(EFUSE + 0x1d4, 2);
        assert!(!p.flash_encryption_enabled(), "even SPI_BOOT_CRYPT_CNT parity");
    }

    /// C61 silicon security-field positions (evidence E5): SPI_BOOT_CRYPT_CNT
    /// [25:23] in RD_REPEAT_DATA0 (+0x30, IDF v5.5.4
    /// soc/esp32c61/register/soc/efuse_reg.h:275-282), KEY_PURPOSE_0 [3:0] and
    /// SECURE_BOOT_EN [26] in RD_REPEAT_DATA1 (+0x34, :319-325,368-374). At the
    /// cloned C6 positions (CNT [20:18]@+0x34, SB_EN bit20@+0x38,
    /// KP0 [27:24]@+0x34) none of these decode and this fails.
    #[test]
    fn c61_security_fields_decode_at_silicon_positions() {
        let mut p = Peripherals::new([0; 6]);
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled());
        assert_eq!(p.xts_flash_key(), None);
        // KEY0 storage (keyfile 0x00..0x1f, reversed in storage) at 0x9c.
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.efuse.ram.write(0x9c + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.efuse.ram.write(0x30, 1 << 23); // SPI_BOOT_CRYPT_CNT = 001 (odd parity)
        p.efuse.ram.write(0x34, (1 << 26) | 4); // SECURE_BOOT_EN | KEY_PURPOSE_0=XTS_AES_128_KEY
        assert!(p.flash_encryption_enabled(), "CNT=001 at +0x30[25:23] enables flash encryption");
        assert!(p.secure_boot_v2_enabled(), "SECURE_BOOT_EN bit26 at +0x34");
        assert!(!p.secure_boot_aggressive_revoke_enabled(), "AGGRESSIVE bit27 at +0x34 clear");
        p.efuse.ram.write(0x34, (1 << 26) | (1 << 27) | 4);
        assert!(p.secure_boot_aggressive_revoke_enabled(), "SECURE_BOOT_AGGRESSIVE_REVOKE bit27 at +0x34 (efuse_reg.h:375-382)");
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>(), "KP0=4 at +0x34[3:0] selects KEY0");
        // Even parity at the silicon position disables again.
        p.efuse.ram.write(0x30, 0b011 << 23);
        assert!(!p.flash_encryption_enabled(), "CNT=011 at +0x30[25:23] has even parity");
    }
}
