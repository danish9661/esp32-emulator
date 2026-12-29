//! ESP32-S3 peripherals. The IP shared with other chips lives in `esp-periph`; here are the
//! S3-only blocks (interrupt matrix, WiFi MAC, GP-SPI, LCD_CAM, EXTMEM, WDEV, regi2c) and
//! the `Peripherals` set whose one table (`ENTRIES`) drives dispatch, sources, ticks and deadlines.
use emu_core::{ClockDomain, ClockTree};
use esp_periph::{GpSpi, Ledc, LedcLayout, Mcpwm};
use esp_periph::{device_set, mmio, Device, DeviceSet, Dispatch, Misc, WriteEffect};
use esp_periph::sdmmc::{Sdmmc, SdmmcLayout, SLOTS};
use esp_periph::usb_otg::{Dwc2, Dwc2Config};
pub use esp_periph::rmt::RmtDma as Rmt;
pub use esp_periph::{read_desc, reset_cause_name, Aes, DirtyMem, DmaDesc, Efuse, FlashEncrypt, Gdma, GdmaInCh, GdmaOutCh, Gpio, I2s, RegRam, RmtTxCh, Rsa, RtcCntl, Sha, SpiMem, SystemRegs, Systimer, Timer, TimerGroup, Uart, UartLayout, UsbSerialJtag,
                    APB_HZ, DMA_ADDR_BASE, GDMA_CHANNELS, GDMA_CH_STRIDE, RMT_MEM_WORDS, RST_POWERON, RST_RTCWDT_CPU, RST_RTCWDT_RTC, RST_RTCWDT_SYS, RST_SW_CPU, RST_SW_SYS, RTC_SLOW_HZ, SYSTIMER_HZ, XTAL_HZ};
use esp_periph::{efuse_flash_encryption_enabled, efuse_secure_boot_enabled, efuse_xts_key, EFUSE_SEC_LAYOUT_4BIT, XTS_LAYOUT_STANDALONE_64};
use std::collections::HashMap;

pub const PERIPH_BASE: u32 = 0x6000_0000;
pub const PERIPH_END: u32 = 0x600D_0000;

// interrupt sources (soc/interrupts.h, with the enum's explicit gaps)
pub const SRC_GPIO: usize = 16;
pub const SRC_UART0: usize = 27;
pub const SRC_UART1: usize = 28;
pub const SRC_UART2: usize = 29;
pub const SRC_SPI2: usize = 21;
/// ETS_SPI3_INTR_SOURCE (IDF v5.5.5 components/soc/esp32s3/include/soc/interrupts.h:41; v4.4.8
/// components/soc/esp32s3/include/soc/periph_defs.h:81).
pub const SRC_SPI3: usize = 22;
pub const SRC_PWM0: usize = 31;
pub const SRC_PWM1: usize = 32;
pub const SRC_LEDC: usize = 35;
pub const SRC_PCNT: usize = 41;
pub const SRC_AES: usize = 77;
pub const SRC_LCD_CAM: usize = 24;
pub const SRC_I2S0: usize = 25;
pub const SRC_I2S1: usize = 26;
pub const SRC_RMT: usize = 40;
pub const SRC_I2C0: usize = 42;
pub const SRC_I2C1: usize = 43;
pub const SRC_TG0_T0: usize = 50;
pub const SRC_TG0_T1: usize = 51;
pub const SRC_TG0_WDT: usize = 52;
pub const SRC_TG1_T0: usize = 53;
pub const SRC_TG1_T1: usize = 54;
pub const SRC_TG1_WDT: usize = 55;
pub const SRC_SYSTIMER_T0: usize = 57;
pub const SRC_SYSTIMER_T1: usize = 58;
pub const SRC_SYSTIMER_T2: usize = 59;
/// ETS_APB_ADC_INTR_SOURCE (IDF v5.5.4 components/soc/esp32s3/include/soc/interrupts.h:84,
/// counted from ETS_SPI_MEM_REJECT_CACHE_INTR_SOURCE=60 at :79; ETS_DMA_IN_CH0=66 at :85
/// cross-checks the count).
pub const SRC_APB_ADC: usize = 65;
pub const SRC_DMA_IN_CH0: usize = 66;
pub const SRC_DMA_OUT_CH0: usize = 71;
pub const SRC_FROM_CPU0: usize = 79;
pub const SRC_USB_SERIAL_JTAG: usize = 96;
/// ETS_SDIO_HOST_INTR_SOURCE and ETS_USB_INTR_SOURCE, the USB-OTG core's (IDF v5.5.4
/// components/soc/esp32s3/include/soc/interrupts.h:48, :54).
pub const SRC_SDIO_HOST: usize = 30;
pub const SRC_USB_OTG: usize = 38;
/// ETS_TWAI_INTR_SOURCE (IDF v5.5.4 components/soc/esp32s3/include/soc/interrupts.h:53).
pub const SRC_TWAI: usize = 37;
pub const NUM_SOURCES: usize = 99;

pub const CPU_HZ: u64 = 240_000_000;

// ------------------------------------------------------------------ Interrupt matrix
/// `status` is the live source state, refreshed by `Peripherals::pre_access` before a read.
pub struct IntMatrix { pub map: [[u32; NUM_SOURCES]; 2], ram: RegRam, pub status: [u32; 4] }
impl Default for IntMatrix { fn default() -> Self { Self::new() } }

impl IntMatrix {
    pub fn new() -> Self { IntMatrix { map: [[6; NUM_SOURCES]; 2], ram: RegRam::new(), status: [0; 4] } }
    pub fn read(&self, off: u32) -> u32 { let status = &self.status;
        let (core, o) = if off >= 0x800 { (1usize, off - 0x800) } else { (0usize, off) };
        let idx = (o >> 2) as usize;
        if idx < NUM_SOURCES { return self.map[core][idx]; }
        match o { 0x18c => status[0], 0x190 => status[1], 0x194 => status[2], 0x198 => status[3], 0x7fc => 0x2007210, _ => self.ram.read(off) }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        let (core, o) = if off >= 0x800 { (1usize, off - 0x800) } else { (0usize, off) };
        let idx = (o >> 2) as usize;
        if idx < NUM_SOURCES { self.map[core][idx] = v & 0x1f; } else { self.ram.write(off, v); }
    }
}

pub const SRC_RSA: usize = 76;
// ------------------------------------------------------------------ WiFi MAC (blocks 0x33/0x34)
pub const SRC_WIFI_MAC: usize = 0;
/// The 802.11 MAC, shared with the C3 (`esp_soc::wifi::WifiMac`).
pub use crate::wifi::WifiMac;

// ------------------------------------------------------------------ PCNT (pulse counter)
/// Four units on matrix signals 33 + 4*unit .. 36 + 4*unit (`esp_periph::pcnt`).
pub use esp_periph::{Pcnt, PcntLayout};

/// The TWAI (CAN 2.0B) controller at DR_REG_TWAI_BASE 0x6002B000 (IDF v5.5.4
/// components/soc/esp32s3/register/soc/reg_base.h:45; SOC_TWAI_CONTROLLER_NUM 1).
pub use esp_periph::Twai;

// ------------------------------------------------------------------ LCD_CAM (camera side)
/// LCD_CAM captures sensor frames through GDMA trigger 5 while CAM_START is set.
/// The sensor frame clock and VSYNC continue while capture is stopped.
pub struct LcdCam { pub ram: RegRam, cam_ctrl: u32, pub cam_ctrl1: u32, pub int_raw: u32, int_ena: u32, running: bool,
                    pub frame_cycles: u64, pub acc: u64, pub frames: u64, pub dropped: u64,
                    // LCD side (RGB / DPI mode): the panel is refreshed from a GDMA out-channel on trigger 5
                    pub lcd_clock: u32, pub lcd_user: u32, pub lcd_ctrl: u32, pub lcd_ctrl1: u32, pub lcd_acc: u64, pub lcd_frames: u64, pub lcd_line: Vec<u8>, pub lcd_fifo: std::collections::VecDeque<u8>, pub lcd_log: bool,
                    // LCD i80 command phase (below): CMD_VAL, emitted cmd bytes, phase state
                    pub lcd_cmd_val: u32, pub lcd_cmds: Vec<u8>, pub lcd_cmd_sent: usize, pub lcd_cmd_phase: bool, pub lcd_cmd_cycles: u8,
                    cam_frame: Option<std::sync::Arc<Vec<u8>>>, cam_active: bool, cam_clock_active: bool,
                    clock_enabled: bool, pub frame_dropped: bool, pub frame_start: u64 }
