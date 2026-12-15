//! Classic ESP32 RTC-controlled SAR ADCs, DAC outputs and touch pads.
//! ESP-IDF v5.5.4 components/soc/esp32/register/soc/sens_reg.h:473-516,708-739;
//! register/soc/rtc_io_reg.h defines DAC power/mux bits;
//! include/soc/adc_channel.h and rtc_io_periph.c define pin mappings.
//! Conversion transfer functions and touch counts are inferred, not silicon calibration.
use esp_periph::{AnalogInputs, Device, RegRam, WriteEffect};

const ADC1_PINS: [u8; 8] = [36, 37, 38, 39, 32, 33, 34, 35];
const ADC2_PINS: [u8; 10] = [4, 0, 2, 15, 13, 12, 14, 27, 25, 26];
pub fn valid_pin(pin: u8) -> bool { ADC1_PINS.contains(&pin) || ADC2_PINS.contains(&pin) }

const TOUCH_PINS: [u8; 10] = [4, 0, 2, 15, 13, 12, 14, 27, 33, 32];
pub fn touch_pin(pin: u8) -> bool { TOUCH_PINS.contains(&pin) }
// GPIO, RTC_IO register, RTC mux bit (ESP-IDF rtc_io_desc).
const PADS: [(u8, u32, u32); 18] = [
    (36, 0x7c, 27),
    (37, 0x7c, 26),
    (38, 0x7c, 25),
    (39, 0x7c, 24),
    (34, 0x80, 29),
    (35, 0x80, 28),
    (25, 0x84, 17),
    (26, 0x88, 17),
    (33, 0x8c, 18),
    (32, 0x8c, 17),
    (4, 0x94, 19),
    (0, 0x98, 19),
    (2, 0x9c, 19),
    (15, 0xa0, 19),
    (13, 0xa4, 19),
    (12, 0xa8, 19),
    (14, 0xac, 19),
    (27, 0xb0, 19),
];
/// RTC_GPIO_IN register offset in the RTC_IO block (IDF v5.5.4
/// soc/esp32/register/soc/rtc_io_reg.h:83-89: RTC_GPIO_IN_NEXT [31:14], RO,
/// "GPIO0~17 input value").
pub(crate) const RTC_GPIO_IN_OFF: u32 = 0x24;
/// RTC_GPIO_OUT (+0x00 RW) / RTC_GPIO_ENABLE (+0x0c RW), fields [31:14] =
/// channels 0..17 (rtc_io_reg.h:11-17,35-41); +0x04/+0x08 and +0x10/+0x14 are
/// their W1TS/W1TC mirrors (:19-33,43-57), which the ll setters use
/// (hal/esp32 rtc_io_ll.h:74-101 `rtcio_ll_output_enable`/`rtcio_ll_set_level`).
pub(crate) const RTC_GPIO_OUT_OFF: u32 = 0x00;
pub(crate) const RTC_GPIO_OUT_W1TS_OFF: u32 = 0x04;
pub(crate) const RTC_GPIO_OUT_W1TC_OFF: u32 = 0x08;
pub(crate) const RTC_GPIO_ENABLE_OFF: u32 = 0x0c;
pub(crate) const RTC_GPIO_ENABLE_W1TS_OFF: u32 = 0x10;
pub(crate) const RTC_GPIO_ENABLE_W1TC_OFF: u32 = 0x14;
/// Shared [31:14] channel field of OUT/ENABLE/STATUS/IN (rtc_io_reg.h:14,38,62,86).
const RTC_GPIO_FIELD: u32 = 0x3fff_c000;
/// PIN0..17 config registers start here, 4 bytes per channel (rtc_io_reg.h:91,
/// PIN0 at +0x28; PIN17 at +0x6c, :448). INT_TYPE [9:7]: 0 disable, 1 rising,
/// 2 falling, 3 any edge, 4 low level, 5 high level (:98-104); PAD_DRIVER bit 2:
/// 0 normal output, 1 open drain (:105-110).
const RTC_GPIO_PIN_OFF: u32 = 0x28;
/// RTC_GPIO_STATUS (+0x18 RW, +0x1c W1TS, +0x20 W1TC, rtc_io_reg.h:59-81).
pub(crate) const RTC_GPIO_STATUS_OFF: u32 = 0x18;
pub(crate) const RTC_GPIO_STATUS_W1TS_OFF: u32 = 0x1c;
pub(crate) const RTC_GPIO_STATUS_W1TC_OFF: u32 = 0x20;
// STATUS latch semantics are sourced by the ESP32 TRM v5.9 (sha256
// 1007b90e...a64b82, documentation.espressif.com
// esp32_technical_reference_manual_en.pdf): Reg 6.41 RTC_GPIO_STATUS_INT
// (R/W) is "GPIO0-17 interrupt status... This register should be used
// together with RTCIO_RTC_GPIO_PINn_INT_TYPE... 1: corresponding interrupt;
// 0: no interrupt" (p151), Reg 6.42 W1TS sets and Reg 6.43 W1TC clears the
// STATUS bits (p152, "for every bit that is 1 in the value written here"),
// and Reg 6.45 names INT_TYPE 1 rising edge / 2 falling edge / 3 any edge /
// 4 low level / 5 high level trigger (p153, same encoding as
// rtc_io_reg.h:98-104 above). Model (`rtc_gpio_sync_status`): edge types
// 1/2/3 latch the STATUS bit on a matching RTC_GPIO_IN transition and hold
// it until a direct/W1TC write clears it; level types 4/5 track the pad
// level at each sync (set/cleared in storage at sync, the same level-overlay
// choice the digital GPIO model documents in esp_periph gpio.rs
// `status_now`); type 0 never sets, and a latched bit survives a later type
// change. Sync points: host board-input delivery (bus.rs
// `deliver_board_inputs`), the MMIO STATUS/IN reads and RTC_IO writes
// (periph.rs), and the ULP RD_REG path (ulp.rs). An edge that rises and
// falls entirely between two sync points is missed — the same sampling
// limitation the live RTC_GPIO_IN compose itself has. No RTC GPIO IRQ line
// is driven from STATUS: no sourced guest-visible IRQ routing for it exists
// in this engine (the ll wakeup path uses INT_TYPE only as a light-sleep
// level selector, rtc_io_ll.h `rtcio_ll_wakeup_enable`).

