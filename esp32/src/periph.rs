//! Classic ESP32 peripheral map. Shared models are adapted only where this chip's register layout
//! predates the S3/C3 layout.
//! Register sources: ESP-IDF v5.5.4 components/soc/esp32/register/soc/{dport,gpio,
//! io_mux,spi,rtc_cntl,uart,efuse}_reg.h and include/soc/hwcrypto_reg.h:43-46.
//! Adapter completion behavior is inferred;
//! no hardware timing validation is claimed.
pub use crate::crypto::{ClassicAes, ClassicRsa, ClassicSha};
use crate::{timers::ClassicTimer, rmt::ClassicRmt, spi::ClassicGpSpi, ledc::ClassicLedc};
use crate::adc::ClassicAdc;
use emu_core::{ClockDomain, ClockTree};
use esp_periph::{
    device_set, mmio, Device, DeviceSet, Dispatch, Gpio, Misc, RegRam, RtcCntl, SpiMem,
    Uart, UartLayout, WriteEffect,
};

// Stable bus-time reference. The selected CPU clock is converted to this domain;
// CCOUNT still counts CPU clocks, and APB/RTC devices keep their own clock rates.
pub const CPU_HZ: u64 = 240_000_000;
pub const PERIPH_BASE: u32 = 0x3ff0_0000;
pub const PERIPH_END: u32 = 0x3ff8_0000;
pub(crate) const NUM_SOURCES: usize = 69;

// ESP-IDF v5.5.4 components/soc/esp32/include/soc/interrupts.h:32-86.
const SRC_WIFI_MAC: usize = 0;
const SRC_TG0_T0: usize = 14;
const SRC_TG0_T1: usize = 15;
const SRC_TG0_WDT: usize = 16;
const SRC_TG0_LACT: usize = 17;
const SRC_TG1_T0: usize = 18;
const SRC_TG1_T1: usize = 19;
const SRC_TG1_WDT: usize = 20;
const SRC_TG1_LACT: usize = 21;
const SRC_GPIO: usize = 22;
const SRC_GPIO_NMI: usize = 23;
const SRC_FROM_CPU0: usize = 24;
const SRC_SPI2: usize = 30;
const SRC_SPI3: usize = 31;
const SRC_LEDC: usize = 43;
const SRC_RMT: usize = 47;
/// IDF v5.5.4 components/soc/esp32/include/soc/interrupts.h, ETS_PCNT_INTR_SOURCE.
const SRC_PCNT: usize = 48;
/// ETS_PWM0_INTR_SOURCE, ETS_PWM1_INTR_SOURCE (same header).
const SRC_PWM0: usize = 39;
const SRC_I2C0: usize = 49;
const SRC_I2C1: usize = 50;
const SRC_RSA: usize = 51;
const SRC_SPI2_DMA: usize = 53;
const SRC_SPI3_DMA: usize = 54;
const I2C_SIGNALS: [(usize, usize); 2] = [(29, 30), (95, 96)];
const SRC_UART0: usize = 34;
const SRC_UART1: usize = 35;
const SRC_UART2: usize = 36;
/// ETS_SDIO_HOST_INTR_SOURCE (IDF v5.5.4 components/soc/esp32/include/soc/interrupts.h:55).
const SRC_SDIO_HOST: usize = 37;
/// ETS_ETH_MAC_INTR_SOURCE, next enum entry (interrupts.h:56).
const SRC_EMAC: usize = 38;
const SRC_RTC_CORE: usize = 46;
/// DPORT_PRO_CAN_INT_MAP_REG at +0x1b8 (IDF v5.5.4 register/soc/dport_reg.h; ETS_TWAI_INTR_SOURCE 45).
const SRC_CAN: usize = 45;
// IDF v5.5.4 interrupts.h:75,79: edge sources 58/62; source 57 is ETS_TIMER2.
const SRC_TG0_T0_EDGE: usize = 58;
const SRC_TG1_T0_EDGE: usize = 62;

// IDF v5.5.4 register/soc/dport_reg.h:118-141: APP CPU reset, clock and stall, bit 0.
// DPORT maps peripheral sources independently onto the PRO and APP CPU lines.
pub struct Dport {
    pub ram: RegRam,
    pub map: [[u32; NUM_SOURCES]; 2],
}
impl Dport {
    fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0xcc, 0xfffc_e030); // IDF v5.5.4 dport_reg.h:1031-1037.
        ram.write(0x2c, 1); // APP CPU held in reset
        Self {
            ram,
            map: [[16; NUM_SOURCES]; 2],
        }
    }
    pub fn core1_control(&self) -> (bool, bool, bool) {
        (self.ram.read(0x30) & 1 != 0, self.ram.read(0x2c) & 1 != 0, self.ram.read(0x34) & 1 != 0)
    }
    pub fn cpu_lines(&self, core: usize, status: &[u32; 3]) -> u32 {
        let mut lines = 0;
        for source in 0..NUM_SOURCES {
            if status[source / 32] & (1 << (source % 32)) != 0 {
                let line = self.map[core][source];
                if line < 32 {
                    lines |= 1 << line;
                }
            }
        }
        lines
    }
}
impl Device for Dport {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x104..=0x214 => self.map[0][((off - 0x104) / 4) as usize],
            0x218..=0x328 => self.map[1][((off - 0x218) / 4) as usize],
            0x3f0 | 0x418 => 1 << 7, // cache controller idle
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, mut v: u32) -> WriteEffect {
        match off {
            0x104..=0x214 => self.map[0][((off - 0x104) / 4) as usize] = v & 31,
            0x218..=0x328 => self.map[1][((off - 0x218) / 4) as usize] = v & 31,
            0x40 | 0x58 => { // PRO/APP CACHE_CTRL: invalidate completes synchronously
                if v & (1 << 4) != 0 {
                    v = (v & !(1 << 4)) | (1 << 5);
                }
                self.ram.write(off, v);
            }
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        (0..4).fold(0, |bits, n| {
            bits | ((self.ram.read(0xdc + 4 * n) as u64 & 1) << n)
        })
    }
}

#[cfg(test)]
#[path = "psram_spi_tests.rs"]
mod psram_spi_tests;

pub struct ClassicSpi(pub SpiMem);
impl ClassicSpi {
    fn new(command: bool) -> Self {
        let mut s = SpiMem::new(command);
        s.enable_classic_quad();
        s.addr_msb_aligned = true;
        Self(s)
    }
    // IDF v5.5.4 soc/esp32/register/soc/spi_reg.h -> esp32s3 spi_mem_reg.h offsets:
    // RD_STATUS 0x10->0x2c, CTRL2 0x14->0x10, CLOCK 0x18->0x14, USER..MISO_DLEN 0x1c-0x2c -> 0x18-0x28,
    // W0..W15 0x80-0xbc -> 0x58-0x94. SRAM/cache registers bypass the shared
    // engine below: they must not alias its FSM/FIFO.
    fn off(off: u32) -> u32 {
        match off {
            0x10 => 0x2c,
            0x14 => 0x10,
            0x18 => 0x14,
            0x1c => 0x18,
            0x20 => 0x1c,
            0x24 => 0x20,
            0x28 => 0x24,
            0x2c => 0x28,
            0x80..=0xbc => off - 0x28,
            _ => off,
        }
    }
}
impl Device for ClassicSpi {
    fn read(&mut self, off: u32) -> u32 {
        if (0x54..=0x7c).contains(&off) { return self.0.regs.read(off); }
        self.0.read(Self::off(off))
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if (0x54..=0x7c).contains(&off) {
            self.0.regs.write(off, v);
            return WriteEffect::NONE;
        }
        if self.0.write(Self::off(off), v) && self.0.is_spi1 {
            WriteEffect::SPI_EXEC
        } else {
            WriteEffect::NONE
        }
    }
    fn debug(&mut self, on: bool) {
        self.0.log = on;
    }
}

impl ClassicSpi {
    // IDF v5.1.4 soc/esp32/include/soc/spi_reg.h:903-1016; functional QPI
    // cache contract, not a cache-line/timing model. Delay-clock (DCLK) runs take
    // this gate too: their startup commands are decoded in esp-periph spi_mem.rs,
    // and the speed-dependent SRAM_DUMMY_CYCLELEN (bits 14-21; IDF v5.5.1
    // esp_psram/esp32/esp_psram_impl_quad.c:1107) is not checked.
    pub(crate) fn sram_cache_ready(&self, write: bool) -> bool {
        let s = self.0.regs.read(0x54);
        let command = self.0.regs.read(if write { 0x60 } else { 0x5c });
        let required = (1 << 2) | (1 << 4) | (1 << if write { 28 } else { 5 });
        self.0.regs.read(0x34) & 2 == 0
            && s & required == required && s & (1 << 1) == 0
            && (s >> 22) & 63 == 23
            && command >> 28 == 7
            && command & 0xffff == if write { 0x38 } else { 0xeb }
    }
}

// IDF v5.5.4 register/soc/io_mux_reg.h:41-66: pulls bits 7/8, input bit 9, function bits 12-14.
// Pad offsets and function selectors: io_mux_reg.h:90-359.
const IOMUX: u32 = 0x1000;
const IOMUX_OFFSETS: [u32; 40] = [
    0x44, 0x88, 0x40, 0x84, 0x48, 0x6c, 0x60, 0x64,
    0x68, 0x54, 0x58, 0x5c, 0x34, 0x38, 0x30, 0x3c,
    0x4c, 0x50, 0x70, 0x74, 0x78, 0x7c, 0x80, 0x8c,
    0x90, 0x24, 0x28, 0x2c, u32::MAX, u32::MAX, u32::MAX, u32::MAX,
    0x1c, 0x20, 0x14, 0x18, 0x04, 0x08, 0x0c, 0x10,
];

/// Pads whose IO_MUX function 0 is GPIO as function 2 is: IDF v5.5.4
/// register/soc/io_mux_reg.h:115-358, `FUNC_GPIO0_GPIO0_0` to `FUNC_GPIO39_GPIO39_0`.
/// Reset leaves them at 0. Before IDF v5.5.2 (v5.4.4 on 5.4), `gpio_set_direction` never set the
/// function; v5.5.4 gpio.c:222-229 sets 2. esp-idf-hal before 0.47 calls only that, so its
/// `PinDriver::output` on those IDFs drives them at 0; 0.47.0 gpio.rs:1074 selects 2 first.
const GPIO_AT_FUNCTION_0: u64 = 1 | 1 << 2 | 0b11 << 4 | 0xfff << 16 | 0xff << 32;

#[cfg(test)]
#[path = "gpio_irq_tests.rs"]
mod gpio_irq_tests;

/// Classic GPIO and IO_MUX share pad state, so they are one device mounted at both blocks.
pub struct ClassicGpio {
    pub gpio: Gpio,
    io_mux: RegRam,
    /// Pad registers re-laid for the shared pin router: pad n at 4 + 4n, with classic MCU_SEL 2
    /// (GPIO matrix) stored as function 1 and classic function 1 as 2, as on S3/C3/C6.
    route_mux: RegRam,
    external: u64,
    signal_out: [bool; 256],
    signal_oe: [bool; 256],
    rtc_pads: u64,
    // Derived on pad/configuration changes, never by the IRQ polling path.
    level_pins: u64,
    level_status: u64,
    /// Bus cycle stamped by SocBus::store before each write; recorded
    /// alongside `gpio.changes` so flush can deliver per-change cycles
    /// instead of one flush-time stamp for the whole batch.
    pub(crate) now: u64,
    pub(crate) change_cycles: Vec<u64>,
    irq_routes: [u64; 4],
    #[cfg(test)]
    level_refreshes: usize,
}
impl ClassicGpio {
    pub(crate) fn routes(&self) -> esp_soc::pins::PinRoutes<'_> {
        esp_soc::pins::ChipPins::ESP32.routes(&self.gpio, &self.route_mux)
    }
    fn new() -> Self {
        let mut route_mux = RegRam::new();
        for pin in (0..40).filter(|pin| GPIO_AT_FUNCTION_0 & (1 << pin) != 0) { route_mux.write(4 + 4 * pin as u32, Self::route_value(pin, 0)); }
        Self {
            gpio: Gpio::new(),
            io_mux: RegRam::new(),
            route_mux,
            external: 0,
            signal_out: [false; 256],
            signal_oe: [false; 256],
            rtc_pads: 0,
            level_pins: 0,
            level_status: 0,
            now: 0,
            change_cycles: Vec::new(),
            irq_routes: [0; 4],
            #[cfg(test)]
            level_refreshes: 0,
        }
    }
    // Classic PINn and matrix select banks precede the shared S3 offsets.
    fn gpio_off(off: u32) -> u32 {
        match off {
            0x88..=0x124 => off - 0x14,
            0x130..=0x52c => off + 0x24,
            0x530..=0x5cc => off + 0x24,
            _ => off,
        }
    }
    pub(crate) fn mux(&self, pin: usize) -> u32 {
        IOMUX_OFFSETS
            .get(pin)
            .filter(|&&off| off != u32::MAX)
            .map_or(0, |&off| self.io_mux.read(off))
    }
    /// The IO_MUX function, with function 0 on a `GPIO_AT_FUNCTION_0` pad read as the GPIO it is.
    fn function(pin: usize, v: u32) -> u32 {
        match (v >> 12) & 7 { 0 if GPIO_AT_FUNCTION_0 & (1 << pin) != 0 => 2, f => f }
    }
    fn route_value(pin: usize, v: u32) -> u32 {
        let function = match Self::function(pin, v) { 1 => 2, 2 => 1, f => f };
        (v & !(7 << 12)) | (function << 12)
    }
    fn matrix_pad(&self, pin: usize) -> bool {
        Self::function(pin, self.mux(pin)) == 2
    }
    fn direct_signal(pin: usize) -> Option<usize> {
        Some(match pin {
            2 => 13,
            4 => 12,
            12 => 9,
            13 => 10,
            14 => 8,
            15 => 11,
            5 => 68,
            18 => 63,
            19 => 64,
            21 => 66,
            22 => 67,
            23 => 65,
            _ => return None,
        })
    }
    fn direct_pin(signal: usize) -> Option<usize> {
        (0..40).find(|&pin| Self::direct_signal(pin) == Some(signal))
    }
    fn input_enabled(&self, pin: usize) -> bool {
        self.rtc_pads & (1 << pin) == 0 && self.mux(pin) & (1 << 9) != 0
    }
    fn driven(&self, pin: usize) -> Option<bool> {
        if pin >= 34 || self.rtc_pads & (1 << pin) != 0 {
            return None;
        }
        if (self.mux(pin) >> 12) & 7 == 1 {
            return Self::direct_signal(pin)
                .filter(|&signal| self.signal_oe[signal])
                .map(|signal| self.signal_out[signal]);
        }
        if !self.matrix_pad(pin) {
            return None;
        }
        let cfg = self.gpio.func_out_sel[pin];
        let sig = (cfg & 0x1ff) as usize;
        let gpio_oe = self.gpio.enable & (1 << pin) != 0;
        let (mut level, mut oe) = if sig == 256 {
            (self.gpio.out & (1 << pin) != 0, gpio_oe)
        } else {
            (
                self.signal_out[sig],
                if cfg & (1 << 10) != 0 {
                    gpio_oe
                } else {
                    self.signal_oe[sig]
                },
            )
        };
        level ^= cfg & (1 << 9) != 0;
        oe ^= cfg & (1 << 11) != 0;
        oe.then_some(level)
    }
    fn pad_level(&self, pin: usize) -> bool {
        self.driven(pin)
            .unwrap_or(self.gpio.input & (1 << pin) != 0)
    }
    fn driven_levels(&self) -> [Option<bool>; 40] {
        std::array::from_fn(|pin| self.driven(pin))
    }
    fn note_driven(&mut self, old: [Option<bool>; 40]) {
        let mut changed = false;
        for (pin, was) in old.into_iter().enumerate() {
            let now = self.driven(pin);
            if now != was {
                // Release (now=None) is not a LOW level change: the pad falls
                // back to its input/pull resolution and boards learn of the
                // release from the output-enable mask in gpio_output_at
                // (esp_soc::board contract), which synthesizes the rising
                // edge open-drain protocols read. Pushing (pin,false) here
                // fabricated a zero-width-low pulse at every release from a
                // low latch (1-Wire slots read lowUs=0, resets never fired).
                // RMT-routed pins (signals 87..=94) are likewise excluded:
                // their pad edges are delivered stamped by flush_rmt, and a
                // second copy here carries only the stale last-store stamp.
                let rmt_routed = matches!(self.gpio.func_out_sel[pin] & 0x1ff, 87..=94);
                if let Some(level) = now {
                    if !rmt_routed {
                        self.gpio.changes.push((pin as u8, level));
                        self.change_cycles.push(self.now);
                    }
                }
                changed = true;
            }
        }
        if changed {
            self.refresh_level_status();
        }
    }
    fn input_word(&self) -> u64 {
        (0..40).fold(0, |word, pin| {
            word | ((self.input_enabled(pin) && self.pad_level(pin)) as u64) << pin
        })
    }
    fn refresh_level_status(&mut self) {
        #[cfg(test)]
        { self.level_refreshes += 1; }
        let mut status = 0;
        let mut pins = self.level_pins;
        while pins != 0 {
            let pin = pins.trailing_zeros() as usize;
            pins &= pins - 1;
            let typ = (self.gpio.pin[pin] >> 7) & 7;
            if self.input_enabled(pin)
                && ((typ == 4 && !self.pad_level(pin)) || (typ == 5 && self.pad_level(pin)))
            {
                status |= 1 << pin;
            }
        }
        self.level_status = status;
    }
    fn raw_status(&self) -> u64 {
        (self.gpio.status & ((1 << 40) - 1)) | self.level_status
    }
    fn irq_status(&self, core: usize, nmi: bool) -> u64 {
        let route = match (core, nmi) {
            (0, false) => 2,
            (0, true) => 3,
            (1, false) => 0,
            (1, true) => 1,
            _ => return 0,
        };
        self.raw_status() & self.irq_routes[route]
    }
    pub fn irq(&self, core: usize, nmi: bool) -> bool {
        self.irq_status(core, nmi) != 0
    }
    pub fn set_input(&mut self, pin: u8, level: bool) -> bool {
        if pin >= 40 {
            return false;
        }
        self.external |= 1 << pin;
        let status = self.gpio.status;
        let irq = self.gpio.set_input(pin, level);
        let irq = if self.rtc_pads & (1 << pin) != 0 { self.gpio.status = status; false } else { irq };
        self.refresh_level_status();
        irq
    }
    /// The pad goes straight to its pull's level, high without one: setting it high first would
    /// latch an edge a pulled-down line never makes.
    pub fn release_input(&mut self, pin: u8) {
        if pin >= 40 { return; }
        self.external &= !(1 << pin);
        self.gpio.set_input(pin, self.pull_level(pin as usize).unwrap_or(true));
        self.refresh_level_status();
    }
    pub fn restore_inputs(&mut self, old: &Self) {
        for pin in 0..40 { if old.external & (1 << pin) != 0 { self.set_input(pin, old.gpio.input & (1 << pin) != 0); } }
    }
    /// The level an IO_MUX pull holds an undriven pad at, a pull-up winning over a pull-down
    /// (FUN_PU bit 8, FUN_PD bit 7). `None` without a pull, on an RTC pad (whose pulls are
    /// RTC_IO's, not modelled) and on GPIO 34 and up (no pulls).
    fn pull_level(&self, pin: usize) -> Option<bool> {
        if pin >= 34 || self.rtc_pads & (1 << pin) != 0 { return None; }
        let cfg = self.mux(pin);
        if cfg & (1 << 8) != 0 { Some(true) } else if cfg & (1 << 7) != 0 { Some(false) } else { None }
    }
    fn sync_pull(&mut self, pin: usize) {
        if self.external & (1 << pin) != 0 { return; }
        if let Some(level) = self.pull_level(pin) { self.gpio.set_input(pin as u8, level); }
    }
    /// Physical matrix input, retaining inversion. IDF v4.4.7 gpio_reg.h:
    /// GPIO_FUNCm_IN_SEL_CFG source bits 0..5, invert bit 6, matrix-select bit 7.
    /// Unlike the non-inverted input_pin helper, DVP data can use inversion.
    pub(crate) fn matrix_input_route(&self, signal: usize) -> Option<(u8, bool)> {
        let cfg = *self.gpio.func_in_sel.get(signal)?;
        let pin = (cfg & 0x3f) as usize;
        (cfg & (1 << 7) != 0 && pin < 40 && self.matrix_pad(pin) && self.input_enabled(pin))
            .then_some((pin as u8, cfg & (1 << 6) != 0))
    }
    pub fn input_pin(&self, signal: usize) -> Option<u8> {
        esp_soc::pins::ChipPins::ESP32.routes(&self.gpio, &self.route_mux).input_pin(signal)
            .or_else(|| Self::direct_pin(signal).filter(|&pin| (self.mux(pin) >> 12) & 7 == 1 && self.input_enabled(pin)).map(|p| p as u8))
    }
    pub(crate) fn low_outputs(&self) -> u64 {
        (0..34).filter(|&pin| self.driven(pin) == Some(false)).fold(0, |mask, pin| mask | (1 << pin))
    }
    pub fn output_pins(&self, signal: usize) -> u64 {
        (0..34).filter(|&pin| {
            let cfg = self.gpio.func_out_sel[pin];
            (self.matrix_pad(pin) && cfg & 0x3ff == signal as u32 && self.driven(pin).is_some())
                || ((self.mux(pin) >> 12) & 7 == 1 && Self::direct_signal(pin) == Some(signal))
        }).fold(0, |mask, pin| mask | (1 << pin))
    }
    /// Resolve a peripheral input routed through GPIO_FUNCm_IN_SEL_CFG.
    pub fn signal_input(&self, signal: usize) -> Option<bool> {
        if let Some(pin) = Self::direct_pin(signal) {
            if (self.mux(pin) >> 12) & 7 == 1 && self.input_enabled(pin) {
                return Some(self.pad_level(pin));
            }
        }
        let cfg = *self.gpio.func_in_sel.get(signal)?;
        if cfg & (1 << 7) == 0 {
            return None;
        }
        let source = (cfg & 0x3f) as usize;
        let level = match source {
            0x30 => false,
            0x38 => true,
            pin @ 0..=39 if self.matrix_pad(pin) && self.input_enabled(pin) => self.pad_level(pin),
            _ => return None,
        };
        Some(level ^ (cfg & (1 << 6) != 0))
    }
    /// Set one peripheral output and its output-enable signal for GPIO matrix routing.
    pub fn set_output_signal(&mut self, signal: usize, level: bool, enable: bool) {
        if signal >= self.signal_out.len() {
            return;
        }
        let old = self.driven_levels();
        self.signal_out[signal] = level;
        self.signal_oe[signal] = enable;
        self.note_driven(old);
    }
    pub fn output_pin(&self, signal: usize) -> Option<(u8, bool)> {
        let pins = self.output_pins(signal) | self.output_pins(signal | (1 << 9));
        if pins == 0 { return None; }
        let pin = pins.trailing_zeros() as u8;
        Some((pin, self.gpio.func_out_sel[pin as usize] & (1 << 9) != 0))
    }
}
impl Device for ClassicGpio {
    fn read(&mut self, off: u32) -> u32 {
        if off >= IOMUX {
            return self.io_mux.read(off - IOMUX);
        }
        match off {
            0x3c => self.input_word() as u32,
            0x40 => (self.input_word() >> 32) as u32,
            0x44 => self.raw_status() as u32,
            0x50 => (self.raw_status() >> 32) as u32,
            0x60 => self.irq_status(1, false) as u32,
            0x64 => self.irq_status(1, true) as u32,
            0x68 => self.irq_status(0, false) as u32,
            0x6c => self.irq_status(0, true) as u32,
            0x74 => (self.irq_status(1, false) >> 32) as u32,
            0x78 => (self.irq_status(1, true) >> 32) as u32,
            0x7c => (self.irq_status(0, false) >> 32) as u32,
            0x80 => (self.irq_status(0, true) >> 32) as u32,
            _ => self.gpio.read(Self::gpio_off(off)),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        let old = self.driven_levels();
        if off >= IOMUX {
            let off = off - IOMUX;
            self.io_mux.write(off, v);
            if let Some(pin) = IOMUX_OFFSETS.iter().position(|&candidate| candidate == off) {
                self.route_mux.write(4 + 4 * pin as u32, Self::route_value(pin, v));
                self.sync_pull(pin);
                self.refresh_level_status();
            }
        } else {
            let pending = self.gpio.changes.len();
            // Translation stays inside the 4 KiB GPIO window. Make that bound
            // explicit so shared Gpio::write retains fixed-chip register indexing.
            let translated = Self::gpio_off(off) & 0xfff;
            self.gpio.write(translated, v);
            self.gpio.changes.truncate(pending);
            self.gpio.out &= (1 << 40) - 1;
            self.gpio.enable &= (1 << 34) - 1;
            self.gpio.status &= (1 << 40) - 1;
            // Shared GPIO output/enable writes also resolve the fallback input
            // word, even when IO_MUX does not select a driven digital output.
            if matches!(translated, 0x4 | 0x8 | 0xc | 0x10 | 0x14 | 0x18 | 0x20 | 0x24 | 0x28 | 0x2c | 0x30 | 0x34) {
                self.refresh_level_status();
            }
            if (0x74..=0x110).contains(&translated) {
                let pin = ((translated - 0x74) / 4) as usize;
                let bit = 1u64 << pin;
                let cfg = self.gpio.pin[pin];
                self.level_pins = (self.level_pins & !bit)
                    | if matches!((cfg >> 7) & 7, 4 | 5) { bit } else { 0 };
                // IDF v5.5.4 components/soc/esp32/register/soc/gpio_reg.h:303,322:
                // INT_ENA bits 13..17, INT_TYPE bits 7..9; identical in v4.4.7
                // components/soc/esp32/include/soc/gpio_reg.h:311,330.
                // Preserve the existing model's
                // APP/APP_NMI/PRO/PRO_NMI routes (bits 13..16).
                // INT_ENA stays independent of INT_TYPE: software-set pending
                // bits remain visible with type 0, as before.
                for (route, mask) in self.irq_routes.iter_mut().enumerate() {
                    *mask = (*mask & !bit) | if cfg & (1 << (13 + route)) != 0 { bit } else { 0 };
                }
                self.refresh_level_status();
            }
        }
        self.note_driven(old);
        WriteEffect::NONE
    }
}

// The classic UART adds UART_MEM_RX_STATUS (uart_reg.h, UART_MEM_RX_STATUS_REG at 0x60):
// bits 13-23 hold the receive FIFO write pointer, modelled as the queued count mod 128.
/// `.1` is the autobaud edge count: edges the detector has measured since it was enabled. Latched like the
/// silicon's counters: it keeps its value after the ROM's receive interrupt has drained the FIFO, and clears when the
/// detector is disabled. `.2` is set while software has cleared TX_DONE and nothing has been transmitted since.
/// `.3` holds newly enabled INT_ENA bits: INT_ST shows them, the CPU line not until the bus releases them
/// (`bus::ENA_HOLD`).
/// Host bytes that do not fit the 128-byte FIFO wait in the shared `Uart`'s queue (`Uart::host_input_queued`).
/// (A tuple struct, so existing `uart.0` callers keep working.)
pub struct ClassicUart(pub Uart, u32, bool, u32);
impl ClassicUart {
    const MEM_RX_STATUS: u32 = 0x60;
    // The UART's baud-rate auto-detector, which the mask ROM's download boot depends on. `UartConnCheck` calls
    // `uart_baudrate_detect`, which sets UART_AUTOBAUD_EN (+0x18 bit 0), spins until UART_RXD_CNT (+0x30) exceeds 127,
    // then reads UART_LOWPULSE (+0x28) and UART_HIGHPULSE (+0x2c) and returns a divisor of
    // ((high + low) << 3) + 144 in 1/16ths, which it hands to uart_div_modify. On silicon the counters measure the
    // host's sync pattern (esptool sends 0x55 bytes). Bytes injected by the host have no bit timing, so the counters
    // would stay 0 and the ROM would wait forever; instead, while the detector is on and bytes are pending, report
    // about 9 edges per byte, latched until the detector is disabled, and pulse widths for the UART's current baud
    // (115200 before the ROM has set one).
    const AUTOBAUD: u32 = 0x18;
    const LOWPULSE: u32 = 0x28;
    const HIGHPULSE: u32 = 0x2c;
    const RXD_CNT: u32 = 0x30;
    const FIFO: u32 = 0x0;
    const INT_RAW: u32 = 0x04;
    const INT_ST: u32 = 0x08;
    const INT_CLR: u32 = 0x10;
    // TX_DONE (bit 14) can be cleared on silicon and rises again when the transmitter has sent what it was given. The
    // shared Uart model keeps it permanently raised (it transmits instantly), which deadlocks the ROM: its
    // uart_tx_wait_idle clears TX_DONE and then spins `while (INT_RAW & TX_DONE)`, right before the download protocol
    // jumps into a loaded stub. Here a clear holds TX_DONE down until the next byte is written to the FIFO.
    const TX_DONE: u32 = 1 << 14;
    fn tx_done_mask(&self) -> u32 { if self.2 { !Self::TX_DONE } else { !0 } }
    fn autobaud_sampling(&mut self) -> bool {
        self.0.read(Self::AUTOBAUD) & 1 != 0 && self.1 > 0
    }
    /// One bit time in APB cycles, less the 9 cycles the ROM's `+ 144` (9 * 16) adds back, so that
    /// `((width + width) << 3) + 144` is exactly 16 * (APB / baud).
    fn pulse_width(&self) -> u32 {
        let baud = self.0.classic_baud().filter(|b| *b > 0).unwrap_or(115_200) as u64;
        (80_000_000 / baud).saturating_sub(9) as u32
    }
    fn new(layout: UartLayout) -> Self {
        Self(Uart::new(layout), 0, false, 0)
    }
    /// Keep newly enabled interrupt bits off the CPU line until `release`.
    pub(crate) fn hold(&mut self, bits: u32) { self.3 |= bits; }
    pub(crate) fn release(&mut self) { self.3 = 0; }
    /// While the autobaud detector is enabled, received bytes are also what it "measures".
    fn count_edges(&mut self, n: usize) {
        if self.0.read(Self::AUTOBAUD) & 1 != 0 { self.1 = self.1.saturating_add(9 * n as u32).min(1023); }
    }
    /// Host-injected bytes: what fits is available at once, the rest is released at the baud rate by `advance`
    /// (esptool sends several KB per packet; see `Uart::host_input_queued`).
    pub fn host_input(&mut self, data: &[u8]) {
        self.count_edges(data.len());
        self.0.host_input_queued(data);
    }
    /// Bytes from a board's wire, already at line rate: straight into the FIFO, overflowing as on silicon.
    pub fn wire_input(&mut self, data: &[u8]) {
        self.count_edges(data.len());
        self.0.wire_input(data);
    }
    /// Release queued host bytes at the configured baud. Returns whether any moved.
    pub fn advance(&mut self, cycles: u64, cpu_hz: u64) -> bool {
        let baud = self.0.classic_baud();
        self.0.advance(cycles, cpu_hz, baud)
    }
    /// CPU cycles until the next queued byte is due, for the idle deadline.
    pub fn input_deadline(&self, cpu_hz: u64) -> Option<u64> { self.0.input_deadline(cpu_hz, self.0.classic_baud()) }
}
impl std::ops::Deref for ClassicUart {
    type Target = Uart;
    fn deref(&self) -> &Uart {
        &self.0
    }
}
impl std::ops::DerefMut for ClassicUart {
    fn deref_mut(&mut self) -> &mut Uart {
        &mut self.0
    }
}
impl Device for ClassicUart {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            Self::MEM_RX_STATUS => ((self.0.rx_pending() % 128) as u32) << 13,
            Self::RXD_CNT if self.autobaud_sampling() => self.1,
            Self::LOWPULSE | Self::HIGHPULSE if self.autobaud_sampling() => self.pulse_width(),
            Self::INT_RAW | Self::INT_ST => self.0.read(off) & self.tx_done_mask(),
            _ => self.0.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off == Self::AUTOBAUD && v & 1 == 0 { self.1 = 0; } // detector off: measurements are discarded
        if off == Self::INT_CLR && v & Self::TX_DONE != 0 { self.2 = true; }
        if off == Self::FIFO { self.2 = false; } // a transmitted byte completes at once, raising TX_DONE again
        self.0.write(off, v);
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        (self.0.int_raw & self.tx_done_mask() & self.0.int_ena & !self.3 != 0) as u64
    }
}

// RTC_CNTL uses the classic register layout; the shared device owns watchdog state.
/// One-shot: a light-sleep wake fired (sleep.rs wake). The RTC wakeup
/// hardware un-gates the cores from waiti independent of any CPU
/// interrupt enable (the guest polls INT_RAW after waiti), so the Soc
/// peripheral_event clears core `waiting` when this is set and a core
/// is actually waiting. Kept here so the guest INT_CLR handler can
/// retire it with the SLP_WAKEUP raw bit. Cell because
/// peripheral_event receives the bus by reference.
pub struct ClassicRtc(pub RtcCntl, pub std::cell::Cell<bool>, /// Slow tick at the last
    /// STATE0.SLEEP_EN rising edge (write-side, guest offset 0x18 bit 31):
    /// the MIN_SLP_VAL origin both LOW_POWER_ST.RDY_FOR_WAKEUP below and the
    /// ulp.rs FORCE_EN-clear WAKE latch count from. Entry is synchronous at
    /// SLEEP_EN (sleep.rs module doc), so the write path observes it exactly.
    pub u64);