impl Default for LcdCam { fn default() -> Self { Self::new() } }

impl LcdCam {
    pub fn new() -> Self { LcdCam { ram: RegRam::new(), cam_ctrl: 0, cam_ctrl1: 0, int_raw: 0, int_ena: 0, running: false, cam_active: false, cam_clock_active: false, cam_frame: None, clock_enabled: false, frame_dropped: false, frame_start: 0, frame_cycles: CPU_HZ / 10, acc: 0, frames: 0, dropped: 0,
                                    lcd_clock: 0, lcd_user: 0, lcd_ctrl: 0, lcd_ctrl1: 0, lcd_acc: 0, lcd_frames: 0, lcd_line: Vec::new(), lcd_fifo: std::collections::VecDeque::new(), lcd_log: false,
                                    lcd_cmd_val: 0, lcd_cmds: Vec::new(), lcd_cmd_sent: 0, lcd_cmd_phase: false, lcd_cmd_cycles: 0 } }
    pub fn irq(&self) -> bool { self.int_raw & self.int_ena != 0 }
    /// LCD RGB mode running: LCD_START (USER bit 27) with LCD_RGB_MODE_EN (CTRL bit 31).
    pub fn lcd_running(&self) -> bool { self.lcd_user & (1 << 27) != 0 && self.lcd_ctrl & (1 << 31) != 0 }
    /// LCD i80 mode running: LCD_START (USER bit 27) with LCD_CMD (bit 26): "Be able to
    /// send command in LCD sequence when LCD starts" (IDF v5.5.4 soc/lcd_cam_reg.h:493-499).
    pub fn lcd_i80_running(&self) -> bool { self.lcd_user & (1 << 27) != 0 && self.lcd_user & (1 << 26) != 0 }
    /// Data phase: i80 running and the command phase has been emitted/consumed.
    pub fn lcd_data_phase(&self) -> bool { self.lcd_i80_running() && !self.lcd_cmd_phase }
    /// First data byte ends the command phase and lands in the same `lcd_fifo` the RGB
    /// path streams through (clamped so a guest burst cannot grow it without bound).
    /// `dma_lcd_step` (bus/dma.rs) emits each pending `lcd_cmds` byte once (DC=0,
    /// tracked by `lcd_cmd_sent`, so a data byte pushed before the first tick still
    /// follows its command) before draining `lcd_fifo` bytes as data (DC=1) to the
    /// board's `lcd_i80` hook at the RGB cadence, instead of RGB frames.
    pub fn lcd_push_data_byte(&mut self, b: u8) {
        self.lcd_cmd_phase = false;
        if self.lcd_fifo.len() < 65536 { self.lcd_fifo.push_back(b); }
    }
    /// (active width, active height, bytes per pixel, CPU cycles per frame) from the timing registers.
    pub fn lcd_geometry(&self) -> (u32, u32, u32, u64) {
        // the registers hold (value - 1): lcd_ll_set_horizontal/vertical_timing
        let ha = ((self.lcd_ctrl1 >> 8) & 0xfff) + 1; let ht = ((self.lcd_ctrl1 >> 20) & 0xfff) + 1;
        let va = ((self.lcd_ctrl >> 11) & 0x3ff) + 1; let vt = ((self.lcd_ctrl >> 21) & 0x3ff) + 1;
        let bpp = if self.lcd_user & (1 << 23) != 0 { 2 } else { 1 };
        // lcd_clk = src / (div_num + div_b/div_a); pclk = lcd_clk / (clkcnt_n + 1) unless CLK_EQU_SYSCLK
        let src = match (self.lcd_clock >> 29) & 3 { 1 => 40_000_000f64, 2 => 240_000_000.0, _ => 160_000_000.0 };
        let div_num = ((self.lcd_clock >> 9) & 0xff).max(1) as f64; let div_b = ((self.lcd_clock >> 17) & 0x3f) as f64; let div_a = ((self.lcd_clock >> 23) & 0x3f) as f64;
        let lcd_clk = src / (div_num + if div_a > 0.0 { div_b / div_a } else { 0.0 });
        let n = if self.lcd_clock & (1 << 6) != 0 { 1.0 } else { (self.lcd_clock & 0x3f) as f64 + 1.0 };
        let pclk = (lcd_clk / n).max(1_000_000.0) as u64;
        let frame_px = (ht as u64) * (vt as u64);
        (ha, va, bpp, frame_px * CPU_HZ / pclk)
    }
    pub fn read(&self, off: u32) -> u32 {
        match off { 0x00 => self.lcd_clock, 0x04 => self.cam_ctrl, 0x08 => self.cam_ctrl1, 0x14 => self.lcd_user & !((1 << 20) | (1 << 28)), 0x1c => self.lcd_ctrl, 0x20 => self.lcd_ctrl1, 0x28 => self.lcd_cmd_val,
                    0x64 => self.int_ena, 0x68 => self.int_raw, 0x6c => self.int_raw & self.int_ena, _ => self.ram.read(off) }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.lcd_clock = v,
            0x14 => { let was = self.lcd_running(); let was_i80 = self.lcd_i80_running(); self.lcd_user = v;
                      if v & (1 << 28) != 0 { self.lcd_line.clear(); self.lcd_fifo.clear(); self.lcd_acc = 0; self.lcd_cmd_phase = false; self.lcd_cmds.clear(); self.lcd_cmd_sent = 0; } // LCD_RESET
                      if !was && self.lcd_running() { self.lcd_line.clear(); self.lcd_acc = 0; }
                      // i80 command phase (lcd_cam_reg.h:493-527,726-736): the START&CMD
                      // rising edge emits CMD_VAL's low byte for 1 cycle, or 2 with
                      // CMD_2_CYCLE_EN (bit 31); the first data byte ends the phase.
                      if !was_i80 && self.lcd_i80_running() && v & (1 << 28) == 0 {
                          self.lcd_cmd_phase = true;
                          self.lcd_cmd_cycles = if v & (1 << 31) != 0 { 2 } else { 1 };
                          if self.lcd_cmds.len() < 65536 { self.lcd_cmds.push((self.lcd_cmd_val & 0xff) as u8); }
                          if self.lcd_log { eprintln!("[lcd] i80 cmd {:#04x} ({} cycles)", self.lcd_cmd_val & 0xff, self.lcd_cmd_cycles); }
                      }
                      if !self.lcd_i80_running() { self.lcd_cmd_phase = false; }
                      if self.lcd_log { eprintln!("[lcd] USER <- {:#010x} (start {} reset {} update {})", v, v >> 27 & 1, v >> 28 & 1, v >> 20 & 1); } }
            0x28 => self.lcd_cmd_val = v, // LCD_CMD_VAL
            0x18 => { if v & (1 << 27) != 0 { self.lcd_fifo.clear(); if self.lcd_log { eprintln!("[lcd] AFIFO reset"); } } self.ram.write(off, v); }   // LCD_MISC.AFIFO_RESET
            0x1c => self.lcd_ctrl = v, 0x20 => self.lcd_ctrl1 = v,
            0x04 => { self.cam_ctrl = v & !(1 << 4); self.refresh_cam_active(); }                                                                          // CAM_UPDATE (self-clearing)
            0x08 => { self.cam_ctrl1 = v & !(3 << 30); self.running = v & (1 << 29) != 0; if v & (1 << 30) != 0 { self.running = false; self.cam_ctrl1 &= !(1 << 29); } self.refresh_cam_active(); }   // CAM_START / CAM_RESET
            0x64 => { self.int_ena = v; self.refresh_cam_active(); }, 0x70 => self.int_raw &= !v,
            _ => self.ram.write(off, v),
        }
    }
    /// Cache activity at register/frame changes so idle ticks only read a flag.
    fn refresh_cam_active(&mut self) {
        // IDF v5.5.4 soc/lcd_cam_reg.h: CAM_CLK_SEL bits 29..30, zero disables XCLK.
        self.cam_active = self.clock_enabled && (self.cam_ctrl >> 29) & 3 != 0 && (self.running || self.int_ena & (1 << 2) != 0);
        self.cam_clock_active = self.clock_enabled && (self.cam_ctrl >> 29) & 3 != 0 && (self.cam_active || self.cam_frame.is_some());
    }
    pub fn cam_ctrl(&self) -> u32 { self.cam_ctrl }
    pub fn cam_active(&self) -> bool { self.cam_active }
    pub fn cam_clock_active(&self) -> bool { self.cam_clock_active }
    pub fn running(&self) -> bool { self.running }
    pub fn cam_frame(&self) -> Option<&std::sync::Arc<Vec<u8>>> { self.cam_frame.as_ref() }
    pub fn set_cam_frame(&mut self, frame: Option<std::sync::Arc<Vec<u8>>>) { self.cam_frame = frame; self.frame_start = self.acc; self.refresh_cam_active(); }
    pub fn set_clock_enabled(&mut self, enabled: bool) { self.clock_enabled = enabled; self.refresh_cam_active(); }
    /// Advance the sensor clock independently of CAM_START and CAM_RESET.
    pub fn frame_due(&mut self, cycles: u64) -> bool { self.acc = self.acc.saturating_add(cycles); if self.acc >= self.frame_cycles.max(1) { self.acc %= self.frame_cycles.max(1); true } else { false } }
}