/// Live RTC_GPIO_IN_NEXT value for a ClassicGpio input bitmask: bit 14+channel
/// for each RTC-IO channel whose pad reads high, no input-enable or mux gate
/// (hal/esp32 rtc_io_ll.h:130-133 `rtcio_ll_get_level` reads `in` unconditionally).
/// Channel order is PADS above (rtc_io_desc[0..17],
/// soc/esp32/rtc_io_periph.c:54-73). Shared by the ULP RD_REG path (ulp.rs) and
/// the main-CPU MMIO read (periph.rs `pre_access`, which syncs this into the
/// rtc_io storage word before dispatch).
///
/// RTC output readback: an ENABLED channel (RTC_GPIO_ENABLE bit) reads its
/// RTC_GPIO_OUT level, not the host seam — silicon INPUT_OUTPUT mode reads the
/// driven level back (esp_driver_gpio test_apps/gpio/main/test_rtcio.c:40-58
/// asserts `rtc_gpio_get_level == set_level` after `rtc_gpio_set_level`).
/// Precedence model choice (no drive-strength model exists in the engine): the
/// RTC push-pull drive wins over the idealized host `set_input` seam, mirroring
/// the digital path's `ClassicGpio::pad_level` (driven output beats external
/// input, periph.rs). Open drain (PINx PAD_DRIVER=1) only pulls low: OUT=1
/// releases the pad, so the external level reads back (the OD test's pullup is
/// RTC_IO pad state this engine does not model, as in `pull_level`).
pub(crate) fn rtc_gpio_in_value(input: u64, rtc_io: &RegRam) -> u32 {
    let out = rtc_io.read(RTC_GPIO_OUT_OFF) & RTC_GPIO_FIELD;
    let enable = rtc_io.read(RTC_GPIO_ENABLE_OFF) & RTC_GPIO_FIELD;
    let mut v = 0u32;
    for (chan, &(pin, _, _)) in PADS.iter().enumerate() {
        let bit = 14 + chan as u32;
        let external = input & (1u64 << pin) != 0;
        let level = if enable & (1 << bit) == 0 {
            external
        } else if out & (1 << bit) != 0 {
            // Driven high, unless open drain releases the pad to the outside.
            let open_drain = rtc_io.read(RTC_GPIO_PIN_OFF + 4 * chan as u32) & (1 << 2) != 0;
            !open_drain || external
        } else {
            false // driven low (push-pull, or open-drain pulling down)
        };
        if level {
            v |= 1 << bit;
        }
    }
    v
}
/// SENS registers, mounted through the chip's `device_set!` table so MMIO probes and
/// `log_all` tracing see them.
impl Device for ClassicAdc {
    fn read(&mut self, off: u32) -> u32 { self.read_sens(off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        self.write_sens(off, v);
        WriteEffect::NONE
    }
}

#[cfg(test)]
const START: u32 = 1 << 17;
const DONE: u32 = 1 << 16;
const START_FORCE: u32 = 1 << 18;
const PAD_FORCE: u32 = 1 << 31;

pub struct ClassicAdc {
    sens: RegRam,
    pub(crate) rtc_io: RegRam,
    pub analog: AnalogInputs,
    pub now_cycles: u64,
    touched: [bool; 10],
    pub(crate) touch_timer: bool,
    /// Host temperature seam (`set_temperature_celsius`): None preserves the 0x50 boot stub.
    temperature_celsius: Option<f32>,
    /// Host Hall seam (`set_hall_input`): field in millitesla, drives ADC1 ch0/ch3 differentially.
    hall_millitesla: Option<f32>,
    /// DIGI continuous (SYSCON saradc) pattern state, driven from the I2S0
    /// RX step (i2s.rs): per-unit pattern indices, the ALTER turn, the
    /// MAX_MEAS_NUM counter and the previous CTRL word (PATT_P_CLEAR and
    /// START edges). Zero-cost while `data_to_i2s` is off.
    digi_idx: [u8; 2],
    digi_alter: u8,
    digi_meas: u32,
    digi_prev_ctrl: u32,
    /// Previous DIGI trigger level (I2S RX_START or SYSCON START), for the
    /// meas-counter reset on the trigger rising edge.
    digi_prev_trig: bool,
    /// Last synced RTC_GPIO_IN_NEXT word, for edge detection in
    /// `rtc_gpio_sync_status`; 0 at boot (all INT_TYPEs are 0 then, so no
    /// boot level can latch spuriously).
    rtc_gpio_prev_in: u32,
}

impl Default for ClassicAdc {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassicAdc {
    pub fn new() -> Self {
        let mut sens = RegRam::new();
        sens.write(0x2c, 0xf);
        sens.write(0x58, (1 << 25) | (4 << 16) | 0x1000);
        sens.write(0x84, (0x100 << 14) | (1 << 11));
        sens.write(0x8c, 0x3fff_ffff);
        let mut rtc_io = RegRam::new();
        for channel in 0..10 {
            rtc_io.write(0x94 + channel * 4, 4 << 23);
        }
        Self {
            sens,
            rtc_io,
            analog: AnalogInputs::new(crate::periph::CPU_HZ),
            now_cycles: 0,
            touched: [false; 10],
            touch_timer: false,
            temperature_celsius: None,
            hall_millitesla: None,
            digi_idx: [0; 2],
            digi_alter: 0,
            digi_meas: 0,
            digi_prev_ctrl: 0,
            digi_prev_trig: false,
            rtc_gpio_prev_in: 0,
        }
    }

