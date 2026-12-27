//! ESP32-C6 peripherals.
//!
//! The data-path IP is the C3's — UART, USB-Serial/JTAG, systimer, timer groups, GPIO, the SPI
//! flash controller, SHA/AES/RSA have the same register layouts — so those models come from
//! `esp-periph`. Written here: the address map, the interrupt matrix with its PLIC/INTPRI
//! front-ends, the L1 cache controller, the always-on LP blocks (reset cause, software reset,
//! RTC timer, store registers, watchdog), PCR, PMU and the RNG.

use crate::radio::Ieee802154;
use crate::wifi::{ModemBb, WifiMac};
use emu_core::{ClockDomain, ClockTree};
use esp_periph::{device_set, mmio, Device, DeviceSet, Dispatch, Misc, RegRam, WriteEffect, NO_SOURCE};
use esp_periph::{Aes, Efuse, Etm, EtmLayout, EtmTask, FlashEncrypt, Gpio, GpSpi, Ledc, LedcLayout, Mcpwm, Rsa, Sha, SpiMem, Systimer, TimerGroup, Uart, UartLayout, UsbSerialJtag};
use esp_periph::{efuse_flash_encryption_enabled, efuse_secure_boot_enabled, efuse_xts_key, EFUSE_SEC_LAYOUT_4BIT, XTS_LAYOUT_SPI_MEM};
use esp_periph::{RST_POWERON, RST_SW_CPU, RST_SW_SYS};

pub const CPU_HZ: u64 = 160_000_000;
pub const PERIPH_BASE: u32 = 0x6000_0000;
pub const PERIPH_END: u32 = 0x6010_0000;
/// The CPU-subsystem window: PLIC (machine 0x000, user 0x400) and CLINT (0x800, 0xc00).
pub const CPU_SUB_BASE: u32 = 0x2000_1000;
pub const CPU_SUB_END: u32 = 0x2000_2000;

/// Interrupt sources, numbered by the order of the `INTMTX_CORE0_*_MAP_REG` registers (which is
/// also `soc/interrupts.h`'s order on this chip). Only the sources we can assert are listed.
pub mod src {
    pub const WIFI_MAC: usize = 0; pub const WIFI_PWR: usize = 2;
    pub const LP_TIMER: usize = 7; pub const ZB_MAC: usize = 12; pub const PMU: usize = 13; pub const EFUSE: usize = 14;
    pub const LP_RTC_TIMER: usize = 15; pub const LP_WDT: usize = 18;
    /// software interrupts, raised by writing `INTPRI_CPU_INTR_FROM_CPU_n`: the FreeRTOS yield
    pub const FROM_CPU0: usize = 22;
    pub const GPIO: usize = 30; pub const MSPI: usize = 40; pub const I2S: usize = 41;
    pub const UART0: usize = 43; pub const UART1: usize = 44; pub const LEDC: usize = 45;
    pub const USB_SERIAL_JTAG: usize = 48; pub const RMT: usize = 49; pub const I2C_EXT0: usize = 50;
    pub const TG0_T0: usize = 51; pub const TG0_T1: usize = 52; pub const TG0_WDT: usize = 53;
    pub const TG1_T0: usize = 54; pub const TG1_T1: usize = 55; pub const TG1_WDT: usize = 56;
    pub const SYSTIMER_T0: usize = 57; pub const SYSTIMER_T1: usize = 58; pub const SYSTIMER_T2: usize = 59;
    pub const MCPWM0: usize = 61;
    // IDF v5.5.4 components/soc/esp32c6/include/soc/interrupts.h, ETS_PCNT_INTR_SOURCE.
    pub const PCNT: usize = 62;
    // INTMTX_CORE0_CAN0/CAN1_INTR_MAP_REG at +0xb8/+0xbc (IDF v5.5.4
    // soc/esp32c6/register/soc/interrupt_matrix_reg.h; ETS_TWAI0/1_INTR_SOURCE 46/47).
    pub const TWAI0: usize = 46; pub const TWAI1: usize = 47;
    // IDF v5.5.4 components/soc/esp32c6/include/soc/interrupts.h:83-85.
    pub const PARLIO: usize = 63;
    // IDF v5.5.3 components/soc/esp32c6/include/soc/interrupts.h:86, ETS_SLC0_INTR_SOURCE.
    pub const SLC0: usize = 64;
    pub const DMA_IN_CH0: usize = 66; pub const DMA_OUT_CH0: usize = 69; pub const GPSPI2: usize = 72;
    pub const AES: usize = 73; pub const SHA: usize = 74; pub const RSA: usize = 75; pub const ECC: usize = 76;
    pub const COUNT: usize = 77;
}

/// The interrupt matrix (`INTMTX`, 0x60010000): 77 peripheral sources, each mapped to one of the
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
            // INTMTX_CORE0_INT_STATUS_REG_0..2. The last map register is ECC_INTR_MAP at
            // 0x130, so the source map ends exactly where these begin (src::COUNT * 4 == 0x134)
            // and without this arm they fall through to register RAM and read zero -- leaving
            // esp-hal's vectored handler unable to tell which source fired, so it never clears
            // the latch and a level-triggered line re-fires forever. ESP-IDF v5.5.4,
            // components/soc/esp32c6/register/soc/interrupt_matrix_reg.h.
            0x134..=0x13c => self.status[((off - 0x134) / 4) as usize],
            _ => self.ram.read(off),
        }
    }
    /// The status registers are read-only: a write to them lands in register RAM that
    /// `read` shadows.
    pub fn write(&mut self, off: u32, v: u32) {
        match off { off if off < src::COUNT as u32 * 4 => self.map[(off / 4) as usize] = v & 0x1f, _ => self.ram.write(off, v) }
    }
}
impl Device for IntMatrix {
    fn read(&mut self, off: u32) -> u32 { IntMatrix::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { IntMatrix::write(self, off, v); WriteEffect::NONE }
}

/// The CPU interrupt controller: enable, type, priority and threshold per line, reachable as
/// the PLIC (0x20001000, what ESP-IDF drives) and as INTPRI (0x600C5000, the same state with the
/// C3's register order plus the four software-interrupt latches). A line is taken when it is
/// enabled, its priority is at or above the threshold, and `mstatus.MIE` is set; the CPU then
/// vectors to `mtvec + 4*line`. Level lines follow the source; edge lines latch until cleared.
pub struct Intc {
    pub lines: esp_periph::intmtx::Lines,
    /// INTPRI_CPU_INTR_FROM_CPU_0..3
    pub sw_int: u32,
    ram: RegRam,
}
impl Default for Intc { fn default() -> Self { Self::new() } }
impl Intc {
    pub fn new() -> Self { Intc { lines: Default::default(), sw_int: 0, ram: RegRam::new() } }