// ------------------------------------------------------------------ EXTMEM (cache controller; MMU table lives in the bus)
pub struct Extmem { pub ram: RegRam }
impl Default for Extmem { fn default() -> Self { Self::new() } }

impl Extmem {
    pub fn new() -> Self { Extmem { ram: RegRam::new() } }
    pub fn read(&self, off: u32) -> u32 {
        let v = self.ram.read(off);
        match off {
            0x28 => v | (1 << 3),                 // DCACHE_SYNC_CTRL: SYNC_DONE
            0x88 => v | (1 << 1),                 // ICACHE_SYNC_CTRL: SYNC_DONE
            0x40 | 0x94 => v | (1 << 1),          // *CACHE_PRELOAD_CTRL: PRELOAD_DONE
            0x4c | 0xa0 => v | (1 << 3),          // *CACHE_AUTOLOAD_CTRL: AUTOLOAD_DONE
            0x34 => v | (1 << 1),                 // DCACHE_OCCUPY_CTRL: OCCUPY_DONE
            0x150 | 0x154 => if v & 1 != 0 { v | (1 << 2) } else { v & !(1 << 2) },   // *CACHE_FREEZE: FREEZE_DONE follows FREEZE_ENA
            0x1c | 0x7c => v | (1 << 2),      // *CACHE_LOCK_CTRL: 0x1cONE
            0x130 => 0x1001,                      // CACHE_STATE: icache/dcache idle
            0x3fc => 0x2101070,
            _ => v,
        }
    }
    pub fn write(&mut self, off: u32, v: u32) { self.ram.write(off, v); }
}

// ------------------------------------------------------------------ WDEV (radio) block: only the hardware RNG register matters to us
pub struct Wdev { state: u64, ram: RegRam }
impl Default for Wdev { fn default() -> Self { Self::new() } }

impl Wdev {
    pub fn new() -> Self { Wdev { state: 0x9E37_79B9_7F4A_7C15, ram: RegRam::new() } }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            0x7c => { let mut x = self.state; x ^= x << 13; x ^= x >> 7; x ^= x << 17; self.state = x; (x >> 16) as u32 }   // WDEV_RND_REG (xorshift64)
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) { self.ram.write(off, v); }
}

// ------------------------------------------------------------------ I2C_MST: analog "regi2c" master (PLL / SAR ADC trim registers)
pub struct I2cMst { pub ram: RegRam, pub ana: esp_periph::Regi2c }
impl Default for I2cMst { fn default() -> Self { Self::new() } }

impl I2cMst {
    pub fn new() -> Self { I2cMst { ram: RegRam::new(), ana: Default::default() } }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            0x0 => self.ana.read(0, self.ram.read(off), |_| &0),
            // analog-block handshakes (BBPLL cal, pkdet, txdc/rxdc comparators...): the blob writes a start bit and
            // polls a done bit in 26:24; comparator sign bits 31:30 read as 0 — enough for its search loops to run
            0x40..=0x5c => (self.ram.read(off) & 0x3fff_ffff) | (7 << 24),
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        if off == 0 { self.ana.write(0, v); }
        self.ram.write(off, v);
    }
}