    pub fn set_touch_input(&mut self, pin: u8, touched: bool) -> bool {
        let Some(channel) = TOUCH_PINS.iter().position(|&p| p == pin) else {
            return false;
        };
        self.touched[channel] = touched;
        true
    }

    /// Host temperature input in °C, mirroring `set_touch_input`'s seam shape (bool = accepted).
    /// Non-finite input is refused (previous value kept); finite input clamps to -40..=125 °C.
    /// Transfer matches the guest's own conversion, inverted: Arduino-ESP32's classic
    /// `temperatureRead()` is `(temprature_sens_read() - 32) / 1.8` over the ROM function's
    /// raw TSENS_OUT (cores/esp32/esp32-hal-misc.c:80-82, CONFIG_IDF_TARGET_ESP32 branch;
    /// IDF 5.5.4 has no classic TSENS LL/driver — soc/esp32 soc_caps.h defines no
    /// SOC_TEMP_SENSOR_SUPPORTED), so the model emits raw8 = round(32 + 1.8·T), clamped
    /// 0..=255. (The earlier inferred 128 + 2·(T−25) made the guest print 67.2 °C for a
    /// 37.5 °C host value: (153−32)/1.8.) It surfaces in SENS_SAR_SLAVE_ADDR3_REG (+0x44):
    /// TSENS_RDY_OUT bit 30 + TSENS_OUT [29:22]
    /// (ESP-IDF v5.5.4 soc/esp32/register/soc/sens_reg.h:351-356; control SAR_TSENS_CTRL +0x4c).
    pub fn set_temperature_celsius(&mut self, celsius: f32) -> bool {
        if !celsius.is_finite() { return false; }
        self.temperature_celsius = Some(celsius.clamp(-40.0, 125.0));
        true
    }

    /// Host Hall input in millitesla (signed, clamped to ±10 mT; non-finite refused), same
    /// seam shape as `set_touch_input`. Silicon reads the element differentially on ADC1
    /// channels 0 and 3 (GPIO36/GPIO39, IDF `hall_sensor_read`); the inferred transfer feeds
    /// those channels 1.65 V ± 50 mV/mT through the normal `convert` path, so guest code
    /// taking ch0 − ch3 sees signed counts that flip with the field.
    pub fn set_hall_input(&mut self, millitesla: f32) -> bool {
        if !millitesla.is_finite() { return false; }
        self.hall_millitesla = Some(millitesla.clamp(-10.0, 10.0));
        true
    }

    fn temp_raw(&self) -> Option<u32> {
        // Inverse of the guest's (raw - 32) / 1.8; see set_temperature_celsius.
        self.temperature_celsius.map(|t| (32.0 + t * 1.8).round().clamp(0.0, 255.0) as u32)
    }

    fn hall_volts(&self, channel: usize) -> Option<f32> {
        let dv = self.hall_millitesla? * 0.050;
        match channel { 0 => Some(1.65 + dv), 3 => Some(1.65 - dv), _ => None }
    }

    pub(crate) fn ext0_pad(&self) -> Option<u8> {
        // IDF v5.5.4 rtc_io_reg.h:1895-1901; rtc_io_periph.c maps RTC IO
        // indices (not digital GPIO numbers). Require the selected pad's RTC mux.
        let index = (self.rtc_io.read(0xbc) >> 27) as usize;
        let &(pin, off, mux) = PADS.get(index)?;
        (self.rtc_io.read(off) & (1 << mux) != 0).then_some(pin)
    }

    /// RTC_IO storage write with OUT/ENABLE/STATUS W1TS/W1TC folding into the
    /// RW registers (rtc_io_reg.h:19-33,43-57,67-81; the ll setters write only
    /// the W1x mirrors, rtc_io_ll.h:74-101). The written word itself is stored
    /// too, preserving the existing plain-storage readback of every RTC_IO
    /// offset. Used by the MMIO intercept (periph.rs `write32`) and the ULP
    /// WR_REG path (ulp.rs `ulp_reg_write`, sel 1) so both fold identically.
    /// Latch RTC_GPIO_STATUS from the live RTC_GPIO_IN word for the given
    /// host input bitmask (see the STATUS doc above `rtc_gpio_in_value`):
    /// edge types 1/2/3 set the bit on a matching transition since the last
    /// sync; level types 4/5 rewrite their bit from the current level;
    /// other types leave stored bits alone. Also refreshes the IN storage
    /// word, so every sync point leaves IN_NEXT and STATUS mutually
    /// consistent.
    pub(crate) fn rtc_gpio_sync_status(&mut self, input: u64) {
        let live = rtc_gpio_in_value(input, &self.rtc_io) & RTC_GPIO_FIELD;
        self.rtc_io.write(RTC_GPIO_IN_OFF, live);
        let edges = live ^ self.rtc_gpio_prev_in;
        self.rtc_gpio_prev_in = live;
        let mut status = self.rtc_io.read(RTC_GPIO_STATUS_OFF) & RTC_GPIO_FIELD;
        for chan in 0..18u32 {
            let bit = 1 << (14 + chan);
            let typ = (self.rtc_io.read(RTC_GPIO_PIN_OFF + 4 * chan) >> 7) & 7;
            let high = live & bit != 0;
            match typ {
                1 if edges & bit != 0 && high => status |= bit,
                2 if edges & bit != 0 && !high => status |= bit,
                3 if edges & bit != 0 => status |= bit,
                4 => status = if high { status & !bit } else { status | bit },
                5 => status = if high { status | bit } else { status & !bit },
                _ => {}
            }
        }
        self.rtc_io.write(RTC_GPIO_STATUS_OFF, status);
    }

