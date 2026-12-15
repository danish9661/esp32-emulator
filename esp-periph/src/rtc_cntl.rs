use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;
use emu_core::ClockDomain;

// ------------------------------------------------------------------ RTC controller
/// Reset causes (RTC_CNTL_RESET_CAUSE_PROCPU), as the ROM prints them.
pub const RST_POWERON: u32 = 1; pub const RST_SW_SYS: u32 = 3; pub const RST_RTCWDT_SYS: u32 = 9; pub const RST_SW_CPU: u32 = 12;
pub const RST_RTCWDT_CPU: u32 = 13; pub const RST_RTCWDT_RTC: u32 = 16; pub const RST_DEEPSLEEP: u32 = 5;
pub fn reset_cause_name(c: u32) -> &'static str {
    match c { 1 => "POWERON", 3 => "RTC_SW_SYS_RESET", 5 => "DEEPSLEEP", 7 => "TG0WDT_SYS_RESET", 8 => "TG1WDT_SYS_RESET", 9 => "RTCWDT_SYS_RESET", 11 => "TG0WDT_CPU_RESET",
            12 => "RTC_SW_CPU_RESET", 13 => "RTCWDT_CPU_RESET", 15 => "RTCWDT_BROWN_OUT_RESET", 16 => "RTCWDT_RTC_RESET", 17 => "TG1WDT_CPU_RESET", 18 => "SUPER_WDT_RESET", _ => "?" }
}

/// Sleep-register offsets inside this block, for chips that mount `RtcCntl` directly.
/// S3: SLP_TIMER0/1 at 0x04/0x08 (hi 16 bits, bit 16 of TIMER1 is MAIN_TIMER_ALARM_EN),
/// STATE0.SLEEP_EN at 0x18 bit 31, WAKEUP_STATE.WAKEUP_ENA at 0x3c bits [31:15],
/// DIG_PWC.DG_WRAP_PD_EN at 0x90 bit 31, SLP_WAKEUP_CAUSE at 0x130 bits [16:0]
/// (IDF v5.5.4 soc/esp32s3/register/soc/rtc_cntl_reg.h:158-178,:222-228,:571-577,:1774-1780,:3217-3223;
/// hal/esp32s3/include/hal/rtc_cntl_ll.h:22-29). Timer is bitmap bit 3 (soc/rtc.h:678).
/// C3 differs only in DIG_PWC 0x88 and cause 0xf8 (esp32c3 rtc_cntl_reg.h:1327, :2171); its mount is not done.
pub struct SleepRegs { pub wakeup_state: u32, pub ena_shift: u32, pub cause: u32, pub dig_pwc: u32 }
pub const SLEEP_REGS_S3: SleepRegs = SleepRegs { wakeup_state: 0x3c, ena_shift: 15, cause: 0x130, dig_pwc: 0x90 };
pub const SLEEP_REGS_C3: SleepRegs = SleepRegs { wakeup_state: 0x3c, ena_shift: 15, cause: 0xf8, dig_pwc: 0x88 };

/// RTC_CNTL: reset control, slow-clock time and the RTC watchdog.
/// WDTCONFIG0..WDTWPROTECT live at 0x98..0xb0 on S3 and 0x90..0xa8 on C3.
/// `esp_restart()` on ESP-IDF 5.x arms this watchdog and spins until it resets the chip.
pub struct RtcCntl { pub ram: RegRam, pub slow_ticks: u64, pub time_latch: u64, pub sw_reset: bool, pub reset_cause: u32,
                     wdt_base: u32, wdt_count: u64, wdt_stage: usize, wdt_unlocked: bool,
                     /// S3/C3 only: leftover half of the fixed slow/2 WDT divider (see `wdt_tick`).
                     wdt_half: u8,
                     /// S3 only: the SENS block at +0x800 converts on SAR_MEAS1_START (see `sens_meas`); the chip refreshes
                     /// `now_cycles` before each access so a waveform source is sampled at the right emulated time.
                     /// S3 only (sens_adc): host-set touch pads 1..=14 touched state, and the PAD_ACTIVE mask it last measured.
                     pub touch_touched: [bool; 14], touch_active: u16,
                      /// Host temperature seam (`set_temperature_celsius`, reachable only
                      /// through the S3 SocBus dispatch): None preserves the fixed 0x80
                      /// boot stub at SENS_SAR_TSENS_CTRL (+0x850). The C3 mount never sets it.
                      temperature_celsius: Option<f32>,
                     pub sens_adc: bool, pub analog: crate::analog::AnalogInputs, pub now_cycles: u64,
                     /// Deep sleep: the digital domain is off until a wake resets it. Only the classic chip
                     /// sets it (from its bus sleep entry); the S3/C3 mounts track sleep in their buses.
                     /// `wdt_tick` reads `wdt_base == 0x8c` as "classic" for its deep-sleep stage actions.
                     pub deep_sleep: bool }