// ------------------------------------------------------------------ S3-only devices as `Device`
impl Device for IntMatrix {
    fn read(&mut self, off: u32) -> u32 { IntMatrix::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { IntMatrix::write(self, off, v); WriteEffect::INTMAP }
}
impl Device for LcdCam {
    fn read(&mut self, off: u32) -> u32 { LcdCam::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { LcdCam::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.irq() as u64 }
    fn debug(&mut self, on: bool) { self.lcd_log = on; }
}
impl Device for Extmem {
    fn read(&mut self, off: u32) -> u32 { Extmem::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Extmem::write(self, off, v); WriteEffect::NONE }
}
impl Device for Wdev {
    fn read(&mut self, off: u32) -> u32 { Wdev::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Wdev::write(self, off, v); WriteEffect::NONE }
}
impl Device for I2cMst {
    fn read(&mut self, off: u32) -> u32 { I2cMst::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { I2cMst::write(self, off, v); WriteEffect::NONE }
}
/// The FE (RF front end) block is otherwise unmodelled; the one bit the WiFi blob polls is the
/// inferred "IQ estimation done" flag at +0x174. Ideal-radio PHY bring-up completes
/// even without an AP; this is not association or a silicon calibration timing model.
/// ESP-IDF v5.5.4 soc/fe_reg.h:23-31 names IQ_EST bits in FE_GEN_CTRL (+0x90),
/// not this undocumented result register; the IQ naming comes from those bits.
pub struct FeIq { word: u32 }
impl Device for FeIq {
    fn read(&mut self, _off: u32) -> u32 { self.word | (1 << 16) }
    fn write(&mut self, _off: u32, v: u32) -> WriteEffect { self.word = v; WriteEffect::NONE }
}

// ------------------------------------------------------------------ all together
pub struct Peripherals {
    pub usb: UsbSerialJtag,
    pub uart: [Uart; 3],
    pub systimer: Systimer,
    pub timg: [TimerGroup; 2],
    pub intmatrix: IntMatrix,
    pub gpio: Gpio,
    pub rtc: RtcCntl,
    pub efuse: Efuse,
    pub system: SystemRegs,
    pub extmem: Extmem,
    pub spi0: SpiMem,
    pub spi1: SpiMem,
    pub i2c: [crate::i2c::I2c; 2],
    pub lcd_cam: LcdCam,
    pub spi2: GpSpi,
    /// GP-SPI3 (Arduino `HSPI`), the same register block as SPI2, at DR_REG_SPI3_BASE 0x60025000
    /// (IDF v5.5.5 components/soc/esp32s3/register/soc/reg_base.h:39; v4.4.8 soc.h:74).
    pub spi3: GpSpi,
    pub pcnt: Pcnt,
    pub twai: Twai,
    pub wifi: WifiMac,
    pub fe: FeIq,
    pub aes: Aes,
    pub rsa: Rsa,
    pub sha: Sha,
    pub wdev: Wdev,
    pub i2c_mst: I2cMst,
    pub gdma: Gdma,
    /// APB SARADC (block 0x40 at DR_REG_APB_SARADC_BASE 0x60040000, IDF v5.5.4
    /// components/soc/esp32s3/register/soc/reg_base.h:57): DIGI continuous model at the S3
    /// layout. The GDMA trigger-8 bus hook is not wired on this chip yet (the C3/C6 buses
    /// drain it; `esp32s3/src/bus/dma.rs` is where the mirror step belongs).
    pub adc: esp_periph::sar_adc::SarAdc,
    pub i2s0: I2s,
    pub i2s1: I2s,
    pub rmt: Rmt,
    pub io_mux: RegRam,
    /// register RAM behind unmodelled blocks, first-touch logging, pc attribution
    pub misc: Misc,
    /// experiment hook: ESP_EMU_FAKE_READ=addr:or[:and],... applied to register reads
    pub fake_reads: HashMap<u32, (u32, u32)>,
    clock: ClockTree<4>,
    pub spi_exec: bool,       // SPI1 command pending execution against the flash array
    last_status: [u32; 4],
    pub intmatrix_dirty: bool,
    pub ledc: Ledc,
    pub mcpwm: [Mcpwm; 2],
    /// the full-speed USB-OTG core (DR_REG_USB_BASE 0x60080000: `USB0` and `USB_DWC` in IDF
    /// v5.5.4 components/soc/esp32s3/ld/esp32s3.peripherals.ld) and the cable to a host, if one
    /// is attached
    pub usb_otg: Box<Dwc2>,
    /// the SD/MMC host (DR_REG_SDMMC_BASE 0x60028000, IDF v5.5.4
    /// components/soc/esp32s3/register/soc/reg_base.h:43) and the card on its bus
    pub sdmmc: Box<Sdmmc>,
    /// CPU cycles before this peripheral set was built: the card's time runs on through a chip reset
    pub sd_cycle_base: u64,
    /// Manual flash encryption (XTS-AES at DR_REG_EXT_MEM_ENC 0x600CC000,
    /// IDF v5.5.4 `soc/esp32s3/include/soc/soc.h:27`); key/enable synced from
    /// eFuse in `pre_access`. Not the RF "FE" block (0x60006000) above.
    pub flash_enc: FlashEncrypt,
}

/// The USB-OTG and SDMMC blocks, whose entries in the table below are optional.
pub const USB_OTG_BLOCK: u32 = 0x80;
pub const SDMMC_BLOCK: u32 = 0x28;
/// GPIO matrix signals of the SDMMC host per slot: the card clock output, the card-detect and
/// write-protect inputs (IDF v5.5.4 components/soc/esp32s3/include/soc/gpio_sig_map.h:312-314,
/// :355-361). The S3 has no IO MUX function for SDMMC: every SD pin goes through the matrix.
pub const SIG_SDHOST_CCLK_OUT: [u32; SLOTS] = [172, 173];
pub const SIG_SDHOST_CARD_DETECT_N: [usize; SLOTS] = [194, 195];
pub const SIG_SDHOST_CARD_WRITE_PRT: [usize; SLOTS] = [196, 197];

// Every peripheral, where it sits, and its interrupt source numbers. Entries for one block are
// tried in order: a range-limited entry goes before the full-block one behind it.
// The SDIO slave (blocks 0x0b HINF / 0x15 SLCHOST / 0x18 SLC, named in `block_name` below) is
// deliberately unmounted — BLOCKED on an unsourced SLC register map, see `esp_periph::sdio`:
// IDF v5.5.4 sources the bases (soc/esp32s3/register/soc/reg_base.h:19,26,29), the SLCHOST map
// (register/soc/host_reg.h:55,1157; offsets identical to the shared core's) and source 12
// (include/soc/interrupts.h:30, interrupts.c:22), but has no sdio_slc_reg.h/sdio_slc_struct.h
// and no hal/esp32s3 sdio_slave_ll.h, and soc_caps.h defines no SOC_SDIO_SLAVE_SUPPORTED.
// Unblock: that header pair (or an S3 TRM SDIO-slave chapter) plus ll semantics; the mount is
// then three aliases here (0x0b/0x15/0x18 into the core's offset space, source 12) and a bus
// DMA adapter mirroring `esp32c6::sdio`. Rechecked 2026-12-15 (fourth pass, incl. IDF master
// 5b795ce6, espressif/qemu esp32s3.c and esp-hosted#370): still no S3 SLC map and no
// SOC_SDIO_SLAVE_SUPPORTED anywhere — see the dated passes in `esp_periph::sdio`.
device_set! { Peripherals; clock: (clock) CPU_HZ, [(ClockDomain::Systimer, 15), (ClockDomain::Apb, 3), (ClockDomain::RtcSlow, 1600), (ClockDomain::Cpu, 1)];
    0x00 "UART0" (uart[0]) => [SRC_UART0];
    0x10 "UART1" (uart[1]) => [SRC_UART1];
    0x2e "UART2" (uart[2]) => [SRC_UART2];
    0x38 "USB_SERIAL_JTAG" (usb) => [SRC_USB_SERIAL_JTAG];
    0x23 "SYSTIMER" (systimer) => [SRC_SYSTIMER_T0, SRC_SYSTIMER_T1, SRC_SYSTIMER_T2];
    0x1f "TIMG0" (timg[0]) => [SRC_TG0_T0, SRC_TG0_T1, SRC_TG0_WDT];
    0x20 "TIMG1" (timg[1]) => [SRC_TG1_T0, SRC_TG1_T1, SRC_TG1_WDT];
    0x19 "LEDC" optional (ledc) => [SRC_LEDC];
    0x1e "MCPWM0" optional (mcpwm[0]) => [SRC_PWM0];
    0x2c "MCPWM1" optional (mcpwm[1]) => [SRC_PWM1];
    0xc2 "INTERRUPT" (intmatrix) => [];
    0x04 "GPIO" (gpio) => [SRC_GPIO];
    0x08 "RTC" (rtc) => [];
    0x07 "EFUSE" (efuse) => [];
    0xc0 "SYSTEM" (system) => [SRC_FROM_CPU0, SRC_FROM_CPU0 + 1, SRC_FROM_CPU0 + 2, SRC_FROM_CPU0 + 3];
    0xc4 "EXTMEM" (extmem) => [];
    0x09 "IO_MUX" (io_mux) => [];
    0x02 "SPI1" (spi1) => [];
    0x03 "SPI0" (spi0) => [];
    0x3b "SHA" (sha) => [];
    0x0e "I2C_MST" (i2c_mst) => [];
    0x3f "GDMA" (gdma) => [SRC_DMA_OUT_CH0, SRC_DMA_OUT_CH0 + 1, SRC_DMA_OUT_CH0 + 2, SRC_DMA_OUT_CH0 + 3, SRC_DMA_OUT_CH0 + 4,
                           SRC_DMA_IN_CH0, SRC_DMA_IN_CH0 + 1, SRC_DMA_IN_CH0 + 2, SRC_DMA_IN_CH0 + 3, SRC_DMA_IN_CH0 + 4];
    0x0f "I2S0" (i2s0) => [SRC_I2S0];
    0x2d "I2S1" (i2s1) => [SRC_I2S1];
    0x16 "RMT" (rmt) => [SRC_RMT];
    0x13 "I2C0" optional (i2c[0]) => [SRC_I2C0];
    0x27 "I2C1" optional (i2c[1]) => [SRC_I2C1];
    0x41 "LCD_CAM" (lcd_cam) => [SRC_LCD_CAM];
    0x40 "APB_SARADC" (adc) => [SRC_APB_ADC];
    0x24 "SPI2" (spi2) => [SRC_SPI2];
    0x25 "SPI3" (spi3) => [SRC_SPI3];
    0x17 "PCNT" (pcnt) => [SRC_PCNT];
    0x2b "TWAI" (twai) => [SRC_TWAI];
    0x33 "WIFI_MAC" (wifi) => [SRC_WIFI_MAC];
    0x34 "WIFI_MAC" alias (wifi) delta 0x1000 => [];
    // block 0x35 is the MAC's third block for a few registers (TSF, interrupts) and WDEV otherwise
    0x35 "WIFI_MAC" alias (wifi) delta 0x2000 @ 0x0c..=0x1f => [];
    0x35 "WIFI_MAC" alias (wifi) delta 0x2000 @ 0x118..=0x11f => [];
    0x35 "WIFI_MAC" alias (wifi) delta 0x2000 @ 0x128..=0x12b => [];
    0x35 "WDEV" (wdev) => [];
    0x3a "AES" (aes) => [SRC_AES];
    0x3c "RSA" (rsa) => [SRC_RSA];
    0xcc "XTS_AES" (flash_enc) => [];
    0x06 "FE" (fe) @ 0x174..=0x177 => [];
    0x80 "USB_OTG" optional (usb_otg) => [SRC_USB_OTG];
    // the data FIFOs (0x1000..0xffff) alias-dispatch into the same core: fifo[ep] at +0x1000 ep
    0x81 "USB_OTG" alias (usb_otg) delta 0x1000 => [];
    0x82 "USB_OTG" alias (usb_otg) delta 0x2000 => [];
    0x83 "USB_OTG" alias (usb_otg) delta 0x3000 => [];
    0x84 "USB_OTG" alias (usb_otg) delta 0x4000 => [];
    0x85 "USB_OTG" alias (usb_otg) delta 0x5000 => [];
    0x86 "USB_OTG" alias (usb_otg) delta 0x6000 => [];
    0x87 "USB_OTG" alias (usb_otg) delta 0x7000 => [];
    0x88 "USB_OTG" alias (usb_otg) delta 0x8000 => [];
    0x89 "USB_OTG" alias (usb_otg) delta 0x9000 => [];
    0x8a "USB_OTG" alias (usb_otg) delta 0xa000 => [];
    0x8b "USB_OTG" alias (usb_otg) delta 0xb000 => [];
    0x8c "USB_OTG" alias (usb_otg) delta 0xc000 => [];
    0x8d "USB_OTG" alias (usb_otg) delta 0xd000 => [];
    0x8e "USB_OTG" alias (usb_otg) delta 0xe000 => [];
    0x8f "USB_OTG" alias (usb_otg) delta 0xf000 => [];
    0x28 "SDMMC" optional (sdmmc) => [SRC_SDIO_HOST];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = PERIPH_BASE;
    fn block_name(block: u32) -> &'static str { Peripherals::block_name(block) }
    fn misc(&self) -> &Misc { &self.misc }
    fn misc_mut(&mut self) -> &mut Misc { &mut self.misc }
    /// The three registers whose value depends on another device.
    fn pre_access(&mut self, block: u32, _off: u32, write: bool) {
        match block {
            0xc2 if !write => self.intmatrix.status = self.source_status(),   // INTERRUPT_*_STATUS reads the live sources
            0x35 => self.wifi.now_cycles = self.clock.cycles(),               // TSF timestamps
            0x40 => self.adc.now_cycles = self.clock.cycles(),                // APB_SARADC samples analog sources at this time
            0x08 => self.rtc.now_cycles = self.clock.cycles(),                // SENS ADC samples analog sources at this time
            SDMMC_BLOCK => self.sdmmc_pre_access(),
            0xcc => self.flash_enc.sync_from_efuse(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT),
            _ => {}
        }
    }
}

impl Peripherals {
    /// CPU cycles since this peripheral set was built.
    pub(crate) fn clock_cycles(&self) -> u64 { self.clock.cycles() }
    pub fn new(mac: [u8; 6]) -> Self {
        Peripherals {
            usb: UsbSerialJtag::new(CPU_HZ), uart: [Uart::new(UartLayout::S3), Uart::new(UartLayout::S3), Uart::new(UartLayout::S3)], systimer: Systimer::new(),
            timg: [TimerGroup::with_use_xtal(), TimerGroup::with_use_xtal()], intmatrix: IntMatrix::new(), gpio: Gpio::new(), ledc: Ledc::new(LedcLayout::S3), mcpwm: [Mcpwm::new(160, 9), Mcpwm::new(166, 9)], rtc: RtcCntl::new(),
            efuse: Efuse::new(mac), system: SystemRegs::new(0x30), extmem: Extmem::new(), spi0: SpiMem::new(false), spi1: SpiMem::new(true),
            i2c: [crate::i2c::I2c::new(), crate::i2c::I2c::new()], lcd_cam: LcdCam::new(), spi2: GpSpi::new().diverting_dma_rx(), spi3: GpSpi::with_host(3).diverting_dma_rx(), pcnt: Pcnt::new(PcntLayout::S3), twai: Twai::new(false), wifi: WifiMac::new(CPU_HZ), fe: FeIq { word: 0 },
            aes: Aes::new(), rsa: Rsa::new(), sha: Sha::new(), wdev: Wdev::new(), i2c_mst: I2cMst::new(), gdma: Gdma::new(), adc: esp_periph::sar_adc::SarAdc::new_s3(CPU_HZ), i2s0: I2s::new(CPU_HZ), i2s1: I2s::new(CPU_HZ), rmt: Rmt::new(CPU_HZ),
            io_mux: RegRam::new(), misc: Misc::new(), fake_reads: std::env::var("ESP_EMU_FAKE_READ").ok().map(|v| v.split(',').filter_map(|e| { let mut p = e.split(':'); let a = u32::from_str_radix(p.next()?.trim_start_matches("0x"), 16).ok()?; let o = u32::from_str_radix(p.next().unwrap_or("0").trim_start_matches("0x"), 16).ok()?; let m = u32::from_str_radix(p.next().unwrap_or("ffffffff").trim_start_matches("0x"), 16).ok()?; Some((a, (o, m))) }).collect()).unwrap_or_default(),
            clock: Self::new_clock(),
            spi_exec: false, last_status: [0; 4], intmatrix_dirty: false,
            usb_otg: Self::new_usb_otg(), sdmmc: Box::new(Sdmmc::new(SdmmcLayout::Esp32)), sd_cycle_base: 0,
            flash_enc: FlashEncrypt::new(XTS_LAYOUT_STANDALONE_64),
        }
    }