    pub(crate) fn rtc_io_write(&mut self, off: u32, v: u32) {
        self.rtc_io.write(off, v);
        let (rw, set) = match off {
            RTC_GPIO_OUT_W1TS_OFF => (RTC_GPIO_OUT_OFF, true),
            RTC_GPIO_OUT_W1TC_OFF => (RTC_GPIO_OUT_OFF, false),
            RTC_GPIO_ENABLE_W1TS_OFF => (RTC_GPIO_ENABLE_OFF, true),
            RTC_GPIO_ENABLE_W1TC_OFF => (RTC_GPIO_ENABLE_OFF, false),
            // STATUS W1TS/W1TC fold into the RW STATUS register (TRM v5.9
            // Reg 6.42/6.43); a direct STATUS write stores as R/W (Reg 6.41).
            RTC_GPIO_STATUS_W1TS_OFF => (RTC_GPIO_STATUS_OFF, true),
            RTC_GPIO_STATUS_W1TC_OFF => (RTC_GPIO_STATUS_OFF, false),
            _ => return,
        };
        let cur = self.rtc_io.read(rw);
        let next = if set { cur | (v & RTC_GPIO_FIELD) } else { cur & !(v & RTC_GPIO_FIELD) };
        self.rtc_io.write(rw, next);
    }

    pub fn rtc_pad_mask(&self) -> u64 {
        PADS.iter().fold(0, |mask, &(pin, off, mux)| {
            mask | if self.rtc_io.read(off) & (1 << mux) != 0 {
                1 << pin
            } else {
                0
            }
        })
    }

    pub fn dac_outputs(&self) -> Vec<(u8, u32)> {
        (0..2)
            .filter_map(|channel| {
                let pin = 25 + channel as u8;
                let value = self.rtc_io.read(0x84 + channel * 4);
                let powered = value & ((1 << 18) | (1 << 10)) == (1 << 18) | (1 << 10);
                let cw = self.sens.read(0x9c) & (1 << (24 + channel)) != 0;
                (powered && !cw).then_some((pin, (((value >> 19) & 255) * 3300 + 127) / 255))
            })
            .collect()
    }

    pub fn read_sens(&mut self, off: u32) -> u32 {
        if matches!(off, 0x70..=0x84) && self.touch_timer && self.sens.read(0x84) & (1 << 13) == 0 {
            self.measure_touch();
        }
        match off {
            // Preserve the existing boot temperature-ready stub.
            0x50 => (self.sens.read(off) & !0x1ff) | 0x180,
            // SAR_SLAVE_ADDR3: TSENS_RDY_OUT bit30 + TSENS_OUT [29:22] from the temperature
            // seam (sens_reg.h:351-356). Unset, the register RAM reads back untouched.
            0x44 if let Some(raw) = self.temp_raw() => {
                (self.sens.read(off) & !0x7fc0_0000) | (1 << 30) | (raw << 22)
            }
            _ => self.sens.read(off),
        }
    }

    pub fn write_sens(&mut self, off: u32, value: u32) {
        match off {
            0x54 | 0x94 => {
                let old = self.sens.read(off);
                let out = esp_periph::sar_adc::sens_oneshot(old,
                    (value & !0xffff) | (old & 0xffff),
                    || self.convert(usize::from(off == 0x94), value, old & 0xffff));
                self.sens.write(off, out);
            }
            0x70..=0x80 => {}
            0x84 => {
                let old = self.sens.read(off);
                self.sens
                    .write(off, (value & !((1 << 30) | 0x7ff)) | (old & (1 << 10)));
                if value & (1 << 13) != 0 && value & (1 << 12) != 0 && old & (1 << 12) == 0 {
                    self.measure_touch();
                }
            }
            _ => self.sens.write(off, value),
        }
    }