    /// INTPRI register order.
    pub fn intpri_read(&self, off: u32) -> u32 {
        match off {
            0x00 => self.lines.enable, 0x04 => self.lines.int_type, 0x08 => self.lines.level | self.lines.edge_pending,
            0x0c..=0x88 => self.lines.pri[((off - 0x0c) / 4) as usize], 0x8c => self.lines.thresh,
            0x90..=0x9c => (self.sw_int >> ((off - 0x90) / 4)) & 1,
            0xa8 => 0,
            _ => self.ram.read(off),
        }
    }
    pub fn intpri_write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.lines.enable = v, 0x04 => self.lines.int_type = v,
            0x0c..=0x88 => self.lines.pri[((off - 0x0c) / 4) as usize] = v & 0xf, 0x8c => self.lines.thresh = v & 0xf,
            0x90..=0x9c => { let b = (off - 0x90) / 4; if v & 1 != 0 { self.sw_int |= 1 << b } else { self.sw_int &= !(1 << b) } }
            0xa8 => self.lines.edge_pending &= !v,
            _ => self.ram.write(off, v),
        }
    }
    /// PLIC register order: enable, type, clear, EIP status, 32 priorities, then the threshold at
    /// 0x90 (the interrupt handler raises it to the taken line's priority + 1 before enabling
    /// nesting) and the claim register. The user-level copy at 0x400 is accepted and ignored.
    pub fn plic_read(&self, off: u32) -> u32 {
        match off {
            0x00 => self.lines.enable, 0x04 => self.lines.int_type, 0x08 => 0, 0x0c => self.lines.level | self.lines.edge_pending,
            0x10..=0x8c => self.lines.pri[((off - 0x10) / 4) as usize], 0x90 => self.lines.thresh,
            0x94 => self.lines.pending().unwrap_or(0),          // CLAIM: the line being taken
            _ => self.ram.read(off),
        }
    }
    pub fn plic_write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.lines.enable = v, 0x04 => self.lines.int_type = v, 0x08 => self.lines.edge_pending &= !v,
            0x10..=0x8c => self.lines.pri[((off - 0x10) / 4) as usize] = v & 0xf, 0x90 => self.lines.thresh = v & 0xff,
            _ => self.ram.write(off, v),
        }
    }
}
impl Device for Intc {
    fn read(&mut self, off: u32) -> u32 { Intc::intpri_read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Intc::intpri_write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { (self.sw_int & 0xf) as u64 }
}

/// The L1 cache controller. As on the C3 only the "operation finished" bits matter: the ROM and
/// the bootloader kick a sync/lock/preload and poll for done.
pub struct Cache { ram: RegRam }
impl Default for Cache { fn default() -> Self { Self::new() } }
impl Cache {
    pub fn new() -> Self { Cache { ram: RegRam::new() } }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x02c => if v & (1 << 16) != 0 { v | (1 << 18) } else { v & !(1 << 18) },   // FREEZE_CTRL: DONE follows ENA
            0x088 => v | (1 << 2),                 // LOCK_CTRL: LOCK_DONE
            0x098 => v | (1 << 4),                 // SYNC_CTRL: SYNC_DONE
            0x0d8 => v | (1 << 1),                 // PRELOAD_CTRL: PRELOAD_DONE
            0x134 => v | (1 << 1),                 // AUTOLOAD_CTRL: AUTOLOAD_DONE
            0x3fc => 0x2207_0400,                  // DATE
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
/// components/soc/esp32c6/register/soc/lp_timer_reg.h (TAR0/1 at +0x00/+0x08 with EN in TARn_HI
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
    /// LP_WDT (LpSys +0x800, IDF v5.5.4 lp_wdt_reg.h): write-protect key 0x50d8_3aa1 at +0x818,
    /// CONFIG0 (+0x800) WDT_EN bit 31 + 3-bit stage actions [30:28]..[21:19], stage holds at
    /// +0x804..=+0x810, FEED (+0x814) bit 31, INT_RAW (+0x824) bit 31, INT_ST (+0x828), INT_ENA
    /// (+0x82c), INT_CLR (+0x830).
    wdt_count: u64,
    wdt_stage: usize,
    wdt_raw: u32,
}
impl Default for LpSys { fn default() -> Self { Self::new() } }
impl LpSys {
    pub const CLKRST: u32 = 0x000; pub const AON: u32 = 0x400; pub const WDT: u32 = 0x800; pub const TIMER: u32 = 0xc00;
    const WDT_KEY: u32 = 0x50d8_3aa1;
    const WDT_INT_BIT: u32 = 1 << 31;
    pub fn new() -> Self { LpSys { ram: RegRam::new(), reset_cause: RST_POWERON, sw_reset: false, slow_ticks: 0, time_latch: 0, tar: [0; 2], tar_en: [false; 2], lp_timer_hp_raw: 0, lp_raw: 0, wdt_count: 0, wdt_stage: 0, wdt_raw: 0 } }
    fn wdt_unlocked(&self) -> bool { self.ram.read(0x818) == Self::WDT_KEY }
    /// LP_WDT INT_ST (bit 31 = LP_WDT_LP_WDT_INT_ST) nonzero.
    pub fn lp_wdt_pending(&self) -> bool { self.wdt_raw & self.ram.read(0x82c) != 0 }
    fn request_reset(&mut self, cause: u32) { self.reset_cause = cause; self.sw_reset = true; }
    /// LP_TIMER LP_INT_ST: raw bits enabled in LP_INT_ENA (stored at +0xc40).
    pub fn lp_timer_st(&self) -> u32 { self.lp_raw & self.ram.read(0xc40) }
    /// LP_TIMER INT_ST (HP side) nonzero: enables stored at +0xc30.
    pub fn lp_timer_hp_pending(&self) -> bool { self.lp_timer_hp_raw & self.ram.read(0xc30) != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x010 => (self.ram.read(off) & !0x1f) | (self.reset_cause & 0x1f),   // LP_CLKRST_RESET_CAUSE
            0x814 | 0x830 => 0,                                                         // LP_WDT FEED / INT_CLR are write-only
            0x824 => self.wdt_raw, 0x828 => self.wdt_raw & self.ram.read(0x82c),        // LP_WDT INT_RAW / INT_ST
            0xc00 => self.tar[0] as u32, 0xc04 => ((self.tar[0] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[0]) << 31),   // TAR0
            0xc08 => self.tar[1] as u32, 0xc0c => ((self.tar[1] >> 32) as u32 & 0xffff) | (u32::from(self.tar_en[1]) << 31),   // TAR1
            0xc14 => self.time_latch as u32, 0xc18 => (self.time_latch >> 32) as u32,   // LP_TIMER_MAIN_BUF0
            0xc1c => self.time_latch as u32, 0xc20 => (self.time_latch >> 32) as u32,   // LP_TIMER_MAIN_BUF1 (same latch)
            0xc10 => self.ram.read(off) & !(1 << 28),                                   // MAIN_TIMER_UPDATE self-clears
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
            0x800 => if self.wdt_unlocked() {
                if (self.ram.read(0x800) ^ v) & (1 << 31) != 0 { self.wdt_count = 0; self.wdt_stage = 0; }
                self.ram.write(0x800, v);
            },
            0x804 | 0x808 | 0x80c | 0x810 => if self.wdt_unlocked() { self.ram.write(off, v); },
            0x814 => if self.wdt_unlocked() && v & (1 << 31) != 0 { self.wdt_count = 0; self.wdt_stage = 0; },
            0x824 => {}                                                                 // INT_RAW is hardware-set; INT_CLR clears it
            0x830 => self.wdt_raw &= !v,                                                // LP_WDT INT_CLR (W1C)
            0xc00 => self.tar[0] = (self.tar[0] & !0xffff_ffff) | v as u64,
            0xc08 => self.tar[1] = (self.tar[1] & !0xffff_ffff) | v as u64,
            0xc04 => { self.tar[0] = (self.tar[0] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[0] = v & (1 << 31) != 0; }
            0xc0c => { self.tar[1] = (self.tar[1] & 0xffff_ffff) | ((v & 0xffff) as u64) << 32; self.tar_en[1] = v & (1 << 31) != 0; }
            0xc10 => { if v & (1 << 28) != 0 { self.time_latch = self.slow_ticks; } self.ram.write(off, v); }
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
        let conf0 = self.ram.read(0x800);
        if conf0 & (1 << 31) != 0 && !self.sw_reset {
            self.wdt_count = self.wdt_count.saturating_add(ticks);
            while self.wdt_stage < 4 {
                let hold = self.ram.read(0x804 + 4 * self.wdt_stage as u32) as u64;
                let action = (conf0 >> (28 - 3 * self.wdt_stage as u32)) & 7;
                if action == 0 { self.wdt_stage += 1; continue; }
                if self.wdt_count < hold { break; }
                self.wdt_count -= hold;
                self.wdt_stage += 1;
                match action {
                    1 => self.wdt_raw |= Self::WDT_INT_BIT,
                    2 => self.request_reset(esp_periph::RST_RTCWDT_CPU),
                    3 => self.request_reset(esp_periph::RST_RTCWDT_SYS),
                    4 => self.request_reset(esp_periph::RST_RTCWDT_RTC),
                    _ => {}
                }
                if self.sw_reset { break; }
            }
            if self.wdt_stage >= 4 { self.wdt_stage = 0; }
        }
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
        let conf0 = self.ram.read(0x800);
        if conf0 & (1 << 31) != 0 && !self.sw_reset && self.wdt_stage < 4 {
            let action = (conf0 >> (28 - 3 * self.wdt_stage as u32)) & 7;
            if action != 0 {
                let hold = self.ram.read(0x804 + 4 * self.wdt_stage as u32) as u64;
                let d = hold.saturating_sub(self.wdt_count);
                best = Some(best.map_or(d, |b: u64| b.min(d)));
            }
        }
        best.map(|d| d.max(1))
    }
}

/// The PMU (`0x600B0000`, offsets in `pmu_reg.h`): only the pieces the LP core lives by are
/// modelled — both interrupt sets, the LP CPU power registers and the HP<->LP trigger register
/// (offset +0x184, HP_TRIGGER_LP bit 31 / LP_TRIGGER_HP bit 30, both write-only pulses).
/// HP side (+0x15c INT_RAW, +0x160 ST, +0x164 ENA, +0x168 CLR): SW bit 29 is what an LP
/// trigger raises; LP side (+0x16c, bit 31 HP_SW_TRIGGER) is what an HP trigger raises and
/// also wakes a sleeping LP core when enabled in LP_CPU_PWR1.wakeup_en (+0x180, bit 0 = HP
/// CPU, bit 4 = LP timer, matching `LP_CORE_LL_WAKEUP_SOURCE_*` in hal/lp_core_ll.h).
/// LP_CPU_PWR0 (+0x17c): slp_stall_en bit 29 and slp_reset_en bit 30 gate the sleep_req
/// (PWR1 bit 31) behaviour; bits 0/1 are the RO WAITI_RDY / STALL_RDY status the bus pump
/// maintains. Everything else (power-mode tables the sleep code writes) is register RAM.
/// IDF v5.5.4 components/soc/esp32c6/register/soc/pmu_reg.h.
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
            0x15c => self.hp_int_raw, 0x160 => self.hp_int_raw & self.hp_int_ena, 0x164 => self.hp_int_ena,
            0x168 | 0x178 | 0x184 => 0,   // INT_CLRs and the trigger register are write-only
            0x16c => self.lp_int_raw, 0x170 => self.lp_st(), 0x174 => self.lp_int_ena,
            0x17c => (self.lp_pwr0 & !3) | u32::from(self.lp_waiti) | u32::from(self.lp_stall) << 1,
            0x180 => self.lp_wakeup_en,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x164 => self.hp_int_ena = v & 0xf800_0000,
            0x168 => self.hp_int_raw &= !v,
            0x174 => self.lp_int_ena = v & 0xfff0_0000,
            0x178 => self.lp_int_raw &= !v,
            0x15c | 0x16c => {}   // INT_RAW latches are hardware-set; INT_CLR clears them
            0x17c => self.lp_pwr0 = v,
            0x180 => { self.lp_wakeup_en = v & 0xffff; if v & (1 << 31) != 0 { self.sleep_req = true; } }
            0x184 => { if v & (1 << 31) != 0 { self.hp_trigger = true; }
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
/// components/soc/esp32c6/register/soc/lp_uart_struct.h (FIFO +0x00, INT_RAW +0x04, STATUS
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
/// components/soc/esp32c6/register/soc/lpperi_struct.h (interrupt_source "BIT5~BIT0:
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

/// The C6's SPI flash controller is the shared `SpiMem` plus a few status registers of its own:
/// the ROM's `SPI_init` waits for the AXI FIFOs to report empty (AXI_ERR_ADDR, 0x170) before
/// touching the flash.
pub struct SpiMemC6(pub SpiMem);
impl Device for SpiMemC6 {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x170 => 0xfc00_0000,                  // ALL_AXI_TRANS_AFIFO_EMPTY and every AFIFO empty/idle bit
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

    /// The ROM's regi2c helpers (`esp_rom_hp_regi2c_esp32c6.c` in IDF 5.5.4) drive this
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

pub use esp_periph::rmt_compact::RmtCompact as RmtC6;

/// The C6's GDMA: three channels in the AHB layout (`esp_periph::gdma::AhbLayout::C6`),
/// descriptors in SRAM.
pub use esp_periph::gdma::GdmaAhb as GdmaC6;

/// PCR: peripheral clock and reset control. Configuration reads back; the hardware-fixed clock
/// tree fields read their silicon values, because the clock code derives the current CPU
/// frequency from them (SOC_ROOT → HP_ROOT is a fixed ÷3 on the PLL path, XTAL is 40 MHz, the
/// PLL is 480 MHz) and asserts on a divider it cannot explain.
pub struct Pcr { ram: RegRam }
impl Default for Pcr { fn default() -> Self { Self::new() } }
impl Pcr {
    pub fn new() -> Self {
        let mut p = Pcr { ram: RegRam::new() };
        p.ram.write(0x11c, 0x300);          // AHB_FREQ_CONF: AHB_HS_DIV_NUM = 3
        p.ram.write(0x128, 0x1f);           // PLL_DIV_CLK_EN: every PLL-derived clock on
        p
    }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x110 => (v & 0x00ff_0000) | 40 << 24 | 2 << 8,   // SYSCLK_CONF: CLK_XTAL_FREQ 40, HS_DIV_NUM 2, LS_DIV_NUM 0 (all HRO)
            0x114 => v | 0x5,                                  // CPU_WAITI_CONF: CPUPERIOD_SEL 1, PLL_FREQ_SEL 1 (HRO)
            0x124 => 480 << 8 | 20,                            // SYSCLK_FREQ_QUERY_0: PLL 480 MHz, FOSC 20 MHz
            0xffc => 0x2207_0400,
            _ => v,
        }
    }
}
impl Device for Pcr {
    fn read(&mut self, off: u32) -> u32 { Pcr::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        self.ram.write(off, v);
        // IDF v5.5.5 soc/esp32c6/register/soc/pcr_reg.h:1322-1336: ECC_CONF 0xd8, ECC_RST_EN bit 1.
        if off == 0xd8 && v & 2 != 0 { WriteEffect::PERIPH_RESET } else { WriteEffect::NONE }
    }
}

/// LPPERI + 0x8 is the hardware RNG (`WDEV_RND_REG` on this chip). The model is the shared
/// xorshift32 in `esp_periph::rng`; re-exported here so `esp32c6::periph::Rng` keeps working.
pub use esp_periph::Rng;

/// Seed the efuse block the way this C6 reads back (a Waveshare ESP32-C6-LCD-1.47, MAC
/// dc:1e:d5:6e:8c:dc, `hw/c6-efuse.txt`): wafer v0.1, package 1, block revision v0.3, embedded
/// flash present. BLK1 word 3 (bits 96..127) holds WAFER_VERSION_MINOR (bit 114, 4 bits),
/// WAFER_VERSION_MAJOR (118), PKG_VERSION (120), BLK_VERSION_MINOR (123), BLK_VERSION_MAJOR (126);
/// word 4 holds FLASH_CAP (128) and FLASH_VENDOR (133). The bootloader prints the wafer and block
/// revisions on every boot and refuses an app whose `min_chip_rev` is above the wafer version.
pub fn efuse_c6(mac: [u8; 6], rev_major: u32, rev_minor: u32, pkg: u32, blk_major: u32, blk_minor: u32) -> Efuse {
    let mut e = Efuse::new(mac);
    // EFUSE_STATUS.STATE (0x1d0 bits [3:0]): the controller FSM sits in IDLE
    // (1, efuse_ll.h EFUSE_CONTROLLER_STATE_IDLE) at rest on silicon.
    // `pmu_sleep_finish` (pmu_sleep.c) spins on this state after every light
    // sleep; reading the reset value (0) hung the guest there until the
    // interrupt watchdog panicked (native C6 repro, MEPC in pmu_sleep_finish).
    e.ram.write(0x1d0, 1);
    e.write(0x48, (mac[0] as u32) << 8 | mac[1] as u32 | 0xfffe << 16);       // BLK1 word 1: MAC high, MAC_EXT ff:fe
    e.write(0x50, (rev_minor & 0xf) << 18 | (rev_major & 3) << 22 | (pkg & 7) << 24 | (blk_minor & 7) << 27 | (blk_major & 3) << 30);
    e.write(0x54, 1 | 1 << 5);                                                 // FLASH_CAP = 1 (4 MB), FLASH_VENDOR = 1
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
    pub lp_i2c: esp_periph::i2c::I2c,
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
    pub efuse: Efuse,
    pub spi0: SpiMemC6,
    pub spi1: SpiMemC6,
    pub sha: Sha,
    pub aes: Aes,
    pub rsa: Rsa,
    pub rmt: RmtC6,
    pub gdma: GdmaC6,
    pub spi2: GpSpi,
    pub radio: Ieee802154,
    /// the modem baseband block: the PHY library's channel-switch handshake (`wifi.rs`)
    pub modem_bb: ModemBb,
    /// the 802.11 MAC, as far as the WiFi library has asked for it (`wifi.rs`)
    pub wifi_mac: WifiMac,
    pub intmtx: IntMatrix,
    pub intc: Intc,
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
    /// the CPU-subsystem window behind the PLIC: user-level PLIC and the CLINT, unmodelled
    pub cpu_sub: RegRam,
    /// register RAM behind unmodelled blocks, first-touch logging, pc attribution
    pub misc: Misc,
    pub spi_exec: bool,
    clock: ClockTree<4>,
    pub ledc: Ledc,
    pub mcpwm: Mcpwm,
    /// PCNT at 0x6001_2000 (IDF v5.5.4 soc/esp32c6/register/soc/reg_base.h DR_REG_PCNT_BASE).
    pub pcnt: esp_periph::Pcnt,
    /// TWAI0/TWAI1 at DR_REG_TWAI0_BASE 0x6000B000 / DR_REG_TWAI1_BASE 0x6000D000 (IDF v5.5.4
    /// soc/esp32c6/register/soc/reg_base.h:24-26; SOC_TWAI_CONTROLLER_NUM 2).
    pub twai: [esp_periph::Twai; 2],
    /// ETM at 0x6001_3000 (reg_base.h DR_REG_SOC_ETM_BASE; soc_etm_reg.h channel layout).
    pub etm: Etm,
    /// Boxed: these devices are cold unless firmware configures them.
    pub optional: Box<OptionalPeripherals>,
    /// SPI command or I2S RX pending, refreshed only when either changes.
    pub work_pending: bool,
    /// Manual flash encryption (XTS-AES inside SPI_MEM0 at +0x300/+0x340,
    /// IDF v5.5.4 `soc/esp32c6/register/soc/xts_aes_reg.h:14,23`);
    /// key/enable synced from eFuse in `pre_access`.
    pub flash_enc: FlashEncrypt,
}

// Every peripheral, where it sits (4 KB block number from 0x60000000), and its interrupt sources.
device_set! { Peripherals; inline always; clock: (clock) CPU_HZ, [(ClockDomain::Systimer, 10), (ClockDomain::Apb, 2), (ClockDomain::RtcSlow, 1067), (ClockDomain::Cpu, 1)];
    0x04 "I2C0" optional (i2c) => [src::I2C_EXT0];
    0x0e "APB_SARADC" (adc) => [];
    0x00 "UART0" (uart[0]) => [src::UART0];
    0x01 "UART1" (uart[1]) => [src::UART1];
    0x02 "XTS_AES" (flash_enc) @ 0x300..=0x35f => [];
    0x02 "SPI0" (spi0) => [];
    0x03 "SPI1" (spi1) => [];
    0x06 "RMT" (rmt) => [src::RMT];
    0x15 "PARL_IO" optional (optional.parlio) => [src::PARLIO];
    // The SDIO slave: HINF, SLC and SLCHOST (IDF v5.5.3 soc/esp32c6/register/soc/reg_base.h:35-37), one device.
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
    0x14 "MCPWM" optional (mcpwm) => [src::MCPWM0];
    0x12 "PCNT" (pcnt) => [src::PCNT];
    0x0b "TWAI0" (twai[0]) => [src::TWAI0];
    0x0d "TWAI1" (twai[1]) => [src::TWAI1];
    0x13 "SOC_ETM" (etm) => [];
    // three channels; the model numbers its sources out 0..4 then in 0..4
    0x80 "GDMA" (gdma) => [src::DMA_OUT_CH0, src::DMA_OUT_CH0 + 1, src::DMA_OUT_CH0 + 2, NO_SOURCE, NO_SOURCE, src::DMA_IN_CH0, src::DMA_IN_CH0 + 1, src::DMA_IN_CH0 + 2, NO_SOURCE, NO_SOURCE];
    0x81 "SPI2" (spi2) => [src::GPSPI2];
    0x88 "AES" (aes) => [src::AES];
    0x89 "SHA" (sha) => [];
    0x8a "RSA" (rsa) => [src::RSA];
    // IDF v5.5.5 soc/esp32c6/register/soc/reg_base.h:44; include/soc/interrupts.h:98.
    0x8b "ECC_MULT" optional (optional.ecc) => [src::ECC];
    0x90 "IO_MUX" (io_mux) => [];
    0x91 "GPIO" (gpio) => [src::GPIO];
    0x96 "PCR" (pcr) => [];
    0xa0 "MODEM_BB" (modem_bb) => [];
    0xa3 "IEEE802154" (radio) => [src::ZB_MAC];
    0xa4 "WIFI_MAC" (wifi_mac) => [src::WIFI_MAC];
    0xaf "I2C_ANA_MST" (ana_mst) delta -0x800 @ 0x800..=0xfff => [];
    // the LP address space (IDF v5.5.4 soc/esp32c6/register/soc/reg_base.h:61-74): PMU is its
    // own device; LP_CLKRST/LP_AON/LP_TIMER/LP_WDT share LpSys, whose HP-visible source is the
    // LP timer alarm (ETS_LP_TIMER_INTR_SOURCE = 7, soc/interrupts.h)
    0xb0 "PMU" (pmu) @ 0x000..=0x3ff => [src::PMU];
    0xb0 "LP_CLKRST" (lpsys) delta -0x400 @ 0x400..=0x7ff => [src::LP_TIMER];
    0xb0 "EFUSE" (efuse) delta -0x800 @ 0x800..=0xbff => [];
    0xb0 "LP_TIMER" alias (lpsys) @ 0xc00..=0xfff => [];
    0xb1 "LP_AON" alias (lpsys) delta 0x400 @ 0x000..=0x3ff => [];
    0xb1 "LP_UART" (lp_uart) delta -0x400 @ 0x400..=0x49f => [];
    0xb1 "LP_I2C" optional (optional.lp_i2c) delta -0x800 @ 0x800..=0xbff => [];
    0xb1 "LP_WDT" alias (lpsys) delta -0x400 @ 0xc00..=0xfff => [];
    0xb2 "LPPERI_RNG" (rng) @ 0x808..=0x80b => [];
    0xb2 "LPPERI" (lpperi) delta -0x800 @ 0x800..=0xbff => [];
    0xc2 "ASSIST_DEBUG" (assist_debug) => [];
    0xc5 "INTPRI" (intc) => [src::FROM_CPU0, src::FROM_CPU0 + 1, src::FROM_CPU0 + 2, src::FROM_CPU0 + 3];
    0xc8 "CACHE" (cache) => [];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = PERIPH_BASE;
    fn block_name(block: u32) -> &'static str { Peripherals::block_name(block) }
    fn misc(&self) -> &Misc { &self.misc }
    fn misc_mut(&mut self) -> &mut Misc { &mut self.misc }
    fn pre_access(&mut self, block: u32, off: u32, _write: bool) {
        // IDF v5.5.4 components/soc/esp32c6/register/soc/pcr_reg.h:240-278.
        // Repack PCR's A/B/NUM/SEL fields into the shared S3/C3 layout.
        if block == 0x04 {
            let clock = self.pcr.read(0x24);
            self.i2c.set_external_clock_config(Some(((clock >> 12) & 255) | ((clock & 63) << 8) | (((clock >> 6) & 63) << 14) | (clock & (1 << 20))));
        }
        if block == 0x02 && (0x300..=0x35f).contains(&off) { self.flash_enc.sync_from_efuse(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT); }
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
            adc: esp_periph::sar_adc::SarAdc::new(true, CPU_HZ),
            uart: [Uart::new(UartLayout::C6), Uart::new(UartLayout::C6)], usb: UsbSerialJtag::new(CPU_HZ), systimer: Systimer::new(),
            timg: [TimerGroup::with_wdt_int_bit(1), TimerGroup::with_wdt_int_bit(1)], gpio: { let mut g = Gpio::new(); g.func_out_sel.fill(128); g.etm = true; g }, io_mux: RegRam::new(), i2c: esp_periph::i2c::I2c::new(), ledc: Ledc::new(LedcLayout::C6), mcpwm: Mcpwm::new(87, 8), pcnt: esp_periph::Pcnt::new(esp_periph::PcntLayout::C6), twai: [esp_periph::Twai::new(false), esp_periph::Twai::new(false)], etm: Etm::new(EtmLayout::C6),
            efuse: efuse_c6(mac, 0, 1, 1, 0, 3),
            spi0: SpiMemC6({ let mut s = SpiMem::new(false); s.has_psram = false; s }),
            spi1: SpiMemC6({ let mut s = SpiMem::new(true); s.has_psram = false; s }),   // no PSRAM on the C6
            sha: Sha::new(), aes: Aes::new(), rsa: Rsa::new(),
            rmt: RmtC6::new(CPU_HZ), gdma: GdmaC6::new(esp_periph::gdma::AhbLayout::C6, 0x4080_0000), spi2: GpSpi::new().diverting_dma_rx(), radio: Ieee802154::new(), modem_bb: ModemBb::new(), wifi_mac: WifiMac::new(),
            intmtx: IntMatrix::new(), intc: Intc::new(), cache: Cache::new(), lpsys: LpSys::new(), pmu: Pmu::new(), lp_uart: LpUart::new(), lpperi: LpPeri::new(), pcr: Pcr::new(), ana_mst: AnaMst::new(), assist_debug: AssistDebug::new(),
            rng: Rng::with_seed(mac_rng_seed(mac)), cpu_sub: RegRam::new(),
            misc: Misc::new(), spi_exec: false, clock: Self::new_clock(),
            optional: Box::new(OptionalPeripherals { i2s0: esp_periph::I2s::new(CPU_HZ), ecc: Default::default(), parlio: crate::parlio::Parlio::new(), sdio: Default::default(), lp_i2c: esp_periph::i2c::I2c::new() }), work_pending: false,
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
            0x99 => "HP_APM", 0x9f => "MISC", 0xa0 => "MODEM_BB", 0xa3 => "IEEE802154", 0xa4 => "WIFI_MAC", 0xa9 => "MODEM_SYSCON", 0xaf => "I2C_ANA_MST", 0xb0 => "PMU/LP_CLKRST/EFUSE/LP_TIMER",
            0xb1 => "LP_AON/LP_UART/LP_I2C/LP_WDT", 0xb2 => "LP_IO/LP_I2C_ANA/LPPERI/LP_ANA_PERI",
            0xb3 => "LP_TEE/LP_APM/OTP_DEBUG", 0xc0 => "TRACE", 0xc2 => "ASSIST_DEBUG", 0xc5 => "INTPRI", 0xc8 => "CACHE",
            _ => "?",
        }
    }

