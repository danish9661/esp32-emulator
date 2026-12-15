//! Physical GPIO matrix and IO_MUX route decoding shared by chip buses and board devices.
use esp_periph::{Gpio, GpSpi, RegRam};
use crate::board::SpiPins;

pub struct ChipPins {
    pub valid: u64,
    pub input_select: u32,
    /// OUT_SEL and OUT_INV, excluding output-enable control bits.
    pub output_mask: u32,
    /// Offset of GPIO0's IO_MUX pad word in the shared pad storage: 4 on the chips whose
    /// pads start at +0x4 (C3/C6/S3, io_mux_reg.h GPIO0 pad), 0 on the C5 (its GPIO0 pad is
    /// PERIPHS_IO_MUX_U_PAD_XTAL_32K_P at +0x0, IDF v5.5.4 esp32c5 io_mux_reg.h:155).
    pub mux_base: u32,
}
impl ChipPins {
    pub const C3: Self = Self { valid: (1 << 22) - 1, input_select: 0x40, output_mask: 0x1ff, mux_base: 4 };
    pub const C6: Self = Self { valid: (1 << 31) - 1, input_select: 0x80, output_mask: 0x1ff, mux_base: 4 };
    /// ESP32-C5 (IDF v5.5.4): 29 pins (`SOC_GPIO_PIN_COUNT` 29, valid mask `(1<<29)-1`,
    /// `SOC_GPIO_IN_RANGE_MAX` 28 — soc/esp32c5/include/soc/soc_caps.h:209,225,228);
    /// `input_select` is `GPIO_SIGn_IN_SEL` bit 8 (FUNCn_IN_SEL bits 6:0, IN_INV_SEL bit 7 —
    /// soc/esp32c5/register/soc/gpio_reg.h:2799,2808,2818); `output_mask` covers OUT_SEL
    /// bits 8:0 plus OUT_INV_SEL bit 9 (gpio_reg.h:6157,6161), so `output_mask + 1` is
    /// OE_SEL bit 10 (:6175) and the software signal is 256, the OUT_SEL reset default
    /// (:6142), not the C6's 128.
    pub const C5: Self = Self { valid: (1 << 29) - 1, input_select: 0x100, output_mask: 0x3ff, mux_base: 0 };
    /// ESP32-H2 (IDF v5.5.4): 28 pins (`SOC_GPIO_PIN_COUNT` 28, `SOC_GPIO_IN_RANGE_MAX` 27 —
    /// soc/esp32h2/include/soc/soc_caps.h:211,233); `input_select` is `GPIO_SIGn_IN_SEL`
    /// bit 7 (FUNCn_IN_SEL bits[5:0], IN_INV_SEL bit 6 — soc/esp32h2/register/soc/gpio_reg.h:2109-2137);
    /// `output_mask` covers OUT_SEL bits[7:0] plus OUT_INV_SEL bit 8 (gpio_reg.h:4458-4476),
    /// so the software signal is 128, the OUT_SEL reset default (:4462) — the C6 electricals
    /// at the H2 pin count. GPIO0's pad is at IO_MUX +0x4 (io_mux_reg.h:186), so mux_base 4.
    pub const H2: Self = Self { valid: (1 << 28) - 1, input_select: 0x80, output_mask: 0x1ff, mux_base: 4 };
    /// ESP32-C61 (IDF v5.5.4): 30 pins (`SOC_GPIO_PIN_COUNT` 30, `SOC_GPIO_IN_RANGE_MAX` 29 —
    /// soc/esp32c61/include/soc/soc_caps.h:167,184); `input_select` is `GPIO_SIGn_IN_SEL`
    /// bit 8 (soc/esp32c61/register/soc/gpio_reg.h:2094); `output_mask` covers OUT_SEL
    /// bits[8:0] plus OUT_INV_SEL bit 9 (gpio_reg.h:3318,3327), so the software signal is
    /// 256, the OUT_SEL reset default. GPIO0's pad is at IO_MUX +0x0
    /// (io_mux_reg.h:122, PERIPHS_IO_MUX_XTAL_32K_P_U), so mux_base 0.
    pub const C61: Self = Self { valid: (1 << 30) - 1, input_select: 0x100, output_mask: 0x3ff, mux_base: 0 };
    /// ESP32-H21 (IDF v5.5.4): 26 pins (`SOC_GPIO_PIN_COUNT` 26, `SOC_GPIO_IN_RANGE_MAX` 25 —
    /// soc/esp32h21/include/soc/soc_caps.h:195,214); `input_select` is `GPIO_SIGn_IN_SEL`
    /// bit 7 (FUNCn_IN_SEL bits[5:0], IN_INV_SEL bit 6 — register/soc/gpio_reg.h:1716-1734);
    /// `output_mask` covers OUT_SEL bits[8:0] plus OUT_INV_SEL bit 9 (gpio_reg.h:4173-4182),
    /// so the software signal is 256, the OUT_SEL reset default (:4173) — the C5 electricals
    /// at the H21 pin count and input bit. GPIO0's pad is at IO_MUX +0x0 (io_mux_reg.h:157),
    /// so mux_base 0.
    pub const H21: Self = Self { valid: (1 << 26) - 1, input_select: 0x80, output_mask: 0x3ff, mux_base: 0 };
    /// ESP32-H4 (IDF v5.5.4): 40 pins (`SOC_GPIO_PIN_COUNT` 40, `SOC_GPIO_IN_RANGE_MAX` 39 —
    /// soc/esp32h4/include/soc/soc_caps.h:198,216); `input_select` is `GPIO_SIGn_IN_SEL`
    /// bit 8 (gpio_reg.h:3687, the C5 matrix layout); `output_mask` covers OUT_SEL bits 8:0
    /// plus OUT_INV_SEL bit 9 (gpio_reg.h:8025: OUT_SEL [8:0] default 256), so the software
    /// signal is 256 as on the C5. GPIO0's pad is at IO_MUX +0x0 (io_mux_reg.h:192), mux_base 0.
    pub const H4: Self = Self { valid: (1u64 << 40) - 1, input_select: 0x100, output_mask: 0x3ff, mux_base: 0 };
    pub const S3: Self = Self { valid: ((1u64 << 49) - 1) & !(15 << 22), input_select: 0x80, output_mask: 0x3ff, mux_base: 4 };
    /// Classic ESP32 routes read the linear, S3-numbered pad copy kept by its GPIO adapter.
    pub const ESP32: Self = Self { valid: ((1u64 << 40) - 1) & !((1 << 20) | (1 << 24) | (15 << 28)), input_select: 0x80, output_mask: 0x3ff, mux_base: 4 };
    pub fn routes<'a>(&'a self, gpio: &'a Gpio, mux: &'a RegRam) -> PinRoutes<'a> { PinRoutes { chip: self, gpio, mux } }
}