    fn convert(&mut self, unit: usize, value: u32, old_data: u32) -> u32 {
        let control = self.sens.read(if unit == 0 { 0 } else { 0x90 });
        let digital = if unit == 0 {
            1 << 27
        } else {
            (1 << 27) | (1 << 28)
        };
        if value & (START_FORCE | PAD_FORCE) != START_FORCE | PAD_FORCE || control & digital != 0 {
            return old_data;
        }
        let pads = (value >> 19) & 0xfff;
        let pins: &[u8] = if unit == 0 { &ADC1_PINS } else { &ADC2_PINS };
        let channel = pads.trailing_zeros() as usize;
        let powered = (self.sens.read(0x0c) >> 18) & 3 != 2;
        let mut raw = 0;
        // Analog channels connect directly to pads. IDF5.5 gpio_config_as_analog clears RTC mux.
        if powered && pads.count_ones() == 1 && channel < pins.len() {
            let attenuation =
                ((self.sens.read(0x34 + unit as u32 * 4) >> (channel * 2)) & 3) as usize;
            let width = ((self.sens.read(0x2c) >> (unit * 2)) & 3) + 9;
            let code = |volts: f32| Self::classic_code(unit, attenuation, volts);
            // Hall seam: ADC1 ch0/ch3 take the differential element voltage instead of the pads.
            let hall = if unit == 0 { self.hall_volts(channel) } else { None };
            // DAC loopback: GPIO25/26 are DAC1/DAC2 outputs *and* ADC2 ch8/ch9
            // inputs, so a powered DAC drives the pad the converter samples
            // (dacWrite()->analogRead() on one pin). An explicit host source
            // on the pad wins over the on-chip DAC drive.
            let dac_volts = if hall.is_none() && !self.analog.has_input(pins[channel]) {
                self.dac_outputs().iter()
                    .find(|(pin, _)| *pin == pins[channel])
                    .map(|&(_, mv)| mv as f32 / 1000.0)
            } else { None };
            raw = match hall {
                Some(v) => self.analog.convert(pins[channel], self.now_cycles, |_| code(v)),
                None => match dac_volts {
                    Some(v) => self.analog.convert(pins[channel], self.now_cycles, |_| code(v)),
                    None => self.analog.convert(pins[channel], self.now_cycles, code),
                },
            } >> (12 - width);
            if control & (1 << (28 + unit)) == 0 {
                raw ^= (1 << width) - 1;
            }
        }
        DONE | raw
    }

    /// 12-bit code for a pad voltage at (unit, attenuation): IDF v5.5.4
    /// components/esp_adc/esp32/adc_cali_line_fitting.c:84-87, nominal Vref.
    /// Shared by the SENS one-shot path above and DIGI continuous below.
    fn classic_code(unit: usize, attenuation: usize, volts: f32) -> u32 {
        let scales = [
            [57431, 76236, 105481, 196602],
            [57236, 76175, 105678, 197170],
        ];
        let offsets = [[75, 78, 107, 142], [63, 66, 89, 128]];
        let slope = 1100 * scales[unit][attenuation] / 4096;
        let mv = ((volts.clamp(0.0, 3.3) * 1000.0).round() as u32)
            .saturating_sub(offsets[unit][attenuation]);
        ((mv * 65536 + slope / 2) / slope).min(4095)
    }

    /// One classic DIGI continuous frame (SYSCON saradc, syscon_reg.h):
    /// pattern items are 8 bits (atten[1:0] | width[3:2]<<2 | channel[7:4]<<4,
    /// hal/esp32 adc_ll.h adc_ll_digi_set_pattern_table) packed from bit 31
    /// down in each PATT_TAB word. WORK_MODE [4:3]: 0 = SAR_SEL's unit
    /// (bit 5), 1 = both units, 2 = ALTER (units take turns). SAR1_PATT_LEN
    /// [18:15] / SAR2 [22:19]; PATT_P_CLEAR bits 23/24 (rising) restart a
    /// unit's pointer; MAX_MEAS_NUM [8:1] with MEAS_NUM_LIMIT (CTRL2 bit 0)
    /// halts conversions at the count. Returns [ADC1 word, ADC2 word] as
    /// type1 u16s (data12 | channel<<12, hal adc_types.h ESP32 branch) for
    /// the I2S0 RX DMA stream (`data_to_i2s`); unselected units read 0.
    /// Hall/DAC loopback seams of the one-shot path do not apply here.
    /// `trig` is the DIGI trigger level from the I2S0 side (RX_START, or
    /// SYSCON START for direct-register sequences): its rising edge resets
    /// the meas counter, as the SYSCON START edge did here before.
    pub(crate) fn digi_frame(&mut self, ctrl: u32, ctrl2: u32, tabs: &[[u32; 4]; 2], trig: bool) -> [u16; 2] {
        if ctrl & (1 << 23) != 0 && self.digi_prev_ctrl & (1 << 23) == 0 { self.digi_idx[0] = 0; }
        if ctrl & (1 << 24) != 0 && self.digi_prev_ctrl & (1 << 24) == 0 { self.digi_idx[1] = 0; }
        if trig && !self.digi_prev_trig { self.digi_meas = 0; } // trigger rising
        self.digi_prev_trig = trig;
        self.digi_prev_ctrl = ctrl;
        let mut out = [0u16; 2];
        match (ctrl >> 3) & 3 {
            1 => { out[0] = self.digi_one(0, ctrl, ctrl2, tabs); out[1] = self.digi_one(1, ctrl, ctrl2, tabs); }
            0 => { let u = ((ctrl >> 5) & 1) as usize; out[u] = self.digi_one(u, ctrl, ctrl2, tabs); }
            _ => { let u = self.digi_alter as usize; self.digi_alter ^= 1; out[u] = self.digi_one(u, ctrl, ctrl2, tabs); }
        }
        out
    }