    /// Flash encryption enabled: SPI_BOOT_CRYPT_CNT [20:18] in
    /// RD_REPEAT_DATA1 (efuse +0x34) has odd parity (IDF v5.5.4
    /// `soc/esp32c6/register/soc/efuse_reg.h:336-343`). Boot-path
    /// enforcement itself is guest-ROM territory.
    pub fn flash_encryption_enabled(&self) -> bool {
        efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    /// SECURE_BOOT_EN: RD_REPEAT_DATA2 (+0x38) bit 20 (`efuse_reg.h:436-442`).
    /// On the C6 this is the Secure Boot V2 enable; there is no V1 field, so
    /// `secure_boot_v1_enabled` is permanently false (SBV1 digest derivation
    /// remains the library-level `esp_periph::sbv1_abstract` helper).
    pub fn secure_boot_v2_enabled(&self) -> bool {
        efuse_secure_boot_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    pub fn secure_boot_v1_enabled(&self) -> bool { false }

    /// Hardware XTS key from the purpose-XTS_AES_128_KEY block (the only FE
    /// key purpose the C6 defines, `esp_efuse_chip.h:66`); see
    /// `esp_periph::efuse_xts_key`.
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        efuse_xts_key(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    pub fn uart_route(&self, port: usize) -> esp_soc::uart::UartRoute {
        let clock = self.pcr.read(4 + port as u32 * 12);
        esp_soc::uart::UartPins::C6.route(port, &self.gpio, &self.io_mux,
            self.uart[port].baud(clock, 20_000_000))
    }

    pub fn uart_pin_input(&mut self, input: &esp_soc::uart::UartInput) {
        let routes: [_; 2] = std::array::from_fn(|port| self.uart_route(port));
        esp_soc::uart::uart_pin_input(&mut self.uart, input, &routes);
    }

    pub fn read32(&mut self, addr: u32) -> u32 { mmio::read32(self, addr) }

    fn i2c_pin(&self, signal: usize) -> Option<u8> {
        esp_soc::pins::ChipPins::C6.routes(&self.gpio, &self.io_mux).i2c_pin(signal)
    }

    pub fn write32(&mut self, addr: u32, v: u32) {
        // IDF v5.5.4 components/soc/esp32c6/register/soc/io_mux_reg.h:42-50 (FUN_PD/PU).
        if (0x60090004..=0x6009007c).contains(&addr) {
            self.gpio.set_pad(((addr - 0x60090004) / 4) as u8, v);
        }
        if addr == 0x6000_4004 && v & (1 << 5) != 0 && self.i2c.has_pinned_devices() {
            self.i2c.set_pins(self.i2c_pin(46).zip(self.i2c_pin(45)));
        }
        if addr == PERIPH_BASE + 0x96034 && v & 2 != 0 { self.ledc = Ledc::new(LedcLayout::C6); }
        if addr == PERIPH_BASE + 0x9609c && v & 2 != 0 { self.mcpwm = Mcpwm::new(87, 8); }
        if addr == PERIPH_BASE + 0x96098 && v & 2 != 0 { self.etm.reset(); self.etm_drain_counters(); }
        let fx = mmio::write32(self, addr, v);
        if (0x6001_3000..=0x6001_3014).contains(&addr) { self.etm_drain_counters(); }
        // One test covers every effect, as the SPI test alone did before RX existed.
        if fx.contains(WriteEffect::SPI_EXEC | WriteEffect::RX_CONF | WriteEffect::PERIPH_RESET) {
            if fx.contains(WriteEffect::PERIPH_RESET) { self.pcr_reset(); }
            self.spi_exec |= fx.contains(WriteEffect::SPI_EXEC);
            self.refresh_work();
        }
        // I2S TX_CONF (0x6000C000 + 0x24, IDF v5.5.4 soc/esp32c6/register/soc/
        // reg_base.h:25, i2s_reg.h:279): the shared model's write effect covers
        // RX_CONF only, so a TX start refreshes here (as on the C5).
        if addr == 0x6000_c024 { self.refresh_work(); }
        if addr == PERIPH_BASE + 0x96034 || addr == PERIPH_BASE + 0x96038 {
            let conf = self.pcr.read(0x34); let clock = self.pcr.read(0x38);
            self.ledc.external_clock_hz = if conf & 3 != 1 || clock & (1 << 22) == 0 { 0 } else { match (clock >> 20) & 3 { 1 => 80_000_000, 2 => 17_500_000, 3 => 40_000_000, _ => 0 } };
            self.refresh_optional(0x07);
        }
        if addr == PERIPH_BASE + 0x9609c || addr == PERIPH_BASE + 0x960a0 {
            let conf = self.pcr.read(0x9c); let clock = self.pcr.read(0xa0);
            let source = match (clock >> 20) & 3 { 1 => 160_000_000, 2 => 40_000_000, 3 => 17_500_000, _ => 0 };
            self.mcpwm.source_hz = source / (((clock >> 12) & 0xff) + 1) as u64;
            self.mcpwm.clock_enabled = conf & 3 == 1 && clock & (1 << 22) != 0 && source != 0;
            self.refresh_optional(0x14);
        }
    }

    /// Whether a device advances with time and neither `cycles_until_timer` nor the bounds of
    /// `idle_skip_limit` say when it next acts (EX283): MCPWM with its clock on, I2S RX/TX, and an
    /// LEDC interrupt other than a fade's end. (LP_TIMER and LP_WDT both report `next_deadline`.)
    pub(crate) fn untimed_activity(&self) -> bool {
        self.mcpwm.clock_enabled || self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running() || self.ledc.untimed_interrupt()
    }

    pub fn refresh_work(&mut self) { self.work_pending = self.spi_exec || self.optional.i2s0.rx_running() || self.optional.i2s0.tx_running(); }

    /// PCR reset pulse for a peripheral modeled here; only ECC uses it so far.
    #[cold]
    #[inline(never)]
    fn pcr_reset(&mut self) {
        self.optional.ecc.reset();
        self.refresh_optional(0x8b);
    }

    /// The CPU-subsystem window (0x20001000): the machine-level PLIC is the interrupt controller;
    /// the user-level PLIC and the CLINT read back what was written.
    pub fn cpu_sub_read(&mut self, off: u32) -> u32 {
        if off < 0x400 { self.intc.plic_read(off) } else { self.cpu_sub.read(off) }
    }
    pub fn cpu_sub_write(&mut self, off: u32, v: u32) {
        if off < 0x400 { self.intc.plic_write(off, v) } else { self.cpu_sub.write(off, v) }
    }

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
    /// MCPWM timer/compare matches, then GPIO edges still queued for the pulse counter (peeked,
    /// not drained — `bus.rs` drains them for PCNT right after). The bus calls this in the same
    /// tick round that delivered the events, and alarm deadlines bound that round, so a toggle
    /// lands at its alarm tick and a capture reads the count of that round.
    pub fn etm_dispatch(&mut self) -> bool {
        let mut changed = false;
        let on = self.etm.any_enabled();
        for g in 0..2 {
            let fires = std::mem::take(&mut self.timg[g].t[0].alarm_fires);
            self.timg[g].t[1].alarm_fires = 0;   // timer 1 has no ETM event on this chip
            if on { for _ in 0..fires { changed |= self.etm_fire((48 + g) as u16); } }
        }
        let sys = std::mem::take(&mut self.systimer.etm_fires);
        if on { for (c, &fires) in sys.iter().enumerate() { for _ in 0..fires { changed |= self.etm_fire((50 + c) as u16); } } }
        let mp = std::mem::take(&mut self.mcpwm.etm_fires);
        if on {
            for t in 0..3 {
                for _ in 0..mp[t] { changed |= self.etm_fire((61 + t) as u16); }
                for _ in 0..mp[3 + t] { changed |= self.etm_fire((64 + t) as u16); }
                for oper in 0..3 { for cmp in 0..2 { for _ in 0..mp[6 + oper * 2 + cmp] { changed |= self.etm_fire((67 + oper + 3 * cmp) as u16); } } }
            }
        }
        // SARADC DIGI monitor thresholds (89..92, soc_etm_source.h:96-99;
        // [above0, above1, below0, below1] from SarAdc::monitor_compare).
        let th = std::mem::take(&mut self.adc.etm_thres_fires);
        if on { for (i, &f) in th.iter().enumerate() { for _ in 0..f { changed |= self.etm_fire((89 + i) as u16); } } }
        // GDMA done family (soc_etm_source.h:145-165): per channel OUT_DONE
        // 150+c, OUT_EOF 153+c, OUT_TOTAL_EOF 156+c; IN_DONE 138+c,
        // IN_SUC_EOF 141+c. Counters drain even with no channel enabled.
        for ch in 0..3 {
            let f = std::mem::take(&mut self.gdma.gdma.out[ch].etm_fires);
            if on { for _ in 0..f[0] { changed |= self.etm_fire((150 + ch) as u16); } for _ in 0..f[1] { changed |= self.etm_fire((153 + ch) as u16); } for _ in 0..f[2] { changed |= self.etm_fire((156 + ch) as u16); } }
            let f = std::mem::take(&mut self.gdma.gdma.inp[ch].etm_fires);
            if on { for _ in 0..f[0] { changed |= self.etm_fire((138 + ch) as u16); } for _ in 0..f[1] { changed |= self.etm_fire((141 + ch) as u16); } }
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
    pub fn tick(&mut self, cycles: u64) { Dispatch::tick(self, cycles); }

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
    pub fn cycles_until_timer(&self) -> u32 { Dispatch::cycles_until_deadline(self) }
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

    /// Refresh the interrupt matrix; returns true if any source changed.
    pub fn refresh_lines(&mut self) -> bool {
        let st = self.source_status();
        let changed = st != self.intmtx.status;
        self.intmtx.status = st;
        self.intc.lines.update(&self.intmtx.map, &st);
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
        assert_eq!(src::COUNT as u32 * 4, 0x134, "ECC_INTR_MAP at 0x130 is the last map register");
        m.map[src::ECC] = 7;
        assert_eq!(m.read(0x130), 7);

        m.status = [1 << src::FROM_CPU0, 1 << (src::UART0 - 32), 1 << (src::ECC - 64), 0];
        assert_eq!(m.read(0x134), 1 << 22);
        assert_eq!(m.read(0x138), 1 << 11);
        assert_eq!(m.read(0x13c), 1 << 12);

        // Read-only, and nothing above them changes.
        m.write(0x134, u32::MAX);
        assert_eq!(m.read(0x134), 1 << 22);
        assert_eq!(m.read(0x140), 0);
    }

    /// esp-hal's vectored handler reads these to find the source behind a CPU line; a software
    /// interrupt is the FreeRTOS/embassy yield that exercises it first.
    #[test]
    fn refresh_lines_publishes_the_asserted_source_to_the_status_registers() {
        let mut p = Peripherals::new([0; 6]);
        p.intmtx.map[src::FROM_CPU0] = 1;
        assert_eq!(p.read32(0x6001_0134), 0);

        p.write32(0x600c_5090, 1); // INTPRI_CPU_INTR_FROM_CPU_0
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0134), 1 << src::FROM_CPU0);
        assert_eq!(p.intc.lines.level, 1 << 1);
        assert!(!p.refresh_lines());

        p.write32(0x600c_5090, 0);
        assert!(p.refresh_lines());
        assert_eq!(p.read32(0x6001_0134), 0);
        assert_eq!(p.intc.lines.level, 0);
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
        p.write32(GPIO + 0x24, 1 << pin);                    // ENABLE_W1TS
    }

    #[test]
    fn gptimer_alarm_toggles_gpio_exact_count() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 48, 17, true);                       // TG0 alarm -> GPIO toggle ch0
        p.tick(16_000 * 3 + 8_000);                          // 350 steps: alarms at 100/200/300
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 2, 2, "three toggles from low");
        p.tick(16_000);                                      // one more alarm
        p.etm_dispatch();
        assert_eq!(p.read32(GPIO + 0x04) & 2, 0, "fourth toggle");
    }