    /// The core starts without the PHY: at reset the internal PHY serves USB-Serial-JTAG. Boxed, as
    /// is the SDMMC host, so that unused they add a pointer, not their registers, to the set.
    fn new_usb_otg() -> Box<Dwc2> { let mut d = Box::new(Dwc2::new(Dwc2Config::esp32s3_fs(CPU_HZ))); d.set_phy(false); d }

    /// Which controller the internal USB PHY serves: true for USB-OTG, false for USB-Serial-JTAG.
    /// RTC_CNTL_USB_CONF.SW_HW_USB_PHY_SEL (bit 20) hands the choice to SW_USB_PHY_SEL (bit 19),
    /// otherwise eFuse USB_PHY_SEL (EFUSE_RD_REPEAT_DATA1 bit 25) makes it; IDF v5.5.4
    /// components/soc/esp32s3/register/soc/rtc_cntl_reg.h:3071-3077, efuse_reg.h:510-516, and
    /// hal/esp32s3/include/hal/usb_wrap_ll.h:56-67 (`usb_wrap_ll_phy_enable_external`, which
    /// TinyUSB's PHY setup calls with `false`).
    /// Flash encryption enabled: SPI_BOOT_CRYPT_CNT [20:18] in
    /// RD_REPEAT_DATA1 (efuse +0x34) has odd parity (IDF v5.5.4
    /// `soc/esp32s3/register/soc/efuse_reg.h:391-398`). Seeded from the same
    /// eFuse register image the classic/`--efuse-regs` paths load (the
    /// shared `esp_periph::Efuse` RAM); boot-path enforcement itself is
    /// guest-ROM territory.
    pub fn flash_encryption_enabled(&self) -> bool {
        efuse_flash_encryption_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    /// SECURE_BOOT_EN: RD_REPEAT_DATA2 (+0x38) bit 20
    /// (`efuse_reg.h:474-480`). On the S3 this is the Secure Boot V2 enable;
    /// there is no V1 enable field (SBV1 is a classic-ESP32 mechanism), so
    /// `secure_boot_v1_enabled` below is permanently false — the SBV1
    /// digest derivation remains a library-level helper
    /// (`esp_periph::sbv1_abstract`, pinned in `esp-periph/src/efuse.rs`).
    pub fn secure_boot_v2_enabled(&self) -> bool {
        efuse_secure_boot_enabled(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    pub fn secure_boot_v1_enabled(&self) -> bool { false }

    /// Hardware XTS key from the KEY block whose purpose is
    /// XTS_AES_128_KEY (or the XTS_AES_256_KEY_1/_2 pair), storage-reversed;
    /// see `esp_periph::efuse_xts_key`.
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        efuse_xts_key(&self.efuse, &EFUSE_SEC_LAYOUT_4BIT)
    }

    pub fn usb_phy_to_otg(&self) -> bool {
        let conf = self.rtc.ram.read(0x120);
        if conf & (1 << 20) != 0 { conf & (1 << 19) != 0 } else { self.efuse.read(0x34) & (1 << 25) != 0 }
    }

    /// Give the internal PHY to the controller that has it now: the OTG core reaches the cable
    /// when it has the PHY and USB_WRAP_OTG_CONF.PHY_SEL (bit 2, usb_wrap_reg.h:130-135) does not
    /// pick an external one; USB-Serial-JTAG loses its host (no more SOFs) while the OTG core
    /// has the PHY.
    pub fn route_usb_phy(&mut self) {
        let otg = self.usb_phy_to_otg();
        let wrap = self.misc.generic.get(&0x39).map_or(0, |r| r.read(0));
        self.usb_otg.set_phy(otg && wrap & (1 << 2) == 0);
        self.usb.connected = !otg;
    }

    /// A GPIO matrix input signal's level: the pin IN_SEL names, or the constant inputs 0x38
    /// (one) and 0x3C (zero, the reset value), inverted by IN_INV_SEL (bit 6) (IDF v5.5.4
    /// components/soc/esp32s3/include/soc/gpio_pins.h:13-14).
    fn matrix_input(&self, signal: usize) -> bool {
        let sel = self.gpio.func_in_sel[signal];
        let level = match sel & 0x3f { 0x38 => true, 0x3c => false, p => self.gpio.level(p as u8) };
        level ^ (sel & 0x40 != 0)
    }

    /// The card is on the first slot whose clock the GPIO matrix puts on a pad: the S3 routes
    /// SD through the matrix to whatever pins the firmware chose, so the card follows them.
    pub fn sd_routes(&self) -> [Option<usize>; SLOTS] {
        let mut r = [None; SLOTS];
        if self.sdmmc.devices.is_empty() { return r; }
        let pins = &self.gpio.func_out_sel[..self.gpio.pins as usize];
        if let Some(slot) = (0..SLOTS).find(|&s| pins.iter().any(|&sel| sel & 0x1ff == SIG_SDHOST_CCLK_OUT[s])) { r[slot] = Some(0); }
        r
    }

    /// Before an SDMMC access: emulated time for the card, the slots' routes, and CDETECT and
    /// WRTPRT from the card-detect and write-protect signals of the matrix (IDF's driver ties
    /// them to constant inputs when the board has no such pin: esp_driver_sdmmc/src/sdmmc_host.c).
    /// Out of line, so that `pre_access` stays small enough to inline into every register access.
    #[cold]
    #[inline(never)]
    fn sdmmc_pre_access(&mut self) {
        self.sdmmc.now_ns = ((self.sd_cycle_base + self.clock.cycles()) as u128 * 1_000_000_000 / CPU_HZ as u128) as u64;
        self.sdmmc.route = self.sd_routes();
        let (cd, wp) = (0..SLOTS).fold((0, 0), |(cd, wp), s| (cd | (self.matrix_input(SIG_SDHOST_CARD_DETECT_N[s]) as u32) << s, wp | (self.matrix_input(SIG_SDHOST_CARD_WRITE_PRT[s]) as u32) << s));
        self.sdmmc.card_detect_n = cd;
        self.sdmmc.write_protect = wp;
    }

    pub fn block_name_pub(block: u32) -> String { Self::block_name(block).to_string() }
    fn block_name(block: u32) -> &'static str {
        match block {
            0x00 => "UART0", 0x02 => "SPI1", 0x03 => "SPI0", 0x04 => "GPIO", 0x05 => "FE2", 0x06 => "FE", 0x07 => "EFUSE", 0x08 => "RTC", 0x09 => "IO_MUX",
            0x0b => "HINF", 0x0c => "UHCI1", 0x0f => "I2S0", 0x10 => "UART1", 0x11 => "BT", 0x13 => "I2C0", 0x14 => "UHCI0", 0x15 => "SLCHOST", 0x16 => "RMT", 0x17 => "PCNT",
            0x18 => "SLC", 0x19 => "LEDC", 0x1c => "NRX", 0x1d => "BB", 0x1e => "PWM0", 0x1f => "TIMG0", 0x20 => "TIMG1", 0x21 => "RTC_SLOWMEM", 0x23 => "SYSTIMER",
            0x24 => "SPI2", 0x25 => "SPI3", 0x26 => "APB_CTRL", 0x27 => "I2C1", 0x28 => "SDMMC", 0x2a => "PERI_BACKUP", 0x2b => "TWAI", 0x2c => "PWM1", 0x2d => "I2S1", 0x2e => "UART2", 0x33 => "WIFI_MAC", 0x34 => "WIFI_MAC2", 0x35 => "WDEV", 0x0e => "I2C_MST",
            0x38 => "USB_SERIAL_JTAG", 0x39 => "USB_WRAP", 0x3a => "AES", 0x3b => "SHA", 0x3c => "RSA", 0x3d => "DS", 0x3e => "HMAC", 0x3f => "GDMA", 0x40 => "APB_SARADC", 0x41 => "LCD_CAM", 0x80 => "USB_OTG",
            0xc0 => "SYSTEM", 0xc1 => "SENSITIVE", 0xc2 => "INTERRUPT", 0xc4 => "EXTMEM", 0xc5 => "MMU", 0xcc => "XTS_AES", 0xce => "ASSIST_DEBUG", 0xcf => "ASSIST_DEBUG2", 0xd0 => "WCL",
            _ => "?",
        }
    }

    pub fn uart_route(&self, port: usize) -> esp_soc::uart::UartRoute {
        // ESP-IDF v5.5.4 components/soc/esp32s3/include/soc/clk_tree_defs.h:
        // UART_SCLK_RTC = SOC_MOD_CLK_RC_FAST, SOC_CLK_RC_FAST_FREQ_APPROX = 17.5 MHz.
        // IDF 4.4 used 20 MHz (RTC_CLK_FREQ).
        let clock = self.uart[port].clock_config();
        esp_soc::uart::UartPins::S3.route(port, &self.gpio, &self.io_mux,
            self.uart[port].baud(clock, 17_500_000))
    }

    pub fn uart_pin_input(&mut self, input: &esp_soc::uart::UartInput) {
        let routes: [_; 3] = std::array::from_fn(|port| self.uart_route(port));
        esp_soc::uart::uart_pin_input(&mut self.uart, input, &routes);
    }

    pub fn read32(&mut self, addr: u32) -> u32 {
        let mut v = mmio::read32(self, addr);
        if !self.fake_reads.is_empty() { if let Some(&(o, m)) = self.fake_reads.get(&addr) { v = (v & m) | o; } }
        v
    }

    pub fn write32(&mut self, addr: u32, v: u32) {
        // IDF v5.5.4 components/soc/esp32s3/register/soc/io_mux_reg.h:42-50 (FUN_PD/PU).
        if (0x60009004..=0x600090c4).contains(&addr) {
            self.gpio.set_pad(((addr - 0x60009004) / 4) as u8, v);
        }
        if matches!(addr, 0x6001_3004 | 0x6002_7004) && v & (1 << 5) != 0 {
            let bus = usize::from(addr == 0x6002_7004);
            if self.i2c[bus].has_pinned_devices() {
                let sda = if bus == 0 { 90 } else { 92 };
                let pins = self.i2c_pin(sda).zip(self.i2c_pin(sda - 1));
                self.i2c[bus].set_pins(pins);
            }
        }
        if addr == PERIPH_BASE + 0xc0020 && v & (1 << 11) != 0 { self.ledc = Ledc::new(LedcLayout::S3); }
        if addr == PERIPH_BASE + 0xc0020 {
            for (group, bit) in [17, 20].iter().enumerate() { if v & (1 << bit) != 0 { self.mcpwm[group] = Mcpwm::new(160 + group as u32 * 6, 9); } }
            // I2C_EXT0_RST / I2C_EXT1_RST: see `I2c::reset`.
            for (bus, (bit, block)) in [(7, 0x13), (18, 0x27)].into_iter().enumerate() { if v & (1 << bit) != 0 { self.i2c[bus].reset(); self.refresh_optional(block); } }
        }
        let fx = mmio::write32(self, addr, v);
        if matches!(addr, 0x6000_8120 | 0x6003_9000 | 0x600c_0020 | 0x600c_0024) { self.usb_sd_control(addr, v); }
        if fx.contains(WriteEffect::SPI_EXEC) { self.spi_exec = true; }
        if fx.contains(WriteEffect::INTMAP) { self.intmatrix_dirty = true; }
        // ESP-IDF v5.5.4 soc/system_reg.h: PERIP_CLK_EN1/RST_EN1 LCD_CAM bit 8.
        if addr == PERIPH_BASE + 0xc001c || addr == PERIPH_BASE + 0xc0024 {
            self.lcd_cam.set_clock_enabled(self.system.read(0x1c) & (1 << 8) != 0 && self.system.read(0x24) & (1 << 8) == 0);
        }
        if addr == PERIPH_BASE + 0xc0018 || addr == PERIPH_BASE + 0xc0020 {
            for (group, bit) in [17, 20].iter().enumerate() { self.mcpwm[group].clock_enabled = self.system.read(0x18) & (1 << bit) != 0 && self.system.read(0x20) & (1 << bit) == 0; }
            self.ledc.clock_enabled = self.system.read(0x18) & (1 << 11) != 0 && self.system.read(0x20) & (1 << 11) == 0;
            for block in [0x19, 0x1e, 0x2c] { self.refresh_optional(block); }
        }
    }

    /// The registers outside the two blocks that control them: RTC_CNTL_USB_CONF and
    /// USB_WRAP_OTG_CONF move the internal PHY between the two USB controllers;
    /// SYSTEM_PERIP_RST_EN0.USB_RST (bit 23) holds the OTG core in reset, PERIP_RST_EN1.SDIO_HOST_RST
    /// (bit 7) the SDMMC host (IDF v5.5.4 components/soc/esp32s3/register/soc/system_reg.h:416-418,
    /// :580-582). SDIO_HOST_RST's silicon default is 1, but the model's PERIP_RST_EN1 reads 0 at
    /// reset, so the host starts released; IDF sets and clears the bit before use
    /// (`sdmmc_ll_reset_register`, hal/esp32s3/include/hal/sdmmc_ll.h:123-124).
    #[cold]
    #[inline(never)]
    fn usb_sd_control(&mut self, addr: u32, v: u32) {
        match addr {
            0x600c_0020 => { self.usb_otg.set_reset(v & (1 << 23) != 0); Dispatch::refresh_optional(self, USB_OTG_BLOCK); }
            0x600c_0024 => { self.sdmmc.set_reset(v & (1 << 7) != 0); Dispatch::refresh_optional(self, SDMMC_BLOCK); }
            _ => self.route_usb_phy(),
        }
    }

    /// Returns the number of words applied.
    pub fn init_regs(&mut self, addr: u32, v: u32) -> bool {
        if !(PERIPH_BASE..PERIPH_END).contains(&addr) { return false; }
        let block = (addr - PERIPH_BASE) >> 12; let off = addr & 0xfff;
        match block {
            0x08 => self.rtc.ram.write(off, v),
            0xc0 => { if (0x30..=0x3c).contains(&off) { return false; } self.system.ram.write(off, v) }
            0xc4 => self.extmem.ram.write(off, v),
            0x09 => self.io_mux.write(off, v),
            0x02 => { if off == 0 || (0x58..=0x94).contains(&off) { return false; } self.spi1.regs.write(off, v) }
            0x03 => { if off == 0 { return false; } self.spi0.regs.write(off, v) }
            0x0e => self.i2c_mst.ram.write(off, v),
            0x26 | 0xc1 => self.misc.generic.entry(block).or_default().write(off, v),
            _ => return false,
        }
        true
    }

    /// Advance device time by `cycles` CPU cycles (every clocked device gets its own clock's
    /// ticks), then route GPIO input edges to the pulse counters.
    /// Light-sleep tick (sleep.rs): silicon gates the CPU/APB clocks for the
    /// whole sleep while the RTC slow clock keeps running (IDF re-adjusts
    /// esp_timer after wake because the APB timers stopped, sleep_modes.c
    /// esp_light_sleep_start). Advance the clock tree's accounting but
    /// deliver only the RTC-slow delta, to the RTC controller alone (the
    /// sleep timer and its watchdog); every APB-domain device freezes.
    /// Called only while `sleep_mode == SLEEP_LIGHT`, so the awake path is
    /// unchanged.
    pub fn tick_rtc_slow(&mut self, cycles: u64) -> bool {
        let mut slow = 0u64;
        self.clock.advance(&Self::CLOCKS, cycles, |d, t| if d == ClockDomain::RtcSlow { slow = t; });
        if slow == 0 { return false; }
        let before = Device::irq_sources(&self.rtc);
        Device::tick(&mut self.rtc, slow);
        before != Device::irq_sources(&self.rtc)
    }

    pub fn tick(&mut self, cycles: u64) -> bool {
        let mut irq_changed = Dispatch::tick(self, cycles);
        if !self.gpio.input_changes.is_empty() {
            let before = self.pcnt.irq();
            self.pcnt.matrix_edges_at(&mut self.gpio, self.clock.cycles());
            irq_changed |= before != self.pcnt.irq();
        }
        irq_changed
    }

    /// Raw per-source interrupt status (4 × 32 bits).
    pub fn source_status(&self) -> [u32; 4] { Dispatch::source_status(self) }

    /// The I2S controller carrying the board's audio output (whichever has played samples).
    pub fn audio(&self) -> &I2s { if self.i2s1.frames_out > self.i2s0.frames_out { &self.i2s1 } else { &self.i2s0 } }

    /// Cycles until the next systimer or timer-group alarm can fire — the only device events
    /// firmware times precisely. Slightly conservative (one device tick early), never late.
    pub fn cycles_until_timer(&self) -> u32 { Dispatch::cycles_until_deadline(self) }
    pub fn lines_dirty(&mut self) -> bool { let st = self.source_status(); if st != self.last_status { self.last_status = st; true } else { false } }
    /// Interrupt lines for both cores in one pass over the sources that are active.
    pub fn cpu_lines_both(&self) -> (u32, u32) {
        let st = self.last_status;
        let (mut l0, mut l1) = (0u32, 0u32);
        for (w, &word) in st.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let b = bits.trailing_zeros(); bits &= bits - 1;
                let src = w * 32 + b as usize; if src >= NUM_SOURCES { break; }
                let n0 = self.intmatrix.map[0][src]; if n0 < 32 { l0 |= 1 << n0; }
                let n1 = self.intmatrix.map[1][src]; if n1 < 32 { l1 |= 1 << n1; }
            }
        }
        (l0, l1)
    }