impl RtcCntl {
    pub fn preset_after_bootloader(&mut self) { self.ram.write(0xc0, 0xFFD7_0028); self.ram.write(0xc4, 0xFF0F_00F0); }
    /// Slow-clock ticks left on the sleep timer, only while SLEEP_EN is set and the timer
    /// wake source (bitmap bit 3) is enabled. Target 0 means none was written (model choice,
    /// as on classic); guest values are masked/saturating, never panic.
    pub fn slp_ticks_left(&self, r: &SleepRegs) -> Option<u64> {
        if self.ram.read(r.wakeup_state) & (1 << (r.ena_shift + 3)) == 0 || self.ram.read(0x18) & (1 << 31) == 0 { return None; }
        let target = u64::from(self.ram.read(0x08) & 0xffff) << 32 | u64::from(self.ram.read(0x04));
        (target != 0).then(|| target.saturating_sub(self.slow_ticks))
    }
    /// Deep sleep iff DG_WRAP_PD_EN: IDF sets it for deep and clears it for light sleep
    /// (esp_hw_support/port/esp32s3/rtc_sleep.c:224-225,:232), likewise on C3.
    pub fn sleep_is_deep(&self, r: &SleepRegs) -> bool { self.ram.read(r.dig_pwc) & (1 << 31) != 0 }
    /// Latch WAKEUP_CAUSE and clear SLEEP_EN so the timer fires once. Also
    /// latches INT_RAW.SLP_WAKEUP_INT_RAW (bit 0 at storage +0x44 on the
    /// S3/C3 layout, rtc_cntl_reg.h INT_RAW_REG): `rtc_sleep_start` polls
    /// that bit to leave its wait loop after SLEEP_EN (esp32s3/rtc_sleep.c,
    /// esp32c3/rtc_sleep.c), so without it the guest spins until the RTC
    /// watchdog safety net resets the chip even though the wake fired --
    /// the classic mount latches it the same way (esp32/src/sleep.rs wake).
    pub fn record_wakeup(&mut self, r: &SleepRegs, cause: u32) {
        if r.cause == r.wakeup_state { self.ram.write(r.cause, (self.ram.read(r.cause) & !0x1ffff) | (cause & 0x1ffff)); }
        else { self.ram.write(r.cause, cause & 0x1ffff); }
        self.ram.write(0x44, self.ram.read(0x44) | 1);
        self.ram.write(0x18, self.ram.read(0x18) & !(1 << 31));
    }
    /// S3 touch pads are GPIO1..=14 (pad0 is the denoise channel). Classic parity seam.
    pub fn touch_pad(pin: u8) -> bool { (1..=14).contains(&pin) }
    pub fn set_touch_input(&mut self, pin: u8, touched: bool) -> bool {
        if !self.sens_adc || !Self::touch_pad(pin) { return false; }
        self.touch_touched[(pin - 1) as usize] = touched;
        true
    }
    /// Host temperature input in C (S3 SENS TSENS seam), mirroring classic
    /// `ClassicAdc::set_temperature_celsius`: non-finite refused, finite clamps
    /// to -40..=125 C. Gated on `sens_adc` like the touch seam, so the C3 mount
    /// (sens_adc false) refuses and keeps its stub.
    pub fn set_temperature_celsius(&mut self, celsius: f32) -> bool {
        if !self.sens_adc || !celsius.is_finite() { return false; }
        self.temperature_celsius = Some(celsius.clamp(-40.0, 125.0));
        true
    }
    /// The host temperature currently stored, if any (chip reboot carries it
    /// across, like the analog/touch host seams).
    pub fn temperature_celsius(&self) -> Option<f32> { self.temperature_celsius }
    /// TSENS_OUT raw8 for the +0x850 read, inverted from the IDF guest conversion:
    /// `degree = 0.4386*raw - 27.88*offset - 20.52` (esp_hw_support
    /// sar_periph_ctrl_common.c:97-100; factors in hal/esp32s3
    /// temperature_sensor_ll.h:30-32), then `celsius = degree - deltaT/10` with the
    /// eFuse deltaT (esp_driver_tsens temperature_sensor.c:293-300,302-309). This model
    /// assumes the default attribute index 2 (offset 0, range -10..80 C;
    /// soc/esp32s3/temperature_sensor_periph.c:12-18) — the range the Arduino default
    /// config (10..50 C) selects — and deltaT = 0, which is what an unprogrammed
    /// eFuse yields in-sim (esp_efuse_rtc_calib_get_tsens_val returns 0.0 when the
    /// calib version field is not 1; components/efuse/esp32s3/esp_efuse_rtc_calib.c:101-118).
    /// FEEDBACK GAP: the guest programs other ranges' DAC offsets through regi2c
    /// (temperature_sensor_ll_set_range -> I2C_SARADC_TSENS_DAC; soc/esp32s3
    /// regi2c_saradc.h:73-75) and the driver auto-ranges outside -10..80 C; this RTC
    /// model does not consume the regi2c DAC, so out-of-range host temperatures
    /// saturate at the raw8 clamp instead of tracking the DAC-shifted encoding.
    /// Unset: the fixed 0x80 room-temperature boot stub this model always served.
    fn temp_raw(&self) -> u32 {
        self.temperature_celsius.map_or(0x80, |t| ((t + 20.52) / 0.4386).round().clamp(0.0, 255.0) as u32)
    }
    /// One-shot touch measurement (SENS at +0x800, gated on sens_adc): counts follow the
    /// classic model (1000 untouched, 300 touched, 0 disabled), clamped to the 22-bit
    /// PADn_DATA fields. Enabled = TOUCH_SCAN_PAD_MAP (0x110 bits [24:10]) & TOUCH_OUTEN
    /// (SENS+0x5c bits [14:0]); results land in SENS+0xa4.. STATUSn and CHN_ST MEAS_DONE/
    /// PAD_ACTIVE (IDF v5.5.4 soc/esp32s3 sens_reg.h:565-613,:735-781; rtc_cntl_reg.h:2925-2943).
    /// Mask bits are pad-numbered (`touch_ll_enable_channel_mask`: pad1 = BIT(1),
    /// pad0 = the denoise channel; `touch_ll_get_active_channel_mask` likewise),
    /// while PADn_DATA is `sar_touch_status[pad-1]` (`touch_ll_read_chan_data`).
    fn touch_measure(&mut self) {
        let enabled = ((self.ram.read(0x110) >> 10) & 0x7fff) & (self.ram.read(0x85c) & 0x7fff);
        let mut active = 0u16;
        for pad in 1..=14usize {
            let on = enabled & (1 << pad) != 0;
            let touched = self.touch_touched[pad - 1];
            let count = if !on { 0 } else if touched { 300 } else { 1000 };
            if on && touched { active |= 1 << pad; }
            let off = 0x8a4 + 4 * (pad - 1) as u32;
            self.ram.write(off, (self.ram.read(off) & !0x3f_ffff) | count.min(0x3f_ffff));
        }
        self.touch_active = active;
        self.ram.write(0x89c, (1 << 31) | u32::from(active));
    }
    fn request_reset(&mut self, cause: u32) { if !self.sw_reset { self.sw_reset = true; self.reset_cause = cause; } }
    /// Advance the watchdog by RTC slow-clock ticks. On the S3/C3 layout
    /// (wdt_base 0x98/0x90; no WDT_CLK_PRESCALE field in WDTCONFIG0,
    /// rtc_cntl_reg.h) the watchdog counter runs at slow_clk/2: the ROM
    /// `wdt_hal_config_stage` stores stage-0 timeouts shifted right by one
    /// (esp32s3 ROM 0x400477fc: `srli timeout,1` on the stage-0 path), so a
    /// HOLD register value counts half-speed slow ticks. Counting 1:1 made
    /// the light-sleep safety net (IDF sleep_modes.c arms stage 0 at
    /// 1000 ms of slow ticks, stored halved) fire at ~453 ms of engine time,
    /// before the 500 ms timer wake it guards (native S3/C3 repro:
    /// SLEEP_ENTER -> rst:0x10 loop). Classic (0x8c) keeps its 1:1 count:
    /// its WDTCONFIG0 carries the prescale field the ROM programs, and the
    /// classic suites pass on the current semantics.
    pub fn wdt_tick(&mut self, ticks: u64) {
        let conf0 = self.ram.read(self.wdt_base);
        if conf0 & (1 << 31) == 0 { return; }
        if self.wdt_base == 0x8c {
            self.wdt_count += ticks;
        } else {
            let total = self.wdt_half as u64 + ticks;
            self.wdt_count += total / 2;
            self.wdt_half = (total & 1) as u8;
        }
        while self.wdt_stage < 4 {
            let timeout = self.ram.read(self.wdt_base + 4 + 4 * self.wdt_stage as u32) as u64;
            let action = (conf0 >> (28 - 3 * self.wdt_stage as u32)) & 7;
            if action == 0 { self.wdt_stage += 1; continue; }              // stage disabled: skip
            if self.wdt_count < timeout { break; }
            self.wdt_count = 0; self.wdt_stage += 1;
            match action {
                1 => { self.ram.write(0x44, self.ram.read(0x44) | (1 << 3)); }   // INT_RAW.WDT
                // Classic deep sleep: nothing powered to reset; the next stage starts counting. IDF v5.5.5
                // soc/esp32/register/soc/rtc_cntl_reg.h:1702-1703, v4.4.8 soc/esp32/include/soc/rtc_cntl_reg.h:
                // 1719-1720; two ESP32-D0WDQ6 v1.0 boards (EX276). this fork keys "classic" on `wdt_base == 0x8c` (upstream: `deep_sleep_regs.is_none()`);
                // the S3 and C3 model still resets here (their silicon was not measured).
                2 | 3 if self.deep_sleep && self.wdt_base == 0x8c => {}
                2 => self.request_reset(RST_RTCWDT_CPU),
                3 => self.request_reset(RST_RTCWDT_SYS),
                4 => self.request_reset(RST_RTCWDT_RTC),
                _ => {}
            }
            if self.sw_reset { break; }
        }
        if self.wdt_stage >= 4 { self.wdt_stage = 0; }
    }
    pub fn new() -> Self { let mut r = Self::with_wdt_base(0x98); r.sens_adc = true; r }
    pub fn new_c3() -> Self { Self::with_wdt_base(0x90) }
    /// `wdt_tick` reads `wdt_base == 0x8c` as "classic" and gives its measured deep-sleep stage
    /// actions (EX276); a new chip built through here must not use 0x8c unless it is the classic.
    pub fn with_wdt_base(wdt_base: u32) -> Self {
        let mut r = RtcCntl { ram: RegRam::new(), slow_ticks: 0, time_latch: 0, sw_reset: false, reset_cause: RST_POWERON, wdt_base, wdt_count: 0, wdt_stage: 0, wdt_unlocked: false, wdt_half: 0,
                              touch_touched: [false; 14], touch_active: 0, temperature_celsius: None,
                              sens_adc: false, analog: crate::analog::AnalogInputs::new(240_000_000), now_cycles: 0, deep_sleep: false };
        r.ram.write(0x38, 1 | (1 << 6));           // RESET_STATE: reset cause POWERON for both CPUs
        r.ram.write(0x74, 0);                        // CLK_CONF
        r
    }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            // S3/C3 INT_ST (+0x48) is INT_RAW masked by INT_ENA (+0x40)
            // (rtc_cntl_reg.h:835/:579 S3, :674/:562 C3). Classic composes
            // its own at guest +0x44 in ClassicRtc and never reaches here
            // with wdt_base 0x8c, so the guard keeps classic untouched.
            0x48 if self.wdt_base != 0x8c => self.ram.read(0x44) & self.ram.read(0x40),
            0x10 => self.time_latch as u32, 0x14 => (self.time_latch >> 32) as u32,
            0xc => self.ram.read(off) | (1 << 30),  // TIME_UPDATE: valid
            0x1fc => 0x2007270,
            0x850 => (self.ram.read(off) & !0x1ff) | (1 << 8) | self.temp_raw(),   // SENS_SAR_TSENS_CTRL (SENS block at +0x800): TSENS_READY + TSENS_OUT raw8 (host seam value, else the 0x80 stub)
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        let wdt = self.wdt_base;
        match off {
            // S3/C3 INT_CLR (+0x4c, rtc_cntl_reg.h:963/:730): write-1-to-clear
            // INT_RAW (storage +0x44). Classic guest +0x4c is STORE0 and its
            // INT_CLR (+0x48) is intercepted in ClassicRtc, so classic (wdt_base
            // 0x8c) must not take this arm.
            0x4c if self.wdt_base != 0x8c => { self.ram.write(0x44, self.ram.read(0x44) & !v); }
            0x0 => { if v & (1 << 31) != 0 { self.request_reset(RST_SW_SYS); } else if v & (1 << 5) != 0 { self.request_reset(RST_SW_CPU); } self.ram.write(off, v & !((1 << 31) | (1 << 5))); }   // OPTIONS0.SW_SYS_RST / SW_PROCPU_RST
            0xc => { if v & (1 << 31) != 0 { self.time_latch = self.slow_ticks; } self.ram.write(off, v); }
            0x80c | 0x830 if self.sens_adc => self.sens_meas(off, v),
            // TOUCH_CTRL2.START_EN (0x10c bit 15) rising runs one measurement, as
            // touch_ll_trigger_oneshot_measurement pulses it (touch_sensor_ll.h:454-457;
            // rtc_cntl_reg.h:2827,2870-2875). SENS+0x5c STATUS_CLR (bit 15) and CHN_ST
            // CHANNEL_CLR (0x89c bits [29:15]) clear PAD_ACTIVE; neither can forge MEAS_DONE.
            0x10c if self.sens_adc => { let rising = self.ram.read(off) & (1 << 15) == 0 && v & (1 << 15) != 0; self.ram.write(off, v); if rising { self.touch_measure(); } }
            0x85c if self.sens_adc => { if v & (1 << 15) != 0 { self.touch_active = 0; self.ram.write(0x89c, self.ram.read(0x89c) & !0x7fff); } self.ram.write(off, v & !(1 << 15)); }
            0x89c if self.sens_adc => { self.touch_active &= !(((v >> 15) & 0x7fff) as u16); self.ram.write(off, (self.ram.read(off) & !0x7fff) | u32::from(self.touch_active)); }
            _ if off == wdt + 0x18 => { self.wdt_unlocked = v == 0x50D8_3AA1; self.ram.write(off, v); }
            _ if (wdt..=wdt + 0x10).contains(&off) => { if self.wdt_unlocked { if off == wdt && (v ^ self.ram.read(wdt)) & (1 << 31) != 0 { self.wdt_count = 0; self.wdt_half = 0; self.wdt_stage = 0; } self.ram.write(off, v); } }
            _ if off == wdt + 0x14 => { if self.wdt_unlocked && v & (1 << 31) != 0 { self.wdt_count = 0; self.wdt_half = 0; self.wdt_stage = 0; } }   // WDTFEED
            _ => self.ram.write(off, v),
        }
    }
}