    #[test]
    fn disabled_channel_does_not_fire() {
        let mut p = Peripherals::new([0; 6]);
        alarm_timer(&mut p);
        bind_gpio_task(&mut p, 1);
        wire(&mut p, 0, 48, 17, true);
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
        wire(&mut p, 0, 1, 96, true);                        // rise ch0 -> TG0 capture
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
        wire(&mut p, 0, 50, 1, true);                        // SYSTIMER cmp0 -> GPIO set ch0
        p.write32(SYSTIMER, (1 << 30) | (1 << 24));
        p.write32(SYSTIMER + 0x20, 1600);
        p.write32(SYSTIMER + 0x34, 0);
        p.write32(SYSTIMER + 0x50, 1);                       // COMP0_LOAD
        p.tick(16_000);                                      // 1600 systimer ticks at /10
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
        wire(&mut p, 0, 61, 92, true);                       // MCPWM TEZ t0 -> TG0 stop
        Device::tick(&mut p.mcpwm, 16_000);                  // one wrap
        assert_ne!(p.timg[0].t[0].config & (1 << 31), 0, "still running before dispatch");
        p.etm_dispatch();
        assert_eq!(p.timg[0].t[0].config & (1 << 31), 0, "TEZ stopped the timer at its tick");
    }

    #[test]
    fn adc_monitor_above_thresh_sets_gpio() {
        // ADC_EVT_EQ_ABOVE_THRESH0 (89) -> GPIO0 set: mon0 watches unit0 ch0
        // (channel field (0<<3)|0), HIGH 0x700; DIGI item0 converts ch0=0x800.
        let mut p = Peripherals::new([0; 6]);
        bind_gpio_task(&mut p, 0);
        wire(&mut p, 0, 89, 1, true);
        Device::write(&mut p.adc, 0x18, 3 << 18); // item0: atten3 ch0 unit0
        p.adc.analog.set_raw(0, 0x800);
        Device::write(&mut p.adc, 0x34, (0x700 << 5) | (0x100 << 18)); // THRES0_CTRL
        Device::write(&mut p.adc, 0x3c, 1 << 31); // THRES0_EN
        Device::write(&mut p.adc, 0x04, (1 << 24) | (2 << 12)); // TIMER_EN, target 2
        Device::tick(&mut p.adc, 2);
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 1, 1, "above-thresh event set GPIO0");
        assert_eq!(p.adc.etm_thres_fires, [0; 4], "counters drained by dispatch");
    }