pub struct PinRoutes<'a> {
    chip: &'a ChipPins,
    gpio: &'a Gpio,
    mux: &'a RegRam,
}
impl PinRoutes<'_> {
    /// Programmed GPIO-latch drive, not electrical input/pull resolution or a peripheral output.
    /// IDF v5.5.4 components/soc/{esp32,esp32s3}/register/soc/gpio_reg.h:
    /// FUNC0_OUT_SEL/OUT_INV_SEL/OEN_INV_SEL bits 0..8/9/11 (lines 7065..7092 and
    /// 7790..7813); {esp32c3,esp32c6}: bits 0..7/8/10 (3883..3906 and 4992..5023).
    /// For the GPIO selector, using GPIO_ENABLE regardless of OEN_SEL is inferred
    /// model behavior shared with the classic adapter, not hardware calibration.
    pub fn software_output(&self, pin: u8) -> Option<bool> {
        let pin = usize::from(pin);
        if !self.function(pin, 1) { return None; }
        let signal = (self.chip.output_mask + 1) / 4;
        let route = self.gpio.func_out_sel[pin];
        if route & (signal * 2 - 1) != signal { return None; }
        let enabled = (self.gpio.enable & (1u64 << pin) != 0) ^ (route & (signal * 8) != 0);
        enabled.then(|| (self.gpio.out & (1u64 << pin) != 0) ^ (route & (signal * 2) != 0))
    }
    pub fn valid_pin(&self, pin: usize) -> bool { pin < 64 && self.chip.valid & (1u64 << pin) != 0 }
    fn mux(&self, pin: usize) -> u32 { self.mux.read(self.chip.mux_base + 4 * pin as u32) }
    pub fn function(&self, pin: usize, function: u32) -> bool { self.valid_pin(pin) && self.mux(pin) & (7 << 12) == function << 12 }
    pub fn input_function(&self, pin: usize, function: u32) -> bool { self.function(pin, function) && self.mux(pin) & (1 << 9) != 0 }
    /// Matrix input selection and FUN_IE, independent of the output function.
    pub fn input_pin(&self, signal: usize) -> Option<u8> {
        let sel = self.gpio.func_in_sel[signal];
        let invert = self.chip.input_select >> 1;
        let pin = (sel & (invert - 1)) as usize;
        (sel & (self.chip.input_select | invert) == self.chip.input_select && self.valid_pin(pin) && self.mux(pin) & (1 << 9) != 0).then_some(pin as u8)
    }
    pub fn matrix_input(&self, signal: usize) -> Option<u8> { self.input_pin(signal).filter(|&pin| self.function(pin as usize, 1)) }
    pub fn matrix_output(&self, pin: usize, signal: u32) -> bool {
        if !self.function(pin, 1) { return false; }
        let sel = self.gpio.func_out_sel[pin];
        let oen = self.chip.output_mask + 1;
        sel & (self.chip.output_mask | oen << 1) == signal && (sel & oen == 0 || self.gpio.enable & (1 << pin) != 0)
    }
    pub fn output_pins(&self, signal: u32) -> impl Iterator<Item = u8> + '_ {
        (0..49).filter(move |&pin| self.matrix_output(pin, signal)).map(|pin| pin as u8)
    }
    pub fn i2c_pin(&self, signal: usize) -> Option<u8> {
        self.matrix_input(signal).filter(|&pin| self.matrix_output(pin as usize, signal as u32))
    }
    /// Signals are CLK, MISO, MOSI, CS0..5; native tuples hold function, CLK/MOSI/MISO and CS pins.
    /// IDF v5.5.4 components/soc/esp32c6/register/soc/spi_reg.h:365-403,497-559
    /// defines the shared USER phase and MISC CS disable/polarity fields.
    pub fn spi_pins(&self, spi: &GpSpi, signals: [u32; 9], gpio_signal: u32, native: &[(u32, usize, usize, usize, &[usize])]) -> SpiPins {
        let outputs = |signal, role| {
            let mut mask = 0;
            for pin in 0..64 {
                if self.valid_pin(pin)
                    && (self.matrix_output(pin, signal)
                        || native.iter().any(|&(f, c, o, _, _)| {
                            self.mux(pin) & (7 << 12) == f << 12 && [c, o][role] == pin
                        }))
                {
                    mask |= 1 << pin;
                }
            }
            mask
        };
        let user = spi.read(0x10);
        let mut pins = SpiPins {
            sclk: outputs(signals[0], 0),
            ..Default::default()
        };
        if user & (1 << 31 | 1 << 30 | 1 << 27) != 0 {
            pins.mosi = outputs(signals[2], 1);
        }
        for pin in 0..64 {
            if !self.valid_pin(pin) {
                continue;
            }
            if self.matrix_output(pin, gpio_signal)
                && self.gpio.enable & (1 << pin) != 0
                && self.gpio.out & (1 << pin) == 0
            {
                pins.cs |= 1 << pin;
            }
            for cs in 0..6 {
                if spi.read(0x20) & ((1 << cs) | (1 << (cs + 7))) == 0
                    && (self.matrix_output(pin, signals[3 + cs])
                        || native.iter().any(|&(f, _, _, _, selects)| {
                            selects.get(cs) == Some(&pin) && self.function(pin, f)
                        }))
                {
                    pins.cs |= 1 << pin;
                }
            }
        }
        if user & (1 << 28) != 0 {
            pins.miso = self.matrix_input(signals[1] as usize);
            if self.gpio.func_in_sel[signals[1] as usize] & self.chip.input_select == 0 {
                pins.miso = native.iter().find_map(|&(f, _, _, pin, _)| {
                    self.input_function(pin, f).then_some(pin as u8)
                });
            }
        }
        pins
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The mux word for a pin lives at `mux_base + 4*pin` in the shared `RegRam` model (see
    // `PinRoutes::mux`; 4 on the +0x4-pad chips, 0 on the C5); function 1 (GPIO) is
    // MCU_SEL bits 14:12, FUN_IE is bit 9.

    #[test]
    fn c5_entry_matches_the_header_widths() {
        assert_eq!(ChipPins::C5.valid, (1 << 29) - 1, "SOC_GPIO_PIN_COUNT 29 (soc_caps.h:209,225)");
        assert_eq!(ChipPins::C5.input_select, 0x100, "SIGn_IN_SEL bit 8 (gpio_reg.h:2818)");
        assert_eq!(ChipPins::C5.output_mask, 0x3ff, "OUT_SEL 8:0 + OUT_INV 9 (gpio_reg.h:6157,6161)");
        assert_eq!(ChipPins::C5.mux_base, 0, "GPIO0 pad at IO_MUX +0x0 (io_mux_reg.h:155)");
        let (gpio, mux) = (Gpio::new(), RegRam::new());
        let routes = ChipPins::C5.routes(&gpio, &mux);
        assert!(routes.valid_pin(28), "GPIO28 is the last pin (SOC_GPIO_IN_RANGE_MAX, soc_caps.h:228)");
        assert!(!routes.valid_pin(29) && !routes.valid_pin(30), "C6/clone pins 29-30 do not exist on the C5");
    }

    #[test]
    fn h2_entry_matches_the_header_widths() {
        assert_eq!(ChipPins::H2.valid, (1 << 28) - 1, "SOC_GPIO_PIN_COUNT 28 (soc_caps.h:211)");
        assert_eq!(ChipPins::H2.input_select, 0x80, "SIGn_IN_SEL bit 7 (gpio_reg.h:2137)");
        assert_eq!(ChipPins::H2.output_mask, 0x1ff, "OUT_SEL 7:0 + OUT_INV 8 (gpio_reg.h:4458-4476)");
        assert_eq!(ChipPins::H2.mux_base, 4, "GPIO0 pad at IO_MUX +0x4 (io_mux_reg.h:186)");
        let (gpio, mux) = (Gpio::new(), RegRam::new());
        let routes = ChipPins::H2.routes(&gpio, &mux);
        assert!(routes.valid_pin(27), "GPIO27 is the last pin (SOC_GPIO_IN_RANGE_MAX 27, soc_caps.h:233)");
        assert!(!routes.valid_pin(28) && !routes.valid_pin(30), "C6/clone pins 28-30 do not exist on the H2");
    }

    #[test]
    fn h21_entry_matches_the_header_widths() {
        assert_eq!(ChipPins::H21.valid, (1 << 26) - 1, "SOC_GPIO_PIN_COUNT 26 (soc_caps.h:195)");
        assert_eq!(ChipPins::H21.input_select, 0x80, "SIGn_IN_SEL bit 7 (gpio_reg.h:1734)");
        assert_eq!(ChipPins::H21.output_mask, 0x3ff, "OUT_SEL 8:0 + OUT_INV 9 (gpio_reg.h:4173,4182)");
        assert_eq!(ChipPins::H21.mux_base, 0, "GPIO0 pad at IO_MUX +0x0 (io_mux_reg.h:157)");
        let (gpio, mux) = (Gpio::new(), RegRam::new());
        let routes = ChipPins::H21.routes(&gpio, &mux);
        assert!(routes.valid_pin(25), "GPIO25 is the last pin (SOC_GPIO_IN_RANGE_MAX 25, soc_caps.h:214)");
        assert!(!routes.valid_pin(26) && !routes.valid_pin(27), "H2/clone pins 26-27 do not exist on the H21");
    }

    #[test]
    fn h4_entry_matches_the_header_widths() {
        assert_eq!(ChipPins::H4.valid, (1u64 << 40) - 1, "SOC_GPIO_PIN_COUNT 40 (soc_caps.h:198,213)");
        assert_eq!(ChipPins::H4.input_select, 0x100, "SIGn_IN_SEL bit 8 (gpio_reg.h:3687)");
        assert_eq!(ChipPins::H4.output_mask, 0x3ff, "OUT_SEL 8:0 + OUT_INV 9 (gpio_reg.h:8025)");
        assert_eq!(ChipPins::H4.mux_base, 0, "GPIO0 pad at IO_MUX +0x0 (io_mux_reg.h:192)");
        let (gpio, mux) = (Gpio::new(), RegRam::new());
        let routes = ChipPins::H4.routes(&gpio, &mux);
        assert!(routes.valid_pin(39), "GPIO39 is the last pin (SOC_GPIO_IN_RANGE_MAX 39, soc_caps.h:216)");
        assert!(!routes.valid_pin(40), "GPIO40 does not exist on the H4");
    }

    #[test]
    fn c5_input_pin_reads_bit8_enable_and_bits6_0_pin() {
        let mut gpio = Gpio::new();
        let mut mux = RegRam::new();
        mux.write(4 * 5, (1 << 12) | (1 << 9));   // GPIO5 pad at IO_MUX +0x14: function 1, FUN_IE
        // Signal 64 is RMT_SIG_IN0 on the C5 (soc/esp32c5/include/soc/gpio_sig_map.h:116).
        gpio.func_in_sel[64] = 0x100 | 5;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).input_pin(64), Some(5));
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).matrix_input(64), Some(5));
        gpio.func_in_sel[64] = 0x80 | 5;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).input_pin(64), None, "the C6-shaped bit-7 enable is not a C5 matrix route");
        gpio.func_in_sel[64] = 0x180 | 5;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).input_pin(64), None, "IN_INV_SEL (bit 7) set: inverted inputs are unsupported, as on the other chips");
        gpio.func_in_sel[64] = 0x100 | 29;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).input_pin(64), None, "pin 29 is outside the C5 range");
    }

    #[test]
    fn c5_output_routing_uses_9bit_out_sel_and_the_256_software_signal() {
        let mut gpio = Gpio::new();
        let mut mux = RegRam::new();
        mux.write(4 * 5, (1 << 12) | (1 << 9));
        // Signal 64 is RMT_SIG_OUT0 on the C5 (gpio_sig_map.h:117).
        gpio.func_out_sel[5] = 64;
        assert!(ChipPins::C5.routes(&gpio, &mux).matrix_output(5, 64));
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).output_pins(64).collect::<Vec<_>>(), vec![5]);
        // The software (GPIO latch) signal is the OUT_SEL reset default 256
        // (gpio_reg.h:6142; SIG_GPIO_OUT_IDX 256, gpio_sig_map.h:248), not the C6's 128.
        gpio.func_out_sel[5] = 256;
        gpio.enable |= 1 << 5;
        gpio.out |= 1 << 5;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).software_output(5), Some(true));
        gpio.out &= !(1 << 5);
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).software_output(5), Some(false));
        gpio.func_out_sel[5] = 256 | (1 << 9);
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).software_output(5), Some(true), "OUT_INV_SEL (bit 9) inverts the latch level");
        gpio.func_out_sel[5] = 128;
        assert_eq!(ChipPins::C5.routes(&gpio, &mux).software_output(5), None, "128 is a peripheral signal on the C5, not the software signal");
    }
}