impl RtcCntl {
    /// The 12-bit ADC1 code a typical S3 gives for `volts` at `atten`: the inverse of the IDF 4.4
    /// calibration in `sar_adc` (the code whose calibrated reading is nearest), saturating at 4095, so
    /// analogReadMilliVolts() on the firmware reports the injected voltage to within a code.
    /// Noise, INL beyond Espressif's fitted curve and chip-to-chip spread are not modelled.
    pub fn s3_adc_code(volts: f32, atten: u32) -> u32 {
        crate::sar_adc::voltage_code(volts, atten, crate::sar_adc::Calibration::S3Adc1)
    }
    /// SENS_SAR_MEAS1_CTRL2 (IDF adc_ll_rtc_start_convert / _convert_is_done / _get_convert_value):
    /// EN_PAD [30:19] picks the ADC1 channel, START [17] rising runs one conversion, DONE [16]
    /// and DATA [15:0] carry the result. ADC1 channel n is GPIO n+1 on the S3; the channel's
    /// attenuation is SENS_SAR_ATTEN1 (+0x814) bits [2n+1:2n]. ADC2 uses CTRL2 +0x830,
    /// ATTEN2 +0x838 and GPIO n+11. Both convert instantaneously.
    fn sens_meas(&mut self, off: u32, v: u32) {
        let prev = self.ram.read(off);
        let out = crate::sar_adc::sens_oneshot(prev, v & !0xffff, || {
            let pads = (v >> 19) & 0xfff;
            let code = if pads == 0 { 0 } else {
                let ch = pads.trailing_zeros();
                let adc2 = off == 0x830;
                let atten = (self.ram.read(if adc2 { 0x838 } else { 0x814 }) >> (2 * ch)) & 3;
                if ch >= 10 { 0 } else {
                    self.analog.convert(ch as u8 + if adc2 { 11 } else { 1 }, self.now_cycles, |v| {
                        if adc2 { crate::sar_adc::voltage_code(v, atten, crate::sar_adc::Calibration::S3Adc2) }
                        else { Self::s3_adc_code(v, atten) }
                    })
                }
            };
            (1 << 16) | code
        });
        self.ram.write(off, out);
    }
}