impl ClassicRtc {
    fn new() -> Self {
        let mut rtc = RtcCntl::with_wdt_base(0x8c);
        // IDF v5.5.4 rtc_cntl_reg.h:505-523: WAKEUP_ENA resets to 12.
        rtc.ram.write(0x34, 12 << 11);
        Self(rtc, std::cell::Cell::new(false), 0)
    }
    /// RTC_CNTL TIMER5_REG MIN_SLP_VAL (guest +0x2c bits [15:8],
    /// rtc_cntl_reg.h:416-421; header reset default 0x80, ulp_run writes its
    /// minimum 128 "set time until wakeup is allowed to the smallest
    /// possible", ulp_fsm/ulp.c:88-89). Unwritten storage reads 0.
    fn min_slp_val(&self) -> u64 {
        u64::from((self.0.ram.read(0x2c) >> 8) & 0xff)
    }
    /// Slow tick at which RDY_FOR_WAKEUP asserts for the current entry:
    /// entry plus MIN_SLP_VAL slow ticks.
    pub(crate) fn rdy_ready_at(&self) -> u64 {
        self.sleep_entry_slow().saturating_add(self.min_slp_val())
    }
    /// Slow ticks left until RDY_FOR_WAKEUP asserts (0 once asserted).
    pub(crate) fn ticks_until_rdy(&self) -> u64 {
        self.rdy_ready_at().saturating_sub(self.0.slow_ticks)
    }
    /// Slow tick of the last sleep entry (MIN_SLP_VAL origin).
    pub(crate) fn sleep_entry_slow(&self) -> u64 {
        self.2
    }
    /// Synchronous RTC FAST CRC. IDF v5.5.4 esp_rom/esp32/include/esp32/rom/rtc.h:172-181
    /// defines word address and LEN+1 words. The hardware CRC parameters are undocumented:
    /// use CRC-32/ISO-HDLC as a deterministic approximation, not a silicon-verified result.
    #[inline(never)] // Keep the CRC loop out of the bus store/MMIO dispatcher.
    pub(crate) fn memory_crc(&mut self, memory: &[u8]) {
        let conf = self.0.ram.read(0x100);
        let start = ((conf >> 9) & 0x7ff) as usize * 4;
        let len = (((conf >> 20) & 0x7ff) as usize + 1) * 4;
        let crc = if start + len <= memory.len() {
            esp_soc::wifi::fcs(&memory[start..start + len])
        } else {
            // Wrap the 11-bit word address; overflow behavior is an unverified model choice.
            let data: Vec<u8> = (0..len)
                .map(|offset| memory[(start + offset) & 0x1fff])
                .collect();
            esp_soc::wifi::fcs(&data)
        };
        self.0.ram.write(0x104, crc);
        self.0.ram.write(0x100, conf | (1 << 31));
    }
    /// RTC slow ticks left on the main timer, while asleep with it as a wake source. ESP-IDF v5.5.4
    /// hal/esp32/include/hal/rtc_cntl_ll.h:19-23 rtc_cntl_ll_set_wakeup_timer writes SLP_TIMER0/1
    /// (0x04/0x08, the high word 16 bits wide) and leaves MAIN_TIMER_ALARM_EN (0x08 bit 16) clear:
    /// soc/esp32/register/soc/rtc_cntl_reg.h:194-214. WAKEUP_ENA's RTC_TIMER_TRIG_EN, bit 3 of
    /// [21:11], is what arms it: rtc_cntl_reg.h:505-523, esp_hw_support/port/esp32/include/soc/
    /// rtc.h:584,587. SLEEP_EN is 0x18 bit 31; wake clears it, so the timer fires once.
    /// WAKEUP_ENA resets with that bit set (0b1100), so a target of 0 means none was written: a
    /// model choice, since what silicon does with an unwritten target is not measured.
    pub(crate) fn sleep_ticks_left(&self) -> Option<u64> {
        if self.0.ram.read(0x34) & (1 << (11 + 3)) == 0 || self.0.ram.read(0x18) & (1 << 31) == 0 { return None; }
        let target = u64::from(self.0.ram.read(0x08) & 0xffff) << 32 | u64::from(self.0.ram.read(0x04));
        (target != 0).then(|| target.saturating_sub(self.0.slow_ticks))
    }
    fn off(off: u32) -> u32 {
        match off {
            0x34 => 0x38,
            0x38 => 0x34, // keep WAKEUP_STATE separate from shared RESET_STATE
            0xb0..=0xbc => off + 0x10,
            _ => off,
        }
    }
}
impl Device for ClassicRtc {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x40 => self.0.ram.read(0x44),
            0x44 => self.0.ram.read(0x44) & self.0.ram.read(0x3c),
            // ULP hook: LOW_POWER_ST at +0xc0. RDY_FOR_WAKEUP bit 19
            // (rtc_cntl_reg.h:1817-1822, R/0 default 0: "1 if RTC controller
            // is ready to execute WAKE instruction, 0 otherwise") is
            // windowed here, the single compose point both the HP MMIO read
            // and the ULP RD_REG path share: 0 while the chip runs normally
            // and for MIN_SLP_VAL slow ticks after sleep entry, 1 once the
            // window from the STATE0.SLEEP_EN rising edge (recorded in
            // write() into field .2) has elapsed. Sourced semantics:
            // ulp_instruction_set.rst:1149 "If WAKE instruction is executed
            // while RTC_CNTL_RDY_FOR_WAKEUP is zero, it has no effect" and
            // ulp.c:88-89 (MIN_SLP_VAL = "time until wakeup is allowed");
            // adc.S's wake_up path reads exactly this bit to decide whether
            // to WAKE or exit-and-retry-next-period. Bit 27
            // MAIN_STATE_IN_IDLE is not named in the classic header (only
            // via the DIAG0 lump at the same address) but is defined for
            // classic ESP32 in the TRM LOW_POWER_ST table and read by name
            // in IDF's ulp_instruction_set WAKE example (READ_RTC_REG ...,
            // 27, 1): 1 = main state machine idle (chip running normally),
            // 0 = in sleep modes. Composed here from STATE0.SLEEP_EN
            // (ram 0x18 bit 31), the sleep-request bit sleep.rs acts on
            // and wake() clears, so it tracks the modelled sleep state.
            0xc0 => {
                let rdy = self.0.ram.read(0x18) & (1 << 31) != 0 && self.ticks_until_rdy() == 0;
                let v = (self.0.read(off) & !(1 << 19)) | (u32::from(rdy) << 19);
                if self.0.ram.read(0x18) & (1 << 31) == 0 { v | (1 << 27) } else { v & !(1 << 27) }
            }
            _ => self.0.read(Self::off(off)),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if off == 0x48 {
            self.0.ram.write(0x44, self.0.ram.read(0x44) & !v);
            if v & 1 != 0 { self.1.set(false); } // SLP_WAKEUP raw retired (see light_woke)
        } else if off == 0x38 {
            // WAKEUP_CAUSE[10:0] is read-only; EXT0 wake sets it in the bus.
            self.0.ram.write(0x34, (v & (0xfff << 11)) | (self.0.ram.read(0x34) & 0x7ff));
        } else if off == 0x100 {
            // IDF v5.5.4 register/soc/rtc_cntl_reg.h:2017-2039: START bit 8,
            // FINISH bit 31, result +0x104. Completion is produced by the bus on START;
            // clearing START clears FINISH. Guest writes cannot forge completion/results.
            self.0.ram.write(off, v & !(1 << 31));
        } else if off == 0x104 {
            // CRC result is read-only.
        } else {
            // Sleep-entry edge for the RDY_FOR_WAKEUP window (read() 0xc0):
            // STATE0 (guest 0x18, remap identity) SLEEP_EN bit 31 rising.
            // HP MMIO and ULP WR_REG both land here; wake() clears the bit
            // in ram directly, so the next entry re-records.
            if off == 0x18 && v & (1 << 31) != 0 && self.0.ram.read(0x18) & (1 << 31) == 0 {
                self.2 = self.0.slow_ticks;
            }
            // The mask states the 4 KiB block range S3/C3/C6 callers already prove, so the shared
            // RtcCntl::write keeps main's code (no extra index masking).
            self.0.write(Self::off(off) & 0xfff, v);
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        (self.0.ram.read(0x44) & self.0.ram.read(0x3c) != 0) as u64
    }
    fn clock(&self) -> Option<ClockDomain> {
        Device::clock(&self.0)
    }
    fn tick(&mut self, ticks: u64) {
        // WDTCONFIG0.WDT_PAUSE_IN_SLP (bit 7; IDF v5.5.5 soc/esp32/register/soc/rtc_cntl_reg.h:1694, v4.4.8
        // soc/esp32/include/soc/rtc_cntl_reg.h:1711) holds the RTC watchdog in deep sleep (EX276).
        if self.0.deep_sleep && self.0.ram.read(0x8c) & (1 << 7) != 0 { self.0.slow_ticks += ticks; return; }
        Device::tick(&mut self.0, ticks);
    }
}

// ESP-IDF v5.5.4 register/soc/syscon_reg.h:273-274: SYSCON_DATE_REG resets to 0x16042000. Bit 31 is
// ECO3's third revision bit, which hal/esp32/efuse_hal.c:20 combines with the two eFuse ones below.
const SYSCON_DATE_ECO3: u32 = 0x1604_2000 | 1 << 31;

// Classic ESP32 eFuse controller with physical bit storage, programming
// by WDATA + PGM_CMD, 3/4 and REPEAT coding for BLK1..3, and WR_DIS/RD_DIS
// protection. Register map and field protection bits: IDF v5.5.4
// components/soc/esp32/register/soc/efuse_reg.h (RDATA/WDATA bases, CMD at
// 0x104 with PGM_CMD bit 1 / READ_CMD bit 0, DEC_STATUS at 0x11c) and
// components/efuse/esp32/esp_efuse_table.csv (per-field wr_dis/rd_dis,
// mirrored in espefuse's esp32.yaml). Burns complete synchronously, but
// CMD reads back the written command once before clearing (the busy
// window the ROM's anti-fault efuse-reload check polls for). The CONF
// op_code word is stored but not gated on: IDF always sets it
// (efuse_ll_set_conf_*_op_code), and gating it would only fake failures
// for drivers that burn without it (documented scope cut).
pub struct ClassicEfuse {
    /// Misc registers (CLK, CONF, STATUS, interrupts, DAC, DATE).
    pub ram: RegRam,
    /// Physical eFuse bits per block (BLK0 uses words 0..7, only 0..6 read).
    phys: [[u32; 8]; 4],
    /// Pending programming words (WDATA registers).
    wdata: [[u32; 8]; 4],
    /// Last CMD write, readable once (the busy bit the ROM's anti-fault
    /// reload check requires to read nonzero immediately after a write,
    /// esp32_rev300_rom.elf _reload_efuses_and_check at 0x4000fca2).
    cmd: u32,
}
const BLK_RDATA: [u32; 4] = [0x00, 0x38, 0x58, 0x78];
const BLK_WDATA: [u32; 4] = [0x1c, 0x98, 0xb8, 0xd8];
const BLK_WORDS: [usize; 4] = [7, 8, 8, 8];
/// (word, pos, len, wr_dis bit) for BLK0 fields that carry write
/// protection; bits whose wr_dis bit is set in the physical WR_DIS word
/// cannot be burned again (espefuse esp32.yaml / IDF esp_efuse_table.csv).
const BLK0_FIELDS: [(usize, u32, u32, u32); 26] = [
    (0, 0, 16, 1), (0, 16, 4, 0), (0, 20, 7, 2), (0, 27, 1, 2),
    (1, 0, 32, 3), (2, 16, 8, 3),
    (3, 0, 1, 3), (3, 1, 1, 3), (3, 3, 1, 3), (3, 14, 1, 10),
    (4, 0, 8, 4), (4, 8, 5, 4),
    (4, 14, 1, 5), (4, 15, 1, 5), (4, 16, 1, 5),
    (5, 0, 5, 6), (5, 5, 5, 6), (5, 10, 5, 6), (5, 15, 5, 6), (5, 22, 2, 3), (5, 28, 4, 10),
    (6, 0, 2, 10), (6, 2, 1, 15), (6, 4, 1, 12), (6, 5, 1, 13), (6, 10, 1, 10),
];
impl ClassicEfuse {
    pub(crate) fn new(mac: [u8; 6]) -> Self {
        let mut e = ClassicEfuse { ram: RegRam::new(), phys: [[0; 8]; 4], wdata: [[0; 8]; 4], cmd: 0 };
        e.phys[0][1] = u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
        let mut crc = 0u8;
        for byte in mac {
            crc ^= byte;
            for _ in 0..8 { crc = (crc >> 1) ^ if crc & 1 != 0 { 0x8c } else { 0 }; }
        }
        e.phys[0][2] = (crc as u32) << 16 | (mac[0] as u32) << 8 | mac[1] as u32;
        e.phys[0][3] = 1 << 15; // ECO1+
        // IDF v5.5.4 register/soc/efuse_reg.h:221,251: CHIP_VER_REV2 in EFUSE_BLK0_RDATA5_REG. With
        // CHIP_VER_REV1 above (efuse_reg.h:88,156) and SYSCON_DATE bit 31: v3.0, the ECO3 the ROM is for.
        e.phys[0][5] = 1 << 20;
        // IDF v5.5.4 register/soc/efuse_reg.h:169,177-183: EFUSE_BLK0_RDATA4_REG EFUSE_RD_ADC_VREF
        // [12:8]. 0x10 is nominal 1100 mV Vref, sign-magnitude negative zero.
        e.phys[0][4] = 0x10 << 8;
        e
    }

    /// Raw CODING_SCHEME bits (BLK0 RDATA6 [1:0]); 3 is NONE-recovery.
    pub fn coding_scheme(&self) -> u32 { self.phys[0][6] & 3 }
    fn scheme(&self) -> u32 {
        match self.coding_scheme() { 3 => 0, s => s }
    }
    /// FLASH_CRYPT_CNT parity: odd popcount means flash is encrypted
    /// (IDF v5.5.4 hal/esp32/include/hal/efuse_ll.h
    /// efuse_ll_get_flash_crypt_cnt + bootloader_support flash_encrypt.c).
    pub fn flash_encryption_enabled(&self) -> bool {
        ((self.phys[0][0] >> 20) & 0x7f).count_ones() % 2 == 1
    }
    pub fn flash_crypt_config(&self) -> u32 { (self.phys[0][5] >> 28) & 0xf }
    pub fn secure_boot_v1_enabled(&self) -> bool { self.phys[0][6] & (1 << 4) != 0 }
    pub fn secure_boot_v2_enabled(&self) -> bool { self.phys[0][6] & (1 << 5) != 0 }

    /// Decoded logical block bytes, bypassing RD_DIS masking (the
    /// hardware engines read the key this way even when software reads
    /// are protected).
    pub fn decoded_block(&self, blk: usize) -> Vec<u8> {
        let mut physical = [0u8; 32];
        for (i, w) in self.phys[blk].iter().enumerate() {
            physical[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        match (blk, self.scheme()) {
            (0, _) => physical[..28].to_vec(),
            (_, 1) => esp_periph::coding34_decode(&physical).0.to_vec(),
            (_, 2) => esp_periph::coding_repeat_decode(&physical).0.to_vec(),
            _ => physical.to_vec(),
        }
    }
    /// Hardware AES key for a key block (BLK1 flash encryption, BLK2
    /// secure boot): decoded storage, byte-reversed, 192-bit extended.
    pub fn hardware_key(&self, blk: usize) -> [u8; 32] {
        esp_periph::hardware_key(&self.decoded_block(blk), self.scheme())
    }
    fn dec_warnings(&self) -> u32 {
        let mut out = 0;
        for blk in 1..4 {
            let mut physical = [0u8; 32];
            for (i, w) in self.phys[blk].iter().enumerate() {
                physical[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            let ok = match self.scheme() {
                1 => esp_periph::coding34_decode(&physical).1,
                2 => esp_periph::coding_repeat_decode(&physical).1,
                _ => true,
            };
            if !ok {
                out |= 1 << (4 * (blk - 1)); // ESP_EFUSE_BLOCK_ERROR_BITS nibble (efuse_ll.h)
            }
        }
        out
    }
    fn blk0_protected_mask(&self) -> [u32; 8] {
        let wr_dis = self.phys[0][0] & 0xffff;
        let mut mask = [0u32; 8];
        for &(word, pos, len, bit) in &BLK0_FIELDS {
            if wr_dis & (1 << bit) == 0 {
                continue;
            }
            for b in pos..pos + len {
                let abs = word * 32 + b as usize;
                mask[abs / 32] |= 1 << (abs % 32);
            }
        }
        mask
    }
    fn burn(&mut self) {
        // BLK0 with per-field protection, then BLK1..3 block protection
        // (WR_DIS bits 7, 8, 9 — espefuse BLOCKS table).
        let prot = self.blk0_protected_mask();
        for w in 0..8 {
            self.phys[0][w] |= self.wdata[0][w] & !prot[w];
        }
        for blk in 1..4 {
            if self.phys[0][0] & (1 << (6 + blk)) != 0 {
                continue;
            }
            for w in 0..8 {
                self.phys[blk][w] |= self.wdata[blk][w];
            }
        }
        self.ram.write(0x108, self.ram.read(0x108) | 2); // PGM_DONE_INT_RAW
    }
    fn read_rdata(&self, blk: usize, w: usize) -> u32 {
        let rd_dis = (self.phys[0][0] >> 16) & 0xf;
        if blk == 0 {
            let mut v = self.phys[0][w];
            if rd_dis & (1 << 3) != 0 {
                // RD_DIS bit 3 hides FLASH_CRYPT_CONFIG, CODING_SCHEME,
                // KEY_STATUS and BLK3_PART_RESERVE from software.
                match w {
                    3 => v &= !(1 << 14),
                    5 => v &= !(0xf << 28),
                    6 => v &= !(0x3 | (1 << 10)),
                    _ => {}
                }
            }
            return v;
        }
        if rd_dis & (1 << (blk - 1)) != 0 {
            return 0;
        }
        match self.scheme() {
            1 => {
                if w >= 6 {
                    return 0;
                }
                let logical = self.decoded_block(blk);
                u32::from_le_bytes(logical[w * 4..w * 4 + 4].try_into().unwrap())
            }
            2 => {
                if w >= 4 {
                    return 0;
                }
                let logical = self.decoded_block(blk);
                u32::from_le_bytes(logical[w * 4..w * 4 + 4].try_into().unwrap())
            }
            _ => self.phys[blk][w],
        }
    }
    /// Load one word of a register dump (`--efuse-regs`): RDATA words are
    /// physical eFuse bits (a raw register dump, as on the S3 path), WDATA
    /// words are pending programming data, anything else is misc storage.
    pub fn load_dump_word(&mut self, off: u32, v: u32) {
        for blk in 0..4 {
            if (BLK_RDATA[blk]..BLK_RDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off) {
                self.phys[blk][((off - BLK_RDATA[blk]) / 4) as usize] = v;
                return;
            }
            if (BLK_WDATA[blk]..BLK_WDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off) {
                self.wdata[blk][((off - BLK_WDATA[blk]) / 4) as usize] = v;
                return;
            }
        }
        self.ram.write(off, v);
    }
}
/// The DPORT secure-boot engine (DPORT + 0x4000, undocumented in IDF
/// headers; register behaviour recovered from the mask ROM's
/// ets_secure_boot_* functions in esp32_rev300_rom.elf): IV registers
/// 0x000..0x07f, 128-byte data window 0x080..0x0ff, abstract (digest)
/// 0x100..0x13f, expected digest 0x140..0x17f, result word 0x180, and
/// trigger/status words 0x1c0 (start), 0x1c4 (hash), 0x1c8 (obtain),
/// 0x1cc (check), 0x1d0 (finish), 0x1d4 (busy, always 0 here —
/// synchronous). The key comes from eFuse BLK2 (synced by
/// `Peripherals::pre_access`); the digest algorithm is the documented
/// hardware one (see esp_periph::sbv1_feed). START generates a fresh IV
/// into both the IV and data windows from the model's RNG stream.
pub struct SecureBootEngine {
    key: [u8; 32],
    v1_enabled: bool,
    iv: [u8; 128],
    data: [u8; 128],
    abstract_: [u8; 64],
    expected: [u8; 64],
    result: u32,
    sha: Option<esp_periph::Sha512>,
    rng: u64,
}
impl Default for SecureBootEngine {
    fn default() -> Self {
        Self { key: [0; 32], v1_enabled: false, iv: [0; 128], data: [0; 128], abstract_: [0; 64],
               expected: [0; 64], result: 0, sha: None, rng: 0x9e37_79b9_7f4a_7c15 }
    }
}
impl SecureBootEngine {
    pub fn new() -> Self {
        Self { key: [0; 32], v1_enabled: false, iv: [0; 128], data: [0; 128], abstract_: [0; 64],
               expected: [0; 64], result: 0, sha: None, rng: 0x9e37_79b9_7f4a_7c15 }
    }
    pub fn set_key(&mut self, key: [u8; 32], v1_enabled: bool) {
        self.key = key;
        self.v1_enabled = v1_enabled;
    }
    fn start(&mut self) {
        self.sha = Some(esp_periph::Sha512::new());
        self.result = 0;
        for b in self.iv.iter_mut() {
            // xorshift64 star, same shape as the WDEV RNG model
            let mut x = self.rng;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.rng = x;
            *b = (x >> 32) as u8;
        }
        // hash(NULL) after START feeds the data window: it must hold the
        // same IV that rd_iv reads back from the IV registers.
        self.data = self.iv;
    }
    fn hash(&mut self) {
        let sha = self.sha.get_or_insert_with(esp_periph::Sha512::new);
        for chunk in self.data.as_chunks::<32>().0 {
            esp_periph::sbv1_feed(sha, &self.key, chunk);
        }
    }
    fn obtain(&mut self) {
        // A CHECK may already have finalized the abstract; OBTAIN after
        // it must not overwrite it with an empty-stream digest.
        if self.sha.is_none() {
            return;
        }
        let sha = self.sha.take().unwrap_or_default();
        let digest = sha.finish();
        for (i, w) in digest.as_chunks::<4>().0.iter().enumerate() {
            let mut x = *w;
            x.reverse();
            self.abstract_[i * 4..i * 4 + 4].copy_from_slice(&x);
        }
    }
}
impl Device for SecureBootEngine {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x000..=0x07c => u32::from_le_bytes(self.iv[off as usize..off as usize + 4].try_into().unwrap()),
            0x080..=0x0fc => u32::from_le_bytes(self.data[off as usize - 0x80..off as usize - 0x80 + 4].try_into().unwrap()),
            0x100..=0x13c => {
                if self.v1_enabled {
                    0 // digest is not software-readable once ABS_DONE_0 is burned
                } else {
                    u32::from_le_bytes(self.abstract_[off as usize - 0x100..off as usize - 0x100 + 4].try_into().unwrap())
                }
            }
            0x140..=0x17c => u32::from_le_bytes(self.expected[off as usize - 0x140..off as usize - 0x140 + 4].try_into().unwrap()),
            0x180 => self.result,
            0x1d4 => 0,
            _ => 0,
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x000..=0x07c => self.iv[off as usize..off as usize + 4].copy_from_slice(&v.to_le_bytes()),
            0x080..=0x0fc => self.data[off as usize - 0x80..off as usize - 0x80 + 4].copy_from_slice(&v.to_le_bytes()),
            0x140..=0x17c => self.expected[off as usize - 0x140..off as usize - 0x140 + 4].copy_from_slice(&v.to_le_bytes()),
            0x1c0 if v & 1 != 0 => self.start(),
            0x1c4 if v & 1 != 0 => self.hash(),
            0x1c8 if v & 1 != 0 => self.obtain(),
            0x1cc if v & 1 != 0 => {
                // CHECK finalizes the running SHA itself (the ROM's
                // new-unpack path checks without a prior OBTAIN);
                // OBTAIN only materializes the same value for reading.
                if let Some(sha) = self.sha.take() {
                    let digest = sha.finish();
                    for (i, w) in digest.as_chunks::<4>().0.iter().enumerate() {
                        let mut x = *w;
                        x.reverse();
                        self.abstract_[i * 4..i * 4 + 4].copy_from_slice(&x);
                    }
                }
                // The ROM's check_cond branches to the fail print on any
                // nonzero result (esp32_rev300_rom.elf 0x4000f8be):
                // hardware CHECK returns 0 on a match.
                self.result = u32::from(self.abstract_ != self.expected);
            }
            0x1d0 if v & 1 != 0 => self.sha = None,
            _ => {}
        }
        WriteEffect::NONE
    }
}

/// The SPI flash-encryption peripheral at 0x3FF5B000 (IDF v5.5.4
/// soc/esp32/include/soc/flash_encryption_reg.h): 8-word data buffer at
/// 0x00, START at 0x20, ADDRESS at 0x24, DONE at 0x28 (bit 0). On START
/// it replaces the buffer with its flash encryption (inverted AES with
/// the tweaked BLK1 key) at ADDRESS — the transform the ROM's
/// SPI_Prepare_Encrypt_Data / SPI_Encrypt_Write sequence drives, and
/// what `bootloader_flash_write(..., write_encrypted=true)` uses for
/// the first-boot in-place encryption. Only the encrypt direction is
/// modelled: encrypted reads go through the MMU cache path, not this
/// peripheral (documented scope cut).
#[derive(Default)]
pub struct SpiEncrypt {
    key: [u8; 32],
    crypt_config: u32,
    buf: [u32; 8],
    addr: u32,
    done: bool,
}
impl SpiEncrypt {
    pub fn new() -> Self {
        Self { key: [0; 32], crypt_config: 0, buf: [0; 8], addr: 0, done: false }
    }
    pub fn set_key(&mut self, key: [u8; 32], crypt_config: u32) {
        self.key = key;
        self.crypt_config = crypt_config;
    }
    /// The prepared (encrypted) block and its flash address, once START
    /// has run: (address, buffer words).
    pub fn prepared(&self) -> Option<(u32, [u32; 8])> {
        self.done.then_some((self.addr & !31, self.buf))
    }
}
impl Device for SpiEncrypt {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00..=0x1c => self.buf[(off / 4) as usize],
            0x24 => self.addr,
            0x28 => self.done as u32,
            _ => 0,
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x00..=0x1c => self.buf[(off / 4) as usize] = v,
            0x24 => self.addr = v,
            0x20 if v & 1 != 0 => {
                let mut plain = [0u8; 32];
                for (i, w) in self.buf.iter().enumerate() {
                    plain[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
                }
                let cipher = esp_periph::flash_encrypt_block(&self.key, self.addr & !31, self.crypt_config, &plain);
                for (i, w) in self.buf.iter_mut().enumerate() {
                    *w = u32::from_le_bytes(cipher[i * 4..i * 4 + 4].try_into().unwrap());
                }
                self.done = true;
            }
            _ => {}
        }
        WriteEffect::NONE
    }
}

impl Device for ClassicEfuse {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x104 => std::mem::take(&mut self.cmd), // CMD: busy once, then idle
            0x11c => self.dec_warnings(),
            0x10c => self.ram.read(0x108) & self.ram.read(0x110), // INT_ST = RAW & ENA
            _ => {
                for blk in 0..4 {
                    if (BLK_RDATA[blk]..BLK_RDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off) {
                        return self.read_rdata(blk, ((off - BLK_RDATA[blk]) / 4) as usize);
                    }
                    if (BLK_WDATA[blk]..BLK_WDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off) {
                        return self.wdata[blk][((off - BLK_WDATA[blk]) / 4) as usize];
                    }
                }
                self.ram.read(off)
            }
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x104 => {
                self.cmd = v & 3;
                if v & 2 != 0 {
                    self.burn();
                }
                if v & 1 != 0 {
                    self.ram.write(0x108, self.ram.read(0x108) | 1); // READ_DONE_INT_RAW
                }
            }
            0x114 => self.ram.write(0x108, self.ram.read(0x108) & !v), // INT_CLR
            _ => {
                let mut handled = false;
                for blk in 0..4 {
                    if (BLK_WDATA[blk]..BLK_WDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off) {
                        self.wdata[blk][((off - BLK_WDATA[blk]) / 4) as usize] = v;
                        handled = true;
                    }
                }
                if !handled && !(0..4).any(|blk| (BLK_RDATA[blk]..BLK_RDATA[blk] + 4 * BLK_WORDS[blk] as u32).contains(&off)) {
                    self.ram.write(off, v);
                }
            }
        }
        WriteEffect::NONE
    }
}

/// The SDIO slave link controller (SLC, 0x3ff58000).
/// `ets_download_boot` runs `slc_init_attach` before it listens on the UART, and that routine writes
/// SLC_SLC0_TXLINK_STOP (bit 28) to SLC_0TX_LINK_REG (+0x40) and then spins until SLC_SLC0_TXLINK_PARK (bit 31,
/// read-only) reads 1, i.e. until the link has stopped and parked. IDF v5.5.4 soc/esp32/include/soc/slc_reg.h:
/// the four link registers are +0x3c SLC_0RX_LINK, +0x40 SLC_0TX_LINK, +0x44 SLC_1RX_LINK, +0x48 SLC_1TX_LINK, each
/// with RESTART (30), START (29) and STOP (28) as strobes, an address in [19:0] and PARK at bit 31.
/// Naming (IDF v5.5.4 hal/esp32/include/hal/sdio_slave_ll.h: "tx_* regs for host->slave transfers
/// while rx_* regs for slave->host transfers"): the RX link SENDS guest->host (`send_start` writes
/// slc0_rx_link, completion is RX_DONE/RX_EOF) and the TX link RECEIVES host->guest (`recv_start`
/// writes slc0_tx_link, completion is TX_DONE/TX_SUC_EOF). Link state is modelled (START/RESTART
/// unpark, STOP/CONF0 resets re-park, INTVEC_TOHOST (+0x4c) latches FRHOST, TOKEN0/1 counts follow
/// WR/INC/INC_MORE, LEN_CONF/LENGTH at +0xe4/+0xe8 track the SLC0 sent length). Descriptor DMA
/// walks guest DRAM in `SocBus::slc_step` (bus hook): a started link's owned descriptors are
/// walked bounded (<=256 descs/step/link, <=16 KiB/packet, `dma_range` bounds, owner bit 31),
/// send payloads land in `host_out` (`take_host_packets`) with RX_DONE/RX_EOF, and host-injected
/// packets (`slave_host_push`) fill receive descriptors with TX_DONE/TX_SUC_EOF and length/EOF
/// writeback. Descriptor word0 (sdio_slave_ll.h `sdio_slave_ll_desc_t`, classic): size[11:0],
/// length[23:12], offset[28:24] (sw), sosf[29], eof[30], owner[31]; buf/next are full DRAM
/// addresses. The link address is the low 20 bits (`(uint32_t)desc` into the 20-bit addr field),
/// reconstructed here as 0x3ff0_0000|addr, the same DMA window the classic SPI out/in links use
/// (spi_ll.h `spi_dma_ll_tx_start`: addr & 0xFFFFF). Send owner writeback follows CONF0
/// SLC0_RX_AUTO_WRBACK bit 6 / SLC1 bit 22 (slc_reg.h), as `sdio_slave_ll_init` sets it.
/// Peer SDIO host model (below, `sdio_cmd5/52/53`): the card side of the bus the classic SLC
/// answers on, at the same packet-queue seam — CMD5 negotiation, CMD3/CMD7 addressing, CMD52
/// direct access to the CCCR (function 0) and the SLCHOST registers (function 1, addresses
/// < 0x400), and CMD53 data phases whose bytes are exactly the `host_out`/`host_in` queue
/// packets (no invented FIFO). HINF (0x3ff4b000) and SLCHOST (0x3ff55000) are mounted as
/// aliases of this device (delta +0x1000/+0x2000 into `read`/`write`), so guest MMIO and host
/// CMD52 access share one storage, as on silicon. SLCHOST status bits cover TOHOST, token
/// edges, RX_SOF/EOF/START, TX_START, RX_UDF, TX_OVF, RX_NEW_PACKET and RX_PF_VALID; the
/// SLC0 prefetch peek (PF_VALID in TOKEN_RDATA, PF_DATA) mirrors the sending queue state
/// without consuming it (CMD53/`fifo_pull` is the consuming path). Everything else in the
/// block is shared storage. Deferred, named: PF_EOF nibble encoding and SLC1 PF (no ll or
/// driver use in IDF v5.5.4 sources either), RD_RETRY latch trigger, APBWIN triggered
/// window, the hardware-generated CIS prefix (CIS addresses 0-35; the guest CIS_CONF
/// words serving addresses 36-67 are implemented, `cccr_read`), function-2 FIFO data
/// (the protocol FIFO is function 1), and infinite CMD53 block transfers (block count 0).
/// The 2026-12-15 re-hunt for the RD_RETRY/APBWIN triggers came up empty everywhere:
/// ESP32 TRM v5.9 ch.26 (Register Summary §26.4/§26.6) catalogues neither the APBWIN
/// registers (SLCHOST +0x100..+0x108) nor any RD_RETRY bit, C6/C61 TRMs likewise omit
/// both, IDF v6.1's classic sdio_slc_struct.h still carries bare field names,
/// v5.5.4's C6 struct descriptions for the retry bits (slc0_wr_retry_mask_en,
/// slc0_host_rd_ack_int_raw, slc0_wr_retry_done_int_raw) read "reserved", and no
/// ll/driver/host code (IDF v5.5.4 sdio_slave_ll.h/sdio_slave.c, esp-hosted) names a
/// latch condition, threshold unit or APBWIN address base — so both stay storage-only
/// rather than invented (see `host_word` and the pinned-deferred tests).
/// All other SLC registers are plain storage. IDF v5.5.4 soc/esp32/register/soc/sdio_slc_reg.h:
/// CONF0 +0x0 (SLC0 TX/RX_RST bits 0/1 :192-203, SLC1 bits 16/17 :96-107), INT_RAW/ST/ENA/CLR
/// +0x4..+0x20 (:205,369,533,697), links +0x3c..+0x48 (:1577-1679), INTVEC_TOHOST +0x4c
/// (:1711-1723), TOKEN0/1 +0x50..+0x5c (:1725-1851); interrupts.h: ETS_SLC0/1 sources 10/11.
/// ETS_SLC0_INTR_SOURCE = 10, ETS_SLC1_INTR_SOURCE = 11 (interrupts.h enum order).
/// The I/O card's bus state (SDIO Simplified Specification §6.14): `Inactive` answers only
/// CMD5 (and the pre-init IO-reset CMD52 of IDF's slave protocol example); `Command` is where
/// CMD52/CMD53 live.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum ClassicCardState { #[default] Inactive, Init, Standby, Command }

/// A CMD53 data phase in progress (`sdio_cmd53`): direction, function window, up to `left`
/// requested bytes, and `packet` = bytes left in this phase's function-1 FIFO packet window
/// (0x1F800 - address, esp_sdio_slave_protocol.rst "FIFO").
#[derive(Clone, Copy, Debug)]
struct ClassicXfer { write: bool, func: u8, addr: u32, incr: bool, left: u32, packet: u32 }