    #[test]
    fn gdma_done_events_set_gpio_and_drain_counters() {
        // GDMA_EVT_OUT_DONE_CH0 (150, soc_etm_source.h:157) -> GPIO set task ch0 on pin 2;
        // GDMA_EVT_OUT_TOTAL_EOF_CH0 (156, :163) -> set task ch1 on pin 3;
        // GDMA_EVT_IN_DONE_CH0 (138, :145) -> set task ch2 on pin 4.
        let mut p = Peripherals::new([0; 6]);
        bind_gpio_task(&mut p, 2);
        wire(&mut p, 0, 150, 1, true);
        p.write32(GPIO + 0xfa0, (1 << 16) | (3 << 24));       // pin2 <- ch0 (kept), pin3 <- task channel 1
        p.write32(GPIO + 0x24, 1 << 3);
        wire(&mut p, 1, 156, 2, true);
        p.write32(GPIO + 0xfa4, 1 | (2 << 1));                // pin4 <- task channel 2
        p.write32(GPIO + 0x24, 1 << 4);
        wire(&mut p, 2, 138, 3, true);
        p.gdma.gdma.out[0].etm_fires = [1, 0, 1];
        p.gdma.gdma.inp[0].etm_fires = [1, 0];
        assert!(p.etm_dispatch());
        assert_eq!(p.read32(GPIO + 0x04) & 0x1c, 0x1c, "OUT_DONE, OUT_TOTAL_EOF and IN_DONE each set their pin");
        assert_eq!(p.gdma.gdma.out[0].etm_fires, [0; 3], "OUT counters drained by dispatch");
        assert_eq!(p.gdma.gdma.inp[0].etm_fires, [0; 2], "IN counters drained by dispatch");
    }