impl Default for RtcCntl { fn default() -> Self { Self::new() } }

impl Device for RtcCntl {
    fn read(&mut self, off: u32) -> u32 { RtcCntl::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { RtcCntl::write(self, off, v); WriteEffect::NONE }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::RtcSlow) }
    fn tick(&mut self, ticks: u64) { self.slow_ticks += ticks; self.wdt_tick(ticks); }
}

#[cfg(test)]
mod wdt_tests {
    use super::*;

    fn armed(base: u32, hold: u32) -> RtcCntl {
        let mut r = RtcCntl::with_wdt_base(base);
        r.write(base + 0x18, 0x50d8_3aa1); // WDTWPROTECT unlock
        r.write(base + 4, hold); // WDTCONFIG1: stage-0 hold
        r.write(base, (1 << 31) | (3 << 28)); // WDT_EN, stage 0 = SYS reset
        r
    }

    /// S3/C3 (base 0x98): HOLD counts slow_clk/2 ticks, so hold=10 needs
    /// 20 slow ticks. This is the half the ROM hal pre-compensates by
    /// storing timeout>>1; counting 1:1 fired the light-sleep safety net
    /// before the guarded timer wake (S3/C3 rst:0x10 loop, native repro).
    #[test]
    fn s3_layout_wdt_counts_slow_clock_divided_by_two() {
        let mut r = armed(0x98, 10);
        r.wdt_tick(19);
        assert!(!r.sw_reset, "9 wdt ticks counted after 19 slow ticks");
        r.wdt_tick(1);
        assert!(r.sw_reset, "10th wdt tick at 20 slow ticks fires");
        assert_eq!(r.reset_cause, RST_RTCWDT_SYS);
    }