    /// CPU interrupt lines for `core` (bit n = Xtensa interrupt n) after the interrupt matrix.
    pub fn cpu_lines(&self, core: usize) -> u32 {
        let st = self.source_status();
        let mut lines = 0u32;
        for src in 0..NUM_SOURCES {
            if st[src / 32] & (1 << (src % 32)) != 0 { let n = self.intmatrix.map[core][src]; if n < 32 { lines |= 1 << n; } }
        }
        lines
    }
    /// SYSTEM_CORE_1_CONTROL_0: (clkgate_en, reseting, runstall)
    pub fn core1_control(&self) -> (bool, bool, bool) { let v = self.system.ram.read(0); (v & 2 != 0, v & 4 != 0, v & 1 != 0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LCD RGB registers (IDF v5.5.4 soc/lcd_cam_reg.h): LCD_START (USER bit 27) alone does
    /// not run, LCD_RGB_MODE_EN (CTRL bit 31) completes it; the timing words decode to the
    /// geometry, the LCD_VSYNC raw bit reaches INT_ST/irq only through INT_ENA, and
    /// LCD_RESET (USER bit 28) is self-clearing and drops the line/FIFO state. Register
    /// level only: no panel, GDMA or i80 command/data phase is claimed here.
    #[test]
    fn lcd_rgb_registers_gate_running_geometry_and_vsync_int() {
        let mut cam = LcdCam::new();
        cam.write(0x00, 0x1234_5600); assert_eq!(cam.read(0x00), 0x1234_5600, "LCD_CLOCK");
        cam.write(0x14, (1 << 27) | (1 << 23)); assert!(!cam.lcd_running(), "START without RGB mode");
        cam.write(0x1c, (1 << 31) | (59 << 11) | (69 << 21));   // RGB en, VA 60, VT 70 (value-1 fields)
        cam.write(0x20, (79 << 8) | (99 << 20));                // HA 80, HT 100
        assert!(cam.lcd_running());
        let (ha, va, bpp, cycles) = cam.lcd_geometry();
        assert_eq!((ha, va, bpp), (80, 60, 2), "geometry from CTRL/CTRL1, 16-bit USER");
        assert!(cycles > 0);
        cam.write(0x64, 1); cam.int_raw |= 1;                   // INT_ENA LCD_VSYNC, raw set as a finished frame leaves it
        assert_eq!(cam.read(0x68), 1); assert_eq!(cam.read(0x6c), 1, "INT_ST masked by INT_ENA"); assert!(cam.irq());
        cam.write(0x70, 1); assert_eq!(cam.read(0x68), 0); assert!(!cam.irq(), "INT_CLR drops the raw bit");
        cam.lcd_fifo.extend([1, 2, 3]); cam.lcd_line = vec![9]; cam.lcd_acc = 123;
        cam.write(0x14, (1 << 27) | (1 << 28) | (1 << 23));     // LCD_RESET with START
        assert_eq!(cam.read(0x14) & ((1 << 28) | (1 << 20)), 0, "RESET/UPDATE read back self-cleared");
        assert!(cam.lcd_fifo.is_empty() && cam.lcd_line.is_empty() && cam.lcd_acc == 0, "reset drops queued bytes");
        assert!(cam.lcd_running(), "START survives the reset bit");
    }

    /// LCD i80 command phase (IDF v5.5.4 soc/lcd_cam_reg.h:493-527,726-736): CMD_VAL
    /// (0x28) reads back; the START+CMD rising edge emits its low byte for 2 cycles with
    /// CMD_2_CYCLE_EN (1 without), and the first data byte lands in `lcd_fifo` (the RGB
    /// FIFO observable) ending the phase. Panel/DMA burst delivery is the named seam on
    /// `lcd_push_data_byte`, not claimed here.
    #[test]
    fn lcd_i80_command_phase_emits_cmd_then_data() {
        let mut cam = LcdCam::new();
        cam.write(0x28, 0x2c); assert_eq!(cam.read(0x28), 0x2c, "LCD_CMD_VAL");
        cam.write(0x14, (1 << 26) | (1 << 31)); // CMD + 2-cycle, no START
        assert!(!cam.lcd_i80_running() && cam.lcd_cmds.is_empty() && !cam.lcd_cmd_phase);
        cam.write(0x14, (1 << 27) | (1 << 26) | (1 << 31)); // START+CMD rising
        assert!(cam.lcd_i80_running() && cam.lcd_cmd_phase && !cam.lcd_data_phase());
        assert_eq!(cam.lcd_cmd_cycles, 2); assert_eq!(cam.lcd_cmds, vec![0x2c]);
        assert_ne!(cam.read(0x14) & (1 << 26), 0, "LCD_CMD readable");
        cam.lcd_push_data_byte(0xab);
        assert!(!cam.lcd_cmd_phase && cam.lcd_data_phase(), "first data byte ends cmd phase");
        assert_eq!(cam.lcd_fifo.back(), Some(&0xab), "data byte in the RGB fifo observable");
        cam.write(0x14, 0); assert!(!cam.lcd_i80_running() && !cam.lcd_cmd_phase);
        cam.write(0x14, (1 << 27) | (1 << 26)); // 1-cycle variant, no 2-cycle bit
        assert_eq!(cam.lcd_cmd_cycles, 1); assert_eq!(cam.lcd_cmds, vec![0x2c, 0x2c]);
        cam.write(0x14, 1 << 27); assert!(!cam.lcd_i80_running()); assert_eq!(cam.lcd_cmds.len(), 2, "RGB START emits no cmd");
    }

    /// The APB_SARADC mount (block 0x40 at 0x60040000, source ETS_APB_ADC=65): a one-item
    /// SAR1 pattern (atten3, ch0 = GPIO1) timed by TIMER_TARGET converts into the S3
    /// ADC1 data-status register at +0x40 through the mounted device, not register RAM.
    #[test]
    fn apb_saradc_mount_converts_into_the_s3_data_register() {
        let mut p = Peripherals::new([0; 6]);
        p.adc.analog.set_raw(1, 0x800);
        p.write32(0x6004_0018, 3 << 18);              // SAR1_PATT_TAB1: atten3 ch0
        p.write32(0x6004_006c, (1 << 31) | 0x3fff);   // DMA_CONF at S3 0x6c
        assert_eq!(p.read32(0x6004_006c), (1 << 31) | 0x3fff, "DMA_CONF readback through the mount");
        p.write32(0x6004_0004, (1 << 24) | (1 << 12)); // TIMER_EN | TIMER_TARGET=1
        p.tick(90); // 30 APB ticks at CPU/3 -> conversions of the single item
        assert_eq!(p.read32(0x6004_0040), 0x800, "ADC1_DATA_STATUS at S3 +0x40");
        assert_ne!(p.read32(0x6004_0060) & (1 << 31), 0, "ADC1_DONE raw at S3 INT_RAW +0x60");
        assert_eq!(p.source_status()[65 / 32] & (1 << (65 % 32)), 0, "INT_ENA clear: source 65 stays low");
        p.write32(0x6004_005c, 1 << 31);              // INT_ENA ADC1_DONE at S3 +0x5c
        assert_ne!(p.source_status()[65 / 32] & (1 << (65 % 32)), 0, "ETS_APB_ADC (65) asserts masked by INT_ENA");

    }

    /// Mounted-path proof mirroring the classic `classic_spi_encrypt_*` test:
    /// guest burns KEY0 (XTS_AES_128_KEY purpose) + SPI_BOOT_CRYPT_CNT +
    /// SECURE_BOOT_EN through the eFuse PGM window at 0x60007000, then drives
    /// the XTS-AES block at 0x600CC000 (IDF v5.5.4
    /// `soc/esp32s3/include/soc/soc.h:27`, `hwcrypto_reg.h:115-124`); the
    /// key/enable reach the device only via the `pre_access` eFuse sync.
    /// Ciphertext is the espsecure AES-XTS vector for keyfile 0x00..0x1f at
    /// 0x1000 (pinned in `esp-periph/src/flash_encrypt.rs`).
    #[test]
    fn xts_flash_encryption_mounts_and_secure_boot_en_reads_back() {
        const EFUSE: u32 = 0x6000_7000;
        const XTS: u32 = 0x600c_c000;
        let mut p = Peripherals::new([0; 6]);
        assert!(!p.flash_encryption_enabled() && !p.secure_boot_v2_enabled() && !p.secure_boot_v1_enabled());
        assert_eq!(p.xts_flash_key(), None);
        // Burn KEY0 (block 4) with reversed-storage keyfile bytes 0x00..0x1f.
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(EFUSE + 4 * i as u32, u32::from_le_bytes(*w)); // PGM_DATA window
        }
        p.write32(EFUSE + 0x1d4, (4 << 2) | 2); // CMD: PGM_CMD block 4
        // Burn BLK0: PGM word2 -> RD_REPEAT_DATA1 (+0x34): CNT=001, KEY_PURPOSE_0=4;
        // PGM word3 -> RD_REPEAT_DATA2 (+0x38): SECURE_BOOT_EN bit20.
        p.write32(EFUSE + 8, (1 << 18) | (4 << 24));
        p.write32(EFUSE + 12, 1 << 20);
        p.write32(EFUSE + 0x1d4, 2 /* PGM_CMD block 0 */); // CMD: PGM_CMD block 0
        assert!(p.flash_encryption_enabled(), "odd SPI_BOOT_CRYPT_CNT parity");
        assert!(p.secure_boot_v2_enabled());
        assert!(!p.secure_boot_v1_enabled(), "no SBV1 field on S3");
        assert_ne!(p.read32(EFUSE + 0x38) & (1 << 20), 0, "SECURE_BOOT_EN guest readback");
        assert_eq!(p.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        // Manual encrypt, LL order: linesize, destination, physical, plain, trigger.
        p.write32(XTS + 0x40, 1); // LINESIZE: 32 bytes
        p.write32(XTS + 0x44, 0); // DESTINATION: flash
        p.write32(XTS + 0x48, 0x1000);
        let plain: Vec<u8> = (0..32).collect();
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(XTS + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(XTS + 0x4c, 1); // TRIGGER
        assert_eq!(p.read32(XTS + 0x58), 2, "STATE RELEASE");
        p.write32(XTS + 0x50, 1); // RELEASE
        assert_eq!(p.read32(XTS + 0x58), 3, "STATE USE");
        let mut cipher = [0u8; 32];
        for (i, slot) in cipher.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&p.read32(XTS + 4 * i as u32).to_le_bytes());
        }
        assert_eq!(cipher.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3", "espsecure AES-XTS vector via the mount");
        let key = p.xts_flash_key().unwrap();
        esp_periph::xts_aes_crypt(&key, 0x1000, &mut cipher, false);
        assert_eq!(cipher.to_vec(), plain, "decrypt(encrypt(x)) == x");
        // CNT parity flips even (001 -> 011): TRIGGER is refused.
        p.write32(EFUSE + 0x1d4, 1); // READ_CMD clears the PGM window
        p.write32(EFUSE + 8, 1 << 19);
        p.write32(EFUSE + 0x1d4, 2 /* PGM_CMD block 0 */);
        assert!(!p.flash_encryption_enabled(), "even SPI_BOOT_CRYPT_CNT parity");
        p.write32(XTS + 0x54, 1); // DESTROY
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(XTS + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(XTS + 0x4c, 1);
        assert_eq!(p.read32(XTS + 0x58), 0, "STATE stays IDLE on even parity");
        assert_eq!(p.read32(XTS), u32::from_le_bytes([0, 1, 2, 3]), "plaintext window unchanged");
    }
}