    #[test]
    fn unmodelled_enabled_channel_is_flagged() {
        let mut p = Peripherals::new([0; 6]);
        wire(&mut p, 5, 25, 17, true);                       // LEDC duty-end event: unmodelled
        assert_eq!(p.etm.warned >> 5 & 1, 1);
        wire(&mut p, 6, 48, 17, true);                       // modelled pair stays quiet
        assert_eq!(p.etm.warned >> 6 & 1, 0);
    }
}

#[cfg(test)]
mod flash_encryption_tests {
    use super::*;

    /// Mounted-path proof: guest burns KEY0, SPI_BOOT_CRYPT_CNT and
    /// SECURE_BOOT_EN through the eFuse PGM window at DR_REG_EFUSE_BASE
    /// 0x600B0800 (IDF v5.5.4 `soc/esp32c6/register/soc/reg_base.h:63`;
    /// block 0xb0 +0x800 in the table above), then drives the XTS-AES
    /// registers carved out of SPI_MEM0 at 0x60002000+0x300
    /// (`xts_aes_reg.h:14,23,33,43,53`). Ciphertext is the espsecure
    /// AES-XTS vector for keyfile 0x00..0x1f at 0x1000 (pinned in
    /// `esp-periph`).
    #[test]
    fn xts_flash_encryption_mounts_and_secure_boot_en_reads_back() {
        const EFUSE: u32 = 0x600b_0800;
        const XTS: u32 = 0x6000_2000; // SPI_MEM0; XTS plain at +0x300
        let mut p = Peripherals::new([0; 6]);
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_eq!(p.xts_flash_key(), None);
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(EFUSE + 0x1d4, (4 << 2) | 2); // PGM_CMD block 4 (KEY0)
        p.write32(EFUSE + 8, (1 << 18) | (4 << 24)); // CNT=001, KEY_PURPOSE_0=XTS_AES_128_KEY
        p.write32(EFUSE + 12, 1 << 20); // SECURE_BOOT_EN
        p.write32(EFUSE + 0x1d4, 2); // PGM_CMD block 0
        assert!(p.flash_encryption_enabled() && p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_ne!(p.read32(EFUSE + 0x38) & (1 << 20), 0, "SECURE_BOOT_EN guest readback");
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
        // The rest of SPI_MEM0 still reaches the flash controller.
        assert_eq!(p.read32(XTS + 0x3fc) & 0x7ff, 0x40, "SPI_MEM DATE at +0x3fc via spi0");
        // Even CNT parity refuses TRIGGER.
        p.write32(EFUSE + 0x1d4, 1); // READ_CMD clears PGM window
        p.write32(EFUSE + 8, 1 << 19);
        p.write32(EFUSE + 0x1d4, 2);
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