    fn digi_one(&mut self, unit: usize, ctrl: u32, ctrl2: u32, tabs: &[[u32; 4]; 2]) -> u16 {
        if ctrl2 & 1 != 0 {
            let max = (ctrl2 >> 1) & 0xff;
            if max != 0 && self.digi_meas >= max { return 0; } // MEAS_NUM_LIMIT reached
        }
        self.digi_meas = self.digi_meas.wrapping_add(1);
        let len = (((ctrl >> (15 + 4 * unit as u32)) & 0xf) + 1) as usize;
        let idx = {
            let p = &mut self.digi_idx[unit];
            if u32::from(*p) as usize >= len { *p = 0; }
            let i = usize::from(*p);
            *p = ((i + 1) % len) as u8;
            i
        };
        let item = (tabs[unit][idx / 4] >> (24 - 8 * (idx & 3))) & 0xff;
        let atten = (item & 3) as usize;
        let width_bits = ((item >> 2) & 3) + 9;
        let ch = ((item >> 4) & 0xf) as usize;
        let pins: &[u8] = if unit == 0 { &ADC1_PINS } else { &ADC2_PINS };
        let Some(&pin) = pins.get(ch) else { return 0 };
        let inv = ctrl2 & (1 << (9 + unit as u32)) != 0; // SAR1_INV/SAR2_INV (CTRL2 bits 9/10)
        let mut raw = self.analog.convert(pin, self.now_cycles, |v| Self::classic_code(unit, atten, v));
        raw >>= 12 - width_bits;
        if inv { raw ^= (1 << width_bits) - 1; }
        ((raw & 0xfff) as u16) | ((ch as u16) << 12)
    }