    /// Classic (base 0x8c) keeps the 1:1 count its suites pass on.
    #[test]
    fn classic_layout_wdt_counts_slow_clock_one_to_one() {
        let mut r = armed(0x8c, 10);
        r.wdt_tick(9);
        assert!(!r.sw_reset);
        r.wdt_tick(1);
        assert!(r.sw_reset);
        assert_eq!(r.reset_cause, RST_RTCWDT_SYS);
    }

    /// A feed restarts the count (and the divider phase) on S3/C3.
    #[test]
    fn s3_layout_wdt_feed_restarts_the_count() {
        let mut r = armed(0x98, 10);
        r.wdt_tick(15);
        r.write(0x98 + 0x14, 1 << 31); // WDTFEED
        r.wdt_tick(19);
        assert!(!r.sw_reset);
        r.wdt_tick(1);
        assert!(r.sw_reset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In deep sleep the S3 and C3 RTC watchdog still resets the system and ignores WDT_PAUSE_IN_SLP, as
    /// before the classic change (EX276), which pauses it in `ClassicRtc`. This pins the model only:
    /// neither chip was measured on silicon. WDT_PAUSE_IN_SLP is WDTCONFIG0 bit 9 on both, IDF v5.5.5
    /// soc/esp32s3/register/soc/rtc_cntl_reg.h:2052, soc/esp32c3/register/soc/rtc_cntl_reg.h:1642 (v4.4.8
    /// soc/esp32{s3,c3}/include/soc/rtc_cntl_reg.h:2058, :1666). Bits 7:0 there are WDT_CHIP_RESET_WIDTH
    /// (v5.5.5 :2064, :1654), not the classic chip's pause bit 7.
    #[test]
    fn s3_and_c3_deep_sleep_keeps_the_rtc_watchdog_system_reset() {
        for mut r in [RtcCntl::new(), RtcCntl::new_c3()] {
            let wdt = r.wdt_base;
            r.write(wdt + 0x18, 0x50D8_3AA1);
            r.write(wdt + 4, 100);
            r.write(wdt, 1 << 31 | 3 << 28 | 1 << 9);
            // Upstream enters deep sleep through STATE0/DIG_PWC writes; this fork's buses track
            // sleep, so the shared model's flag is set directly (the classic bus does the same).
            r.deep_sleep = true;
            // This fork's S3/C3 watchdog counts slow ticks/2 (see wdt_tick), so 201 slow ticks
            // reach the 100-tick stage-0 timeout where upstream's 101 do.
            Device::tick(&mut r, 201);
            assert!(r.sw_reset);
            assert_eq!(r.reset_cause, RST_RTCWDT_SYS);
        }
    }
}