pub struct ClassicSlc {
    ram: RegRam,
    running: [bool; 4],
    int_raw: [u32; 2],
    token: [u32; 4],
    /// Current descriptor per link (full DRAM address); recv links fall back to `last`'s next.
    cur: [u32; 4],
    last: [u32; 4],
    kick: [bool; 4],
    /// SLC0 sent-length accumulator (LEN_CONF +0xe4 / LENGTH +0xe8, 20 bits).
    len: u32,
    host_out: Vec<Vec<u8>>, // guest->host packets completed by send (RX) links
    host_in: Vec<Vec<u8>>,  // host->guest packets awaiting receive (TX) link descriptors
    // Peer-host / HINF / SLCHOST state (see `sdio_cmd5` etc. and the struct doc). HINF storage
    // resets: CFG_DATA0 0x2222_6666 (sdio_hinf_reg.h:12-23), CFG_DATA1 SDIO_VER 0x111<<16 |
    // SDIO_CD_ENABLE | SDIO_ENABLE (sdio_hinf_reg.h:38-43,92-97,116-121), CFG_DATA7 IOREADY0.
    cfg_data0: u32,
    cfg_data1: u32,
    hinf_ram: RegRam,
    host_ram: RegRam,
    host_raw: [u32; 2],
    host_ena: [u32; 2],
    card_state: ClassicCardState,
    rca: u16,
    ioe: u8,
    ien: u8,
    bus_ctrl: u8,
    ehs: bool,
    blksz: [u16; 3],
    xfer: Option<ClassicXfer>,
    /// Bytes already taken from the oldest `host_out` packet by CMD53 reads (packet seam cursor).
    fifo_rd_off: usize,
    /// A CMD53 write packet being assembled; queued to `host_in` whole when its packet window
    /// (0x1F800 - start address) fills.
    fifo_wr: Vec<u8>,
    fifo_wr_cap: u32,
}
const SRC_SLC0: usize = 10;
const SRC_SLC1: usize = 11;
impl ClassicSlc {
    const LINKS: [u32; 4] = [0x3c, 0x40, 0x44, 0x48];
    const STROBES: u32 = 0b111 << 28;
    const PARK: u32 = 1 << 31;
    const DMA_BASE: u32 = 0x3ff0_0000;
    const DESC_OWNER: u32 = 1 << 31;
    const DESC_EOF: u32 = 1 << 30;
    const MAX_DESCS: usize = 256;
    const MAX_FRAME: usize = 16_384;
    const QUEUE_CAP: usize = 64;
    // INT_RAW bits (sdio_slc_reg.h SLC0INT_RAW): TX_DONE 14, TX_SUC_EOF 15, RX_DONE 16,
    // RX_EOF 17, TX_DSCR_ERR 19, RX_DSCR_ERR 20.
    const INT_TX_DONE: u32 = 1 << 14;
    const INT_TX_SUC_EOF: u32 = 1 << 15;
    const INT_RX_DONE: u32 = 1 << 16;
    const INT_RX_EOF: u32 = 1 << 17;
    const INT_TX_DSCR_ERR: u32 = 1 << 19;
    const INT_RX_DSCR_ERR: u32 = 1 << 20;
    const SDIO_IO_FUNCTIONS: u32 = 2;
    const SDIO_IO_OCR: u32 = 0x00ff_8000;
    const SDIO_CARD_CAP: u8 = 0x17;
    const SDIO_FIFO_START: u32 = 0x400;
    const SDIO_FIFO_END: u32 = 0x1_f800;
    const SDIO_CIS_ADDR: u32 = 0x1000;
    // R5 flags (SDIO spec §5.2.1 Table 5-1, as in esp-periph/src/sdio.rs).
    const R5_CMD: u32 = 0x10 << 8;
    const R5_TRN: u32 = 0x20 << 8;
    const R5_FUNCTION: u32 = 0x02 << 8;
    const R5_RANGE: u32 = 0x01 << 8;
    // HINF_CFG_DATA1 bits the hardware drives (sdio_hinf_reg.h): HIGHSPEED_MODE 3, IOENABLE2 7,
    // CD_DISABLE 8, FUNC1_EPS 9, EMP 10 (no memory), IOENABLE1 11, FUNC2_EPS 28.
    const HINF_CFG1_RO: u32 = (1 << 3) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 28);
    // SLCHOST interrupt bits (sdio_slc_host_reg.h SLC0HOST_INT_RAW): RX_SOF 12, RX_EOF 13,
    // RX_START 14, TX_START 15, RX_UDF 16, TX_OVF 17, RX_NEW_PACKET 23; token edges at
    // TOKENx_1TO0 bits 8/9 and TOKENx_0TO1 bits 10/11 (sdio_slc_host_struct.h slc0_int_raw).
    const HINT_RX_SOF: u32 = 1 << 12;
    const HINT_RX_EOF: u32 = 1 << 13;
    const HINT_RX_START: u32 = 1 << 14;
    const HINT_TX_START: u32 = 1 << 15;
    const HINT_RX_UDF: u32 = 1 << 16;
    const HINT_TX_OVF: u32 = 1 << 17;
    const HINT_RX_NEW_PACKET: u32 = 1 << 23;
    // RX_PF_VALID (sdio_slc_host_reg.h:152-157 SLC0, :310-315 SLC1) and RD_RETRY
    // (:116-121 SLC0, :274-279 SLC1) interrupt bits; only RX_PF_VALID is latched (send
    // completion), RD_RETRY's trigger is unsourced (see `host_word`).
    const HINT_RX_PF_VALID: u32 = 1 << 18;
    // RD_RETRY interrupt bit (sdio_slc_host_reg.h:116-121 SLC0, :274-279 SLC1): layout,
    // INT_CLR (:1382-1387) and INT_ENA (:1698-1703) are sourced and already work through
    // the generic host_raw path, but nothing latches it — the retry trigger/count
    // interaction is unsourced (see the item-2 test), so it stays deferred.
    #[cfg(test)]
    const HINT_RD_RETRY: u32 = 1 << 24;
    fn new() -> Self {
        let mut hinf_ram = RegRam::new();
        hinf_ram.write(0x1c, 1 << 17); // CFG_DATA7 SDIO_IOREADY0 resets to 1 (sdio_hinf_reg.h:124-129)
        // CIS_CONF0..7 (HINF +0x20..+0x3c) reset to all-ones (sdio_hinf_reg.h:149-155
        // CONF0, :205-211 CONF7): sourced guest storage, served to the host at CIS
        // addresses 36-67 (see `cccr_read`).
        for off in (0x20..0x40).step_by(4) { hinf_ram.write(off, u32::MAX); }
        Self {
            ram: RegRam::new(), running: [false; 4], int_raw: [0; 2], token: [0; 4], cur: [0; 4], last: [0; 4], kick: [false; 4], len: 0,
            host_out: Vec::new(), host_in: Vec::new(),
            cfg_data0: 0x2222_6666, cfg_data1: 0x0111_0011, hinf_ram, host_ram: RegRam::new(), host_raw: [0; 2], host_ena: [0; 2],
            card_state: ClassicCardState::Inactive, rca: 0, ioe: 0, ien: 0, bus_ctrl: 0, ehs: false, blksz: [512; 3], xfer: None,
            fifo_rd_off: 0, fifo_wr: Vec::new(), fifo_wr_cap: 0,
        }
    }
    fn link_index(&self, off: u32) -> Option<usize> { Self::LINKS.iter().position(|&l| l == off) }
    fn ena(&self, slc: usize) -> u32 { self.ram.read(if slc == 0 { 0x0c } else { 0x1c }) }
    fn irq(&self, slc: usize) -> bool { self.int_raw[slc] & self.ena(slc) != 0 }
    fn auto_wrback(&self, slc: usize) -> bool { self.ram.read(0x00) & (1 << if slc == 0 { 6 } else { 22 }) != 0 }
    /// Host seam: queue one host->guest packet for the receive (TX) links, EOF at its end.
    /// Bytes wait (bounded queue) until a started TX link offers owned descriptors.
    pub fn slave_host_push(&mut self, data: &[u8]) -> bool {
        if data.is_empty() || data.len() > Self::MAX_FRAME || self.host_in.len() >= Self::QUEUE_CAP { return false; }
        self.host_in.push(data.to_vec());
        true
    }
    /// Host seam: drain guest->host packets completed by send (RX) links, oldest first.
    pub fn take_host_packets(&mut self) -> Vec<Vec<u8>> { std::mem::take(&mut self.host_out) }
    /// Host seam (bridge): length of the oldest queued guest->host packet, if any.
    pub fn host_peek_len(&self) -> Option<usize> { self.host_out.first().map(|p| p.len()) }
    /// Host seam (bridge): pop the oldest queued guest->host packet, if any.
    pub fn take_host_packet(&mut self) -> Option<Vec<u8>> {
        if self.host_out.is_empty() { None } else { Some(self.host_out.remove(0)) }
    }
    /// Work for `SocBus::slc_step`: a kicked running link, or queued packets on a running recv link.
    pub fn dma_pending(&self) -> bool {
        (0..4).any(|i| self.kick[i] && self.running[i])
            || (!self.host_in.is_empty() && (self.running[1] || self.running[3]))
    }

    // ------------------------------------------------------------ the peer SDIO host's side
    // CMD5/3/7/52 semantics mirror the shared core (esp-periph/src/sdio.rs, SDIO Simplified
    // Specification v3.00) with classic HINF values; CMD53 follows in `sdio_cmd53` below.
    // `None` is "no response on CMD" (card disabled or wrong bus state).
    fn sdio_enabled(&self) -> bool { self.cfg_data1 & 1 != 0 }

    fn func1_pending(&self) -> bool { self.host_raw[0] & self.host_ena[0] != 0 }

    /// DAT1 low: function 1 pending with IEN1 and IENM set (spec §6.3), unless HINF masks it
    /// (SDIO_INT_MASK, sdio_hinf_reg.h:80-85).
    pub fn sdio_host_interrupt(&self) -> bool {
        self.sdio_enabled() && self.cfg_data1 & (1 << 6) == 0 && self.ien & 0x03 == 0x03 && self.func1_pending()
    }

    /// CMD5 IO_SEND_OP_COND (spec §3.2/§3.3; esp_sdio_slave_protocol.rst:60-68): arg 0 asks the
    /// OCR without starting init (R4 ready=0); arg carrying the OCR starts init -> ready=1.
    /// R4 = IORDY<<31 | #IO functions<<28 | memory-present(0)<<23 | OCR, as the shared core lays
    /// it out. Polling CMD5 in Init keeps reporting ready.
    pub fn sdio_cmd5(&mut self, arg: u32) -> Option<u32> {
        if !self.sdio_enabled() { return None; }
        match self.card_state {
            ClassicCardState::Inactive | ClassicCardState::Init => {
                if arg & Self::SDIO_IO_OCR != 0 { self.card_state = ClassicCardState::Init; }
                let ready = self.card_state == ClassicCardState::Init;
                Some((ready as u32) << 31 | Self::SDIO_IO_FUNCTIONS << 28 | Self::SDIO_IO_OCR)
            }
            _ => None,
        }
    }

    /// CMD3 SET_RELATIVE_ADDR (spec §4.3): RCA 1 on this card (shared-core precedent).
    pub fn sdio_cmd3(&mut self) -> Option<u32> {
        if !self.sdio_enabled() { return None; }
        match self.card_state {
            ClassicCardState::Init | ClassicCardState::Standby => {
                self.rca = 1;
                self.card_state = ClassicCardState::Standby;
                Some((self.rca as u32) << 16)
            }
            _ => None,
        }
    }

    /// CMD7 SELECT_CARD (R1b: bus state as found, ready-for-data bit 8).
    pub fn sdio_cmd7(&mut self, arg: u32) -> Option<u32> {
        if !self.sdio_enabled() { return None; }
        match self.card_state {
            ClassicCardState::Standby | ClassicCardState::Command => {
                if arg >> 16 == self.rca as u32 && self.rca != 0 {
                    let was = self.card_state;
                    self.card_state = ClassicCardState::Command;
                    Some((if was == ClassicCardState::Standby { 3 } else { 4 }) << 9 | 1 << 8)
                } else { self.card_state = ClassicCardState::Standby; None }
            }
            _ => None,
        }
    }

    /// CMD52 IO_RW_DIRECT (spec §5.1): [31] write, [30:28] function, [27] read-after-write,
    /// [25:9] address, [7:0] data; R5 = flags<<8 | data byte. The one CMD52 answered before
    /// Command is the protocol's step-1 IO reset (esp_sdio_slave_protocol.rst:48: write
    /// 0x06 = 0x08), so a host can reset a powered-on card before CMD5.
    pub fn sdio_cmd52(&mut self, arg: u32) -> Option<u32> {
        if !self.sdio_enabled() { return None; }
        let (write, func, raw, addr, data) = (arg >> 31 != 0, (arg >> 28 & 7) as u8, arg >> 27 & 1 != 0, arg >> 9 & 0x1_ffff, arg as u8);
        if self.card_state == ClassicCardState::Inactive && write && func == 0 && addr == 0x06 && data == 0x08 {
            self.sdio_io_reset();
            return Some(Self::R5_CMD | data as u32);
        }
        if self.card_state != ClassicCardState::Command { return None; }
        if func as u32 > Self::SDIO_IO_FUNCTIONS { return Some(Self::R5_CMD | Self::R5_FUNCTION); }
        let out = if write {
            self.sdio_io_write(func, addr, data);
            if raw { self.sdio_io_read(func, addr) } else { data }
        } else { self.sdio_io_read(func, addr) };
        Some(Self::R5_CMD | out as u32)
    }

    /// CMD53 IO_RW_EXTENDED (spec §5.3): [31] write, [30:28] function, [27] block mode,
    /// [26] incrementing address, [25:9] address, [8:0] byte or block count. Opens the phase
    /// (`sdio_cmd53_read`/`sdio_cmd53_write` move bytes); R5_TRN on success. Block mode moves
    /// count × blksz[func] bytes (byte-mode count 0 = 512 bytes; block count 0 is RANGE —
    /// infinite transfers are not modelled). Function-1 FIFO phases carry a packet window of
    /// 0x1F800 − address bytes (esp_sdio_slave_protocol.rst:168-172): reads pull from the
    /// sending queue and zero-fill past it, writes join the receiving packet and discard
    /// past the window. Which bytes cross where: exactly the `host_out` packets (guest DMA
    /// -> host, in order, packet boundaries kept) and exactly one `host_in` packet per FIFO
    /// packet (host -> guest DMA); no parallel FIFO storage beyond the open packet itself.
    pub fn sdio_cmd53(&mut self, arg: u32) -> Option<u32> {
        if !self.sdio_enabled() || self.card_state != ClassicCardState::Command { return None; }
        let (write, func, block, incr, addr, count) = (arg >> 31 != 0, (arg >> 28 & 7) as u8, arg >> 27 & 1 != 0, arg >> 26 & 1 != 0, arg >> 9 & 0x1_ffff, arg & 0x1ff);
        if func as u32 > Self::SDIO_IO_FUNCTIONS { return Some(Self::R5_CMD | Self::R5_FUNCTION); }
        self.fifo_flush(); // retry a write packet held by a full host queue
        let left = if block { count * self.blksz[func as usize] as u32 } else if count == 0 { 512 } else { count };
        if left == 0 { return Some(Self::R5_CMD | Self::R5_RANGE); }
        let packet = if func == 1 && addr >= Self::SDIO_FIFO_START { Self::SDIO_FIFO_END.saturating_sub(addr) } else { 0 };
        self.xfer = Some(ClassicXfer { write, func, addr, incr, left, packet });
        Some(Self::R5_TRN)
    }

    /// Whether a CMD53 data phase is open.
    pub fn sdio_cmd53_active(&self) -> bool { self.xfer.is_some() }

    /// Card-to-host bytes of the open CMD53 read phase; returns requested bytes filled
    /// (zero-filled past the FIFO packet window / queued data, RX_UDF latched). 0 with no
    /// read phase open.
    pub fn sdio_cmd53_read(&mut self, buf: &mut [u8]) -> usize {
        let Some(mut x) = self.xfer.filter(|x| !x.write) else { return 0 };
        let n = (buf.len() as u32).min(x.left) as usize;
        if x.func == 1 && x.addr >= Self::SDIO_FIFO_START {
            let take = (n as u32).min(x.packet) as usize;
            let got = self.fifo_pull(&mut buf[..take]);
            if got < take { self.host_raw[0] |= Self::HINT_RX_UDF; }
            buf[got..].fill(0);
            x.packet -= take as u32;
        } else {
            for b in buf[..n].iter_mut() { *b = self.sdio_io_read(x.func, x.addr); if x.incr { x.addr += 1; } }
            buf[n..].fill(0);
        }
        x.left -= n as u32;
        self.xfer = (x.left > 0).then_some(x);
        n
    }

    /// Host-to-card bytes of the open CMD53 write phase; returns requested bytes consumed
    /// (past the FIFO packet window they are discarded, per the protocol doc). 0 with no
    /// write phase open.
    pub fn sdio_cmd53_write(&mut self, data: &[u8]) -> usize {
        let Some(mut x) = self.xfer.filter(|x| x.write) else { return 0 };
        let n = (data.len() as u32).min(x.left) as usize;
        if x.func == 1 && x.addr >= Self::SDIO_FIFO_START {
            self.fifo_push(&data[..n], x.packet);
            x.packet = x.packet.saturating_sub(n as u32);
        } else {
            for &b in &data[..n] { self.sdio_io_write(x.func, x.addr, b); if x.incr { x.addr += 1; } }
        }
        x.left -= n as u32;
        self.xfer = (x.left > 0).then_some(x);
        n
    }

    /// A byte of a function's register space for CMD52. Function-1 FIFO bytes (>= 0x400) are
    /// handled by the CMD53 data phase (`sdio_io_read`/`sdio_io_write` below match the shared
    /// core: reads pull from the sending queue, writes join the receiving packet).
    fn sdio_io_read(&mut self, func: u8, addr: u32) -> u8 {
        match func {
            0 => self.cccr_read(addr),
            1 if addr < Self::SDIO_FIFO_START => (self.host_word(addr & !3) >> ((addr & 3) * 8)) as u8,
            1 => { let mut b = [0u8]; if self.fifo_pull(&mut b) == 0 { self.host_raw[0] |= Self::HINT_RX_UDF; } b[0] }
            _ => 0,
        }
    }

    fn sdio_io_write(&mut self, func: u8, addr: u32, v: u8) {
        match func {
            0 => self.cccr_write(addr, v),
            1 if addr < Self::SDIO_FIFO_START => self.host_write_byte(addr, v),
            1 if addr < Self::SDIO_FIFO_END => { self.fifo_push(&[v], Self::SDIO_FIFO_END - addr); }
            _ => {}
        }
    }

    /// The I/O reset (CCCR 0x06 bit 3, spec §4.4): card state back to power-on. The SLC links
    /// and both packet queues stay as the guest left them (shared-core precedent); an open
    /// CMD53 write packet is dropped with the phase.
    fn sdio_io_reset(&mut self) {
        self.card_state = ClassicCardState::Inactive;
        self.rca = 0;
        self.ioe = 0;
        self.ien = 0;
        self.ehs = false;
        self.xfer = None;
        self.fifo_wr.clear();
        self.fifo_wr_cap = 0;
        self.bus_ctrl &= 0x80; // CD Disable survives a reset (spec §6.9)
        self.blksz = [512; 3];
    }

    /// CCCR (function 0, 0x00-0x1F) plus the FBR block sizes, mirroring the shared core's table
    /// (spec §6.9): 0x00/0x01 version nibbles split from HINF SDIO_VER (sdio_hinf_reg.h:38-43;
    /// the guest driver writes 0x232 via `sdio_slave_ll_init_version`), 0x02 IO_ENABLE,
    /// 0x03 IO_READY, 0x04 INT_ENABLE, 0x05 INT_PENDING, 0x07 bus interface, 0x08 capability,
    /// 0x09-0x0B CIS pointer, 0x10/0x11 func0 block size, 0x13 high-speed, 0x110/0x210 func1/2
    /// block sizes. CIS addresses 36-67 serve the guest's HINF CIS_CONF0..7 words
    /// (HINF +0x20..+0x3c, sdio_hinf_reg.h:149-211) little-endian by byte lane: the
    /// word-to-address mapping is sourced for this register family (ESP32-C61 TRM
    /// v1.0, Register 31.4: "HINF_CIS_CONF_Wn Configures SDIO CIS address
    /// (39+4*n) ~ (36+4*n)"; IDF esp32c6 sdio_hinf_reg.h comments "Configure cis
    /// addr 39~36" .. "67~64" on the same-named, same-offset classic registers),
    /// while the byte lane order follows the register file's LE convention. Unlisted
    /// addresses read 0 — including CIS 0-35 and 68+: the hardware-generated CIS
    /// prefix there is not documented for classic silicon (the shared core's
    /// hardcoded tuples come from a C6 capture, not from classic guest programming),
    /// so that slice stays deferred instead of transplanting C6 content.
    fn cccr_read(&self, addr: u32) -> u8 {
        match addr {
            0x00 => (self.cfg_data1 >> 12) as u8,
            0x01 => (self.cfg_data1 >> 20 & 0xf) as u8,
            0x02 => self.ioe,
            0x03 => self.io_ready(),
            0x04 => self.ien,
            0x05 => (self.func1_pending() as u8) << 1,
            0x07 => self.bus_ctrl,
            0x08 => Self::SDIO_CARD_CAP,
            0x09..=0x0b => (Self::SDIO_CIS_ADDR >> (8 * (addr - 0x09))) as u8,
            0x10 | 0x11 => (self.blksz[0] >> (8 * (addr - 0x10))) as u8,
            0x13 => (self.cfg_data1 & (1 << 2) != 0) as u8 | (self.ehs as u8) << 1,
            0x110 | 0x111 => (self.blksz[1] >> (8 * (addr - 0x110))) as u8,
            0x210 | 0x211 => (self.blksz[2] >> (8 * (addr - 0x210))) as u8,
            // Guest CIS_CONF0..7 (HINF +0x20..+0x3c) at CIS addresses 36..67, LE byte
            // lanes (see the doc above): CIS address 36+4n+j is byte j of CIS_CONFn.
            a if (Self::SDIO_CIS_ADDR + 36..Self::SDIO_CIS_ADDR + 68).contains(&a) => {
                let rel = a - Self::SDIO_CIS_ADDR - 36;
                (self.hinf_ram.read(0x20 + 4 * (rel / 4)) >> (8 * (rel % 4))) as u8
            }
            _ => 0,
        }
    }

    fn cccr_write(&mut self, addr: u32, v: u8) {
        match addr {
            0x02 => self.ioe = v & 0x06,
            0x04 => self.ien = v & 0x07,
            0x06 => {
                if v & 0x08 != 0 { self.sdio_io_reset(); }
                else if v & 7 != 0 && self.xfer.is_some_and(|x| x.func == v & 7) { self.xfer = None; } // abort (spec §4.9)
            }
            0x07 => self.bus_ctrl = v & 0xe3,
            0x10 => self.blksz[0] = (self.blksz[0] & 0xff00) | v as u16,
            0x11 => self.blksz[0] = (self.blksz[0] & 0x00ff) | (v as u16) << 8,
            0x13 => self.ehs = v & 2 != 0 && self.cfg_data1 & (1 << 2) != 0,
            0x110 => self.blksz[1] = (self.blksz[1] & 0xff00) | v as u16,
            0x111 => self.blksz[1] = (self.blksz[1] & 0x00ff) | (v as u16) << 8,
            0x210 => self.blksz[2] = (self.blksz[2] & 0xff00) | v as u16,
            0x211 => self.blksz[2] = (self.blksz[2] & 0x00ff) | (v as u16) << 8,
            _ => {}
        }
    }

    /// IO Ready: host enabled the function (CCCR 0x02) and the guest set HINF IOREADY
    /// (cfg_data1 bits 1/5, sdio_hinf_reg.h:86-91,110-115; `sdio_slave_ll_set_ioready`).
    fn io_ready(&self) -> u8 {
        ((self.ioe & 2 != 0 && self.cfg_data1 & (1 << 1) != 0) as u8) << 1
            | ((self.ioe & 4 != 0 && self.cfg_data1 & (1 << 5) != 0) as u8) << 2
    }

    /// The next sending-queue word at the CMD53 read cursor (`fifo_rd_off` into the oldest
    /// `host_out` packet), zero-padded past a short tail; `None` when the queue is empty.
    /// SLC0 prefetch peek only: PF_DATA (0x48, sdio_slc_host_reg.h:93-99) and the PF_VALID
    /// bit 12 of TOKEN_RDATA (0x44, :80-85; struct slc0_token_rdata, sdio_slc_host_struct.h:
    /// 63-73) expose this queue state like TOKEN_RDATA/PKT_LEN do, but reading PF does not
    /// advance the cursor — no ll/driver consumption semantics exist in IDF v5.5.4 (no PF
    /// helper in sdio_slave_ll.h or sdio_slave.c), and CMD53 `fifo_pull` is the consuming
    /// path. PF_EOF bits 31:28 of TOKEN_RDATA (:68-73) read 0: the nibble encoding has no
    /// sourced definition. SLC1 PF (0x4c, :101-107; its TOKEN_RDATA at 0xC4, :1265-1283)
    /// reads 0: the single queue has no per-SLC split.
    fn pf_word(&self) -> Option<u32> {
        for (i, pkt) in self.host_out.iter().enumerate() {
            let at = if i == 0 { self.fifo_rd_off } else { 0 };
            if at < pkt.len() {
                let take = (pkt.len() - at).min(4);
                let mut w = 0u32;
                for (j, &b) in pkt[at..at + take].iter().enumerate() { w |= (b as u32) << (8 * j); }
                return Some(w);
            }
        }
        None
    }

    /// An SLCHOST register as both sides read it (sdio_slc_host_reg.h offsets; guest MMIO at
    /// 0x3ff55000 and host CMD52 function 1 share this). TOKEN_RDATA (0x44) = SLC0 token1<<16 |
    /// token0 | PF_VALID<<12 (prefetch peek, `pf_word`); INT_RAW/ST (_0 0x50/0x58, _1
    /// 0x54/0x5c); PKT_LEN (0x60) = the guest's SLC0 length (LEN_CHECK 31:20 reads 0,
    /// undocumented on the shared core too); CONF_W7's low byte is the host's auto-clearing
    /// SLAVE_INT, masked on read; INT_CLR reads 0. Everything else is shared storage
    /// (`host_ram`); PF_DATA SLC0 (0x48) is the `pf_word` peek, SLC1 PF (0x4c) reads 0.
    /// RD_RETRY (bit 24 of INT_RAW/ST) never latches: only its layout/clear/enable are
    /// sourced (sdio_slc_host_reg.h:116-121, :1382-1387, :1698-1703; struct rd_retry
    /// fields, sdio_slc_host_struct.h:102/466). The thresholds are guest-side SLC storage
    /// (sdio_slc_reg.h RX_DSCR_CONF +0x98: SLC0_RD_RETRY_THRESHOLD bits 15:5 :2146-2151,
    /// SLC1 bits 31:21 :2110-2115; TX_DSCR_CONF +0xD8 WR_RETRY_THRESHOLD bits 10:0
    /// :2310-2315), and no ll/driver code in IDF v5.5.4 reads or latches on them (the
    /// shared core's stall-and-retry reading of underflow is likewise labelled guessed),
    /// so the trigger stays deferred instead of inventing a count. The 2026-12-15
    /// re-hunt found no latch condition anywhere: ESP32 TRM v5.9 ch.26 and the C6/C61
    /// TRMs omit RD_RETRY and APBWIN entirely, IDF v6.1's classic structs are still
    /// bare field names, v5.5.4's C6 struct text for the guest-side retry bits
    /// (CONF0 wr_retry_mask_en bits 18/19, INT_RAW host_rd_ack/wr_retry_done bits
    /// 22/23, CONF1 rxlink/txlink_auto_ret) describes only the auto-ret jump, calling
    /// the mask/ack/done bits "reserved", and esp-hosted's host drivers never read
    /// RD_RETRY. APBWIN likewise:
    /// WDATA (0x100, R/W :2663-2669), CONF (0x104: addr[27:0] :2684-2689, WR bit 28
    /// :2678-2683, START bit 29 :2672-2677; struct apbwin_*, sdio_slc_host_struct.h:
    /// 711-721) and RDATA (0x108, RO :2691-2697, reads 0 here) layouts are sourced, but
    /// no APBWIN helper exists in sdio_slave_ll.h or the driver and no completion
    /// signalling is documented (the 28-bit address base/width is nowhere stated,
    /// and C5's header even marks START R/W/SC where classic's is plain R/W), so START
    /// performs no access — WDATA/CONF are shared storage only and the triggered
    /// window stays deferred.
    fn host_word(&self, off: u32) -> u32 {
        match off {
            0x44 => (self.token[1] & 0xfff) << 16 | (self.token[0] & 0xfff) | (self.pf_word().is_some() as u32) << 12,
            0x48 => self.pf_word().unwrap_or(0),
            0x4c => 0,
            0x50 => self.host_raw[0],
            0x54 => self.host_raw[1],
            0x58 => self.host_raw[0] & self.host_ena[0],
            0x5c => self.host_raw[1] & self.host_ena[1],
            0x60 => self.len & 0xf_ffff,
            0x8c => self.host_ram.read(off) & !0xff,
            0xd4 | 0xd8 => 0,
            0xdc => self.host_ena[0],
            0xe0 => self.host_ena[1],
            // APBWIN_RDATA is RO (sdio_slc_host_reg.h:2691-2697) and reads 0: the APBWIN
            // trigger semantics are unsourced (below), so no access ever fills it.
            0x108 => 0,
            _ => self.host_ram.read(off),
        }
    }

    /// A word the guest writes to SLCHOST (guest MMIO side).
    fn host_write(&mut self, off: u32, v: u32) {
        match off {
            0xd4 => self.host_raw[0] &= !v,
            0xd8 => self.host_raw[1] &= !v,
            0xdc => self.host_ena[0] = v,
            0xe0 => self.host_ena[1] = v,
            0x44 | 0x48 | 0x4c | 0x50 | 0x54 | 0x58 | 0x5c | 0x60 | 0x108 => {} // host-read-only
            _ => self.host_ram.write(off, v),
        }
    }

    /// A byte the host writes through function 1 (CMD52/CMD53 register window). CONF_W7's low
    /// byte interrupts the slave (SLC0 FRHOST bits 0-7; `sdio_slave_ll_host_send_int` reaches
    /// the same latch via INTVEC_TOHOST).
    fn host_write_byte(&mut self, addr: u32, b: u8) {
        let (off, sh) = (addr & 0x3fc, (addr & 3) * 8);
        let bits = (b as u32) << sh;
        match off {
            0xd4 => self.host_raw[0] &= !bits,
            0xd8 => self.host_raw[1] &= !bits,
            0x8c if sh == 0 => self.int_raw[0] |= b as u32,
            0x44 | 0x48 | 0x4c | 0x50 | 0x54 | 0x58 | 0x5c | 0x60 | 0x108 => {}
            0xdc => self.host_ena[0] = (self.host_ena[0] & !(0xff << sh)) | bits,
            0xe0 => self.host_ena[1] = (self.host_ena[1] & !(0xff << sh)) | bits,
            _ => { let w = self.host_ram.read(off); self.host_ram.write(off, (w & !(0xff << sh)) | bits); }
        }
    }

    fn hinf_read(&self, off: u32) -> u32 {
        match off {
            0x00 => self.cfg_data0,
            0x04 => {
                let ro = (self.ehs as u32) << 3
                    | ((self.ioe & 4 != 0) as u32) << 7
                    | ((self.bus_ctrl & 0x80 != 0) as u32) << 8
                    | ((self.ioe & 2 != 0) as u32) << 11;
                (self.cfg_data1 & !Self::HINF_CFG1_RO) | ro
            }
            _ => self.hinf_ram.read(off),
        }
    }

    fn hinf_write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => self.cfg_data0 = v,
            0x04 => self.cfg_data1 = v & !Self::HINF_CFG1_RO,
            _ => self.hinf_ram.write(off, v),
        }
    }

    /// Sending-FIFO pull: bytes from the oldest queued guest->host packet(s), across packet
    /// boundaries (the host reads one stream; PKT_LEN is its budget). Returns bytes filled;
    /// the caller zero-fills and raises RX_UDF on a short pull (protocol: zero-filled past
    /// the data, esp_sdio_slave_protocol.rst:172).
    fn fifo_pull(&mut self, out: &mut [u8]) -> usize {
        let mut n = 0;
        while n < out.len() {
            let Some(front) = self.host_out.first() else { break };
            if self.fifo_rd_off >= front.len() { self.host_out.remove(0); self.fifo_rd_off = 0; continue; }
            let take = (front.len() - self.fifo_rd_off).min(out.len() - n);
            out[n..n + take].copy_from_slice(&front[self.fifo_rd_off..self.fifo_rd_off + take]);
            self.fifo_rd_off += take;
            n += take;
            if self.fifo_rd_off >= self.host_out[0].len() { self.host_out.remove(0); self.fifo_rd_off = 0; }
        }
        n
    }

    /// Receiving-FIFO push: append to the packet being assembled; it queues whole (one
    /// `host_in` packet for `slc_recv`) when the packet window fills. Bytes past the window
    /// are discarded (protocol:172) and reported by the returned count. A full host queue
    /// holds the completed packet for the next flush attempt (mirrors the send-side hold).
    fn fifo_push(&mut self, data: &[u8], packet_cap: u32) -> usize {
        if self.fifo_wr_cap == 0 { self.fifo_wr_cap = packet_cap; }
        let take = (data.len() as u32).min(self.fifo_wr_cap.saturating_sub(self.fifo_wr.len() as u32)) as usize;
        self.fifo_wr.extend_from_slice(&data[..take]);
        if self.fifo_wr.len() as u32 >= self.fifo_wr_cap && self.fifo_wr_cap != 0 { self.fifo_flush(); }
        take
    }

    fn fifo_flush(&mut self) -> bool {
        if self.fifo_wr.is_empty() { self.fifo_wr_cap = 0; return true; }
        if (self.fifo_wr.len() as u32) < self.fifo_wr_cap { return true; } // packet still open (combo legs)
        if self.host_in.len() >= Self::QUEUE_CAP || self.fifo_wr.len() > Self::MAX_FRAME { self.host_raw[0] |= Self::HINT_TX_OVF; return false; }
        self.host_in.push(std::mem::take(&mut self.fifo_wr));
        self.fifo_wr_cap = 0;
        true
    }
}
impl Device for ClassicSlc {
    fn read(&mut self, off: u32) -> u32 {
        // Aliased blocks: HINF at +0x1000 (0x3ff4b000), SLCHOST at +0x2000 (0x3ff55000);
        // the mounts add those deltas (device_set! below).
        if (0x1000..0x2000).contains(&off) { return self.hinf_read(off - 0x1000); }
        if off >= 0x2000 { return self.host_word(off - 0x2000); }
        if let Some(i) = self.link_index(off) {
            // Strobes act once and read back 0; PARK (bit 31) reads 1 while the link is parked.
            return (self.ram.read(off) & !Self::STROBES) | if self.running[i] { 0 } else { Self::PARK };
        }
        match off {
            0x04 => self.int_raw[0],
            0x08 => self.int_raw[0] & self.ram.read(0x0c),
            0x14 => self.int_raw[1],
            0x18 => self.int_raw[1] & self.ram.read(0x1c),
            0x4c => 0,
            0x50..=0x5c => self.token[((off - 0x50) / 4) as usize] << 16,
            0xe8 => self.len, // SLC0_LENGTH
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if (0x1000..0x2000).contains(&off) { self.hinf_write(off - 0x1000, v); return WriteEffect::NONE; }
        if off >= 0x2000 { self.host_write(off - 0x2000, v); return WriteEffect::NONE; }
        if let Some(i) = self.link_index(off) {
            if v & (1 << 28) != 0 { self.running[i] = false; self.kick[i] = false; }
            if v & (1 << 29) != 0 {
                self.running[i] = true;
                self.cur[i] = Self::DMA_BASE | (v & 0x000f_ffff);
                self.last[i] = 0;
                self.kick[i] = true;
            }
            if v & (1 << 30) != 0 && self.running[i] { self.kick[i] = true; }
            self.ram.write(off, v & 0x000f_ffff);
            return WriteEffect::NONE;
        }
        match off {
            0x00 => {
                for (bit, i) in [(0u32, 1usize), (1, 0), (16, 3), (17, 2)] {
                    if v & (1 << bit) != 0 { self.running[i] = false; self.kick[i] = false; self.cur[i] = 0; self.last[i] = 0; }
                }
                self.ram.write(off, v);
            }
            0x04 | 0x08 | 0x14 | 0x18 => {} // INT_RAW/INT_ST are hardware-driven
            0x10 => self.int_raw[0] &= !v,
            0x20 => self.int_raw[1] &= !v,
            0x4c => {
                self.int_raw[0] |= v & 0xff; self.int_raw[1] |= (v >> 16) & 0xff;
                // The host sees the same TOHOST bits in SLCHOST INT_RAW (0x50/0x54 bits 0-7).
                self.host_raw[0] |= v & 0xff; self.host_raw[1] |= (v >> 16) & 0xff;
            }
            0x50..=0x5c => {
                let idx = ((off - 0x50) / 4) as usize;
                let old = self.token[idx];
                let mut t = old;
                if v & (1 << 12) != 0 { t = v & 0xfff; }
                if v & (1 << 13) != 0 { t = (t + 1) & 0xfff; }
                if v & (1 << 14) != 0 { t = (t + (v & 0xfff)) & 0xfff; }
                self.token[idx] = t;
                // Token-count edges latch the host-visible bits (TOKEN0_1TO0/TOKEN1_1TO0
                // 1->0 at bits 8/9, TOKENx_0TO1 0->1 at bits 10/11, per SLC token index).
                if old == 1 && t == 0 { self.host_raw[idx / 2] |= 1 << (8 + idx % 2); }
                if old == 0 && t == 1 { self.host_raw[idx / 2] |= 1 << (10 + idx % 2); }
            }
            // SLC0_LEN_CONF (+0xe4): WDATA[19:0], WR bit20, INC bit21, INC_MORE bit22.
            0xe4 => {
                let wdata = v & 0xf_ffff;
                if v & (1 << 20) != 0 { self.len = wdata; }
                if v & (1 << 21) != 0 { self.len = (self.len + 1) & 0xf_ffff; }
                if v & (1 << 22) != 0 { self.len = (self.len + wdata) & 0xf_ffff; }
                // The guest announcing a length raises RX_NEW_PACKET for the host (SLCHOST
                // INT_RAW bit 23); the driver writes len right after send start.
                if v & ((1 << 20) | (1 << 21) | (1 << 22)) != 0 { self.host_raw[0] |= Self::HINT_RX_NEW_PACKET; }
                self.ram.write(off, v);
            }
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { self.irq(0) as u64 | (self.irq(1) as u64) << 1 }
}

impl crate::bus::SocBus {
    /// SLC descriptor DMA (needs DRAM, so it runs on the bus like `eth_step`): send (RX)
    /// links deliver owned chains to the host queue, receive (TX) links fill owned chains
    /// from the host queue. Bounded walks (<=256 descs/link/step, <=16 KiB/packet),
    /// `dma_range` bounds, owner=0 or a wild pointer simply stops that link.
    pub fn slc_step(&mut self) {
        if !self.periph.slc.dma_pending() { return; }
        let before = self.periph.slc.int_raw;
        for link in 0..4 {
            if !self.periph.slc.running[link] { continue; }
            if link % 2 == 0 { self.slc_send(link); } else { self.slc_recv(link); }
        }
        if before != self.periph.slc.int_raw { self.irq_dirty = true; }
    }

    fn slc_send(&mut self, link: usize) {
        use crate::bus::dma_range;
        let slc = link / 2;
        let mut cur = self.periph.slc.cur[link];
        let mut frame: Vec<u8> = Vec::new();
        let mut segs: Vec<(u32, u32)> = Vec::new();
        let mut err = false;
        let mut held = false;
        let mut steps = 0usize;
        while cur != 0 && steps < ClassicSlc::MAX_DESCS {
            steps += 1;
            let (Some(w0), Some(buf), Some(next)) = (self.dma_read_word(cur), self.dma_read_word(cur + 4), self.dma_read_word(cur + 8)) else { err = true; break };
            if w0 & ClassicSlc::DESC_OWNER == 0 { break; }
            let (size, len) = ((w0 & 0xfff) as usize, ((w0 >> 12) & 0xfff) as usize);
            if len > size { err = true; break; }
            match dma_range(buf, len) {
                Some(r) if frame.len() + len <= ClassicSlc::MAX_FRAME => frame.extend_from_slice(&self.dram[r]),
                _ => { err = true; break; }
            }
            segs.push((cur, w0));
            cur = next;
            if w0 & ClassicSlc::DESC_EOF != 0 {
                if self.periph.slc.host_out.len() >= ClassicSlc::QUEUE_CAP {
                    // Host queue full: hold the completed packet — no
                    // writeback, no DONE bits; descriptors stay owned and
                    // slc_step retries next tick (kick stays set below).
                    held = true;
                    break;
                }
                self.periph.slc.host_out.push(std::mem::take(&mut frame));
                // Host-visible DMA progress (SLCHOST INT_RAW RX_SOF/RX_EOF/RX_START).
                // SLC0 send completion also makes the prefetch word valid (RX_PF_VALID
                // bit 18, sdio_slc_host_reg.h:152-157); latched like the other host bits,
                // cleared via INT_CLR (0xd4).
                self.periph.slc.host_raw[slc] |= ClassicSlc::HINT_RX_SOF | ClassicSlc::HINT_RX_EOF | ClassicSlc::HINT_RX_START
                    | if slc == 0 { ClassicSlc::HINT_RX_PF_VALID } else { 0 };
                let wrback = self.periph.slc.auto_wrback(slc);
                for &(desc, w) in &segs { if wrback { self.dma_write_word(desc, w & !ClassicSlc::DESC_OWNER); } }
                segs.clear();
                self.periph.slc.int_raw[slc] |= ClassicSlc::INT_RX_DONE | ClassicSlc::INT_RX_EOF;
                if cur == 0 { break; }
            }
        }
        if err { self.periph.slc.int_raw[slc] |= ClassicSlc::INT_RX_DSCR_ERR; }
        // Incomplete packet at a dead/wild/unowned descriptor: nothing delivered, ownership kept.
        self.periph.slc.cur[link] = if segs.is_empty() { cur } else { segs[0].0 };
        self.periph.slc.kick[link] = held;
    }

    fn slc_recv(&mut self, link: usize) {
        use crate::bus::dma_range;
        let slc = link / 2;
        'packets: while let Some(packet) = self.periph.slc.host_in.first().cloned() {
            if !self.periph.slc.running[link] { break; }
            let mut cur = self.periph.slc.cur[link];
            if cur == 0 && self.periph.slc.last[link] != 0 {
                cur = self.dma_read_word(self.periph.slc.last[link] + 8).unwrap_or(0);
            }
            // Pre-walk owned descriptors until their capacity covers the packet; else wait.
            let mut descs: Vec<(u32, u32, u32, u32)> = Vec::new(); // desc, w0, buf, next
            let mut cap = 0usize;
            let mut c = cur;
            let mut err = false;
            while c != 0 && descs.len() < ClassicSlc::MAX_DESCS {
                let (Some(w0), Some(buf), Some(next)) = (self.dma_read_word(c), self.dma_read_word(c + 4), self.dma_read_word(c + 8)) else { err = true; break };
                if w0 & ClassicSlc::DESC_OWNER == 0 { break; }
                cap += (w0 & 0xfff) as usize;
                descs.push((c, w0, buf, next));
                if cap >= packet.len() { break; }
                c = next;
            }
            if err { self.periph.slc.int_raw[slc] |= ClassicSlc::INT_TX_DSCR_ERR; }
            if cap < packet.len() || descs.is_empty() {
                let keep = if descs.is_empty() { c } else { descs[0].0 };
                self.periph.slc.cur[link] = keep;
                break 'packets;
            }
            // Validate every fill range before touching DRAM.
            let mut pos = 0usize;
            let mut takes: Vec<usize> = Vec::with_capacity(descs.len());
            for &(_, w0, buf, _) in &descs {
                let take = ((w0 & 0xfff) as usize).min(packet.len() - pos);
                if dma_range(buf, take).is_none() { self.periph.slc.int_raw[slc] |= ClassicSlc::INT_TX_DSCR_ERR; break 'packets; }
                takes.push(take);
                pos += take;
                if pos >= packet.len() { break; }
            }
            let used = takes.len();
            let mut at = 0usize;
            for (i, &(_, w0, buf, _)) in descs[..used].iter().enumerate() {
                if let Some(r) = dma_range(buf, takes[i]) { self.dram[r].copy_from_slice(&packet[at..at + takes[i]]); self.written(buf, takes[i]); }
                at += takes[i];
                let last = i + 1 == used;
                // Length writeback: size/offset/sosf kept, owner cleared, EOF on the packet's last desc.
                let w = (w0 & (0xfff | 0x3f << 24)) | ((takes[i] as u32) << 12) | if last { ClassicSlc::DESC_EOF } else { 0 };
                self.dma_write_word(descs[i].0, w);
                self.periph.slc.int_raw[slc] |= ClassicSlc::INT_TX_DONE;
            }
            self.periph.slc.int_raw[slc] |= ClassicSlc::INT_TX_SUC_EOF;
            self.periph.slc.host_raw[slc] |= ClassicSlc::HINT_TX_START; // host-visible RX-side start
            let tail = descs[used - 1];
            self.periph.slc.last[link] = tail.0;
            self.periph.slc.cur[link] = tail.3;
            self.periph.slc.host_in.remove(0);
        }
        self.periph.slc.kick[link] = false;
    }
}

pub struct Peripherals {
    pub dport: Dport,
    pub uart: [ClassicUart; 3],
    pub spi0: ClassicSpi,
    pub spi1: ClassicSpi,
    pub spi: [ClassicGpSpi; 2],
    pub gpio: ClassicGpio,
    pub ledc: ClassicLedc,
    pub rmt: ClassicRmt,
    /// PCNT at 0x3FF5_7000, eight units (IDF v5.5.4 soc/esp32/register/soc/reg_base.h DR_REG_PCNT_BASE).
    pub pcnt: esp_periph::Pcnt,
    /// TWAI at DR_REG_CAN_BASE 0x3FF6_B000 (IDF v5.5.4 soc/esp32/register/soc/reg_base.h:55;
    /// SOC_TWAI_CONTROLLER_NUM 1, the classic BTR0 fields with the IER brp_div bit).
    pub twai: esp_periph::Twai,
    /// MCPWM0/1 at 0x3FF5_E000 and 0x3FF6_C000 (reg_base.h DR_REG_PWM0_BASE/PWM1_BASE; soc/mcpwm_reg.h has
    /// the S3's offsets), output signals PWM0_OUT0A_IDX 32 and PWM1_OUT0A_IDX 108 (gpio_sig_map.h), clocked
    /// from PLL_F160M (include/soc/clk_tree_defs.h MCPWM_TIMER_CLK_SRC_DEFAULT) and gated by DPORT
    /// PERIP_CLK_EN/PERIP_RST_EN bits 17 and 20 (dport_reg.h DPORT_PWM0_CLK_EN, DPORT_PWM1_CLK_EN).
    pub mcpwm: [esp_periph::Mcpwm; 2],
    pub rtc: ClassicRtc,
    /// RTC_I2C at DR_REG_RTC_I2C_BASE 0x3ff48c00 (IDF v5.5.4 soc/esp32/register/soc/
    /// reg_base.h:24; register map rtc_i2c_reg.h:0x00 SCL_LOW_PERIOD .. 0x48 CMD0).
    /// Storage only: the ULP I2C opcode (ulp.rs) latches its read datum at +0x1c;
    /// the block FSM/interrupts are, per that header, debug-only/not connected.
    pub rtc_i2c: RegRam,
    pub efuse: ClassicEfuse,
    /// DPORT secure-boot engine (DPORT+0x4000), key synced from efuse BLK2.
    pub secure_boot: SecureBootEngine,
    /// SPI_ENCRYPT peripheral (0x3ff5b000), key synced from efuse BLK1.
    pub spi_encrypt: SpiEncrypt,
    pub syscon: RegRam,
    pub slc: ClassicSlc,
    pub sha: ClassicSha,
    pub timg: [ClassicTimer; 2],
    pub i2c: [esp_periph::i2c::I2c<16>; 2],
    pub misc: Misc,
    pub spi_exec: bool,
    /// Either MCPWM group has its clock (DPORT PERIP_CLK_EN), so `tick` looks at them.
    mcpwm_on: bool,
    /// Cached DPORT EMAC clock gate for the bus tick (the EMAC is boxed):
    /// mirrors `emac.clock_enabled`, refreshed at its sole assignment (the
    /// DPORT 0xcc/0xd0 write handler) and seeded true like `ClassicEmac::new`.
    pub(crate) emac_clock_on: bool,
    /// Cached `cpu_scale_half`/`apb_divider` results (both re-read RTC_CNTL
    /// CLK_CONF +0x70 and DPORT CPUPERIOD_SEL +0x3c register RAM on every
    /// tick/deadline query): refreshed at those writes, at construction, and
    /// after a reboot restores the RTC RAM (`refresh_clock_caches`).
    cpu_scale_cached: u64,
    apb_divider_cached: u64,
    clock: ClockTree<1>,
    // Sixth-tick APB phase survives changes of the selected clock source.
    apb_phase: u64,
    pub aes: ClassicAes,
    pub rsa: ClassicRsa,
    pub(crate) crypto_enabled: [bool; 3],
    pub wifi: crate::wifi::WifiMac,
    pub analog: crate::wifi::Analog,
    pub fe: crate::wifi::FrontEnd,
    pub adc: ClassicAdc,
    pub i2s: [crate::i2s::ClassicI2s; 2],
    /// SD/MMC host at DR_REG_SDMMC_BASE 0x3FF68000 (IDF v5.5.4
    /// components/soc/esp32/register/soc/reg_base.h:53; register offsets in
    /// sdmmc_reg.h:10-59), the shared DesignWare core as wired on the S3.
    /// Boxed, as on the S3, so unused it adds a pointer, not its registers.
    /// The bus drives it as the S3 bus does: `sdmmc_pre_access` below refreshes
    /// the route and card-detect inputs before each access, and the bus runs
    /// the pending command/IDMAC transfer through its DRAM DMA window.
    pub sdmmc: Box<esp_periph::sdmmc::Sdmmc>,
    /// Clock cycles already elapsed when this `Peripherals` replaced its
    /// predecessor at a reboot, so `sdmmc.now_ns` never runs backwards across
    /// the reset (the S3's `sd_cycle_base`, esp32s3/src/periph.rs).
    pub sd_cycle_base: u64,
    /// Ethernet MAC at DR_REG_EMAC_BASE 0x3FF69000 (reg_base.h:54): DMA block 0x69
    /// (EXT at +0x800 inside it) and MAC block 0x6a, esp32.peripherals.ld:35-37.
    pub emac: Box<crate::eth::ClassicEmac>,
}

device_set! { Peripherals; clock: (clock) CPU_HZ, [(ClockDomain::RtcSlow, 1600)];
    0x00 "DPORT" (dport) => [SRC_FROM_CPU0, SRC_FROM_CPU0 + 1, SRC_FROM_CPU0 + 2, SRC_FROM_CPU0 + 3];
    0x01 "AES" (aes) => [];
    0x02 "RSA" (rsa) => [SRC_RSA];
    0x03 "SHA" (sha) => [];
    0x40 "UART0" (uart[0]) => [SRC_UART0];
    0x42 "SPI1" (spi1) => [];
    0x43 "SPI0" (spi0) => [];
    0x44 "GPIO" (gpio) => [];
    0x4f "I2S0" (i2s[0]) => [32];
    0x6d "I2S1" (i2s[1]) => [33];
    0x46 "FE" (fe) => [];
    0x4e "I2C_MST" (analog) => [];
    0x73 "WIFI_MAC" (wifi) => [SRC_WIFI_MAC];
    0x74 "WIFI_MAC" alias (wifi) delta 0x1000 => [];
    0x75 "WIFI_MAC" alias (wifi) delta 0x2000 => [];
    0x48 "RTC_IO" alias (adc.rtc_io) delta -0x400 @ 0x400..=0x4ff => [];
    0x48 "SENS" alias (adc) delta -0x800 @ 0x800..=0x8ff => [];
    0x48 "RTC_I2C" alias (rtc_i2c) delta -0xc00 @ 0xc00..=0xcff => [];
    0x48 "RTCCNTL" (rtc) => [SRC_RTC_CORE];
    0x49 "IO_MUX" alias (gpio) delta 0x1000 => [];
    0x50 "UART1" (uart[1]) => [SRC_UART1];
    0x53 "I2C0" (i2c[0]) => [SRC_I2C0];
    0x56 "RMT" (rmt) => [SRC_RMT];
    0x57 "PCNT" optional (pcnt) => [SRC_PCNT];
    0x6b "TWAI" (twai) => [SRC_CAN];
    0x5e "MCPWM0" optional (mcpwm[0]) => [SRC_PWM0];
    0x6c "MCPWM1" optional (mcpwm[1]) => [SRC_PWM0 + 1];
    0x59 "LEDC" (ledc) => [SRC_LEDC];
    0x58 "SLC" (slc) => [SRC_SLC0, SRC_SLC1];
    0x4b "HINF" alias (slc) delta 0x1000 => [];
    0x55 "SLCHOST" alias (slc) delta 0x2000 => [];
    0x5a "EFUSE" (efuse) => [];
    0x04 "SECURE_BOOT" (secure_boot) => [];
    0x5b "SPI_ENCRYPT" (spi_encrypt) => [];
    0x5f "TIMG0" (timg[0]) => [SRC_TG0_T0, SRC_TG0_T1, SRC_TG0_WDT, SRC_TG0_LACT, SRC_TG0_T0_EDGE, SRC_TG0_T0_EDGE + 1, SRC_TG0_T0_EDGE + 2, SRC_TG0_T0_EDGE + 3];
    0x60 "TIMG1" (timg[1]) => [SRC_TG1_T0, SRC_TG1_T1, SRC_TG1_WDT, SRC_TG1_LACT, SRC_TG1_T0_EDGE, SRC_TG1_T0_EDGE + 1, SRC_TG1_T0_EDGE + 2, SRC_TG1_T0_EDGE + 3];
    0x64 "SPI2" (spi[0]) => [SRC_SPI2, SRC_SPI2_DMA];
    0x65 "SPI3" (spi[1]) => [SRC_SPI3, SRC_SPI3_DMA];
    0x66 "SYSCON" (syscon) => [];
    0x67 "I2C1" (i2c[1]) => [SRC_I2C1];
    0x68 "SDMMC" optional (sdmmc) => [SRC_SDIO_HOST];
    0x69 "EMAC" optional (emac) => [SRC_EMAC];
    0x6a "EMAC_MAC" alias (emac) delta 0x1000 => [];
    0x6e "UART2" (uart[2]) => [SRC_UART2];
}

impl DeviceSet for Peripherals {
    const BASE: u32 = PERIPH_BASE;
    fn block_name(block: u32) -> &'static str {
        Self::block_name(block)
    }
    fn misc(&self) -> &Misc {
        &self.misc
    }
    fn misc_mut(&mut self) -> &mut Misc {
        &mut self.misc
    }
    /// The two engines read their keys from eFuse hardware blocks that
    /// software may not be able to read (RD_DIS); sync them from the
    /// physical storage before every access to their blocks.
    fn pre_access(&mut self, block: u32, off: u32, write: bool) {
        match block {
            0x04 => {
                let key = self.efuse.hardware_key(2);
                let v1 = self.efuse.secure_boot_v1_enabled();
                self.secure_boot.set_key(key, v1);
            }
            0x5b => {
                let key = self.efuse.hardware_key(1);
                let conf = self.efuse.flash_crypt_config();
                self.spi_encrypt.set_key(key, conf);
            }
            // RTC_GPIO_IN (RTC_IO page offset 0x400+0x24, rtc_io_reg.h:83-89:
            // RTC_GPIO_IN_NEXT [31:14] RO) is live ClassicGpio pad state, not
            // storage: sync the shared compose (adc.rs, same helper as the ULP
            // RD_REG path; RTC_GPIO_OUT/ENABLE reflection included) into the
            // rtc_io storage word before a read dispatch.
            // Writes are not synced: a guest store to +0x24 lands in storage as
            // before but the next read re-syncs, so it cannot forge pin levels
            // (RO semantics; classic has no RTC_GPIO_IN_NEXT_CFG to source).
            // SDMMC: emulated time, the slot route and CDETECT/WRTPRT from the
            // matrix inputs, as the S3's `sdmmc_pre_access` does (its block arm).
            0x68 => self.sdmmc_pre_access(),
            0x48 if !write && off == 0x400 + crate::adc::RTC_GPIO_IN_OFF => {
                // IN sync also latches STATUS edges seen since the last sync
                // (adc.rs `rtc_gpio_sync_status`).
                self.adc.rtc_gpio_sync_status(self.gpio.gpio.input);
            }
            // RTC_GPIO_STATUS read (TRM v5.9 Reg 6.41): sync first so edge
            // latches and level-type bits reflect the pads right now.
            0x48 if !write && off == 0x400 + crate::adc::RTC_GPIO_STATUS_OFF => {
                self.adc.rtc_gpio_sync_status(self.gpio.gpio.input);
            }
            _ => {}
        }
    }
}

impl Peripherals {
    pub fn new(mac: [u8; 6]) -> Self {
        let uart = UartLayout {
            thrhd_mask: 0x7f,
            rxfifo_rst: 1 << 17,
            loopback: 1 << 14, // UART_LOOPBACK, CONF0 bit 14 (esp32 uart_reg.h:692-696)
            rxfifo_cnt_mask: 0xff,
            autobaud_en: 0, // the classic chip has its own detector (ClassicUart)
            autobaud_regs: 0,
            autobaud_clock_hz: 0,
            rx_tout: Some(esp_periph::uart::ToutRegs::ESP32),
        };
        let mut gpio = ClassicGpio::new();
        gpio.gpio.strap = 0x13; // normal SPI-fast-flash boot, with ROM messages enabled
        let mut p = Self {
            dport: Dport::new(),
            uart: [
                ClassicUart::new(uart),
                ClassicUart::new(uart),
                ClassicUart::new(uart),
            ],
            spi0: ClassicSpi::new(false),
            spi1: ClassicSpi::new(true),
            spi: [ClassicGpSpi::new(), ClassicGpSpi::new()],
            gpio,
            ledc: ClassicLedc::new(),
            rmt: ClassicRmt::new(),
            pcnt: esp_periph::Pcnt::new(esp_periph::PcntLayout::Classic),
            twai: esp_periph::Twai::new(true),
            mcpwm: [esp_periph::Mcpwm::new(32, 9), esp_periph::Mcpwm::new(108, 9)],
            rtc: ClassicRtc::new(),
            rtc_i2c: RegRam::new(),
            efuse: ClassicEfuse::new(mac),
            secure_boot: SecureBootEngine::new(),
            spi_encrypt: SpiEncrypt::new(),
            syscon: { let mut r = RegRam::new(); r.write(0x7c, SYSCON_DATE_ECO3); r },
            slc: ClassicSlc::new(),
            sha: ClassicSha::new(),
            timg: [ClassicTimer::new(0), ClassicTimer::new(1)],
            i2c: [esp_periph::i2c::I2c::new_classic(), esp_periph::i2c::I2c::new_classic()],
            misc: Misc::new(),
            spi_exec: false, mcpwm_on: false, emac_clock_on: true,
            cpu_scale_cached: 12, apb_divider_cached: 6,
            clock: Self::new_clock(),
            apb_phase: 0,
            aes: ClassicAes::new(),
            rsa: ClassicRsa::new(),
            crypto_enabled: [false; 3],
            wifi: crate::wifi::WifiMac::default(),
            analog: crate::wifi::Analog::default(),
            fe: crate::wifi::FrontEnd::default(),
            adc: ClassicAdc::new(),
            i2s: [crate::i2s::ClassicI2s::for_port(0), crate::i2s::ClassicI2s::for_port(1)],
            sdmmc: Box::new(esp_periph::sdmmc::Sdmmc::new(esp_periph::sdmmc::SdmmcLayout::Esp32)), sd_cycle_base: 0,
            emac: Box::new(crate::eth::ClassicEmac::new()),
        };
        for uart in &mut p.uart { uart.write(0x20, 1 << 27); }
        p.refresh_clock_caches();
        p.sync_crypto();
        p
    }
    pub fn uart_route(&self, port: usize) -> esp_soc::uart::UartRoute {
        esp_soc::uart::UartPins::ESP32.route(port, &self.gpio.gpio, &self.gpio.route_mux, self.uart[port].classic_baud())
    }
    pub fn uart_pin_input(&mut self, input: &esp_soc::uart::UartInput) {
        let routes = std::array::from_fn::<_, 3, _>(|port| self.uart_route(port));
        // Same routing as esp_soc::uart::uart_pin_input, through ClassicUart::wire_input so pin-driven bytes are also
        // counted by the autobaud detector (they are at line rate already: no pacing, and overflow as on silicon).
        if input.data.is_empty() { return; }
        for (uart, route) in self.uart.iter_mut().zip(&routes) {
            if route.rx_pin != Some(input.pin) { continue; }
            if route.matches_baud(input.baud) { uart.wire_input(&input.data); }
            else { uart.0.int_raw |= esp_periph::uart::INT_FRM_ERR; }
        }
    }
    /// Total clock ticks this peripheral set has lived through (the S3's
    /// `clock_cycles`, esp32s3/src/periph.rs): the reboot carry for
    /// `sd_cycle_base`.
    pub(crate) fn clock_cycles(&self) -> u64 { self.clock.cycles() }

    /// The card answers on slot 0. Unlike the S3, the classic host's clock,
    /// command and data lines are IO_MUX pins, not GPIO-matrix signals: the
    /// classic signal map has no SDHOST_CCLK_OUT (IDF v5.5.4
    /// components/soc/esp32/include/soc/gpio_sig_map.h: HOST_CARD_DETECT_N_1/2
    /// are 97/98, HOST_CARD_WRITE_PRT_1/2 are 99/100, and no clock signal
    /// follows), so there is no routed slot to follow as `Peripherals::sd_routes`
    /// does on the S3; the socket card is on slot 0, as on the P4.
    pub fn sd_routes(&self) -> [Option<usize>; esp_periph::sdmmc::SLOTS] {
        let mut r = [None; esp_periph::sdmmc::SLOTS];
        if !self.sdmmc.devices.is_empty() { r[0] = Some(0); }
        r
    }

    /// Before an SDMMC access: emulated time for the card, the slot route, and
    /// CDETECT and WRTPRT from the card-detect and write-protect matrix inputs
    /// (HOST_CARD_DETECT_N_1/2 = 97/98, HOST_CARD_WRITE_PRT_1/2 = 99/100,
    /// gpio_sig_map.h above), as the S3's `sdmmc_pre_access` does. An input no
    /// pin drives reads as its idle constant (card present, not protected),
    /// the model's reset values. Out of line, so `pre_access` stays small.
    /// The tick rate is `uart_pace_hz`'s: the clock tree counts the same
    /// reference ticks the bus tick advances (periph.rs `uart_pace_hz`).
    #[cold]
    #[inline(never)]
    fn sdmmc_pre_access(&mut self) {
        self.sdmmc.now_ns = ((self.sd_cycle_base + self.clock.cycles()) as u128 * 1_000_000_000 / self.uart_pace_hz() as u128) as u64;
        self.sdmmc.route = self.sd_routes();
        let cd = (self.gpio.signal_input(97).unwrap_or(false) as u32) | ((self.gpio.signal_input(98).unwrap_or(false) as u32) << 1);
        let wp = (self.gpio.signal_input(99).unwrap_or(false) as u32) | ((self.gpio.signal_input(100).unwrap_or(false) as u32) << 1);
        self.sdmmc.card_detect_n = cd;
        self.sdmmc.write_protect = wp;
    }

    pub fn block_name(block: u32) -> &'static str {
        match block {
            0x01 => "AES",
            0x02 => "RSA",
            0x03 => "SHA",
            0x04 => "SECURE_BOOT",
            0x00..=0x13 => "DPORT",
            0x40 => "UART0",
            0x42 => "SPI1",
            0x43 => "SPI0",
            0x44 => "GPIO",
            0x46 => "FE",
            0x4e => "I2C_MST",
            0x73..=0x75 => "WIFI_MAC",
            0x48 => "RTCCNTL",
            0x49 => "IO_MUX",
            0x4f => "I2S0",
            0x6d => "I2S1",
            0x50 => "UART1",
            0x5a => "EFUSE",
            0x5b => "SPI_ENCRYPT",
            0x5f => "TIMG0",
            0x60 => "TIMG1",
            0x6b => "TWAI",
            0x68 => "SDMMC",
            0x69 | 0x6a => "EMAC",
            0x6e => "UART2",
            0x4b => "HINF",
            0x55 => "SLCHOST",
            0x58 => "SLC",
            _ => "?",
        }
    }
    /// SENS and RTC_IO sit in the RTC domain: like RTC_CNTL's register RAM they keep their
    /// values, including touch-timer and DAC power state, across a guest reboot.
    pub(crate) fn restore_rtc_analog(&mut self, adc: ClassicAdc) {
        self.adc = adc;
        self.gpio.rtc_pads = self.adc.rtc_pad_mask();
        self.gpio.refresh_level_status();
    }
    pub fn read32(&mut self, addr: u32) -> u32 {
        if (0x3ff0_00ec..=0x3ff0_0100).contains(&addr) {
            let (core, word) = if addr < 0x3ff0_00f8 {
                (0, ((addr - 0x3ff0_00ec) / 4) as usize)
            } else {
                (1, ((addr - 0x3ff0_00f8) / 4) as usize)
            };
            return self.source_status(core)[word];
        }
        mmio::read32(self, addr)
    }
    pub fn write32(&mut self, addr: u32, mut v: u32) {
        let crypto = match addr {
            0x3ff0_1000 => Some(0),
            0x3ff0_3080..=0x3ff0_30b8 => Some(1),
            0x3ff0_2808 | 0x3ff0_2810 => Some(2),
            _ => None,
        };
        if crypto.is_some_and(|engine| !self.crypto_enabled[engine]) { return; }
        match addr {
            0x3ff4_8400..=0x3ff4_84ff => {
                let old = self.gpio.driven_levels();
                mmio::write32(self, addr, v);
                // Fold OUT/ENABLE W1TS/W1TC writes into the RW registers the
                // IN compose reads (adc.rs `rtc_io_write`); the re-store of the
                // written word is a no-op over the dispatch store above.
                self.adc.rtc_io_write(addr - 0x3ff4_8400, v);
                // OUT/ENABLE/PIN/STATUS writes can move IN_NEXT or the
                // INT_TYPEs: latch/sync STATUS against the pads now.
                self.adc.rtc_gpio_sync_status(self.gpio.gpio.input);
                self.gpio.rtc_pads = self.adc.rtc_pad_mask();
                self.gpio.refresh_level_status();
                self.gpio.note_driven(old);
                return;
            }
            // IDF v5.5.4 register/soc/rtc_cntl_reg.h:246,277-279: RTC_CNTL_STATE0_REG bit 23 is
            // RTC_CNTL_TOUCH_SLP_TIMER_EN.
            0x3ff4_8018 => self.adc.touch_timer = v & (1 << 23) != 0,
            _ => {}
        }
        let i2c = match (addr - PERIPH_BASE) >> 12 {
            0x53 => Some(0),
            0x67 => Some(1),
            _ => None,
        };
        if let Some(bus) = i2c.filter(|_| addr & 0xfff == 0x04 && v & (1 << 5) != 0) {
            let (scl, sda) = I2C_SIGNALS[bus];
            // Reuse the shared physical route decoder before the synchronous classic
            // command list. IDF v5.5.4 esp32/include/soc/gpio_sig_map.h:73-76,200-203
            // gives I2CEXT0/1 SCL/SDA input/output signals; no new addressing path.
            let routes = esp_soc::pins::ChipPins::ESP32.routes(&self.gpio.gpio, &self.gpio.route_mux);
            let pins = routes.i2c_pin(sda).zip(routes.i2c_pin(scl));
            self.i2c[bus].set_pins(pins);
            if self.gpio.signal_input(scl) != Some(true) || self.gpio.signal_input(sda) != Some(true) {
                self.i2c[bus].int_raw |= esp_periph::i2c::INT_TIMEOUT;
                v &= !(1 << 5);
            }
        }
        // IDF v5.5.4 dport_reg.h:1064,1069: DPORT_CORE_RST_EN_REG bit 2 is DPORT_WIFIMAC_RST.
        if addr == 0x3ff0_00d0 && v & (1 << 2) != 0 { self.wifi.reset(); }
        // DPORT_EMAC_RST bit7 (dport_reg.h:1074): EMAC registers reset, host queues stay.
        if addr == 0x3ff0_00d0 && v & (1 << 7) != 0 { self.emac.reset(); }
        if addr == 0x3ff0_00c4 && v & (1 << 11) != 0 {
            self.ledc = ClassicLedc::new();
        }
        if addr == 0x3ff0_00c4 && v & (1 << 9) != 0 {
            self.rmt = ClassicRmt::new();
        }
        if mmio::write32(self, addr, v).contains(WriteEffect::SPI_EXEC) {
            self.spi_exec = true;
        }
        if matches!(addr, 0x3ff0_001c | 0x3ff0_0020 | 0x3ff0_0490) { self.sync_crypto(); }
        if let Some(bus) = i2c {
            let (scl, sda) = I2C_SIGNALS[bus];
            self.gpio.set_output_signal(scl, true, false);
            self.gpio.set_output_signal(sda, true, false);
        }
        if matches!(addr, 0x3ff0_00c0 | 0x3ff0_00c4) {
            // IDF v5.5.4 register/soc/dport_reg.h:947,965 (I2S clocks),
            // 982,1000 (resets). Cache on writes, not in the per-tick DMA loop.
            for (port, bit) in [4, 21].into_iter().enumerate() {
                // Camera DMA must not survive a peripheral reset. Keep the
                // established PCM reset behavior unchanged in this slice.
                if self.dport.ram.read(0xc4) & (1 << bit) != 0 && self.i2s[port].camera_rx().is_some() {
                    self.i2s[port] = crate::i2s::ClassicI2s::for_port(port);
                }
                self.i2s[port].clock_enabled = self.dport.ram.read(0xc0) & (1 << bit) != 0
                    && self.dport.ram.read(0xc4) & (1 << bit) == 0;
            }
            self.ledc.clock_enabled = self.dport.ram.read(0xc0) & (1 << 11) != 0
                && self.dport.ram.read(0xc4) & (1 << 11) == 0;
            self.rmt.clock_enabled = self.dport.ram.read(0xc0) & (1 << 9) != 0
                && self.dport.ram.read(0xc4) & (1 << 9) == 0;
            for (group, bit) in [17, 20].into_iter().enumerate() {
                if addr == 0x3ff0_00c4 && v & (1 << bit) != 0 { self.mcpwm[group] = esp_periph::Mcpwm::new([32, 108][group], 9); }
                self.mcpwm[group].clock_enabled = self.dport.ram.read(0xc0) & (1 << bit) != 0
                    && self.dport.ram.read(0xc4) & (1 << bit) == 0;
                // A clocked group drives its six outputs (the matrix's OEN_SEL 0 leaves the enable
                // to the peripheral); their PWM waveform is reported by `pwm_output`, not synthesized.
                let enabled = self.mcpwm[group].clock_enabled;
                for signal in [32, 108][group]..[32, 108][group] + 6 { self.gpio.set_output_signal(signal, false, enabled); }
            }
            self.mcpwm_on = self.mcpwm.iter().any(|m| m.clock_enabled);
        }
        if matches!(addr >> 12, 0x3ff00 | 0x3ff59) { self.sync_ledc_outputs(); }
        if matches!(addr, 0x3ff0_00cc | 0x3ff0_00d0) {
            // IDF v5.5.4 dport_reg.h:1040-1043,1064,1069.
            self.wifi.clock_enabled = self.dport.ram.read(0xcc) & 0x406 == 0x406
                && self.dport.ram.read(0xd0) & (1 << 2) == 0;
            // DPORT_WIFI_CLK_EMAC_EN bit14 (dport_reg.h:1061) / DPORT_EMAC_RST bit7.
            self.emac.clock_enabled = self.dport.ram.read(0xcc) & (1 << 14) != 0
                && self.dport.ram.read(0xd0) & (1 << 7) == 0;
            self.emac_clock_on = self.emac.clock_enabled;
            self.refresh_optional(0x69);
        }
        if matches!(addr >> 12, 0x3ff00 | 0x3ff56) { self.sync_rmt_outputs(); }
        // RTC_CNTL CLK_CONF (0x3ff4_8070) selects the APB/CPU source and DPORT
        // CPUPERIOD_SEL (0x3ff0_003c) the PLL divider: both clock caches read
        // only these two words, so a write elsewhere cannot stale them.
        if matches!(addr, 0x3ff4_8070 | 0x3ff0_003c) { self.refresh_clock_caches(); }
    }
    /// GPIO input edges reach the pulse counter; its interrupt is cached like any optional device's.
    #[cold]
    #[inline(never)]
    fn pcnt_edges(&mut self) -> bool {
        let before = self.pcnt.irq();
        self.pcnt.matrix_edges_at(&mut self.gpio.gpio, self.clock.cycles());
        let changed = before != self.pcnt.irq();
        if changed { self.refresh_optional(0x57); }
        changed
    }
    pub fn tick(&mut self, cycles: u64) -> bool {
        let gpio_before = self.gpio.raw_status();
        let mut irq_changed = Dispatch::tick(self, cycles);
        let phase = self.apb_phase + cycles * (6 / self.apb_divider());
        self.apb_phase = phase % 6;
        let ticks = phase / 6;
        // These adapters use the manually scaled APB clock, not Dispatch's clock.
        // Compare only the devices being advanced; never scan all sources here.
        for timer in &mut self.timg {
            let before = timer.irq_sources();
            timer.tick(ticks);
            irq_changed |= before != timer.irq_sources();
        }
        // Pace queued host bytes. Only when some UART has any (off the hot path); cpu_scale_half() is half reference
        // ticks per CPU clock (12/6/3/2 = 40/80/160/240 MHz), so this is the current CPU clock.
        if self.uart.iter().any(|u| u.has_queued()) {
            let cpu_hz = self.uart_pace_hz();
            for uart in self.uart.iter_mut() { irq_changed |= uart.advance(cycles, cpu_hz); }
        }
        // MCPWM counts APB ticks like LEDC and RMT; its cached source follows the tick.
        if self.mcpwm_on {
            for (group, block) in [0x5e, 0x6c].into_iter().enumerate() {
                if self.mcpwm[group].clock() != Some(ClockDomain::Apb) { continue; }
                let before = self.mcpwm[group].irq_sources();
                self.mcpwm[group].tick(ticks);
                if before != self.mcpwm[group].irq_sources() { self.refresh_optional(block); irq_changed = true; }
            }
        }
        let ledc_before = self.ledc.irq_sources();
        let rmt_before = self.rmt.irq_sources();
        if self.ledc.clock() == Some(ClockDomain::Apb) { self.ledc.tick(ticks); }
        if self.rmt.clock() == Some(ClockDomain::Apb) { self.rmt.tick(ticks); }
        irq_changed |= ledc_before != self.ledc.irq_sources();
        irq_changed |= rmt_before != self.rmt.irq_sources();
        self.sync_ledc_outputs();
        self.sync_rmt_outputs();
        if !self.gpio.gpio.input_changes.is_empty() { irq_changed |= self.pcnt_edges(); }
        // Routed PWM/RMT outputs can also change GPIO edge/level interrupts.
        irq_changed | (gpio_before != self.gpio.raw_status())
    }
    /// Reference ticks per APB tick. IDF v5.5.4
    /// components/esp_hw_support/port/esp32/rtc_clk.c:373-389 sets APB=CPU
    /// on 40 MHz XTAL; components/esp_hw_support/include/esp_private/systimer.h:26
    /// uses LACT prescaler 20 there (40 on 80 MHz PLL APB).
    /// rtc_clk.c:391-404 also sets APB=CPU for RC_FAST. RC_FAST/APLL
    /// frequency remains approximated as XTAL (40 MHz); only PLL uses 80 MHz APB.
    pub(crate) fn apb_divider(&self) -> u64 {
        self.apb_divider_cached
    }
    /// Recompute the clock caches from the two source words (`refresh_clock_caches`
    /// callers: CLK_CONF/CPUPERIOD_SEL writes, construction, reboot RTC-RAM restore).
    pub(crate) fn refresh_clock_caches(&mut self) {
        let src = (self.rtc.0.ram.read(0x70) >> 27) & 3;
        self.apb_divider_cached = if src != 1 { 6 } else { 3 };
        self.cpu_scale_cached = if src == 1 {
            match self.dport.ram.read(0x3c) & 3 { 0 => 6, 1 => 3, 2 => 2, _ => 12 }
        } else { 12 };
    }
    /// Half reference ticks per CPU clock. IDF v5.5.4 clk_tree_ll.h:543-626,
    /// dport_reg.h:154-174 and rtc_cntl_reg.h:863-881: XTAL=40 MHz;
    /// PLL CPUPERIOD_SEL 0/1/2 selects 80/160/240 MHz. Unsupported clock
    /// sources/reserved PLL selections use XTAL; APLL/RC/dividers are not modeled.
    pub(crate) fn cpu_scale_half(&self) -> u64 {
        self.cpu_scale_cached
    }
    /// Whether a classic peripheral advances with time and neither `cycles_until_timer` nor
    /// `idle_skip_limit` bounds when it next acts (EX274 / EX283).
    pub(crate) fn untimed_activity(&self) -> bool {
        self.mcpwm_on
            || self.i2s.iter().any(|i| i.inner.rx_running() || i.inner.tx_running())
            || self.ledc.untimed_interrupt()
            || self.rmt.clock_enabled
            || (self.emac_clock_on && self.emac.active())
            || self.slc.dma_pending()
            || self.sdmmc.pending()
            || self.spi[0].slave_dma_busy()
            || self.spi[1].slave_dma_busy()
            || self.uart.iter().any(|u| u.has_queued())
    }

    pub fn source_status(&self, core: usize) -> [u32; 3] {
        let all = Dispatch::source_status(self);
        self.with_gpio_sources(core, &all)
    }
    fn with_gpio_sources(&self, core: usize, all: &[u32; 4]) -> [u32; 3] {
        let mut status = [all[0], all[1], all[2]];
        if self.gpio.irq(core, false) {
            status[SRC_GPIO / 32] |= 1 << (SRC_GPIO % 32);
        }
        if self.gpio.irq(core, true) {
            status[SRC_GPIO_NMI / 32] |= 1 << (SRC_GPIO_NMI % 32);
        }
        status
    }
    pub fn cpu_lines(&self, core: usize) -> u32 {
        self.dport.cpu_lines(core, &self.source_status(core))
    }
    pub(crate) fn all_cpu_lines(&self, out: &mut [u32]) {
        // Only GPIO has per-core source enables. Sample the other live devices
        // once per presentation, rather than once per CPU.
        let all = Dispatch::source_status(self);
        for (core, lines) in out.iter_mut().enumerate() {
            *lines = self.dport.cpu_lines(core, &self.with_gpio_sources(core, &all));
        }
    }
    /// The clock `tick`'s cycles run at for UART pacing (the current CPU clock).
    fn uart_pace_hz(&self) -> u64 { 480_000_000 / self.cpu_scale_half().max(1) }
    /// Cycles (of `tick`) until queued host UART input is due, so an idle core is not fast-forwarded past it.
    pub fn uart_input_deadline(&self) -> Option<u64> {
        if !self.uart.iter().any(|u| u.has_queued()) { return None; }
        let hz = self.uart_pace_hz();
        self.uart.iter().filter_map(|u| u.input_deadline(hz)).min()
    }
    pub fn cycles_until_timer(&self) -> u32 {
        let mut best = self.rtc.next_deadline().map_or(u64::MAX, |t| t.saturating_sub(1) * 1600);
        for timer in &self.timg {
            if let Some(t) = timer.next_deadline() {
                best = best.min(t.saturating_sub(1).saturating_mul(self.apb_divider()));
            }
        }
        for device in [&self.ledc as &dyn Device, &self.rmt as &dyn Device] {
            if let Some(t) = device.next_deadline() {
                best = best.min(t.saturating_sub(1).saturating_mul(self.apb_divider()));
            }
        }
        best.min(u64::from(u32::MAX)) as u32
    }
    #[inline]
    fn sync_ledc_outputs(&mut self) {
        let mut dirty = self.ledc.take_signal_updates();
        while dirty != 0 {
            let channel = dirty.trailing_zeros() as usize;
            dirty &= dirty - 1;
            let (level, enable) = self.ledc.signal_level(channel);
            self.gpio.set_output_signal(71 + channel, level, enable);
        }
    }
    #[inline]
    fn sync_rmt_outputs(&mut self) {
        for (channel, level) in std::mem::take(&mut self.rmt.outputs) {
            self.gpio.set_output_signal(crate::rmt::SIGNAL0 + channel, level, true);
        }
    }
    pub fn pwm_output(&self, pin: u32) -> Option<(f64, u32)> {
        let pin = pin as usize;
        if pin >= 40 || !self.gpio.matrix_pad(pin) || self.gpio.driven(pin).is_none() {
            return None;
        }
        let matrix = self.gpio.gpio.func_out_sel[pin];
        let Some(mut pwm) = self.ledc.pwm((matrix & 0x1ff) as usize) else {
            return self.mcpwm.iter().find_map(|m| m.output(&self.gpio.gpio, pin as u8));
        };
        if matrix & (1 << 9) != 0 {
            pwm.1 = 65535 - pwm.1;
        }
        Some(pwm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_reports_eco3_silicon_revision_v3_0() {
        // ESP-IDF v5.5.4 hal/esp32/efuse_hal.c:16-46: rev1, rev2 and SYSCON_DATE bit 31; 0b111 is v3.
        let mut p = Peripherals::new([0; 6]);
        let eco = (p.read32(0x3ff6_607c) >> 31) << 2 | (p.read32(0x3ff5_a014) >> 20 & 1) << 1 | p.read32(0x3ff5_a00c) >> 15 & 1;
        assert_eq!(eco, 0b111);
        assert_eq!(p.read32(0x3ff5_a014) >> 24 & 3, 0, "wafer minor version: v3.0, not v3.1");
        assert_eq!(p.read32(0x3ff6_607c), 0x9604_2000);
        p.write32(0x3ff6_6000, 0x1234);
        assert_eq!(p.read32(0x3ff6_6000), 0x1234, "the rest of SYSCON stays register RAM");
    }

    #[test]
    fn slc_links_are_always_parked_so_the_rom_download_boot_proceeds() {
        // The ROM's slc_init_attach writes TXLINK_STOP (bit 28) to SLC_0TX_LINK_REG and spins until PARK (bit 31) reads 1.
        // IDF v5.5.4 soc/esp32/include/soc/slc_reg.h: +0x3c 0RX_LINK, +0x40 0TX_LINK, +0x44 1RX_LINK, +0x48 1TX_LINK.
        let mut p = Peripherals::new([0; 6]);
        for reg in [0x3ff5_803c_u32, 0x3ff5_8040, 0x3ff5_8044, 0x3ff5_8048] {
            assert_ne!(p.read32(reg) & (1 << 31), 0, "{reg:#x} parked before anything is written");
            p.write32(reg, 1 << 28 | 0x1234);
            let v = p.read32(reg);
            assert_ne!(v & (1 << 31), 0, "{reg:#x} still parked after STOP");
            assert_eq!(v & (0b111 << 28), 0, "{reg:#x}: STOP/START/RESTART are strobes and read back 0");
            assert_eq!(v & 0xf_ffff, 0x1234, "{reg:#x}: the descriptor address is stored");
        }
        p.write32(0x3ff5_8000, 0xdead_beef);
        assert_eq!(p.read32(0x3ff5_8000), 0xdead_beef, "the rest of the SLC stays register RAM");
    }

    #[test]
    fn slc_link_start_doorbell_and_token_state() {
        // agent/guest-slaves-sdio: START unparks (no DONE bits are faked), STOP/CONF0_RST
        // re-park, INTVEC_TOHOST latches FRHOST, TOKEN counts follow WR/INC/INC_MORE.
        let mut p = Peripherals::new([0; 6]);
        let base = 0x3ff5_8000u32;
        p.write32(base + 0x40, (1 << 29) | 0x1234); // SLC_0TX_LINK START
        let v = p.read32(base + 0x40);
        assert_eq!(v & (1 << 31), 0, "link started: PARK clears");
        assert_eq!(v & 0xf_ffff, 0x1234);
        assert_eq!(p.read32(base + 0x04) & ((1 << 14) | (1 << 15) | (1 << 16) | (1 << 17)), 0, "no TX/RX completion is faked without a host");
        p.write32(base + 0x40, 1 << 28); // STOP
        assert_ne!(p.read32(base + 0x40) & (1 << 31), 0, "STOP re-parks");
        p.write32(base + 0x44, 1 << 29); // SLC_1RX_LINK START
        p.write32(base, 1 << 17); // CONF0 SLC1_RX_RST
        assert_ne!(p.read32(base + 0x44) & (1 << 31), 0, "CONF0 reset re-parks");
        p.write32(base + 0x0c, 0xff);    // SLC0 INT_ENA FRHOST byte
        p.write32(base + 0x4c, 0x05 | (0x40 << 16)); // INTVEC_TOHOST both SLCs
        assert_eq!(p.read32(base + 0x04) & 0xff, 0x05);
        assert_eq!(p.read32(base + 0x08) & 0xff, 0x05, "INT_ST = RAW & ENA");
        assert_eq!(p.read32(base + 0x14) & 0xff, 0x40);
        p.write32(base + 0x10, 0x05);    // SLC0 INT_CLR
        assert_eq!(p.read32(base + 0x04) & 0xff, 0);
        p.write32(base + 0x50, (1 << 12) | 7);       // TOKEN0 WR 7
        p.write32(base + 0x50, 1 << 13);             // INC
        p.write32(base + 0x50, (1 << 14) | 5);       // INC_MORE 5
        assert_eq!((p.read32(base + 0x50) >> 16) & 0xfff, 13);
    }

    #[test]
    fn slc_send_chain_reaches_host_queue_with_rx_done() {
        // RX link = slave->host send (sdio_slave_ll send_*): owned chain -> host queue,
        // RX_DONE|RX_EOF, owners written back under CONF0 RX_AUTO_WRBACK (bit 6).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let (d0, d1, buf0, buf1) = (0x3ffb_0000u32, 0x3ffb_0010, 0x3ffb_1000, 0x3ffb_1100);
        b.write32(base, 1 << 6).unwrap(); // SLC0_RX_AUTO_WRBACK (sdio_slave_ll_init sets it)
        b.write32(base + 0x0c, (1 << 16) | (1 << 17)).unwrap(); // INT_ENA RX_DONE|RX_EOF
        b.write32(buf0, u32::from_le_bytes(*b"hell")).unwrap();
        b.write8(buf0 + 4, b'o').unwrap();
        b.write32(buf1, u32::from_le_bytes(*b" wor")).unwrap();
        b.write32(buf1 + 4, u32::from_le_bytes([b'l', b'd', b'!', 0])).unwrap();
        let desc = |len: u32, size: u32, eof: bool| (1 << 31) | (eof as u32) << 30 | len << 12 | size;
        b.write32(d0, desc(5, 8, false)).unwrap();
        b.write32(d0 + 4, buf0).unwrap();
        b.write32(d0 + 8, d1).unwrap();
        b.write32(d1, desc(7, 16, true)).unwrap();
        b.write32(d1 + 4, buf1).unwrap();
        b.write32(d1 + 8, 0).unwrap();
        b.write32(base + 0xe4, (1 << 20) | 12).unwrap(); // LEN_CONF WR 12
        assert_eq!(b.read32(base + 0xe8).unwrap(), 12, "SLC0_LENGTH");
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap(); // SLC_0RX_LINK START
        let raw = b.read32(base + 0x04).unwrap();
        assert_ne!(raw & (1 << 16), 0, "RX_DONE: buffer sent (raw {raw:#x})");
        assert_ne!(raw & (1 << 17), 0, "RX_EOF: packet finished");
        assert_eq!(b.periph.slc.take_host_packets(), vec![b"hello world!".to_vec()]);
        assert_eq!(b.dma_read_word(d0).unwrap() >> 31, 0, "owner written back");
        assert_eq!(b.dma_read_word(d1).unwrap() >> 31, 0, "owner written back");
        assert_eq!(b.periph.slc.irq_sources(), 1, "SLC0 source 10 asserted (RX_DONE enabled)");
        assert_eq!((b.periph.source_status(0)[0] >> SRC_SLC0) & 1, 1, "source 10 in source_status");
        b.write32(base + 0x10, (1 << 16) | (1 << 17)).unwrap(); // INT_CLR
        assert_eq!(b.periph.slc.irq_sources(), 0);
    }

    #[test]
    fn slc_recv_inject_fills_descriptor_with_tx_done() {
        // TX link = host->slave receive (sdio_slave_ll recv_*): host packet fills owned
        // descriptors, length/EOF writeback, TX_DONE|TX_SUC_EOF.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let (d0, buf) = (0x3ffb_2000u32, 0x3ffb_3000);
        b.write32(base + 0x0c, (1 << 14) | (1 << 15)).unwrap(); // INT_ENA TX_DONE|TX_SUC_EOF
        b.write32(d0, (1 << 31) | 64).unwrap(); // owner, size 64, length 0
        b.write32(d0 + 4, buf).unwrap();
        b.write32(d0 + 8, 0).unwrap();
        b.write32(base + 0x40, (1 << 29) | (d0 & 0xf_ffff)).unwrap(); // SLC_0TX_LINK START
        assert!(!b.periph.slc.slave_host_push(&[]), "empty packet refused");
        let packet: Vec<u8> = (0..20u8).map(|i| i.wrapping_mul(3).wrapping_add(1)).collect();
        assert!(b.periph.slc.slave_host_push(&packet));
        b.tick(64);
        let raw = b.read32(base + 0x04).unwrap();
        assert_ne!(raw & (1 << 14), 0, "TX_DONE: buffer filled (raw {raw:#x})");
        assert_ne!(raw & (1 << 15), 0, "TX_SUC_EOF: packet finished");
        let w0 = b.dma_read_word(d0).unwrap();
        assert_eq!(w0 >> 31, 0, "descriptor handed back to CPU");
        assert_eq!((w0 >> 12) & 0xfff, packet.len() as u32, "length writeback");
        assert_ne!(w0 & (1 << 30), 0, "EOF set on the packet's last descriptor");
        assert_eq!(w0 & 0xfff, 64, "size preserved");
        for (i, chunk) in packet.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(b.dma_read_word(buf + 4 * i as u32).unwrap().to_le_bytes()[..4], *chunk, "payload word {i}");
        }
        assert_eq!(b.periph.slc.irq_sources(), 1, "SLC0 source 10 (TX_DONE enabled)");
    }

    #[test]
    fn slc_peer_round_trip_send_then_host_reply_across_descriptors() {
        // Peer scenario the single-direction tests do not cover: the guest SENDS a packet
        // (RX link chain -> host queue, exact bytes), the peer host takes it and pushes a
        // reply back (TX link), which must fill RECEIVE descriptors ACROSS a chain
        // (4+4+4 of a 12-byte reply, EOF + length writeback only on the last), and a second
        // host packet then continues into the next descriptor of the same started link
        // without any re-START. Host side is driven only through the queue seam
        // (take_host_packets / slave_host_push); the SDIO CMD5/52/53 peer is external.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let int_all = (1 << 14) | (1 << 15) | (1 << 16) | (1 << 17); // TX_DONE|TX_SUC_EOF|RX_DONE|RX_EOF
        b.write32(base, 1 << 6).unwrap(); // SLC0_RX_AUTO_WRBACK
        b.write32(base + 0x0c, int_all).unwrap();
        // Guest->host chain: "hello world!" over two owned descriptors.
        let (d0, d1, buf0, buf1) = (0x3ffb_0000u32, 0x3ffb_0010, 0x3ffb_1000, 0x3ffb_1100);
        b.write32(buf0, u32::from_le_bytes(*b"hell")).unwrap();
        b.write8(buf0 + 4, b'o').unwrap();
        b.write32(buf1, u32::from_le_bytes(*b" wor")).unwrap();
        b.write32(buf1 + 4, u32::from_le_bytes([b'l', b'd', b'!', 0])).unwrap();
        let desc = |len: u32, size: u32, eof: bool| (1 << 31) | (eof as u32) << 30 | len << 12 | size;
        b.write32(d0, desc(5, 8, false)).unwrap();
        b.write32(d0 + 4, buf0).unwrap();
        b.write32(d0 + 8, d1).unwrap();
        b.write32(d1, desc(7, 16, true)).unwrap();
        b.write32(d1 + 4, buf1).unwrap();
        b.write32(d1 + 8, 0).unwrap();
        // Host->guest chain: four owned descriptors, sizes 4/4/16/16.
        let (r0, r1, r2, r3) = (0x3ffb_2000u32, 0x3ffb_2010, 0x3ffb_2020, 0x3ffb_2030);
        let (rb0, rb1, rb2, rb3) = (0x3ffb_3000u32, 0x3ffb_3100, 0x3ffb_3200, 0x3ffb_3300);
        for (r, buf, next, size) in [(r0, rb0, r1, 4u32), (r1, rb1, r2, 4), (r2, rb2, r3, 16), (r3, rb3, 0, 16)] {
            b.write32(r, (1 << 31) | size).unwrap(); // owner, size, length 0
            b.write32(r + 4, buf).unwrap();
            b.write32(r + 8, next).unwrap();
        }
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap(); // SLC_0RX_LINK START (send)
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap(); // SLC_0TX_LINK START (recv)
        b.tick(64);
        let sent = b.periph.slc.take_host_packets();
        assert_eq!(sent, vec![b"hello world!".to_vec()], "guest packet reaches the peer host byte-exact");
        assert_ne!(b.read32(base + 0x04).unwrap() & ((1 << 16) | (1 << 17)), 0, "RX_DONE|RX_EOF on send");
        b.write32(base + 0x10, int_all).unwrap(); // INT_CLR before the reply
        assert_eq!(b.periph.slc.irq_sources(), 0);
        // Peer replies with the upper-cased packet (12 bytes: 4 + 4 + 4 across r0/r1/r2).
        let reply: Vec<u8> = sent[0].iter().map(|c| c.to_ascii_uppercase()).collect();
        assert!(b.periph.slc.slave_host_push(&reply));
        b.tick(64);
        let raw = b.read32(base + 0x04).unwrap();
        assert_ne!(raw & (1 << 14), 0, "TX_DONE: reply buffers filled (raw {raw:#x})");
        assert_ne!(raw & (1 << 15), 0, "TX_SUC_EOF: reply packet finished");
        assert_eq!(raw & ((1 << 16) | (1 << 17)), 0, "no new send completion");
        for (r, buf, take, eof, size) in [(r0, rb0, 4u32, false, 4u32), (r1, rb1, 4, false, 4), (r2, rb2, 4, true, 16)] {
            let w0 = b.dma_read_word(r).unwrap();
            assert_eq!(w0 >> 31, 0, "descriptor handed back to the guest");
            assert_eq!((w0 >> 12) & 0xfff, take, "per-descriptor length writeback");
            assert_eq!(w0 & (1 << 30) != 0, eof, "EOF only on the packet's last descriptor");
            assert_eq!(w0 & 0xfff, size, "size preserved");
            let at = if r == r0 { 0 } else if r == r1 { 4 } else { 8 };
            let got: Vec<u8> = (0..take).map(|i| b.read8(buf + i).unwrap()).collect();
            assert_eq!(got, reply[at..at + take as usize], "reply slice in descriptor buffer");
        }
        assert_eq!(b.dma_read_word(r3).unwrap() >> 31, 1, "r3 still owned: continuation untouched");
        // Second host packet continues into r3 on the same started link, no re-START.
        b.write32(base + 0x10, int_all).unwrap();
        assert!(b.periph.slc.slave_host_push(b"again"));
        b.tick(64);
        let w3 = b.dma_read_word(r3).unwrap();
        assert_eq!(w3 >> 31, 0, "continuation descriptor handed back");
        assert_eq!((w3 >> 12) & 0xfff, 5, "continuation length writeback");
        assert_ne!(w3 & (1 << 30), 0, "EOF on the continuation packet");
        let got: Vec<u8> = (0..5).map(|i| b.read8(rb3 + i).unwrap()).collect();
        assert_eq!(got, b"again");
        assert_ne!(b.read32(base + 0x04).unwrap() & (1 << 14), 0, "TX_DONE for the second packet");
        assert_eq!(b.periph.slc.irq_sources(), 1, "SLC0 source asserted (TX_DONE enabled)");
    }

    #[test]
    fn slc_owner0_and_wild_pointers_stop_without_panic() {
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let base = 0x3ff5_8000u32;
        // owner=0: the walk stops at once, nothing delivered, no completion bits.
        let mut b = SocBus::new(0, [0; 6]);
        let d0 = 0x3ffb_0000u32;
        b.write32(d0, 5 << 12 | 8).unwrap(); // owner clear
        b.write32(d0 + 4, 0x3ffb_1000).unwrap();
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap();
        assert!(b.periph.slc.take_host_packets().is_empty(), "unowned descriptor sends nothing");
        assert_eq!(b.read32(base + 0x04).unwrap() & ((1 << 16) | (1 << 17)), 0, "no RX completion faked");
        assert_eq!(b.dma_read_word(d0).unwrap(), 5 << 12 | 8, "descriptor untouched");
        // Wild link address (outside the DRAM DMA window): stops, descriptor-error bit only.
        let mut b = SocBus::new(0, [0; 6]);
        b.write32(base + 0x3c, (1 << 29) | 0xbeef).unwrap();
        assert!(b.periph.slc.take_host_packets().is_empty());
        assert_eq!(b.read32(base + 0x04).unwrap() & (1 << 16), 0, "no RX_DONE on a wild link address");
        assert_ne!(b.read32(base + 0x04).unwrap() & (1 << 20), 0, "RX_DSCR_ERR latched");
        // Wild buffer pointer on an owned descriptor: no delivery, no panic.
        let mut b = SocBus::new(0, [0; 6]);
        b.write32(d0, (1 << 31) | (1 << 30) | 4 << 12 | 4).unwrap();
        b.write32(d0 + 4, 0x4000_0000).unwrap(); // IROM window, not DMA DRAM
        b.write32(d0 + 8, 0).unwrap();
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap();
        assert!(b.periph.slc.take_host_packets().is_empty());
        assert_ne!(b.read32(base + 0x04).unwrap() & (1 << 20), 0, "RX_DSCR_ERR on wild buffer");
        assert_eq!(b.dma_read_word(d0).unwrap() >> 31, 1, "ownership kept on error");
    }

    /// Test-side SDIO host peer for the classic SLC queue seam. No CMD5/52/53 bus side exists to
    /// model (classic SLC has no on-chip SDIO host; the peer is external hardware), so the peer
    /// drives the seam exactly as an ESP-Hosted-style host would: drain completed guest->host
    /// packets with `take_host_packets`, push host->guest packets with `slave_host_push`.
    /// Framing as implemented by `SocBus::slc_send`: NO header bytes cross the seam. A drained
    /// packet is the raw concatenation of the guest descriptors' `length` payload bytes in chain
    /// order, terminated by the EOF descriptor; descriptor word0 (size[11:0]/length[23:12]/
    /// offset[28:24]/sosf/eof/owner, sdio_slave_ll_desc_t) is guest-local DMA state and is never
    /// emitted. Packet boundaries survive the host queue intact, so peer reassembly is the
    /// identity over each drained packet. `slave_host_push` is likewise packet-atomic: the seam
    /// has no partial-push API, partiality lives on the guest descriptor-availability side.
    struct SlcHostPeer;
    impl SlcHostPeer {
        fn drain(b: &mut crate::bus::SocBus) -> Vec<Vec<u8>> { b.periph.slc.take_host_packets() }
        fn push(b: &mut crate::bus::SocBus, data: &[u8]) -> bool { b.periph.slc.slave_host_push(data) }
        fn write_guest(b: &mut crate::bus::SocBus, addr: u32, bytes: &[u8]) {
            use xtensa_lx7::bus::Bus as _;
            for (i, &c) in bytes.iter().enumerate() { b.write8(addr + i as u32, c).unwrap(); }
        }
        fn read_guest(b: &mut crate::bus::SocBus, addr: u32, len: usize) -> Vec<u8> {
            use xtensa_lx7::bus::Bus as _;
            (0..len).map(|i| b.read8(addr + i as u32).unwrap()).collect()
        }
        #[allow(clippy::too_many_arguments)]
        fn desc(b: &mut crate::bus::SocBus, at: u32, buf: u32, next: u32, size: u32, len: u32, eof: bool, owner: bool) {
            use xtensa_lx7::bus::Bus as _;
            let w0 = (owner as u32) << 31 | (eof as u32) << 30 | len << 12 | size;
            b.write32(at, w0).unwrap();
            b.write32(at + 4, buf).unwrap();
            b.write32(at + 8, next).unwrap();
        }
        fn check_desc(b: &mut crate::bus::SocBus, at: u32, size: u32, len: u32, eof: bool) {
            let w0 = b.dma_read_word(at).unwrap();
            assert_eq!(w0 >> 31, 0, "descriptor handed back to the guest");
            assert_eq!(w0 & 0xfff, size, "size preserved in writeback");
            assert_eq!((w0 >> 12) & 0xfff, len, "length writeback");
            assert_eq!(w0 & (1 << 30) != 0, eof, "EOF writeback");
        }
        fn reassemble(packet: &[u8], original: &[u8]) {
            assert_eq!(packet.len(), original.len(), "no framing bytes added or stripped at the seam");
            assert_eq!(packet.first(), original.first(), "first wire byte is payload[0]: no header prefix");
            assert_eq!(packet, original, "peer reassembly is byte-exact");
        }
    }

    #[test]
    fn slc_peer_drains_multidescriptor_send_and_reassembles_without_framing() {
        // Guest sends TWO back-to-back packets on one started RX (send) link: packet A over
        // three descriptors (3+5+4, EOF only on the last), packet B chained off A's EOF
        // descriptor (2+6) with no re-START. The peer drains both via the host queue and
        // reassembles each byte-exact; per the framing documented on SlcHostPeer the seam
        // emits raw payload only, so the first drained byte is payload[0].
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        b.write32(base, 1 << 6).unwrap(); // SLC0_RX_AUTO_WRBACK
        b.write32(base + 0x0c, (1 << 16) | (1 << 17)).unwrap(); // INT_ENA RX_DONE|RX_EOF
        let packet_a: Vec<u8> = (0..12u8).map(|i| 0xa0u8.wrapping_add(i)).collect();
        let packet_b: Vec<u8> = (0..8u8).map(|i| 0x50u8.wrapping_add(i.wrapping_mul(7))).collect();
        let (a0, a1, a2, b0, b1) = (0x3ffb_0000u32, 0x3ffb_0010, 0x3ffb_0020, 0x3ffb_0030, 0x3ffb_0040);
        let (ba0, ba1, ba2, bb0, bb1) = (0x3ffb_1000u32, 0x3ffb_1100, 0x3ffb_1200, 0x3ffb_1300, 0x3ffb_1400);
        SlcHostPeer::write_guest(&mut b, ba0, &packet_a[0..3]);
        SlcHostPeer::write_guest(&mut b, ba1, &packet_a[3..8]);
        SlcHostPeer::write_guest(&mut b, ba2, &packet_a[8..12]);
        SlcHostPeer::write_guest(&mut b, bb0, &packet_b[0..2]);
        SlcHostPeer::write_guest(&mut b, bb1, &packet_b[2..8]);
        SlcHostPeer::desc(&mut b, a0, ba0, a1, 8, 3, false, true);
        SlcHostPeer::desc(&mut b, a1, ba1, a2, 8, 5, false, true);
        SlcHostPeer::desc(&mut b, a2, ba2, b0, 8, 4, true, true); // EOF desc chains into packet B
        SlcHostPeer::desc(&mut b, b0, bb0, b1, 8, 2, false, true);
        SlcHostPeer::desc(&mut b, b1, bb1, 0, 8, 6, true, true);
        b.write32(base + 0x3c, (1 << 29) | (a0 & 0xf_ffff)).unwrap(); // SLC_0RX_LINK START, once
        b.tick(64);
        let got = SlcHostPeer::drain(&mut b);
        assert_eq!(got.len(), 2, "both back-to-back packets reach the peer, oldest first");
        SlcHostPeer::reassemble(&got[0], &packet_a);
        SlcHostPeer::reassemble(&got[1], &packet_b);
        let raw = b.read32(base + 0x04).unwrap();
        assert_eq!(raw & ((1 << 16) | (1 << 17)), (1 << 16) | (1 << 17), "RX_DONE|RX_EOF latched (raw {raw:#x})");
        assert_eq!(raw & ((1 << 14) | (1 << 15)), 0, "no receive completion on the send link");
        // Auto-writeback clears only the owner bit: size/length/EOF stay as the guest wrote them.
        for (d, len, eof) in [(a0, 3, false), (a1, 5, false), (a2, 4, true), (b0, 2, false), (b1, 6, true)] {
            SlcHostPeer::check_desc(&mut b, d, 8, len, eof);
        }
        assert_eq!(b.periph.slc.irq_sources(), 1, "SLC0 source 10 asserted (RX_DONE enabled)");
        assert!(SlcHostPeer::drain(&mut b).is_empty(), "queue drained by the peer");
    }

    #[test]
    fn slc_peer_reply_splits_across_descriptors_and_packets_run_without_restart() {
        // Peer replies on the TX (receive) link: packet 1 (10 bytes) splits 2+3+5 across the
        // first three descriptors with EOF/length writeback only where due, then packets 2
        // (4+2) and 3 (8) continue into the remaining descriptors of the SAME started link,
        // no re-START. Guest payload slices must be byte-exact in every descriptor buffer.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let tx_bits = (1 << 14) | (1 << 15); // TX_DONE|TX_SUC_EOF
        b.write32(base + 0x0c, tx_bits).unwrap(); // INT_ENA TX_DONE|TX_SUC_EOF
        let sizes = [2u32, 3, 5, 4, 4, 8];
        let descs: Vec<u32> = (0..6).map(|i| 0x3ffb_2000 + 0x10 * i).collect();
        let bufs: Vec<u32> = (0..6).map(|i| 0x3ffb_3000 + 0x100 * i).collect();
        for (i, (&size, (&d, &buf))) in sizes.iter().zip(descs.iter().zip(&bufs)).enumerate() {
            let next = descs.get(i + 1).copied().unwrap_or(0);
            SlcHostPeer::desc(&mut b, d, buf, next, size, 0, false, true);
        }
        b.write32(base + 0x40, (1 << 29) | (descs[0] & 0xf_ffff)).unwrap(); // SLC_0TX_LINK START, once
        let reply = |seed: u8, mul: u8, len: u8| -> Vec<u8> { (0..len).map(|i| seed.wrapping_add(i.wrapping_mul(mul))).collect() };
        // Packet 1: 10 bytes over descriptors 0..=2.
        let p1 = reply(0x30, 3, 10);
        assert!(SlcHostPeer::push(&mut b, &p1), "peer packet 1 queued");
        b.tick(64);
        let raw = b.read32(base + 0x04).unwrap();
        assert_ne!(raw & (1 << 14), 0, "TX_DONE for packet 1 (raw {raw:#x})");
        assert_ne!(raw & (1 << 15), 0, "TX_SUC_EOF for packet 1");
        let mut at = 0usize;
        for (i, take) in [(0usize, 2usize), (1, 3), (2, 5)] {
            SlcHostPeer::check_desc(&mut b, descs[i], sizes[i], take as u32, i == 2);
            assert_eq!(SlcHostPeer::read_guest(&mut b, bufs[i], take), p1[at..at + take], "packet 1 slice in descriptor {i}");
            at += take;
        }
        for (i, &d) in descs.iter().enumerate().skip(3) { assert_eq!(b.dma_read_word(d).unwrap() >> 31, 1, "descriptor {i} still owned: untouched"); }
        // Packet 2: 6 bytes over descriptors 3..=4, same started link.
        b.write32(base + 0x10, tx_bits).unwrap(); // INT_CLR
        assert_eq!(b.periph.slc.irq_sources(), 0);
        let p2 = reply(0x70, 5, 6);
        assert!(SlcHostPeer::push(&mut b, &p2), "peer packet 2 queued");
        b.tick(64);
        assert_ne!(b.read32(base + 0x04).unwrap() & tx_bits, 0, "TX_DONE|TX_SUC_EOF for packet 2");
        SlcHostPeer::check_desc(&mut b, descs[3], sizes[3], 4, false);
        SlcHostPeer::check_desc(&mut b, descs[4], sizes[4], 2, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, bufs[3], 4), p2[0..4]);
        assert_eq!(SlcHostPeer::read_guest(&mut b, bufs[4], 2), p2[4..6]);
        assert_eq!(b.dma_read_word(descs[5]).unwrap() >> 31, 1, "descriptor 5 still owned");
        // Packet 3: 8 bytes in descriptor 5 alone, still no re-START.
        b.write32(base + 0x10, tx_bits).unwrap();
        let p3 = reply(0xb0, 9, 8);
        assert!(SlcHostPeer::push(&mut b, &p3), "peer packet 3 queued");
        b.tick(64);
        assert_ne!(b.read32(base + 0x04).unwrap() & tx_bits, 0, "TX_DONE|TX_SUC_EOF for packet 3");
        SlcHostPeer::check_desc(&mut b, descs[5], sizes[5], 8, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, bufs[5], 8), p3);
        assert_eq!(b.periph.slc.irq_sources(), 1, "SLC0 source asserted (TX_DONE enabled)");
    }