    fn measure_touch(&mut self) {
        if self.sens.read(0x84) & (1 << 11) == 0 {
            return;
        }
        let enabled = self.sens.read(0x8c) & 0x3ff;
        for register_channel in 0..10 {
            // Classic SENS result/enable bits exchange T8 and T9; RTC pad routing does not.
            let channel = match register_channel {
                8 => 9,
                9 => 8,
                n => n,
            };
            let pad = self.rtc_io.read(0x94 + channel as u32 * 4);
            let active = enabled & (1 << register_channel) != 0 && pad & (7 << 23) != 0;
            let count = if !active {
                0
            } else if self.touched[channel] {
                300
            } else {
                1000
            };
            let off = 0x70 + (register_channel as u32 / 2) * 4;
            let shift = if register_channel & 1 == 0 { 16 } else { 0 };
            self.sens.write(
                off,
                (self.sens.read(off) & !(0xffff << shift)) | (count << shift),
            );
        }
        self.sens.write(0x84, self.sens.read(0x84) | (1 << 10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(adc: &mut ClassicAdc, pin: u8) {
        let &(_, off, mux) = PADS.iter().find(|&&(p, _, _)| p == pin).unwrap();
        adc.rtc_io.write(off, adc.rtc_io.read(off) | (1 << mux));
    }

    fn sample(adc: &mut ClassicAdc, unit: usize, channel: usize) -> u32 {
        let off = if unit == 0 { 0x54 } else { 0x94 };
        let value = PAD_FORCE | START_FORCE | (1 << (19 + channel));
        adc.write_sens(off, value);
        assert_eq!(adc.read_sens(off) & DONE, 0);
        adc.write_sens(off, value | START);
        assert_ne!(adc.read_sens(off) & DONE, 0);
        adc.read_sens(off) & 0xffff
    }

    #[test]
    fn adc_channels_mux_width_attenuation_and_input_changes() {
        let mut adc = ClassicAdc::new();
        adc.write_sens(0, 1 << 28);
        adc.write_sens(0x90, 1 << 29);
        adc.write_sens(0x34, 0xffff);
        adc.write_sens(0x38, 0xfffff);
        for (unit, pins) in [&ADC1_PINS[..], &ADC2_PINS[..]].iter().enumerate() {
            for (channel, &pin) in pins.iter().enumerate() {
                adc.analog.set(pin, esp_periph::AnalogSource::Const(1.650));
                assert_eq!(
                    sample(&mut adc, unit, channel),
                    if unit == 0 { 1872 } else { 1884 }
                );
                route(&mut adc, pin);
                assert_eq!(
                    sample(&mut adc, unit, channel),
                    if unit == 0 { 1872 } else { 1884 }
                );
            }
        }
        adc.analog.set(34, esp_periph::AnalogSource::Const(0.800));
        assert_eq!(sample(&mut adc, 0, 6), 817);
        for width in 0..4 {
            adc.write_sens(0x2c, 0xc | width);
            assert_eq!(sample(&mut adc, 0, 6), 817 >> (3 - width));
        }
        adc.write_sens(0x2c, 0xf);
        let expected = [3081, 2311, 1603, 817];
        for attenuation in 0..4 {
            adc.write_sens(0x34, attenuation << 12);
            assert_eq!(sample(&mut adc, 0, 6), expected[attenuation as usize]);
        }
        adc.write_sens(0, 0);
        assert_eq!(sample(&mut adc, 0, 6), 4095 - 817);
        adc.rtc_io.write(0x80, 0);
        assert_eq!(sample(&mut adc, 0, 6), 4095 - 817);
    }

    #[test]
    fn adc_start_edge_read_only_result_and_controller_selection() {
        let mut adc = ClassicAdc::new();
        route(&mut adc, 34);
        adc.write_sens(0, 1 << 28);
        adc.analog.set(34, esp_periph::AnalogSource::Const(3.300));
        assert_eq!(sample(&mut adc, 0, 6), 4095);
        adc.analog.set(34, esp_periph::AnalogSource::Const(0.000));
        let start = PAD_FORCE | START_FORCE | (1 << 25) | START;
        adc.write_sens(0x54, start);
        assert_eq!(adc.read_sens(0x54) & 0x1ffff, DONE | 4095);
        assert_eq!(sample(&mut adc, 0, 6), 0);
        adc.write_sens(0, (1 << 28) | (1 << 27));
        adc.write_sens(0x54, start & !START);
        adc.write_sens(0x54, start | DONE | 42);
        assert_eq!(adc.read_sens(0x54) & 0x1ffff, 0);
        adc.write_sens(0, 1 << 28);
        adc.analog.set(34, esp_periph::AnalogSource::Const(1.650));
        adc.analog.set(33, esp_periph::AnalogSource::Const(1.650));
        for command in [start & !PAD_FORCE, start & !START_FORCE, start | (1 << 24)] {
            adc.write_sens(0x54, 0);
            adc.write_sens(0x54, command);
            assert_eq!(adc.read_sens(0x54) & 0xffff, 0);
        }
        adc.write_sens(0x0c, 2 << 18);
        assert_eq!(sample(&mut adc, 0, 6), 0);
    }

    #[test]
    fn dac_requires_power_and_dc_mode_with_either_gpio_mux() {
        let mut adc = ClassicAdc::new();
        for channel in 0..2 {
            let off = 0x84 + channel * 4;
            let value = (128 << 19) | (1 << 18) | (1 << 10);
            adc.rtc_io.write(off, value);
            assert!(adc.dac_outputs().contains(&(25 + channel as u8, 1656)));
            adc.rtc_io.write(off, value | (1 << 17));
        }
        assert_eq!(adc.dac_outputs(), vec![(25, 1656), (26, 1656)]);
        adc.write_sens(0x9c, 1 << 24);
        assert_eq!(adc.dac_outputs(), vec![(26, 1656)]);
        adc.rtc_io.write(0x88, 1 << 17);
        assert!(adc.dac_outputs().is_empty());
    }

    /// DAC1 (GPIO25) is also ADC2 ch8 on silicon: a powered DAC drives the
    /// pad, so a conversion on that channel samples the DAC voltage when no
    /// host source drives the pin (the dacWrite()->analogRead() loopback).
    /// An explicit host raw/voltage source still wins over the DAC.
    #[test]
    fn dac_output_feeds_adc_conversion_on_the_same_pad() {
        let mut adc = ClassicAdc::new();
        adc.write_sens(0x90, 1 << 29); // ADC2: counts not inverted
        adc.write_sens(0x38, 3 << 16); // ADC2 ch8 attenuation 3 (0..3.3 V)
        let dac1 = |adc: &mut ClassicAdc, value: u32| {
            adc.rtc_io.write(0x84, (value << 19) | (1 << 18) | (1 << 10));
        };
        dac1(&mut adc, 0);
        assert_eq!(sample(&mut adc, 1, 8), 0, "DAC 0 reads back 0");
        dac1(&mut adc, 128);
        let mid = sample(&mut adc, 1, 8);
        assert!(mid > 1400 && mid < 2700, "DAC 128 mid-scale, got {mid}");
        dac1(&mut adc, 255);
        assert_eq!(sample(&mut adc, 1, 8), 3926, "DAC 255 = 3.3 V at attenuation 3");
        // Same voltage from a host source reads identically once the DAC is off.
        adc.rtc_io.write(0x84, 0);
        adc.analog.set(25, esp_periph::AnalogSource::Const(1.656));
        assert_eq!(sample(&mut adc, 1, 8), mid, "DAC millivolts match the host volts");
        // Explicit host drive wins over a powered DAC on the same pad.
        assert!(adc.analog.set_raw(25, 123));
        dac1(&mut adc, 255);
        assert_eq!(sample(&mut adc, 1, 8), 123, "host raw override beats the DAC");
        // DAC2/GPIO26 = ADC2 ch9 follows the same rule.
        adc.rtc_io.write(0x88, (255 << 19) | (1 << 18) | (1 << 10));
        adc.write_sens(0x38, 3 << 18);
        assert_eq!(sample(&mut adc, 1, 9), 3926, "DAC2 full-scale on GPIO26");
    }

    #[test]
    fn touch_oneshot_timer_and_t8_t9_routing() {
        let mut adc = ClassicAdc::new();
        adc.write_sens(0x84, (1 << 11) | (1 << 12) | (1 << 13));
        assert_ne!(adc.read_sens(0x84) & (1 << 10), 0);
        for off in (0x70..=0x80).step_by(4) {
            assert_eq!(adc.read_sens(off), 1000 << 16 | 1000);
        }
        for pin in TOUCH_PINS {
            route(&mut adc, pin);
        }
        adc.set_touch_input(4, true);
        assert_eq!(adc.read_sens(0x70) >> 16, 1000);
        adc.write_sens(0x84, 1 << 11);
        adc.touch_timer = true;
        assert_eq!(adc.read_sens(0x70) >> 16, 300);
        adc.set_touch_input(33, true);
        assert_eq!(adc.read_sens(0x80), 1000 << 16 | 300);
        adc.set_touch_input(32, true);
        assert_eq!(adc.read_sens(0x80), 300 << 16 | 300);
        adc.write_sens(0x8c, 1 << 8);
        assert_eq!(adc.read_sens(0x80), 300 << 16);
        assert!(!adc.set_touch_input(34, true));
    }

    /// RTC_GPIO_STATUS (+0x18) latch model (TRM v5.9 Reg 6.41-6.43, 6.45;
    /// see the STATUS doc above `rtc_gpio_in_value`): edge types 1/2/3 latch
    /// on the matching IN transition and hold until W1TC/direct write; level
    /// types 4/5 track the level at each sync. Chan 0 = GPIO36 -> bit 14.
    #[test]
    fn rtc_gpio_status_edge_latch_level_track_and_w1tc() {
        let mut adc = ClassicAdc::new();
        let b14 = 1 << 14;
        let hi = 1u64 << 36;
        let status = |adc: &ClassicAdc| adc.rtc_io.read(crate::adc::RTC_GPIO_STATUS_OFF) & b14;
        // Rising edge (INT_TYPE 1): stimulus latches, release does not clear.
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 1 << 7);
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), 0, "no edge yet");
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), b14, "rising edge latched");
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), b14, "latched bit holds after the edge");
        // W1TC clears the latched bit (TRM Reg 6.43).
        adc.rtc_io_write(crate::adc::RTC_GPIO_STATUS_W1TC_OFF, b14);
        assert_eq!(status(&adc), 0, "W1TC cleared the latch");
        // Falling edge (INT_TYPE 2): rising does not latch, falling does.
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 2 << 7);
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), 0, "rising is not a falling trigger");
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), b14, "falling edge latched");
        // Direct R/W write clears too (TRM Reg 6.41).
        adc.rtc_io_write(crate::adc::RTC_GPIO_STATUS_OFF, 0);
        assert_eq!(status(&adc), 0, "direct STATUS write cleared");
        // Any edge (INT_TYPE 3) latches on the way back up as well.
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 3 << 7);
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), b14, "any-edge latched the rise");
        adc.rtc_io_write(crate::adc::RTC_GPIO_STATUS_OFF, 0);
        // High level (INT_TYPE 5) tracks the level at sync, not a latch.
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 5 << 7);
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), 0, "level high: low pad reads clear");
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), b14, "level high: high pad reads set");
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), 0, "level high tracks down without a clear");
        // Low level (INT_TYPE 4) is the mirror image.
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 4 << 7);
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), b14, "level low: low pad reads set");
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), 0, "level low tracks up");
        // Disabled (INT_TYPE 0): stimulus never latches, W1TS still sets
        // (TRM Reg 6.42) and the bit then holds (type-change does not clear).
        adc.rtc_io_write(RTC_GPIO_PIN_OFF, 0);
        adc.rtc_gpio_sync_status(0);
        adc.rtc_gpio_sync_status(hi);
        assert_eq!(status(&adc), 0, "disabled type never latches");
        adc.rtc_io_write(crate::adc::RTC_GPIO_STATUS_W1TS_OFF, b14);
        assert_eq!(status(&adc), b14, "W1TS set the bit");
        adc.rtc_gpio_sync_status(0);
        assert_eq!(status(&adc), b14, "W1TS bit holds at type 0");
    }

    /// Temperature seam -> TSENS_OUT band at +0x44 (ready+raw); Hall seam -> signed
    /// ch0-ch3 differential through the ADC1 convert path. The temperature transfer is
    /// the inverse of the guest's `(raw - 32) / 1.8` (see `set_temperature_celsius`), so
    /// the raw assertions below are replayed through that guest math; the Hall transfer
    /// stays inferred (signs/bands are the contract, not silicon calibration).
    #[test]
    fn temperature_and_hall_seams_feed_their_read_paths() {
        let mut adc = ClassicAdc::new();
        assert_eq!(adc.read_sens(0x50) & 0x1ff, 0x180, "boot stub preserved before any seam");
        assert_eq!(adc.read_sens(0x44) & 0x7fc0_0000, 0, "TSENS bits read register RAM while unset");
        // Guest replay: Arduino classic temperatureRead() = (raw - 32) / 1.8.
        let guest_c = |raw: u32| (raw as f32 - 32.0) / 1.8;
        assert!(adc.set_temperature_celsius(37.5));
        let raw = (adc.read_sens(0x44) >> 22) & 0xff;
        assert_eq!(raw, 100, "37.5 C -> raw8 round(32 + 1.8*37.5) = 100");
        assert!((guest_c(raw) - 37.5).abs() <= 1.0, "guest reads {} C for a 37.5 C host", guest_c(raw));
        assert!(adc.set_temperature_celsius(25.0));
        let tsens = adc.read_sens(0x44);
        assert_ne!(tsens & (1 << 30), 0, "TSENS_RDY_OUT set");
        assert_eq!((tsens >> 22) & 0xff, 77, "25 C -> raw8 32 + 1.8*25 = 77");
        assert!(adc.set_temperature_celsius(75.0));
        assert_eq!((adc.read_sens(0x44) >> 22) & 0xff, 167, "75 C -> raw8 32 + 1.8*75 = 167");
        assert!(adc.set_temperature_celsius(-25.0));
        assert_eq!((adc.read_sens(0x44) >> 22) & 0xff, 0, "-25 C -> raw8 -13 clamps to 0 (guest floor -17.8 C)");
        assert!(!adc.set_temperature_celsius(f32::NAN), "non-finite refused");
        assert_eq!((adc.read_sens(0x44) >> 22) & 0xff, 0, "refusal keeps the previous value");
        assert!(adc.set_temperature_celsius(1000.0), "finite clamps to 125 C");
        assert_eq!((adc.read_sens(0x44) >> 22) & 0xff, 255);
        // Hall: ADC1 ch0/ch3 at max attenuation, non-inverted (same setup as sample() tests).
        adc.write_sens(0, 1 << 28);
        adc.write_sens(0x34, 3 | (3 << 6));
        let diff = |adc: &mut ClassicAdc| sample(adc, 0, 0) as i32 - sample(adc, 0, 3) as i32;
        assert!(adc.set_hall_input(2.0));
        assert!(diff(&mut adc) > 50, "+2 mT gives positive signed counts");
        assert!(adc.set_hall_input(-2.0));
        assert!(diff(&mut adc) < -50, "-2 mT flips the sign");
        assert!(adc.set_hall_input(0.0));
        assert_eq!(diff(&mut adc), 0, "zero field centers both channels");
        assert!(!adc.set_hall_input(f32::INFINITY));
    }
}