    #[test]
    fn slc_peer_short_rx_ring_holds_packet_until_rest_of_ring_offered() {
        // Negative/partial path through the peer: a 10-byte host packet against a ring whose
        // first descriptor covers only 4 bytes (the rest not yet offered, owner=0). Existing
        // semantics asserted as-is: `slc_recv` pre-walks capacity atomically, so the packet
        // WAITS whole in the host queue — no partial fill, no TX_DONE/TX_SUC_EOF, and notably
        // no TX_DSCR_ERR latched for a merely-short ring. That last point diverges from a
        // partial-fill-then-error reading of the headers; recorded here as a finding, not
        // fixed (the packet is preserved intact for delivery once the ring is extended).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let tx_bits = (1 << 14) | (1 << 15) | (1 << 19); // TX_DONE|TX_SUC_EOF|TX_DSCR_ERR
        b.write32(base + 0x0c, tx_bits).unwrap();
        let (r0, r1, rb0, rb1) = (0x3ffb_2000u32, 0x3ffb_2010, 0x3ffb_3000, 0x3ffb_3100);
        SlcHostPeer::write_guest(&mut b, rb0, &[0xee; 16]);
        SlcHostPeer::write_guest(&mut b, rb1, &[0xee; 16]);
        SlcHostPeer::desc(&mut b, r0, rb0, r1, 4, 0, false, true);
        SlcHostPeer::desc(&mut b, r1, rb1, 0, 6, 0, false, false); // rest of ring not offered yet
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap(); // SLC_0TX_LINK START
        let packet: Vec<u8> = (0..10u8).map(|i| 0x40u8.wrapping_add(i.wrapping_mul(11))).collect();
        assert!(SlcHostPeer::push(&mut b, &packet));
        b.tick(64);
        let raw = b.read32(base + 0x04).unwrap();
        assert_eq!(raw & tx_bits, 0, "short ring: packet waits, no completion and no TX_DSCR_ERR (raw {raw:#x})");
        let w0 = b.dma_read_word(r0).unwrap();
        assert_eq!((w0 >> 31, (w0 >> 12) & 0xfff), (1, 0), "first descriptor untouched, still owned");
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 10), vec![0xee; 10], "no partial fill of buffer 0");
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb1, 6), vec![0xee; 6], "no partial fill of buffer 1");
        // Guest offers the rest of the ring; the held packet now fills across both descriptors.
        SlcHostPeer::desc(&mut b, r1, rb1, 0, 6, 0, false, true);
        b.tick(64);
        assert_eq!(b.read32(base + 0x04).unwrap() & ((1 << 14) | (1 << 15)), (1 << 14) | (1 << 15), "TX_DONE|TX_SUC_EOF once the ring covers the packet");
        assert_eq!(b.read32(base + 0x04).unwrap() & (1 << 19), 0, "still no TX_DSCR_ERR");
        SlcHostPeer::check_desc(&mut b, r0, 4, 4, false);
        SlcHostPeer::check_desc(&mut b, r1, 6, 6, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 4), packet[0..4]);
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb1, 6), packet[4..10]);
    }


    #[test]
    fn slc_send_holds_packet_when_host_queue_full_until_drained() {
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let (d0, d1, buf0, buf1) = (0x3ffb_0000u32, 0x3ffb_0010, 0x3ffb_1000, 0x3ffb_1100);
        for _ in 0..ClassicSlc::QUEUE_CAP { b.periph.slc.host_out.push(vec![0xEE]); }
        b.write32(base, 1 << 6).unwrap();
        b.write32(base + 0x0c, (1 << 16) | (1 << 17)).unwrap();
        b.write32(buf0, u32::from_le_bytes(*b"hell")).unwrap();
        b.write8(buf0 + 4, b'o').unwrap();
        b.write32(buf1, u32::from_le_bytes(*b" wor")).unwrap();
        b.write32(buf1 + 4, u32::from_le_bytes([b'l', b'd', b'!', 0])).unwrap();
        let desc = |len: u32, size: u32, eof: bool| (1 << 31) | (eof as u32) << 30 | len << 12 | size;
        b.write32(d0, desc(5, 8, false)).unwrap();
        b.write32(d0 + 4, buf0).unwrap();
        b.write32(d0 + 8, d1).unwrap();
        b.write32(d1, desc(7, 16, true)).unwrap();
        b.write32(d1 + 4, buf1).unwrap();
        b.write32(d1 + 8, 0).unwrap();
        b.write32(base + 0xe4, (1 << 20) | 12).unwrap();
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap(); // START (write path steps)
        let raw = b.read32(base + 0x04).unwrap();
        assert_eq!(raw & ((1 << 16) | (1 << 17)), 0, "no RX_DONE/RX_EOF while held (raw {raw:#x})");
        assert_ne!(b.dma_read_word(d0).unwrap() >> 31, 0, "owner held while the host queue is full");
        let drained = b.periph.slc.take_host_packets();
        assert_eq!(drained.len(), ClassicSlc::QUEUE_CAP);
        b.tick(64);
        let raw = b.read32(base + 0x04).unwrap();
        assert_ne!(raw & (1 << 16), 0, "RX_DONE after the queue drains");
        assert_eq!(b.dma_read_word(d0).unwrap() >> 31, 0, "owner written back after drain");
        assert_eq!(b.periph.slc.take_host_packets(), vec![b"hello world!".to_vec()]);
    }

    #[test]
    fn slc_peer_push_beyond_host_queue_cap_rejected_guest_unchanged() {
        // Negative path: the host->guest queue is bounded (ClassicSlc::QUEUE_CAP). Pushes past
        // the cap (and oversize/empty packets) return false and change nothing: queued packets
        // keep their order and guest DRAM/latches are untouched. Proof: after filling the
        // queue and getting rejected, the FIRST queued packet is still the one delivered.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        assert!(!SlcHostPeer::push(&mut b, &vec![0xaau8; ClassicSlc::MAX_FRAME + 1]), "oversize packet refused");
        assert!(!SlcHostPeer::push(&mut b, &[]), "empty packet refused");
        let (r0, rb0) = (0x3ffb_2000u32, 0x3ffb_3000);
        SlcHostPeer::write_guest(&mut b, rb0, &[0x5a; 8]);
        SlcHostPeer::desc(&mut b, r0, rb0, 0, 64, 0, false, true); // guest ring staged, link not started
        for i in 0..ClassicSlc::QUEUE_CAP {
            let pkt = [i as u8, 0xa5, i as u8];
            assert!(SlcHostPeer::push(&mut b, &pkt), "packet {i} within cap");
        }
        assert!(!SlcHostPeer::push(&mut b, b"overflow"), "push beyond QUEUE_CAP rejected");
        assert!(!SlcHostPeer::push(&mut b, &[9, 9, 9]), "queue still full: another push rejected");
        assert_eq!(b.dma_read_word(r0).unwrap(), (1 << 31) | 64, "guest descriptor unchanged by rejected pushes");
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 8), vec![0x5a; 8], "guest buffer unchanged");
        assert_eq!(b.read32(base + 0x04).unwrap(), 0, "no completion/error latched by rejected pushes");
        // Start the receive link: queued packet 0 (not any rejected packet) is delivered first.
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap(); // SLC_0TX_LINK START
        b.tick(64);
        assert_ne!(b.read32(base + 0x04).unwrap() & ((1 << 14) | (1 << 15)), 0, "TX_DONE|TX_SUC_EOF for packet 0");
        SlcHostPeer::check_desc(&mut b, r0, 64, 3, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 3), [0, 0xa5, 0], "first queued packet delivered intact, in order");
    }

    /// CMD52 argument (SDIO spec §5.1): write/func/raw/addr[25:9]/data[7:0].
    fn sdio_cmd52_arg(write: bool, func: u32, raw: bool, addr: u32, data: u8) -> u32 {
        ((write as u32) << 31) | func << 28 | (raw as u32) << 27 | addr << 9 | data as u32
    }
    fn sdio_cmd52_read(b: &mut crate::bus::SocBus, func: u32, addr: u32) -> Option<u8> {
        b.periph.slc.sdio_cmd52(sdio_cmd52_arg(false, func, false, addr, 0)).map(|r| r as u8)
    }
    fn sdio_cmd52_write(b: &mut crate::bus::SocBus, func: u32, addr: u32, data: u8) -> Option<u32> {
        b.periph.slc.sdio_cmd52(sdio_cmd52_arg(true, func, false, addr, data))
    }
    /// CMD5(arg 0) -> CMD5(OCR) -> CMD3 -> CMD7 to the Command state (protocol doc steps 4-6).
    fn sdio_handshake(b: &mut crate::bus::SocBus) {
        assert_eq!(b.periph.slc.sdio_cmd5(0), Some(0x20ff_8000), "R4: 2 functions, OCR, not ready");
        assert_eq!(b.periph.slc.sdio_cmd5(0x00ff_8000), Some(0xa0ff_8000), "R4: ready once OCR is offered");
        assert_eq!(b.periph.slc.sdio_cmd3(), Some(0x0001_0000), "R6: RCA 1");
        assert_eq!(b.periph.slc.sdio_cmd7(0x0001_0000), Some(3 << 9 | 1 << 8), "R1b from standby");
    }

    #[test]
    fn sdio_peer_cmd5_handshake_gating_and_hinf_readback() {
        // Peer host: only CMD5 (and the pre-init IO reset) is answered in Inactive; CMD52/53
        // need Command. CMD5 arg 0 reports the OCR unready, polling with the OCR reports
        // ready (esp_sdio_slave_protocol.rst:60-68). Guest HINF resets read back sourced
        // values, and the guest's sdio_ver=0x232 write (`sdio_slave_ll_init_version`) shows
        // up split across CCCR 0x00/0x01.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        assert_eq!(b.periph.slc.sdio_cmd3(), None, "no CMD3 before CMD5");
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x07), None, "no CMD52 in Inactive");
        // Protocol step 1: SDIO reset before CMD0/CMD5 (esp_sdio_slave_protocol.rst:48).
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x06, 0x08), Some(ClassicSlc::R5_CMD | 8));
        assert_eq!(b.periph.slc.sdio_cmd5(0), Some(0x20ff_8000), "R4 ready=0 after bare CMD5");
        assert_eq!(b.periph.slc.card_state, ClassicCardState::Inactive);
        assert_eq!(b.periph.slc.sdio_cmd5(0x00ff_8000).map(|r| r & (1 << 31)), Some(1 << 31), "R4 IORDY set");
        assert_eq!(b.periph.slc.card_state, ClassicCardState::Init);
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x07), None, "no CMD52 in Init");
        assert_eq!(b.periph.slc.sdio_cmd3(), Some(0x0001_0000));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x07), None, "no CMD52 in Standby");
        assert_eq!(b.periph.slc.sdio_cmd7(0x0002_0000), None, "CMD7 with wrong RCA refused");
        assert_eq!(b.periph.slc.card_state, ClassicCardState::Standby);
        assert_eq!(b.periph.slc.sdio_cmd7(0x0001_0000), Some(3 << 9 | 1 << 8));
        assert_eq!(b.periph.slc.card_state, ClassicCardState::Command);
        assert_eq!(b.periph.slc.sdio_cmd5(0x00ff_8000), None, "no CMD5 in Command");
        // HINF guest readback (DR_REG_HINF_BASE 0x3ff4b000, reg_base.h:26).
        assert_eq!(b.read32(0x3ff4_b000).unwrap(), 0x2222_6666, "CFG_DATA0 reset (sdio_hinf_reg.h:12-23)");
        assert_eq!(b.read32(0x3ff4_b004).unwrap(), 0x0111_0011, "CFG_DATA1 reset: VER 0x111, CD_ENABLE, ENABLE");
        b.write32(0x3ff4_b004, (0x232 << 16) | (1 << 4) | 1).unwrap(); // sdio_slave_ll_init_version
        assert_eq!(b.read32(0x3ff4_b004).unwrap() >> 16 & 0xfff, 0x232);
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x00), Some(0x20), "CCCR rev from SDIO_VER low bits");
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x01), Some(0x03), "SDIO_VER>>4 & 0xf (shared-core split)");
        // Clearing HINF SDIO_ENABLE silences the card; restoring it answers again.
        b.write32(0x3ff4_b004, (0x232 << 16) | (1 << 4)).unwrap();
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x00), None, "SDIO_ENABLE=0: no CMD52 response");
        b.write32(0x3ff4_b004, (0x232 << 16) | (1 << 4) | 1).unwrap();
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x00), Some(0x20));
    }

    #[test]
    fn sdio_peer_cmd52_cccr_write_read_and_func1_registers() {
        // After the handshake the host drives CCCR with CMD52 (bus width, IO enable/ready,
        // interrupt enable, block sizes — protocol doc steps 7-11) and reaches SLCHOST
        // through function 1 (TOKEN_RDATA reads the guest's SLC0 tokens, CONF_W7 byte 0
        // interrupts the guest, INTVEC_TOHOST bits land in host INT_RAW/INT_ST).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let hinf = 0x3ff4_b000u32;
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        b.write32(hinf + 4, (0x232 << 16) | (1 << 4) | 1).unwrap();
        // CCCR capability + CIS pointer (spec §6.9; CIS_ADDR 0x1000 shared-core precedent).
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x08), Some(0x17));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x09), Some(0x00));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x0a), Some(0x10));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x0b), Some(0x00));
        // Bus interface control: write/read, and read-after-write returns the stored value.
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x07, 0x02).map(|r| r as u8), Some(0x02), "non-raw R5 carries the written byte");
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x07), Some(0x02), "4-bit mode stored");
        let raw = b.periph.slc.sdio_cmd52(sdio_cmd52_arg(true, 0, true, 0x07, 0x83)).map(|r| r as u8);
        assert_eq!(raw, Some(0x83 & 0xe3), "RAW read-after-write (CD_DISABLE bit survives the mask)");
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x07, 0x02).map(|r| r as u8), Some(0x02));
        // IO enable/ready: host enables fn1; ready follows the guest's HINF IOREADY1.
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x02, 0x02).map(|r| r as u8), Some(0x02));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x03), Some(0x00), "fn1 not ready until the guest says so");
        let cfg1 = b.read32(hinf + 4).unwrap();
        b.write32(hinf + 4, cfg1 | (1 << 1)).unwrap(); // sdio_slave_ll_set_ioready(1)
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x03), Some(0x02), "IOR fn1 bit");
        assert_ne!(b.read32(hinf + 4).unwrap() & (1 << 11), 0, "HINF IOENABLE1 RO follows CCCR IOE");
        // Interrupt enable + block sizes (protocol steps 9-11).
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x04, 0x03).map(|r| r as u8), Some(0x03));
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x04), Some(0x03));
        for (addr, val) in [(0x10, 0x00), (0x11, 0x02), (0x110, 0x00), (0x111, 0x02)] {
            assert_eq!(sdio_cmd52_write(&mut b, 0, addr, val).map(|r| r as u8), Some(val), "CCCR {addr:#x} write");
            assert_eq!(sdio_cmd52_read(&mut b, 0, addr), Some(val), "CCCR {addr:#x} readback");
        }
        // Unknown function: R5 FUNCTION flag, data byte 0.
        let bad = b.periph.slc.sdio_cmd52(sdio_cmd52_arg(false, 3, false, 0x00, 0));
        assert_eq!(bad, Some(ClassicSlc::R5_CMD | ClassicSlc::R5_FUNCTION));
        // Function 1: TOKEN_RDATA mirrors the guest's SLC0 TOKEN0/1 counts.
        b.write32(base + 0x50, (1 << 12) | 5).unwrap(); // TOKEN0 WR 5
        b.write32(base + 0x54, (1 << 12) | 9).unwrap(); // TOKEN1 WR 9
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x44), Some(0x05), "TOKEN_RDATA token0 byte");
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x46), Some(0x09), "TOKEN_RDATA token1 byte");
        assert_eq!(b.read32(host + 0x44).unwrap(), (9 << 16) | 5, "guest SLCHOST TOKEN_RDATA readback");
        // Host->guest interrupt byte (CONF_W7 low byte) latches SLC0 FRHOST; readback masked.
        assert_eq!(sdio_cmd52_write(&mut b, 1, 0x8c, 0xa5).map(|r| r as u8), Some(0xa5));
        assert_eq!(b.read32(base + 0x04).unwrap() & 0xff, 0xa5, "SLC0 INT_RAW FRHOST from CONF_W7");
        assert_eq!(b.read32(host + 0x8c).unwrap() & 0xff, 0, "CONF_W7 low byte auto-clears");
        b.write32(base + 0x10, 0xff).unwrap(); // INT_CLR the FRHOST byte
        // Slave->host: INTVEC_TOHOST lands in SLCHOST INT_RAW; FUNC1_INT_ENA gates INT_ST
        // and the DAT1 interrupt (IEN=3 above).
        b.write32(base + 0x4c, 0x05).unwrap();
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x50), Some(0x05), "host INT_RAW byte 0");
        assert_eq!(sdio_cmd52_write(&mut b, 1, 0xdc, 0x05).map(|r| r as u8), Some(0x05));
        assert_eq!(b.read32(host + 0x58).unwrap(), 0x05, "guest INT_ST = RAW & FUNC1_INT_ENA");
        assert!(b.periph.slc.sdio_host_interrupt(), "DAT1 asserted: pending + enabled + IEN");
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x05), Some(0x02), "CCCR INT_PENDING fn1 bit");
        b.write32(host + 0xd4, 0x01).unwrap(); // guest INT_CLR bit 0
        assert_eq!(b.read32(host + 0x58).unwrap(), 0x04);
        assert!(b.periph.slc.sdio_host_interrupt(), "bit 2 still pending");
        // IO reset (CCCR 0x06 = 0x08): card back to Inactive, CCCR enables cleared.
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x06, 0x08).map(|r| r as u8), Some(0x08));
        assert_eq!(b.periph.slc.card_state, ClassicCardState::Inactive);
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x02), None, "CMD52 unanswered until CMD5 again");
        assert_eq!(b.periph.slc.sdio_cmd5(0x00ff_8000).map(|r| r >> 31), Some(1), "ready again after reset+CMD5");
    }

    /// CMD53 argument (spec §5.3): write/func/block/incr/addr[25:9]/count[8:0].
    fn sdio_cmd53_arg(write: bool, func: u32, block: bool, incr: bool, addr: u32, count: u32) -> u32 {
        ((write as u32) << 31) | func << 28 | (block as u32) << 27 | (incr as u32) << 26 | addr << 9 | count
    }

    #[test]
    fn sdio_peer_cmd53_byte_mode_read_write_and_underflow() {
        // Byte-mode CMD53 against the FIFO window: reads pull the guest's queued packet
        // (PKT_LEN + RX_NEW_PACKET announced it), writes queue one packet the TX link then
        // DMA-fills. Reading with nothing queued zero-fills and latches RX_UDF (protocol:
        // past the packet, zero filled). Packet window = 0x1F800 - address (protocol:168).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        // No phase open: data calls are inert.
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut [0u8; 4]), 0);
        assert_eq!(b.periph.slc.sdio_cmd53_write(&[1, 2, 3]), 0);
        // Guest sends "hello sdio!" on the RX (send) link and announces its length.
        b.write32(base, 1 << 6).unwrap(); // SLC0_RX_AUTO_WRBACK
        let (d0, buf0) = (0x3ffb_0000u32, 0x3ffb_1000);
        SlcHostPeer::write_guest(&mut b, buf0, b"hello sdio!");
        SlcHostPeer::desc(&mut b, d0, buf0, 0, 64, 11, true, true);
        b.write32(base + 0xe4, (1 << 20) | 11).unwrap(); // LEN_CONF WR 11
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap(); // RX link START
        b.tick(64);
        assert_eq!(b.read32(host + 0x60).unwrap(), 11, "SLCHOST PKT_LEN guest readback");
        assert_ne!(b.read32(host + 0x50).unwrap() & (1 << 23), 0, "RX_NEW_PACKET announced");
        assert_eq!(b.periph.slc.host_peek_len(), Some(11), "packet waits in the sending queue");
        // Host reads it back with a byte-mode CMD53 in two chunks.
        let arg = sdio_cmd53_arg(false, 1, false, true, ClassicSlc::SDIO_FIFO_END - 11, 11);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut first = [0u8; 5];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut first), 5);
        assert!(b.periph.slc.sdio_cmd53_active(), "phase continues across host reads");
        let mut rest = [0u8; 6];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut rest), 6);
        assert!(!b.periph.slc.sdio_cmd53_active());
        let mut got = first.to_vec();
        got.extend_from_slice(&rest);
        assert_eq!(got, b"hello sdio!", "CMD53 read bytes are the guest packet, exact");
        assert!(b.periph.slc.take_host_packets().is_empty(), "read consumed the queue packet");
        // Host writes "reply" (5 bytes, split calls): one packet for the guest TX link.
        let (r0, rb0) = (0x3ffb_2000u32, 0x3ffb_3000);
        SlcHostPeer::desc(&mut b, r0, rb0, 0, 64, 0, false, true);
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap(); // TX link START
        let arg = sdio_cmd53_arg(true, 1, false, true, ClassicSlc::SDIO_FIFO_END - 5, 5);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        assert_eq!(b.periph.slc.sdio_cmd53_write(b"re"), 2);
        b.tick(64);
        assert_eq!(b.read32(base + 0x04).unwrap() & ((1 << 14) | (1 << 15)), 0, "packet still open: no DMA yet");
        assert_eq!(b.periph.slc.sdio_cmd53_write(b"ply"), 3);
        b.tick(64);
        assert_eq!(b.read32(base + 0x04).unwrap() & ((1 << 14) | (1 << 15)), (1 << 14) | (1 << 15));
        SlcHostPeer::check_desc(&mut b, r0, 64, 5, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 5), b"reply", "CMD53 write bytes DMA-filled byte-exact");
        // Underflow: read with an empty sending queue -> zeros + RX_UDF (host-visible).
        b.write32(host + 0xd4, u32::MAX).unwrap(); // INT_CLR all host bits
        let arg = sdio_cmd53_arg(false, 1, false, true, ClassicSlc::SDIO_FIFO_END - 4, 4);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut z = [0xffu8; 4];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut z), 4);
        assert_eq!(z, [0; 4], "underflow zero-fill");
        assert_ne!(b.read32(host + 0x50).unwrap() & (1 << 16), 0, "RX_UDF latched for the guest");
        // Unknown function: R5 FUNCTION flag, no phase.
        let arg = sdio_cmd53_arg(false, 3, false, true, 0, 4);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_CMD | ClassicSlc::R5_FUNCTION));
        assert!(!b.periph.slc.sdio_cmd53_active());
    }

    #[test]
    fn sdio_peer_cmd53_block_mode_combo_and_window_discard() {
        // Block mode (count x 512 after CCCR fn1 block size is set), the protocol's
        // block+byte combo for one 1031-byte packet (esp_sdio_slave_protocol.rst:178-181),
        // and discarding write bytes past the packet window (protocol:172).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        sdio_handshake(&mut b);
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x110, 0x00).map(|r| r as u8), Some(0));
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x111, 0x02).map(|r| r as u8), Some(2));
        let pattern: Vec<u8> = (0..1031u32).map(|i| ((i * 7 + 3) & 0xff) as u8).collect();
        // Guest queues the first 1024 bytes as one send packet.
        b.write32(base, 1 << 6).unwrap();
        let (d0, buf0) = (0x3ffb_0000u32, 0x3ffb_1000);
        SlcHostPeer::write_guest(&mut b, buf0, &pattern[..1024]);
        SlcHostPeer::desc(&mut b, d0, buf0, 0, 1024, 1024, true, true);
        b.write32(base + 0xe4, (1 << 20) | 1024).unwrap();
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap();
        b.tick(64);
        let arg = sdio_cmd53_arg(false, 1, true, true, ClassicSlc::SDIO_FIFO_END - 1024, 2);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN), "block read 2x512");
        let mut block = vec![0u8; 1024];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut block[..512]), 512);
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut block[512..]), 512);
        assert_eq!(block, pattern[..1024], "block-mode read byte-exact");
        // Combo write: block 1024 (window 1031) then byte 7 closes the same packet.
        let (r0, r1, rb0, rb1) = (0x3ffb_2000u32, 0x3ffb_2010, 0x3ffb_3000, 0x3ffb_3400);
        SlcHostPeer::desc(&mut b, r0, rb0, r1, 512, 0, false, true);
        SlcHostPeer::desc(&mut b, r1, rb1, 0, 600, 0, false, true);
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap(); // TX link START
        let arg = sdio_cmd53_arg(true, 1, true, true, ClassicSlc::SDIO_FIFO_END - 1031, 2);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN), "combo block leg opens 1031 window");
        assert_eq!(b.periph.slc.sdio_cmd53_write(&pattern[..1024]), 1024);
        b.tick(64);
        assert_eq!(b.read32(base + 0x04).unwrap() & (1 << 14), 0, "no TX_DONE before the packet closes");
        let arg = sdio_cmd53_arg(true, 1, false, true, ClassicSlc::SDIO_FIFO_END - 7, 7);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN), "combo byte leg");
        assert_eq!(b.periph.slc.sdio_cmd53_write(&pattern[1024..]), 7);
        b.tick(64);
        assert_ne!(b.read32(base + 0x04).unwrap() & ((1 << 14) | (1 << 15)), 0, "TX_DONE|TX_SUC_EOF on combo packet");
        SlcHostPeer::check_desc(&mut b, r0, 512, 512, false);
        SlcHostPeer::check_desc(&mut b, r1, 600, 519, true);
        let mut got = SlcHostPeer::read_guest(&mut b, rb0, 512);
        got.extend(SlcHostPeer::read_guest(&mut b, rb1, 519));
        assert_eq!(got, pattern, "1031-byte combo packet reassembled byte-exact in guest DRAM");
        // Past-window write bytes are discarded: 20 offered, window 12, guest gets 12.
        let (r2, rb2) = (0x3ffb_2040u32, 0x3ffb_3800);
        SlcHostPeer::desc(&mut b, r2, rb2, 0, 64, 0, false, true);
        SlcHostPeer::write_guest(&mut b, rb2, &[0xee; 20]);
        b.write32(base + 0x10, (1 << 14) | (1 << 15)).unwrap(); // INT_CLR
        // Continue the started TX link: r1 chained to r2 by the guest beforehand is not
        // modelled here; restart the link at r2 instead (guest re-START is legal).
        b.write32(base + 0x40, (1 << 29) | (r2 & 0xf_ffff)).unwrap();
        let offered: Vec<u8> = (0..20u8).map(|i| 0xc0 + i).collect();
        let arg = sdio_cmd53_arg(true, 1, false, true, ClassicSlc::SDIO_FIFO_END - 12, 20);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        assert_eq!(b.periph.slc.sdio_cmd53_write(&offered), 20, "phase consumes all 20 requested bytes");
        b.tick(64);
        SlcHostPeer::check_desc(&mut b, r2, 64, 12, true);
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb2, 12), offered[..12], "only the packet window crossed");
    }

    #[test]
    fn sdio_peer_slchost_guest_status_bits_and_shared_storage() {
        // Item 3: the guest polls SLCHOST (0x3ff55000) for token edges and DMA progress;
        // the host reads the same bits over CMD52; shared CONF registers are one storage
        // written from either side (sdio_slc_host_reg.h offsets; protocol shared regs).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        // Token edges: TOKEN1 0->1 (0TO1 bit 11), INC 1->2 and WR 2->0 fire nothing,
        // TOKEN0 0->1 (bit 10) then 1->0 (1TO0 bit 8).
        b.write32(base + 0x54, (1 << 12) | 1).unwrap(); // TOKEN1 WR 1
        b.write32(base + 0x54, 1 << 13).unwrap(); // INC -> 2
        b.write32(base + 0x54, 1 << 12).unwrap(); // WR 0 (from 2: no edge)
        b.write32(base + 0x50, (1 << 12) | 1).unwrap(); // TOKEN0 WR 1
        b.write32(base + 0x50, 1 << 12).unwrap(); // TOKEN0 WR 0 -> 1TO0
        let raw = b.read32(host + 0x50).unwrap();
        assert_ne!(raw & (1 << 11), 0, "TOKEN1_0TO1 guest-visible");
        assert_ne!(raw & (1 << 10), 0, "TOKEN0_0TO1 guest-visible");
        assert_ne!(raw & (1 << 8), 0, "TOKEN0_1TO0 guest-visible");
        assert_eq!(raw & (1 << 9), 0, "TOKEN1_1TO0 only from exactly 1");
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x51), Some(0x0d), "host reads INT_RAW byte 1 (bits 8,10,11)");
        b.write32(host + 0xd4, 0xff00).unwrap(); // guest INT_CLR bits 8-15
        assert_eq!(b.read32(host + 0x50).unwrap() & 0xff00, 0, "guest INT_CLR clears host bits");
        // Shared storage: guest CONF_W0 word, host byte write into it, guest readback.
        b.write32(host + 0x6c, 0xdead_beef).unwrap();
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x6c), Some(0xef));
        assert_eq!(sdio_cmd52_write(&mut b, 1, 0x6d, 0x11).map(|r| r as u8), Some(0x11));
        assert_eq!(b.read32(host + 0x6c).unwrap(), 0xdead_11ef, "one storage, both sides");
        assert_eq!(b.read32(host + 0x90).unwrap(), 0, "PKT_LEN0 plain storage reset 0");
        // DMA progress bits: guest send packet -> RX_SOF|RX_EOF|RX_START; host packet
        // filled into the guest -> TX_START. (RX_NEW_PACKET from LEN_CONF: item-2 test.)
        b.write32(base, 1 << 6).unwrap();
        let (d0, buf0, r0, rb0) = (0x3ffb_0000u32, 0x3ffb_1000, 0x3ffb_2000, 0x3ffb_3000);
        SlcHostPeer::write_guest(&mut b, buf0, b"ping");
        SlcHostPeer::desc(&mut b, d0, buf0, 0, 16, 4, true, true);
        b.write32(base + 0xe4, (1 << 20) | 4).unwrap();
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap();
        SlcHostPeer::desc(&mut b, r0, rb0, 0, 64, 0, false, true);
        b.write32(base + 0x40, (1 << 29) | (r0 & 0xf_ffff)).unwrap();
        b.tick(64);
        let raw = b.read32(host + 0x50).unwrap();
        assert_eq!(raw & ((1 << 12) | (1 << 13) | (1 << 14)), (1 << 12) | (1 << 13) | (1 << 14), "RX_SOF|RX_EOF|RX_START after send (raw {raw:#x})");
        assert!(b.periph.slc.slave_host_push(b"pong"));
        b.tick(64);
        let raw = b.read32(host + 0x50).unwrap();
        assert_ne!(raw & (1 << 15), 0, "TX_START after receive fill (raw {raw:#x})");
        assert_eq!(SlcHostPeer::read_guest(&mut b, rb0, 4), b"pong");
    }

    #[test]
    fn sdio_peer_slchost_pf_prefetch_peek_follows_sending_queue() {
        // Item 1: SLC0 PF_VALID (TOKEN_RDATA bit 12) + PF_DATA (0x48) peek the next
        // sending-queue word at the CMD53 cursor without consuming it; RX_PF_VALID
        // (INT_RAW bit 18) latches on send completion. PF_EOF reads 0 (encoding
        // unsourced) and SLC1 PF (0x4c) reads 0 (single queue, no per-SLC split).
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        // Empty queue: invalid, zero data, no interrupt latched.
        assert_eq!(b.read32(host + 0x44).unwrap() & (1 << 12), 0, "PF_VALID=0 with an empty queue");
        assert_eq!(b.read32(host + 0x48).unwrap(), 0, "PF_DATA=0 with an empty queue");
        assert_eq!(b.read32(host + 0x50).unwrap() & (1 << 18), 0, "RX_PF_VALID not latched");
        // Guest writes to the RO prefetch registers are ignored.
        b.write32(host + 0x48, u32::MAX).unwrap();
        b.write32(host + 0x44, u32::MAX).unwrap();
        assert_eq!(b.read32(host + 0x48).unwrap(), 0, "PF_DATA is RO");
        // Guest sends "hello sdio!" (11 bytes) on the RX (send) link.
        b.write32(base, 1 << 6).unwrap();
        let (d0, buf0) = (0x3ffb_0000u32, 0x3ffb_1000);
        SlcHostPeer::write_guest(&mut b, buf0, b"hello sdio!");
        SlcHostPeer::desc(&mut b, d0, buf0, 0, 64, 11, true, true);
        b.write32(base + 0x3c, (1 << 29) | (d0 & 0xf_ffff)).unwrap();
        b.tick(64);
        let hell = u32::from_le_bytes(*b"hell");
        assert_ne!(b.read32(host + 0x44).unwrap() & (1 << 12), 0, "PF_VALID=1 after send");
        assert_eq!(b.read32(host + 0x44).unwrap() >> 28, 0, "PF_EOF nibble reads 0 (encoding deferred)");
        assert_eq!(b.read32(host + 0x48).unwrap(), hell, "PF_DATA is the next queue word");
        assert_eq!(b.read32(host + 0x48).unwrap(), hell, "PF read is a peek: repeat read unchanged");
        assert_eq!(b.read32(host + 0x4c).unwrap(), 0, "SLC1 PF reads 0");
        assert_ne!(b.read32(host + 0x50).unwrap() & (1 << 18), 0, "RX_PF_VALID latched on send");
        // The host sees the same word over CMD52 function 1 (bytes 0x48..0x4b).
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x48), Some(b'h'));
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x4b), Some(b'l'));
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x45), Some(0x10), "TOKEN_RDATA byte 1 carries PF_VALID (bit 12)");
        // INT_ST follows FUNC1_INT_ENA bit 18 like the other host bits.
        b.write32(host + 0xdc, 1 << 18).unwrap();
        assert_ne!(b.read32(host + 0x58).unwrap() & (1 << 18), 0, "RX_PF_VALID in INT_ST when enabled");
        b.write32(host + 0xd4, 1 << 18).unwrap(); // INT_CLR
        assert_eq!(b.read32(host + 0x50).unwrap() & (1 << 18), 0, "INT_CLR clears RX_PF_VALID");
        assert_ne!(b.read32(host + 0x44).unwrap() & (1 << 12), 0, "queue still valid after the latch clears");
        // CMD53 consumption advances the peek: 5 bytes read, PF shows the next word.
        let arg = sdio_cmd53_arg(false, 1, false, true, ClassicSlc::SDIO_FIFO_END - 11, 11);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut head = [0u8; 5];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut head), 5);
        assert_eq!(&head, b"hello");
        assert_eq!(b.read32(host + 0x48).unwrap(), u32::from_le_bytes(*b" sdi"), "PF follows the CMD53 cursor");
        let mut rest = [0u8; 6];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut rest), 6);
        assert_eq!(&rest, b" sdio!");
        assert_eq!(b.read32(host + 0x44).unwrap() & (1 << 12), 0, "PF_VALID=0 once the packet is consumed");
        assert_eq!(b.read32(host + 0x48).unwrap(), 0);
        // Short tail: a 2-byte packet zero-pads the PF word.
        let (d1, buf1) = (0x3ffb_0010u32, 0x3ffb_1100);
        SlcHostPeer::write_guest(&mut b, buf1, b"ab");
        SlcHostPeer::desc(&mut b, d1, buf1, 0, 64, 2, true, true);
        b.write32(base + 0x3c, (1 << 29) | (d1 & 0xf_ffff)).unwrap();
        b.tick(64);
        assert_eq!(b.read32(host + 0x48).unwrap(), u32::from_le_bytes([b'a', b'b', 0, 0]), "short packet zero-pads PF_DATA");
        assert_ne!(b.read32(host + 0x44).unwrap() & (1 << 12), 0, "PF_VALID for the short packet");
    }

    #[test]
    fn sdio_peer_slchost_rd_retry_deferred_trigger_and_threshold_storage() {
        // Item 2 (BLOCKED trigger): RD_RETRY's layout/clear/enable are sourced and work
        // through the generic host_raw path, but no IDF v5.5.4 ll/driver code defines
        // what latches it (thresholds are guest-side SLC registers, sdio_slc_reg.h
        // +0x98/+0xd8 below). Pinned current behaviour: a CMD53 FIFO underflow latches
        // RX_UDF only — never RD_RETRY — even with the RD_RETRY enable bit set, and
        // INT_CLR of bit 24 is a harmless no-op. The threshold words themselves are
        // plain guest storage either side can write/read.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff5_8000u32;
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        // Guest threshold storage: RX_DSCR_CONF (SLC+0x98) carries SLC0_RD_RETRY_
        // THRESHOLD bits 15:5 and SLC1 bits 31:21; TX_DSCR_CONF (+0xd8) WR bits 10:0.
        let rx_conf = (0x55u32 << 5) | (0x2a << 21);
        b.write32(base + 0x98, rx_conf).unwrap();
        b.write32(base + 0xd8, 0x123).unwrap();
        assert_eq!(b.read32(base + 0x98).unwrap(), rx_conf, "RD_RETRY threshold fields are guest storage");
        assert_eq!(b.read32(base + 0xd8).unwrap(), 0x123, "WR_RETRY_THRESHOLD is guest storage");
        // Enable RD_RETRY + RX_UDF host interrupts, then underflow the sending FIFO.
        assert_eq!(sdio_cmd52_write(&mut b, 0, 0x04, 0x03).map(|r| r as u8), Some(0x03), "CCCR IEN master+fn1");
        b.write32(host + 0xdc, ClassicSlc::HINT_RD_RETRY | ClassicSlc::HINT_RX_UDF).unwrap();
        let arg = sdio_cmd53_arg(false, 1, false, true, ClassicSlc::SDIO_FIFO_END - 4, 4);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut z = [0xffu8; 4];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut z), 4);
        assert_eq!(z, [0; 4], "underflow zero-fill (existing semantics)");
        let raw = b.read32(host + 0x50).unwrap();
        assert_ne!(raw & ClassicSlc::HINT_RX_UDF, 0, "RX_UDF latched on underflow");
        assert_eq!(raw & ClassicSlc::HINT_RD_RETRY, 0, "RD_RETRY never latches: trigger unsourced/deferred");
        assert_eq!(b.read32(host + 0x58).unwrap() & ClassicSlc::HINT_RD_RETRY, 0, "not in INT_ST either");
        assert!(b.periph.slc.sdio_host_interrupt(), "RX_UDF still asserts DAT1 through FUNC1_INT_ENA");
        // Clear semantics already sourced/generic: INT_CLR bit 24 clears (nothing) and
        // leaves the other latched bits untouched.
        b.write32(host + 0xd4, ClassicSlc::HINT_RD_RETRY).unwrap();
        assert_ne!(b.read32(host + 0x50).unwrap() & ClassicSlc::HINT_RX_UDF, 0, "RD_RETRY clear does not disturb RX_UDF");
    }

    #[test]
    fn sdio_peer_slchost_apbwin_registers_storage_only_trigger_deferred() {
        // Item 3 (BLOCKED trigger): APBWIN WDATA/CONF/RDATA layouts are sourced
        // (sdio_slc_host_reg.h:2663-2697) but no ll/driver/host code in IDF v5.5.4
        // defines the triggered access (address base, width, START self-clear,
        // completion), so WDATA/CONF stay shared storage, RDATA is RO reading 0,
        // and START performs no access. Pinned: an overflowing CONF write does
        // not disturb a guest register, from either side.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let host = 0x3ff5_5000u32;
        sdio_handshake(&mut b);
        b.write32(host + 0x6c, 0x1122_3344).unwrap(); // CONF_W0 witness word
        // Guest stages a "write 0xdeadbeef to CONF_W0" APBWIN window and starts it.
        b.write32(host + 0x100, 0xdead_beef).unwrap();
        b.write32(host + 0x104, (1 << 29) | (1 << 28) | 0x6c).unwrap();
        assert_eq!(b.read32(host + 0x6c).unwrap(), 0x1122_3344, "APBWIN START performed no access (deferred)");
        assert_eq!(b.read32(host + 0x108).unwrap(), 0, "APBWIN_RDATA reads 0");
        // WDATA/CONF are one storage shared with the host (CMD52 function-1 bytes).
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x104), Some(0x6c), "host reads APBWIN_ADDR byte");
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x107), Some(0x30), "host reads START|WR bits");
        assert_eq!(sdio_cmd52_read(&mut b, 1, 0x100), Some(0xef), "host reads APBWIN_WDATA byte");
        // RDATA ignores writes from both sides (RO, sdio_slc_host_reg.h:2692).
        b.write32(host + 0x108, u32::MAX).unwrap();
        assert_eq!(sdio_cmd52_write(&mut b, 1, 0x108, 0xff).map(|r| r as u8), Some(0xff));
        let arg = sdio_cmd53_arg(true, 1, false, true, 0x108, 4);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        assert_eq!(b.periph.slc.sdio_cmd53_write(&[0xaa; 4]), 4);
        assert_eq!(b.read32(host + 0x108).unwrap(), 0, "APBWIN_RDATA stays 0 through CMD52/CMD53 writes");
    }

    #[test]
    fn sdio_peer_slchost_cis_conf_served_at_cis36() {
        // Item 4 (partially unblocked 2026-12-15): HINF CIS_CONF0..7 (+0x20..+0x3c)
        // reset to all-ones (sdio_hinf_reg.h:149-155, :205-211) and serve CIS
        // addresses 36-67 LE by byte lane (ESP32-C61 TRM v1.0 Register 31.4 +
        // esp32c6 sdio_hinf_reg.h comments on the same-named classic registers;
        // see `cccr_read`). The hardware-generated CIS prefix (0-35, 68+) is not
        // documented for classic silicon and still reads 0. Function-2 FIFO data
        // and infinite CMD53 block transfers likewise stay deferred (protocol
        // FIFO is function 1; classic TRM §26.3.2); both are pinned below.
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let hinf = 0x3ff4_b000u32;
        sdio_handshake(&mut b);
        for off in (0x20..0x40).step_by(4) {
            assert_eq!(b.read32(hinf + off).unwrap(), u32::MAX, "CIS_CONF at +{off:#x} resets all-ones");
        }
        let cis = ClassicSlc::SDIO_CIS_ADDR;
        // Unwritten words serve their all-ones reset at CIS 40-43 (CIS_CONF1).
        assert_eq!(sdio_cmd52_read(&mut b, 0, cis + 40), Some(0xff), "CIS_CONF1 reset byte at CIS 40");
        assert_eq!(sdio_cmd52_read(&mut b, 0, cis + 67), Some(0xff), "CIS_CONF7 reset byte at CIS 67");
        // Guest programs tuple-shaped words; storage reads them back...
        b.write32(hinf + 0x20, u32::from_le_bytes([0x01, 0x03, 0xd9, 0x01])).unwrap();
        assert_eq!(b.read32(hinf + 0x20).unwrap(), u32::from_le_bytes([0x01, 0x03, 0xd9, 0x01]));
        b.write32(hinf + 0x24, u32::from_le_bytes([0x20, 0x04, 0x66, 0x66])).unwrap();
        // ...and the host reads them at CIS 36-43, LE byte lanes, pointer intact.
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x09), Some(0x00), "CIS pointer byte 0");
        assert_eq!(sdio_cmd52_read(&mut b, 0, 0x0a), Some(0x10), "CIS pointer byte 1 (0x1000)");
        for (i, &want) in [0x01u8, 0x03, 0xd9, 0x01, 0x20, 0x04, 0x66, 0x66].iter().enumerate() {
            assert_eq!(sdio_cmd52_read(&mut b, 0, cis + 36 + i as u32), Some(want), "CIS_CONF byte at CIS {}", 36 + i);
        }
        // CMD53 across the CIS area serves the same words (prefix zeros included).
        let arg = sdio_cmd53_arg(false, 0, false, true, cis + 34, 8);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut cisb = [0xffu8; 8];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut cisb), 8);
        assert_eq!(cisb, [0, 0, 0x01, 0x03, 0xd9, 0x01, 0x20, 0x04], "CMD53 CIS 34-41: prefix 0, then CIS_CONF0/1 head");
        // The undeferred prefix (CIS 0-35) and past-67 area still read 0.
        assert_eq!(sdio_cmd52_read(&mut b, 0, cis), Some(0), "CIS tuple byte 0 still deferred");
        assert_eq!(sdio_cmd52_read(&mut b, 0, cis + 35), Some(0), "CIS byte 35 still deferred");
        assert_eq!(sdio_cmd52_read(&mut b, 0, cis + 68), Some(0), "CIS byte 68 still deferred");
        // Function 2 has no FIFO model: CMD52/CMD53 register reads return 0.
        assert_eq!(sdio_cmd52_read(&mut b, 2, 0x00), Some(0), "func2 register reads 0");
        let arg = sdio_cmd53_arg(false, 2, false, true, 0, 4);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_TRN));
        let mut fb = [0xffu8; 4];
        assert_eq!(b.periph.slc.sdio_cmd53_read(&mut fb), 4);
        assert_eq!(fb, [0; 4], "func2 CMD53 reads zero-fill (no FIFO data model)");
        // Infinite block transfers (block count 0) are RANGE-refused, not modelled.
        let arg = sdio_cmd53_arg(false, 1, true, true, ClassicSlc::SDIO_FIFO_END - 4, 0);
        assert_eq!(b.periph.slc.sdio_cmd53(arg), Some(ClassicSlc::R5_CMD | ClassicSlc::R5_RANGE), "block count 0 = infinite: deferred");
        assert!(!b.periph.slc.sdio_cmd53_active());
    }

    #[test]
    fn uart_autobaud_reports_a_sync_pattern_the_roms_formula_turns_into_115200() {
        // ROM uart_baudrate_detect: waits for UART_RXD_CNT (+0x30) > 127, then divisor*16 = ((high + low) << 3) + 144.
        let mut p = Peripherals::new([0; 6]);
        let uart0 = 0x3ff4_0000_u32;
        assert_eq!(p.read32(uart0 + 0x30), 0, "no edges counted before anything arrives");
        p.write32(uart0 + 0x18, 0x401); // UART_AUTOBAUD_EN | glitch filter, as the ROM writes it
        assert_eq!(p.read32(uart0 + 0x30), 0, "enabled but nothing received yet");
        p.uart[0].host_input(&[0x55; 20]); // esptool's sync pattern
        assert!(p.read32(uart0 + 0x30) > 127, "enough edges for the ROM to stop waiting");
        let (low, high) = (p.read32(uart0 + 0x28), p.read32(uart0 + 0x2c));
        assert_eq!(((low + high) << 3) + 144, 16 * (80_000_000 / 115_200), "the ROM recovers the 115200 divisor");
        p.write32(uart0 + 0x18, 0); // the ROM disables the detector when it is done
        assert_eq!(p.read32(uart0 + 0x30), 0);
    }

    #[test]
    fn uart_rx_full_interrupt_falls_when_the_fifo_is_read_below_the_threshold() {
        // The mask ROM's UART interrupt handler services the pair's other UART by reading its FIFO only; the
        // interrupt must deassert by itself or the ROM's dispatcher re-enters the handler forever.
        let mut p = Peripherals::new([0; 6]);
        let uart0 = 0x3ff4_0000_u32;
        p.write32(uart0 + 0x24, 1); // RXFIFO_FULL_THRHD = 1
        p.write32(uart0 + 0x0c, 1); // enable RXFIFO_FULL
        p.uart[0].host_input(&[1, 2, 3]);
        assert_ne!(p.read32(uart0 + 0x08) & 1, 0, "asserted while bytes are waiting");
        assert_eq!(p.read32(uart0), 1);
        assert_ne!(p.read32(uart0 + 0x08) & 1, 0, "still asserted: two bytes remain");
        assert_eq!(p.read32(uart0), 2);
        assert_eq!(p.read32(uart0), 3);
        assert_eq!(p.read32(uart0 + 0x08) & 1, 0, "FIFO drained below the threshold: the interrupt falls on its own");
        p.uart[0].host_input(&[9]);
        assert_ne!(p.read32(uart0 + 0x08) & 1, 0, "and re-raises on the next arrival");
    }

    #[test]
    fn uart_host_overflow_is_released_at_the_baud_rate_and_nothing_is_lost() {
        // 300 bytes at 115200 baud: the first 128 fit the FIFO at once, the rest trickle in (10 bits per byte).
        let mut p = Peripherals::new([0; 6]);
        let uart0 = 0x3ff4_0000_u32;
        let data: Vec<u8> = (0..300).map(|i| i as u8).collect();
        p.uart[0].host_input(&data);
        assert_eq!(p.uart[0].rx_pending(), 128, "what fits is there at once");
        let mut got = Vec::new();
        let per_byte = 480_000_000 / p.cpu_scale_half() * 10 / 115_200; // at the clock tick() paces with
        p.tick(per_byte * 10); // ten byte times pass with the FIFO still full: nothing more can enter
        assert_eq!(p.uart[0].rx_pending(), 128);
        for _ in 0..128 { got.push(p.read32(uart0) as u8); }
        assert_eq!(p.uart[0].rx_pending(), 0, "the host's bytes are not burst in behind the reads");
        p.tick(per_byte * 3);
        assert_eq!(p.uart[0].rx_pending(), 3, "three byte times release three bytes");
        for _ in 0..40 {
            p.tick(per_byte * 10);
            while p.uart[0].rx_pending() > 0 { got.push(p.read32(uart0) as u8); }
        }
        assert_eq!(got, data, "every byte arrives, in order");
    }

    #[test]
    fn uart_tx_done_can_be_cleared_and_rises_with_the_next_byte() {
        // ROM uart_tx_wait_idle: INT_CLR |= TX_DONE (0x4000), flush, then spin while INT_RAW & TX_DONE.
        let mut p = Peripherals::new([0; 6]);
        let uart0 = 0x3ff4_0000_u32;
        assert_ne!(p.read32(uart0 + 0x04) & 0x4000, 0, "idle transmitter: TX_DONE raised");
        p.write32(uart0 + 0x10, 0x4000);
        assert_eq!(p.read32(uart0 + 0x04) & 0x4000, 0, "cleared, and nothing sent since: the ROM's wait ends");
        p.write32(uart0, b'A' as u32);
        assert_ne!(p.read32(uart0 + 0x04) & 0x4000, 0, "the next byte raises it again");
        p.write32(uart0 + 0x0c, 0x4000);
        assert_ne!(p.uart[0].irq_sources(), 0, "and it interrupts when enabled");
        p.write32(uart0 + 0x10, 0x4000);
        assert_eq!(p.uart[0].irq_sources(), 0, "a clear also takes the interrupt down");
    }

    #[test]
    fn rx_drain_with_tx_done_enabled_still_lowers_the_line_and_subword_tx_writes_keep_rx_bytes() {
        use xtensa_lx7::bus::Bus as _;
        let mut b = crate::bus::SocBus::new(0, [0; 6]);
        let uart0 = 0x3ff4_0000u32;
        b.write32(uart0 + 0x24, 1).unwrap();
        b.write32(uart0 + 0x0c, 1 | 0x4000).unwrap(); // RXFIFO_FULL and TX_DONE enabled
        for _ in 0..crate::bus::ENA_HOLD { esp_soc::SocBus::refresh_irq(&mut b); } // past the INT_ENA hold
        b.write32(uart0 + 0x10, 0x4000).unwrap();     // TX_DONE cleared: only RX can hold the line
        esp_soc::SocBus::uart_input(&mut b, 0, b"ab");
        b.write8(uart0, b'Z').unwrap();               // a byte store to the TX FIFO must not pop 'a'
        b.write32(uart0 + 0x10, 0x4000).unwrap();     // and clear the TX_DONE that store raised
        assert_eq!(b.read8(uart0), Ok(b'a'));
        b.irq_dirty = false;
        assert_eq!(b.read8(uart0), Ok(b'b'));
        assert_eq!(b.periph.uart[0].irq_sources(), 0);
        assert!(b.irq_dirty, "the falling line reaches the CPU even with TX_DONE enabled");
    }

    #[test]
    fn classic_factory_mac_includes_rom_crc8() {
        let mut p = Peripherals::new([0x24, 0x6f, 0x28, 0, 0x11, 0x22]);
        assert_eq!(p.read32(0x3ff5_a004), 0x2800_1122);
        assert_eq!(p.read32(0x3ff5_a008), 0x00cf_246f);
    }

    #[test]
    fn rtc_mux_disconnects_digital_gpio_and_exposes_nominal_adc_vref() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_9024, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_4594, 256);
        p.write32(0x3ff4_4024, 1 << 25);
        p.write32(0x3ff4_4008, 1 << 25);
        assert_eq!(p.read32(0x3ff4_403c) & (1 << 25), 1 << 25);

        p.write32(0x3ff4_8484, (128 << 19) | (1 << 18) | (1 << 17) | (1 << 10));
        assert_eq!(p.gpio.driven(25), None);
        assert_eq!(p.read32(0x3ff4_403c) & (1 << 25), 0);
        assert_eq!(p.adc.dac_outputs(), [(25, 1656)]);
        p.write32(0x3ff4_40ec, (2 << 7) | (1 << 15));
        p.gpio.set_input(25, true);
        assert!(!p.gpio.set_input(25, false));
        assert_eq!(p.read32(0x3ff4_4044) & (1 << 25), 0);
        p.write32(0x3ff4_8484, 0);
        assert_eq!(p.gpio.driven(25), Some(true));
        assert!(p.adc.dac_outputs().is_empty());
        assert_eq!((p.read32(0x3ff5_a010) >> 8) & 31, 0x10);
    }

    #[test]
    fn sens_and_rtc_io_accesses_reach_mmio_probes() {
        let mut p = Peripherals::new([0; 6]);
        p.misc.mmio_log = Some(Vec::new());
        p.write32(0x3ff4_8834, 3 << 12);
        let sens = p.read32(0x3ff4_8834);
        p.write32(0x3ff4_8484, 1 << 10);
        let rtc_io = p.read32(0x3ff4_8484);
        assert_eq!((sens, rtc_io), (3 << 12, 1 << 10));
        assert_eq!(p.misc.mmio_log.take().unwrap(), [
            (0, 0x3ff4_8834, 3 << 12, true), (0, 0x3ff4_8834, 3 << 12, false),
            (0, 0x3ff4_8484, 1 << 10, true), (0, 0x3ff4_8484, 1 << 10, false),
        ]);
        // The block-0x48 entries go to the analog model, not RTC_CNTL's register RAM.
        assert_eq!(p.rtc.0.ram.read(0x834), 0);
        assert!(p.adc.dac_outputs().is_empty());
    }

    /// RTC_GPIO_IN (+0x24 in the RTC_IO block at 0x3ff48400, rtc_io_reg.h:83-89
    /// RO [31:14]) reads live ClassicGpio pins in RTC-IO channel order on the
    /// main-CPU MMIO path too (shared adc.rs compose with the ULP RD_REG path):
    /// GPIO36 is chan 0 -> bit 14, GPIO0 is chan 11 -> bit 25. A guest store to
    /// +0x24 (or a forged storage word) must not fake levels on later reads.
    #[test]
    fn rtc_gpio_in_mmio_reads_live_pins_and_store_cannot_forge() {
        const RTC_GPIO_IN: u32 = 0x3ff4_8424;
        const RTC_PINS: [u8; 18] = [36, 37, 38, 39, 34, 35, 25, 26, 33, 32, 4, 0, 2, 15, 13, 12, 14, 27];
        let mut p = Peripherals::new([0; 6]);
        // Boot input bitmask is all-ones: drive every RTC pad low so only the
        // two raised channels read back (same fixture as the ULP-path test).
        for &pin in &RTC_PINS { p.gpio.set_input(pin, false); }
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "no pad driven high reads zero");
        p.gpio.set_input(36, true);
        p.gpio.set_input(0, true);
        let live = (1 << 14) | (1 << 25);
        assert_eq!(p.read32(RTC_GPIO_IN), live, "GPIO36 (chan 0) + GPIO0 (chan 11) live high; bits [13:0] zero");
        // Guest store to the RO register: next read re-syncs live state.
        p.write32(RTC_GPIO_IN, u32::MAX);
        assert_eq!(p.read32(RTC_GPIO_IN), live, "MMIO store cannot forge pin levels");
        // Forged storage word (ULP-path fixture shape): still live on MMIO read.
        p.adc.rtc_io.write(crate::adc::RTC_GPIO_IN_OFF, u32::MAX);
        assert_eq!(p.read32(RTC_GPIO_IN), live, "storage cannot forge live pin levels");
        // Level follows the seam both ways.
        p.gpio.set_input(0, false);
        assert_eq!(p.read32(RTC_GPIO_IN), 1 << 14, "released input reads low");
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "all released reads zero despite earlier MAX store");
    }

    /// RTC_GPIO_OUT/ENABLE reflection (adc.rs compose): GPIO36 is chan 0 ->
    /// IN bit 14. ENABLE set reads the driven OUT level (RTC drive wins over
    /// the host seam, adc.rs precedence doc); ENABLE clear follows the seam
    /// again. W1TS/W1TC writes fold into the RW registers (the ll setters only
    /// write the W1x mirrors, rtc_io_ll.h:74-101). A forged +0x24 storage word
    /// still cannot fake IN_NEXT.
    #[test]
    fn rtc_gpio_out_enable_reflect_into_in_mmio_and_store_cannot_forge() {
        const RTC_GPIO_IN: u32 = 0x3ff4_8424;
        const OUT: u32 = 0x3ff4_8400;
        const OUT_W1TS: u32 = 0x3ff4_8404;
        const OUT_W1TC: u32 = 0x3ff4_8408;
        const ENABLE: u32 = 0x3ff4_840c;
        const ENABLE_W1TS: u32 = 0x3ff4_8410;
        const ENABLE_W1TC: u32 = 0x3ff4_8414;
        const PIN0: u32 = 0x3ff4_8428;
        const RTC_PINS: [u8; 18] = [36, 37, 38, 39, 34, 35, 25, 26, 33, 32, 4, 0, 2, 15, 13, 12, 14, 27];
        let b14 = 1 << 14;
        let mut p = Peripherals::new([0; 6]);
        for &pin in &RTC_PINS { p.gpio.set_input(pin, false); }
        // ENABLE clear: the seam decides, as before.
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "ENABLE clear: seam high reads high");
        // ENABLE set with OUT=0: driven low beats the seam's high.
        p.write32(ENABLE, b14);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "ENABLE+OUT0: RTC drive wins over seam high");
        // OUT=1: reads back driven high even after the seam drops.
        p.write32(OUT, b14);
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "OUTPUT readback: driven high with seam low");
        // ENABLE clear again: the seam (low) decides once more.
        p.write32(ENABLE, 0);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "ENABLE cleared: seam low reads low");
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "ENABLE cleared: seam high reads high");
        // W1TS/W1TC folding (ll setter shapes): enable+drive via mirrors only.
        p.write32(OUT_W1TC, b14);
        p.write32(ENABLE_W1TS, b14);
        assert_eq!(p.read32(OUT), 0, "OUT_W1TC folded into the RW register");
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "W1-folded ENABLE+OUT0 beats seam high");
        p.write32(OUT_W1TS, b14);
        assert_eq!(p.read32(OUT), b14, "OUT_W1TS folded into the RW register");
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "W1-folded driven high reads back");
        p.write32(OUT_W1TC, b14);
        p.write32(ENABLE_W1TC, b14);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "W1TC ENABLE clear: seam decides again");
        // Open drain (PIN0 PAD_DRIVER bit 2): OUT=1 releases the pad to the seam.
        p.write32(PIN0, 1 << 2);
        p.write32(ENABLE, b14);
        p.write32(OUT, b14);
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "OD released: seam low reads low");
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "OD released: seam high reads high");
        p.write32(OUT, 0);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "OD pulling low beats seam high");
        // Storage forge still cannot fake IN_NEXT with reflection active.
        p.write32(RTC_GPIO_IN, u32::MAX);
        p.adc.rtc_io.write(crate::adc::RTC_GPIO_IN_OFF, u32::MAX);
        assert_eq!(p.read32(RTC_GPIO_IN), 0, "forged IN storage cannot fake levels");
        p.write32(ENABLE_W1TC, b14);
        assert_eq!(p.read32(RTC_GPIO_IN), b14, "ENABLE off again: seam high survives the forge");
    }

    /// RTC_GPIO_STATUS (+0x18, rtc_io_reg.h:59-65; TRM v5.9 Reg 6.41-6.45)
    /// guest sequence on the main-CPU MMIO path: configure PIN0 (GPIO36,
    /// chan 0 -> STATUS bit 14) INT_TYPE rising, stimulus edges latch the
    /// bit, it holds after the edge, W1TC clears it; falling behaves
    /// mirrored; high-level tracks the pad at read time.
    #[test]
    fn rtc_gpio_status_latches_edges_on_mmio_guest_sequence() {
        const STATUS: u32 = 0x3ff4_8418;
        const STATUS_W1TC: u32 = 0x3ff4_8420;
        const PIN0: u32 = 0x3ff4_8428;
        const RTC_PINS: [u8; 18] = [36, 37, 38, 39, 34, 35, 25, 26, 33, 32, 4, 0, 2, 15, 13, 12, 14, 27];
        let b14 = 1 << 14;
        let mut p = Peripherals::new([0; 6]);
        for &pin in &RTC_PINS { p.gpio.set_input(pin, false); }
        p.write32(PIN0, 1 << 7); // INT_TYPE rising edge
        assert_eq!(p.read32(STATUS) & b14, 0, "no edge yet");
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(STATUS) & b14, b14, "rising edge latched STATUS bit 14 (GPIO36)");
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(STATUS) & b14, b14, "latched bit holds after release");
        p.write32(STATUS_W1TC, b14);
        assert_eq!(p.read32(STATUS) & b14, 0, "W1TC cleared the latch (TRM Reg 6.43)");
        // Falling edge: the rise must not latch, the fall must.
        p.write32(PIN0, 2 << 7);
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(STATUS) & b14, 0, "rise is not a falling trigger");
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(STATUS) & b14, b14, "falling edge latched");
        p.write32(STATUS_W1TC, b14);
        assert_eq!(p.read32(STATUS) & b14, 0, "W1TC cleared again");
        // High level: reads set while high, clear when low (no latch).
        p.write32(PIN0, 5 << 7);
        assert_eq!(p.read32(STATUS) & b14, 0, "level high, pad low: clear");
        p.gpio.set_input(36, true);
        assert_eq!(p.read32(STATUS) & b14, b14, "level high, pad high: set");
        p.gpio.set_input(36, false);
        assert_eq!(p.read32(STATUS) & b14, 0, "level high tracks the pad down");
    }

    #[test]
    fn rtc_i2c_block_mounts_at_0x3ff48c00_without_aliasing_rtc_cntl() {
        // DR_REG_RTC_I2C_BASE 0x3ff48c00 (reg_base.h:24), same 4 KiB page as
        // RTCCNTL/RTC_IO/SENS (block 0x48, page offsets 0x000/0x400/0x800).
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8c04, 0x51); // RTC_I2C_CTRL (rtc_i2c_reg.h:0x04)
        p.write32(0x3ff4_8c00, 0x123); // RTC_I2C_SCL_LOW_PERIOD [18:0]
        assert_eq!(p.read32(0x3ff4_8c04), 0x51);
        assert_eq!(p.read32(0x3ff4_8c00), 0x123);
        assert_eq!(p.rtc.0.ram.read(0x4), 0, "did not land in RTC_CNTL storage");
        assert_eq!(p.rtc.0.ram.read(0x0), 0);
        p.write32(0x3ff4_8038, 0x6000);
        assert_eq!(p.read32(0x3ff4_8038), 0x6000, "RTCCNTL page offset 0 still RTC_CNTL");
        assert_eq!(p.read32(0x3ff4_8c04), 0x51, "RTC_CNTL write did not alias RTC_I2C");
    }

    /// Touch through the real SENS registers at DR_REG_SENS_BASE 0x3FF48800
    /// (reg_base.h:23): CTRL2 +0x84 FSM_EN/START_EN/START_FORCE bits 11-13 and
    /// MEAS_DONE bit 10 (sens_reg.h:695,708-729), counts in MEAS_OUT1 +0x70
    /// (sens_reg.h:625). The model lives in ClassicAdc (adc.rs measure_touch);
    /// this proves the SoC-level path, incl. the RTC_CNTL touch-sleep-timer
    /// enable (STATE0 bit 23, rtc_cntl_reg.h) that re-measures on read.
    #[test]
    fn classic_touch_oneshot_and_timer_measure_through_sens_registers() {
        const SENS: u32 = 0x3ff4_8800;
        let mut p = Peripherals::new([0; 6]);
        // One-shot: FSM_EN | START_EN | START_FORCE.
        p.write32(SENS + 0x84, (1 << 11) | (1 << 12) | (1 << 13));
        assert_ne!(p.read32(SENS + 0x84) & (1 << 10), 0, "MEAS_DONE after the FSM run");
        assert_eq!(p.read32(SENS + 0x70), 1000 << 16 | 1000, "OUT0/OUT1 untouched counts");
        assert_eq!(p.read32(SENS + 0x80), 1000 << 16 | 1000, "OUT4/OUT5 untouched counts");
        // Host-side touch on GPIO4 (T0): a timer-driven re-measure lowers its count.
        assert!(p.adc.set_touch_input(4, true));
        p.write32(SENS + 0x84, 1 << 11); // FSM_EN only: timer mode, no force-start
        p.write32(0x3ff4_8018, 1 << 23); // RTC_CNTL_STATE0.TOUCH_SLP_TIMER_EN
        assert_eq!(p.read32(SENS + 0x70) >> 16, 300, "T0 count drops when touched");
        assert_eq!(p.read32(SENS + 0x70) & 0xffff, 1000, "T1 still untouched");
        // Disabling a channel in SENS_TOUCH_ENABLE (+0x8c, sens_reg.h:740) zeroes it.
        p.write32(SENS + 0x8c, 0x3fff_ffff & !1);
        assert_eq!(p.read32(SENS + 0x70) >> 16, 0, "T0 disabled reads zero");
        assert!(!p.adc.set_touch_input(34, true), "GPIO34 is not a touch pad");
    }

    fn configure_i2c0_pins(p: &mut Peripherals) {
        for (pin, mux, signal) in [(21u32, 0x7c, 30u32), (22, 0x80, 29)] {
            p.write32(0x3ff4_9000 + mux, (2 << 12) | (1 << 9) | (1 << 8));
            p.write32(0x3ff4_4130 + 4 * signal, (1 << 7) | pin);
            p.write32(0x3ff4_4530 + 4 * pin, signal);
        }
    }

    fn command(op: u32, bytes: u32) -> u32 { (op << 11) | (1 << 8) | bytes }

    #[test]
    fn classic_i2c_commands_devices_matrix_timeout_and_interrupts() {
        use esp_periph::i2c::{Reg8Device, INT_END_DETECT, INT_NACK, INT_TIMEOUT, INT_TRANS_COMPLETE};

        const BASE: u32 = 0x3ff5_3000;
        let mut p = Peripherals::new([0; 6]);
        p.i2c[0].attach(0x6b, Box::new(Reg8Device::new("qmi8658", &[(0, 5)])));
        configure_i2c0_pins(&mut p);
        p.write32(0x3ff0_0104 + 4 * SRC_I2C0 as u32, 7);
        p.write32(BASE + 0x28, INT_END_DETECT | INT_NACK | INT_TIMEOUT | INT_TRANS_COMPLETE);

        p.write32(BASE + 0x1c, 0x6b << 1);
        p.write32(BASE + 0x1c, 0);
        p.write32(BASE + 0x58, command(0, 0));
        p.write32(BASE + 0x5c, command(1, 2));
        p.write32(BASE + 0x60, command(4, 0));
        p.write32(BASE + 0x04, 1 << 5);
        assert_ne!(p.read32(BASE + 0x20) & INT_END_DETECT, 0);

        p.write32(BASE + 0x24, u32::MAX);
        p.write32(BASE + 0x1c, (0x6b << 1) | 1);
        p.write32(BASE + 0x58, command(0, 0));
        p.write32(BASE + 0x5c, command(1, 1));
        p.write32(BASE + 0x60, command(2, 1));
        p.write32(BASE + 0x64, command(3, 0));
        p.write32(BASE + 0x04, 1 << 5);
        assert_eq!(p.read32(BASE + 0x1c), 5);
        assert_ne!(p.read32(BASE + 0x20) & INT_TRANS_COMPLETE, 0);
        assert_ne!(p.cpu_lines(0) & (1 << 7), 0);
        assert_eq!(p.gpio.signal_input(29), Some(true));
        assert_eq!(p.gpio.signal_input(30), Some(true));

        p.write32(BASE + 0x24, u32::MAX);
        p.write32(BASE + 0x1c, 0x7e << 1);
        p.write32(BASE + 0x58, command(0, 0));
        p.write32(BASE + 0x5c, command(1, 1));
        p.write32(BASE + 0x60, command(3, 0));
        p.write32(BASE + 0x04, 1 << 5);
        assert_ne!(p.read32(BASE + 0x20) & INT_NACK, 0);
        assert_ne!(p.read32(BASE + 0x08) & 1, 0);

        p.write32(BASE + 0x24, u32::MAX);
        p.gpio.set_input(22, false);
        p.write32(BASE + 0x04, 1 << 5);
        assert_ne!(p.read32(BASE + 0x20) & INT_TIMEOUT, 0);
        assert_ne!(p.read32(BASE + 0x08) & (1 << 2), 0);
        p.write32(BASE + 0x94, command(4, 0));
        assert_eq!(p.read32(BASE + 0x94), command(4, 0));
    }

    #[test]
    fn classic_i2c1_uses_its_own_dport_source() {
        use esp_periph::i2c::INT_NACK;

        const BASE: u32 = 0x3ff6_7000;
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_4130 + 4 * 95, (1 << 7) | 0x38);
        p.write32(0x3ff4_4130 + 4 * 96, (1 << 7) | 0x38);
        p.write32(0x3ff0_0104 + 4 * SRC_I2C1 as u32, 9);
        p.write32(BASE + 0x28, INT_NACK);
        p.write32(BASE + 0x1c, 0x7e << 1);
        p.write32(BASE + 0x58, command(0, 0));
        p.write32(BASE + 0x5c, command(1, 1));
        p.write32(BASE + 0x60, command(3, 0));
        p.write32(BASE + 0x04, 1 << 5);
        assert_ne!(p.source_status(0)[SRC_I2C1 / 32] & (1 << (SRC_I2C1 % 32)), 0);
        assert_ne!(p.cpu_lines(0) & (1 << 9), 0);
    }

    #[test]
    fn rc_fast_keeps_apb_and_cpu_one_to_one() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 2 << 27);
        assert_eq!(p.cpu_scale_half(), 12);
        assert_eq!(p.apb_divider(), 6);
        p.write32(0x3ff5_f000, (1 << 31) | (1 << 30) | (1 << 11) | (1 << 10) | (2 << 13));
        p.tick(60); // ten modeled CPU/APB clocks
        p.write32(0x3ff5_f00c, 1);
        assert_eq!(p.read32(0x3ff5_f004), 5);
    }

    #[test]
    fn apb_phase_and_deadlines_follow_xtal_pll_switches() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff5_f000, (1 << 31) | (1 << 30) | (1 << 11) | (1 << 10) | (2 << 13));
        p.write32(0x3ff5_f010, 10);
        p.write32(0x3ff5_f098, 1);
        assert_eq!(p.cycles_until_timer(), 114, "XTAL: (20 APB ticks - 1) * 6");
        p.write32(0x3ff4_8070, 1 << 27);
        assert_eq!(p.cycles_until_timer(), 57, "PLL: (20 APB ticks - 1) * 3");
        p.tick(1);
        p.write32(0x3ff4_8070, 0);
        p.tick(3);
        assert_eq!(p.apb_phase, 5);
        p.tick(1);
        assert_eq!(p.apb_phase, 0);
        p.tick(6);
        p.write32(0x3ff5_f00c, 1);
        assert_eq!(p.read32(0x3ff5_f004), 1, "two APB ticks across a source switch");
    }

    #[test]
    fn classic_spi_and_gpio_offsets_reach_shared_models() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_2080, 0x1122_3344);
        assert_eq!(p.read32(0x3ff4_2080), 0x1122_3344);
        p.write32(0x3ff4_9040, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_4024, 1 << 2);
        p.write32(0x3ff4_4008, 1 << 2);
        assert_eq!(p.read32(0x3ff4_403c) & (1 << 2), 1 << 2);
    }

    #[test]
    fn classic_gpio_matrix_routes_simple_io_constants_and_inversion() {
        let mut p = Peripherals::new([0; 6]);
        let pin = 4usize;
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9) | (1 << 7));
        assert_eq!(p.read32(0x3ff4_403c) & (1 << pin), 0, "pull-down drives an undriven input low");
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9) | (1 << 8));
        assert_eq!(p.read32(0x3ff4_403c) & (1 << pin), 1 << pin);
        p.gpio.set_input(pin as u8, false);
        assert_eq!(p.read32(0x3ff4_403c) & (1 << pin), 0);

        p.write32(0x3ff4_4530 + 4 * pin as u32, 256);
        p.write32(0x3ff4_4024, 1 << pin);
        p.write32(0x3ff4_4008, 1 << pin);
        assert_eq!(p.gpio.driven(pin), Some(true));
        p.write32(0x3ff4_4530 + 4 * pin as u32, 256 | (1 << 9));
        assert_eq!(p.gpio.driven(pin), Some(false));
        p.write32(0x3ff4_4530 + 4 * pin as u32, 256 | (1 << 11));
        assert_eq!(p.gpio.driven(pin), None);

        let signal = 17usize;
        p.write32(0x3ff4_4130 + 4 * signal as u32, (1 << 7) | 0x30);
        assert_eq!(p.gpio.signal_input(signal), Some(false));
        p.write32(0x3ff4_4130 + 4 * signal as u32, (1 << 7) | 0x38);
        assert_eq!(p.gpio.signal_input(signal), Some(true));
        p.write32(
            0x3ff4_4130 + 4 * signal as u32,
            (1 << 7) | (1 << 6) | pin as u32,
        );
        assert_eq!(p.gpio.signal_input(signal), Some(true));
        p.write32(0x3ff4_9048, (1 << 12) | (1 << 9)); // FUNC_GPIO4_HSPIHD; function 0 is GPIO here
        assert_eq!(
            p.gpio.signal_input(signal),
            None,
            "direct IO_MUX mode bypasses the matrix"
        );

        p.write32(0x3ff4_9014, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_45b8, 256);
        p.write32(0x3ff4_4030, 1 << 2);
        assert_eq!(p.gpio.gpio.enable & (1 << 34), 0, "GPIO34 is input-only");
    }

    #[test]
    fn classic_spi_signals_use_direct_iomux_or_gpio_matrix_routes() {
        let mut p = Peripherals::new([0; 6]);

        p.write32(0x3ff4_908c, (1 << 12) | (1 << 9));
        p.gpio.set_output_signal(65, true, true);
        assert_eq!(p.read32(0x3ff4_403c) & (1 << 23), 1 << 23);

        p.write32(0x3ff4_9074, (1 << 12) | (1 << 9));
        p.gpio.set_input(19, true);
        assert_eq!(p.gpio.signal_input(64), Some(true));
        p.write32(0x3ff4_9074, (2 << 12) | (1 << 9));

        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_4130 + 4 * 64, (1 << 7) | 4);
        p.gpio.set_input(4, false);
        assert_eq!(p.gpio.signal_input(64), Some(false));
        p.gpio.set_input(4, true);
        assert_eq!(p.gpio.signal_input(64), Some(true));
    }

    #[test]
    fn classic_gpio_falling_and_level_interrupt_status_clear_correctly() {
        let mut p = Peripherals::new([0; 6]);
        let bit = 1 << 4;
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9) | (1 << 8));
        p.write32(0x3ff4_4098, (2 << 7) | (1 << 15));
        assert!(p.gpio.set_input(4, false));
        assert_eq!(p.read32(0x3ff4_4044) & bit, bit);
        assert_eq!(p.read32(0x3ff4_4068) & bit, bit);
        p.write32(0x3ff4_404c, bit);
        assert_eq!(p.read32(0x3ff4_4068) & bit, 0);

        p.write32(0x3ff4_4098, (4 << 7) | (1 << 15));
        assert_eq!(p.read32(0x3ff4_4068) & bit, bit);
        p.write32(0x3ff4_404c, bit);
        assert_eq!(
            p.read32(0x3ff4_4068) & bit,
            bit,
            "active level is not cleared"
        );
        p.gpio.set_input(4, true);
        assert_eq!(p.read32(0x3ff4_4068) & bit, 0);
    }

    #[test]
    fn classic_ledc_routes_pwm_and_interrupt_through_gpio_and_dport() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 1 << 27); // PLL: APB 80 MHz
        p.write32(0x3ff0_00c0, 1 << 11);
        p.write32(0x3ff0_0104 + 4 * SRC_LEDC as u32, 12);
        p.write32(0x3ff5_9140, 8 | (16000 << 5) | (1 << 25));
        p.write32(0x3ff5_9008, 64 << 4);
        p.write32(0x3ff5_900c, (1 << 31) | (1 << 30) | (1 << 20) | (1 << 10));
        p.write32(0x3ff5_9000, 4);
        p.write32(0x3ff5_9188, (1 << 8) | 1);
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_4540, 71);

        p.tick(48_000);
        let (hz, duty) = p.pwm_output(4).unwrap();
        assert!((hz - 5000.0).abs() < 0.001);
        assert_eq!(duty, 16384);
        assert_ne!(p.cpu_lines(0) & (1 << 12), 0);

        p.write32(0x3ff4_4540, 71 | (1 << 9));
        assert_eq!(p.pwm_output(4).unwrap().1, 49151);
    }

    /// MCPWM0 with the servo example's settings (PLL_F160M / 2 / 80 = 1 MHz, a 20000-count period,
    /// 1500 counts high): the compare loads at the first timer wrap, TEZ raises PWM0's source.
    #[test]
    fn classic_mcpwm_routes_pwm_and_interrupt_through_gpio_and_dport() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 1 << 27); // PLL: APB 80 MHz
        p.write32(0x3ff0_0104 + 4 * SRC_PWM0 as u32, 12);
        p.write32(0x3ff5_e000, 1);
        p.write32(0x3ff5_e004, (19999 << 8) | 79);
        p.write32(0x3ff5_e03c, 1);
        p.write32(0x3ff5_e040, 1500);
        p.write32(0x3ff5_e050, 2 | (1 << 4));
        p.write32(0x3ff5_e008, 2 | (1 << 3));
        p.write32(0x3ff5_e110, 1 << 3);
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9));
        p.write32(0x3ff4_4540, 32);
        p.write32(0x3ff4_4024, 1 << 4); // GPIO_ENABLE_W1TS, as IDF's generator setup does
        assert!(p.pwm_output(4).is_none(), "PWM0's clock is gated");
        p.write32(0x3ff0_00c0, 1 << 17);
        assert_eq!(p.pwm_output(4), Some((50.0, 0)));
        p.tick(4_800_000);
        assert_eq!(p.pwm_output(4), Some((50.0, 4915)));
        assert_ne!(p.cpu_lines(0) & (1 << 12), 0);
        p.write32(0x3ff0_00c4, 1 << 17);
        assert!(p.pwm_output(4).is_none(), "held in reset");
    }

    /// The second classic group, MCPWM1 at 0x3FF6C000 (DR_REG_PWM1_BASE, reg_base.h:56), signal
    /// base 108, clock/reset DPORT bits 20, source SRC_PWM0+1: same timer/operator
    /// config shape as MCPWM0, proving the second group is wired independently.
    #[test]
    fn classic_mcpwm1_routes_pwm_and_interrupt_through_gpio_and_dport() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 1 << 27); // PLL: APB 80 MHz
        p.write32(0x3ff0_0104 + 4 * (SRC_PWM0 + 1) as u32, 13);
        let base = 0x3ff6_c000;
        p.write32(base, 1);
        p.write32(base + 0x04, (19999 << 8) | 79);
        p.write32(base + 0x3c, 1);
        p.write32(base + 0x40, 1500);
        p.write32(base + 0x50, 2 | (1 << 4));
        p.write32(base + 0x08, 2 | (1 << 3));
        p.write32(base + 0x110, 1 << 3); // INT_ENA TEZ timer0
        p.write32(0x3ff4_9088, (2 << 12) | (1 << 9)); // GPIO5 IO_MUX matrix function
        p.write32(0x3ff4_4544, 108); // GPIO5 func-out = PWM1_OUT0A
        p.write32(0x3ff4_4024, 1 << 5); // GPIO_ENABLE_W1TS
        assert!(p.pwm_output(5).is_none(), "PWM1's clock is gated");
        assert_eq!(Device::irq_sources(&p.mcpwm[1]), 0);
        p.write32(0x3ff0_00c0, 1 << 20); // PERIP_CLK_EN PWM1
        assert_eq!(p.pwm_output(5), Some((50.0, 0)), "compare not yet latched");
        p.tick(4_800_000);
        assert_eq!(p.pwm_output(5), Some((50.0, 4915)), "1500/20000 after the first wrap");
        p.tick(240_000); // 1 ms past the wrap: counter reads mid-period, not the wrap instant 0
        assert_ne!(p.read32(base + 0x10), 0, "timer0 counter advanced");
        assert_ne!(p.cpu_lines(0) & (1 << 13), 0, "TEZ via DPORT source 40");
        p.write32(base + 0x11c, 1 << 3); // INT_CLR TEZ
        assert_eq!(Device::irq_sources(&p.mcpwm[1]), 0, "clear drops the group interrupt");
        p.write32(0x3ff0_00c4, 1 << 20); // PERIP_RST_EN PWM1
        assert!(p.pwm_output(5).is_none(), "held in reset");
        assert_eq!(Device::irq_sources(&p.mcpwm[0]), 0, "MCPWM0 untouched by PWM1 reset");
    }

    #[test]
    fn app_cpu_follows_dport_control_bits() {
        let mut dport = Dport::new();
        assert_eq!(dport.core1_control(), (false, true, false));
        dport.write(0x30, 1);
        dport.write(0x2c, 0);
        assert_eq!(dport.core1_control(), (true, false, false));
    }

    #[test]
    fn dport_routes_cross_core_interrupts() {
        let mut dport = Dport::new();
        dport.write(0x104 + 24 * 4, 7);
        dport.write(0x218 + 24 * 4, 9);
        dport.write(0xdc, 1);
        let mut status = [0; 3];
        status[0] = 1 << SRC_FROM_CPU0;
        assert_eq!(dport.cpu_lines(0, &status), 1 << 7);
        assert_eq!(dport.cpu_lines(1, &status), 1 << 9);
        dport.write(0xdc, 0);
        status[0] = 0;
        assert_eq!(dport.cpu_lines(0, &status), 0);
    }

    #[test]
    fn dport_routes_gpio_uart_timers_and_watchdogs() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 1 << 27);

        p.write32(0x3ff0_0104 + 4 * SRC_GPIO as u32, 7);
        p.write32(0x3ff4_9048, (2 << 12) | (1 << 9) | (1 << 8));
        p.write32(0x3ff4_4098, (2 << 7) | (1 << 15));
        p.gpio.set_input(4, false);
        assert_ne!(p.cpu_lines(0) & (1 << 7), 0);
        assert_ne!(p.read32(0x3ff0_00ec) & (1 << SRC_GPIO), 0);

        p.write32(0x3ff0_0104 + 4 * SRC_UART0 as u32, 8);
        p.write32(0x3ff4_0024, 1); // CONF1 rxfifo_full_thrhd = 1
        p.write32(0x3ff4_000c, 1); // INT_ENA RXFIFO_FULL
        p.uart[0].host_input(b"x");
        assert_ne!(p.cpu_lines(0) & (1 << 8), 0);

        p.write32(0x3ff0_0104 + 4 * SRC_TG0_T0 as u32, 9);
        p.write32(
            0x3ff5_f000,
            (1 << 31) | (1 << 30) | (1 << 11) | (1 << 10) | (2 << 13),
        );
        p.write32(0x3ff5_f010, 10);
        p.write32(0x3ff5_f098, 1);
        p.tick(60);
        assert_ne!(p.cpu_lines(0) & (1 << 9), 0);

        p.write32(0x3ff0_0104 + 4 * SRC_RTC_CORE as u32, 11);
        p.rtc.0.ram.write(0x3c, 1 << 3);
        p.rtc.0.ram.write(0x44, 1 << 3);
        assert_ne!(p.source_status(0)[1] & (1 << (46 - 32)), 0);
        assert_eq!(p.source_status(0)[1] & (1 << (47 - 32)), 0);
        assert_ne!(p.cpu_lines(0) & (1 << 11), 0);
    }

    #[test]
    fn classic_lact_counts_and_raises_its_interrupt() {
        let mut p = Peripherals::new([0; 6]);
        p.write32(0x3ff4_8070, 1 << 27);
        let base = 0x3ff5_f000;
        p.write32(base + 0x84, 8);
        p.write32(base + 0x98, 1 << 3);
        p.write32(
            base + 0x70,
            (1 << 31) | (1 << 30) | (40 << 13) | (1 << 11) | (1 << 10),
        );

        p.tick(1_200); // 400 APB ticks, ten LACT ticks at the IDF's divider 40.
        p.write32(base + 0x80, 1);
        assert_eq!(p.read32(base + 0x78), 10);
        assert_eq!(p.read32(base + 0x9c) & (1 << 3), 1 << 3);
        assert_ne!(Device::irq_sources(&p.timg[0]) & (1 << 3), 0);
        p.write32(base + 0xa4, 1 << 3);
        assert_eq!(p.read32(base + 0x9c) & (1 << 3), 0);
    }

    #[test]
    fn classic_rtc_watchdog_requests_reset() {
        let mut p = Peripherals::new([0; 6]);


        p.write32(0x3ff4_80a4, 0x50d8_3aa1);
        p.write32(0x3ff4_8090, 2);
        p.write32(0x3ff4_808c, (1 << 31) | (3 << 28));
        p.tick(3_200);
        assert!(p.rtc.0.sw_reset);
        assert_eq!(p.rtc.0.reset_cause, esp_periph::RST_RTCWDT_SYS);
    }

    #[test]
    fn classic_uart_reports_receive_fifo_pointers() {
        let mut p = Peripherals::new([0; 6]);
        p.uart[0].host_input(b"ok");
        assert_eq!((p.read32(0x3ff4_0060) >> 13) & 0x7ff, 2);
        assert_eq!(p.read32(0x3ff4_0000), b'o' as u32);
        assert_eq!((p.read32(0x3ff4_0060) >> 13) & 0x7ff, 1);
        assert_eq!(p.read32(0x3ff4_0060) & !(0x7ff << 13), 0);
        // A full 128-byte FIFO wraps the write pointer back to zero.
        p.uart[1].host_input(&[0x55; 128]);
        assert_eq!(p.read32(0x3ff5_0060), 0);
        assert_eq!(p.read32(0x3ff5_001c) & 0xff, 128);
    }

    #[test]
    fn classic_sha256_layout_hashes_one_block() {
        let mut sha = ClassicSha::new();
        let mut block = [0u8; 64];
        block[..3].copy_from_slice(b"abc");
        block[3] = 0x80;
        block[63] = 24;
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            sha.write((i * 4) as u32, u32::from_be_bytes(*word));
        }
        sha.write(0x90, 1);
        sha.write(0x98, 1);
        let got: Vec<u8> = (0..8).flat_map(|i| sha.read(i * 4).to_be_bytes()).collect();
        assert_eq!(got, [0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                         0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                         0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                         0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad]);
    }
    #[test]
    fn timer_edges_use_idf_sources_58_and_62_on_both_cores() {
        for (group, source, base) in [(0, 58, 0x3ff5_f000), (1, 62, 0x3ff6_0000)] {
            let mut p = Peripherals::new([0; 6]);
            p.write32(0x3ff4_8070, 1 << 27);
            for (core, map) in [(0, 0x3ff0_0104), (1, 0x3ff0_0218)] {
                p.write32(map + source * 4, 10);
                p.write32(map + (source - 1) * 4, 11);
                assert_eq!(p.cpu_lines(core), 0);
            }
            p.write32(base, (1 << 31) | (1 << 30) | (2 << 13) | (1 << 12) | (1 << 10));
            p.write32(base + 0x10, 2);
            p.write32(base + 0x98, 1);
            p.tick(12);
            assert_ne!(Device::irq_sources(&p.timg[group]) & (1 << 4), 0);
            for core in 0..2 { assert_eq!(p.cpu_lines(core), 1 << 10); }
            p.write32(base + 0xa4, 1);
            for core in 0..2 { assert_eq!(p.cpu_lines(core), 0); }
        }
    }

    /// Burn helper in the IDF/espefuse guest pattern: write WDATA for a
    /// block, then PGM_CMD. Addresses are the guest's (base 0x3ff5a000).
    fn burn_blk(e: &mut ClassicEfuse, blk: usize, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            Device::write(e, BLK_WDATA[blk] + 4 * i as u32, *w);
        }
        Device::write(e, 0x104, 2);
    }

    #[test]
    fn classic_efuse_burns_blk0_fields_and_protects_them() {
        let mut e = ClassicEfuse::new([0x24, 0x6f, 0x28, 0, 0x11, 0x22]);
        // FLASH_CRYPT_CNT := 0b0000001 (bit 20) and WR_DIS bit2 (crypt cnt)
        // in one burn, like an IDF batch burn.
        burn_blk(&mut e, 0, &[(1 << 20) | (1 << 2), 0, 0, 0, 0, 0, 0]);
        assert!(e.flash_encryption_enabled());
        // protected field is immutable now: trying to set more CNT bits fails
        burn_blk(&mut e, 0, &[(0b11 << 20), 0, 0, 0, 0, 0, 0]);
        assert_eq!((e.phys[0][0] >> 20) & 0x7f, 1);
        assert!(e.flash_encryption_enabled(), "parity value unchanged");
    }

    #[test]
    fn classic_efuse_34_scheme_decodes_on_read_and_warns_on_damage() {
        let mut e = ClassicEfuse::new([0; 6]);
        // set CODING_SCHEME := 1 (3/4) in BLK0 word6
        burn_blk(&mut e, 0, &[0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(e.coding_scheme(), 1);
        // burn BLK2 with the guest/driver 3/4 encoding of key bytes 0..24
        let logical: [u8; 24] = std::array::from_fn(|i| i as u8);
        let physical = esp_periph::coding34_encode(&logical);
        let words: Vec<u32> = physical.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        burn_blk(&mut e, 2, &words);
        // RDATA reads back the logical (decoded) words; words 6,7 read 0
        for i in 0..6 {
            assert_eq!(Device::read(&mut e, BLK_RDATA[2] + 4 * i as u32), u32::from_le_bytes(logical[i * 4..i * 4 + 4].try_into().unwrap()));
        }
        assert_eq!(Device::read(&mut e, BLK_RDATA[2] + 24), 0);
        assert_eq!(Device::read(&mut e, 0x11c) & 0xf0, 0, "no DEC_STATUS warning for BLK2");
        assert_eq!(e.decoded_block(2), logical.to_vec());
        // damage one physical parity byte via a dump load: DEC_STATUS nibble
        e.load_dump_word(BLK_RDATA[2] + 28, e.phys[2][7] ^ 1);
        assert_ne!(Device::read(&mut e, 0x11c) & 0xf0, 0, "BLK2 warning bit set");
    }

    #[test]
    fn classic_efuse_read_protection_hides_key_block_and_scheme() {
        let mut e = ClassicEfuse::new([0; 6]);
        burn_blk(&mut e, 1, &[0xdead_beef, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(Device::read(&mut e, BLK_RDATA[1]), 0xdead_beef);
        // RD_DIS := bit0 (BLK1) | bit3 (scheme/config fields) = 0b1001 << 16,
        // write-protected by WR_DIS bit0 in the same burn.
        burn_blk(&mut e, 0, &[(0b1001 << 16) | 1, 0, 0, 0, 0, 0xf << 28, 1]);
        // CODING_SCHEME word6 was burned to 1 in the same batch (pre-WP mask).
        assert_eq!(Device::read(&mut e, BLK_RDATA[1]), 0, "BLK1 read-protected");
        assert_eq!(e.decoded_block(1)[..4], 0xdead_beefu32.to_le_bytes(), "engines still see the key");
        assert_eq!(Device::read(&mut e, BLK_RDATA[0] + 24) & 3, 0, "CODING_SCHEME field hidden");
        assert_eq!(Device::read(&mut e, BLK_RDATA[0] + 20) >> 28, 0, "FLASH_CRYPT_CONFIG hidden");
    }

    #[test]
    fn secure_boot_engine_matches_espsecure_digest_and_check() {
        // Guest-style register sequence: START, load IV chunk into the
        // data window, HASH, load image chunks, HASH, OBTAIN, read
        // abstract; then CHECK against the expected digest.
        let mut e = ClassicEfuse::new([0; 6]);
        // BLK2 key storage = reversed keyfile key 0x00..0x1f (espefuse burn)
        let storage: [u8; 32] = std::array::from_fn(|i| (31 - i) as u8);
        let words: Vec<u32> = storage.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        burn_blk(&mut e, 2, &words);
        let mut eng = SecureBootEngine::new();
        eng.set_key(e.hardware_key(2), false);
        let iv = [0xa5u8; 128];
        let mut image = vec![0xffu8; 256];
        for (i, b) in image.iter_mut().take(200).enumerate() {
            *b = (i * 7 + 3) as u8;
        }
        Device::write(&mut eng, 0x1c0, 1);
        let feed = |eng: &mut SecureBootEngine, data: &[u8]| {
            for (i, w) in data.as_chunks::<4>().0.iter().enumerate() {
                Device::write(eng, 0x80 + 4 * i as u32, u32::from_le_bytes(*w));
            }
            Device::write(eng, 0x1c4, 1);
        };
        feed(&mut eng, &iv);
        for c in image.chunks(128) {
            feed(&mut eng, c);
        }
        Device::write(&mut eng, 0x1c8, 1);
        let mut got = [0u8; 64];
        for (i, slot) in got.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&Device::read(&mut eng, 0x100 + 4 * i as u32).to_le_bytes());
        }
        assert_eq!(got.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "f6c9306d6431a96084db86e1de1338fb6e264d530e2927b68d81f639868203936fa36f80302aa7366f1af394bce9421410f61ffce84156de0182ff6503a9b723");
        // CHECK with a tampered expected digest refuses
        for (i, w) in got.as_chunks::<4>().0.iter().enumerate() {
            Device::write(&mut eng, 0x140 + 4 * i as u32, u32::from_le_bytes(*w));
        }
        Device::write(&mut eng, 0x1cc, 1);
        assert_eq!(Device::read(&mut eng, 0x180), 0, "hardware CHECK returns 0 on a match");
        let first = Device::read(&mut eng, 0x140);
        Device::write(&mut eng, 0x140, first ^ 1);
        Device::write(&mut eng, 0x1cc, 1);
        assert_eq!(Device::read(&mut eng, 0x180), 1);
    }

    #[test]
    fn spi_encrypt_peripheral_encrypts_buffer_at_address() {
        // SPI_Prepare_Encrypt_Data sequence: ADDRESS, buffer words, START.
        let mut e = ClassicEfuse::new([0; 6]);
        let storage: [u8; 32] = std::array::from_fn(|i| (31 - i) as u8); // reversed keyfile 0..31
        let words: Vec<u32> = storage.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        burn_blk(&mut e, 1, &words);
        burn_blk(&mut e, 0, &[0, 0, 0, 0, 0, 0xf << 28, 0]); // FLASH_CRYPT_CONFIG=0xF
        let mut se = SpiEncrypt::new();
        se.set_key(e.hardware_key(1), e.flash_crypt_config());
        Device::write(&mut se, 0x24, 0x1000);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            Device::write(&mut se, 4 * i as u32, u32::from_le_bytes(*w));
        }
        Device::write(&mut se, 0x20, 1);
        assert_eq!(Device::read(&mut se, 0x28), 1);
        let mut got = [0u8; 32];
        for (i, slot) in got.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&Device::read(&mut se, 4 * i as u32).to_le_bytes());
        }
        // espsecure vector for key 0x00..0x1f at 0x1000 conf 0xF
        assert_eq!(got.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "a354ea55e9d9d83cd027e80a6b03a53cfc3886d3f8090e2da27c51dbc4a61351");
    }

    /// The same encrypt through the mounted peripherals: guest burns BLK1 key
    /// storage and FLASH_CRYPT_CNT/CONFIG through eFuse WDATA+PGM_CMD at
    /// 0x3FF5A000, then drives SPI_ENCRYPT at 0x3FF5B000 (flash_encryption_reg.h:
    /// buffer 0x00, START 0x20, ADDRESS 0x24, DONE 0x28). The key/conf reach
    /// SpiEncrypt only via Peripherals::pre_access syncing from eFuse BLK1 —
    /// the path the direct-device test above bypasses — and the result
    /// round-trips through esp_periph::flash_decrypt_block.
    #[test]
    fn classic_spi_encrypt_keys_from_efuse_blk1_and_round_trips() {
        let mut p = Peripherals::new([0; 6]);
        let storage: [u8; 32] = std::array::from_fn(|i| (31 - i) as u8); // reversed keyfile 0..31
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            p.write32(0x3ff5_a098 + 4 * i as u32, u32::from_le_bytes(*w)); // BLK1 WDATA
        }
        p.write32(0x3ff5_a01c, 1 << 20); // BLK0 word0: FLASH_CRYPT_CNT=1
        p.write32(0x3ff5_a030, 0xf << 28); // BLK0 word5: FLASH_CRYPT_CONFIG=0xF
        p.write32(0x3ff5_a104, 2); // CMD PGM_CMD burn
        assert!(p.efuse.flash_encryption_enabled(), "odd FLASH_CRYPT_CNT parity");
        assert_eq!(p.efuse.flash_crypt_config(), 0xf);
        const ENC: u32 = 0x3ff5_b000;
        p.write32(ENC + 0x24, 0x1000);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        for (i, w) in plain.as_chunks::<4>().0.iter().enumerate() {
            p.write32(ENC + 4 * i as u32, u32::from_le_bytes(*w));
        }
        p.write32(ENC + 0x20, 1); // START
        assert_eq!(p.read32(ENC + 0x28), 1, "DONE");
        let mut cipher = [0u8; 32];
        for (i, slot) in cipher.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&p.read32(ENC + 4 * i as u32).to_le_bytes());
        }
        assert_eq!(cipher.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "a354ea55e9d9d83cd027e80a6b03a53cfc3886d3f8090e2da27c51dbc4a61351",
            "espsecure vector via the pre_access key sync");
        let key = p.efuse.hardware_key(1);
        assert_eq!(esp_periph::flash_decrypt_block(&key, 0x1000, p.efuse.flash_crypt_config(), &cipher), plain,
            "decrypt(encrypt(x)) == x");
        // Parity flips off when the second CNT bit burns (cnt := 0b11).
        p.write32(0x3ff5_a01c, 1 << 21);
        p.write32(0x3ff5_a104, 2);
        assert!(!p.efuse.flash_encryption_enabled(), "even FLASH_CRYPT_CNT parity");
    }

    /// IDMAC memory for a command-only exchange: no data phase runs, so no
    /// descriptor is ever fetched through it.
    struct NoMem;
    impl esp_periph::sdmmc::SdmmcMemory for NoMem {
        fn read(&mut self, _addr: u32, buf: &mut [u8]) -> Result<(), emu_core::Fault> { buf.fill(0); Ok(()) }
        fn write(&mut self, _addr: u32, _data: &[u8]) -> Result<(), emu_core::Fault> { Ok(()) }
    }

    #[test]
    fn classic_sdmmc_host_at_3ff68000_answers_cmd0_and_cmd8() {
        // DR_REG_SDMMC_BASE 0x3FF68000 (reg_base.h:53); offsets from sdmmc_reg.h:10-59.
        const SDMMC: u32 = 0x3ff6_8000;
        let mut p = Peripherals::new([0; 6]);
        // Reset state of the shared core (esp-periph sdmmc.rs reset_registers).
        assert_eq!(p.read32(SDMMC + 0x1c), 0x200, "BLKSIZ resets to 512");
        assert_eq!(p.read32(SDMMC + 0x20), 0x200, "BYTCNT resets to 512");
        assert_eq!(p.read32(SDMMC + 0x2c) >> 29 & 1, 1, "CMD.USE_HOLE_REG set at reset");
        assert_eq!(p.read32(SDMMC + 0x6c), esp_periph::sdmmc::VERID_P4, "VERID");
        // Clock/reset config: CLKDIV/CLKSRC/CLKENA round-trip, CTRL reset bits self-clear.
        p.write32(SDMMC + 0x08, 7); // CLKDIV0=7 -> card clock /14
        p.write32(SDMMC + 0x0c, 0); // CLKSRC slot0 divider 0
        p.write32(SDMMC + 0x10, 1); // CLKENA slot0
        assert_eq!(p.read32(SDMMC + 0x08) & 0xff, 7);
        assert_eq!(p.read32(SDMMC + 0x10) & 1, 1);
        p.write32(SDMMC, (1 << 4) | (1 << 0) | (1 << 2)); // INT_ENABLE | controller+DMA reset
        assert_eq!(p.read32(SDMMC) & 0b111, 0, "reset strobes read back cleared");
        assert_ne!(p.read32(SDMMC) & (1 << 4), 0, "INT_ENABLE kept");
        // A real card on slot 0; this peripheral-level proof routes and runs
        // directly (the bus-level CMD24/CMD17 round-trip is in bus.rs tests).
        let card = esp_periph::sdmmc::SdCard::new(Box::new(esp_periph::sdmmc::MemStore(vec![0; 1 << 20]))).unwrap();
        let idx = p.sdmmc.attach(Box::new(card));
        p.sdmmc.route = [Some(idx), None];
        let mut mem = NoMem;
        // CMD0 GO_IDLE_STATE: START|index 0, no response bits -> CMD_DONE, START self-clears in run().
        p.write32(SDMMC + 0x44, 0xffff_ffff); // RINTSTS clear
        p.write32(SDMMC + 0x28, 0); // CMDARG
        p.write32(SDMMC + 0x2c, 1 << 31);
        assert!(p.sdmmc.pending(), "CMD_START latched a pending command");
        p.sdmmc.run(&mut mem);
        assert_eq!(p.read32(SDMMC + 0x44) & (1 << 2), 1 << 2, "CMD_DONE after CMD0");
        assert_eq!(p.read32(SDMMC + 0x2c) >> 31, 0, "START cleared by run");
        // CMD8 SEND_IF_COND arg 0x1aa (2.7-3.6V, pattern 0xaa): R7 echoes it (card.rs CMD8).
        p.write32(SDMMC + 0x44, 0xffff_ffff);
        p.write32(SDMMC + 0x28, 0x1aa);
        p.write32(SDMMC + 0x2c, 1 << 31 | 1 << 6 | 8); // START|RESP|index 8, slot 0
        p.sdmmc.run(&mut mem);
        assert_eq!(p.read32(SDMMC + 0x44), 1 << 2, "CMD_DONE, no RTO/error");
        assert_eq!(p.read32(SDMMC + 0x30), 0x1aa, "RESP0 = R7 echo");
        assert_eq!(p.sdmmc.stats.commands, 2);
        // Interrupt path: INTMASK CMD_DONE + CTRL.INT_ENABLE, refreshed by a
        // block write (the optional-device contract), reaches source 37.
        p.write32(SDMMC + 0x24, 1 << 2);
        p.write32(SDMMC, 1 << 4);
        assert_ne!(Device::irq_sources(&*p.sdmmc), 0, "host irq asserted");
        assert_ne!(p.source_status(0)[1] & (1 << (SRC_SDIO_HOST - 32)), 0, "source 37 in status");
        p.write32(SDMMC + 0x44, 1 << 2); // W1C clear CMD_DONE
        assert_eq!(p.read32(SDMMC + 0x44) & (1 << 2), 0);
    }

}
