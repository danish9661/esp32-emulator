//! S3/C3/C6 default-eFuse voltage transfer curves and C3/C6 APB SAR one-shot controller.
//! Also the C3/C6/S3 DIGI continuous (DMA-pattern) controller: pattern-table conversions
//! paced by TIMER_TARGET land in the data-status registers and a fixed FIFO the GDMA ADC
//! trigger drains via `digi_next`. Offsets/bits for C3/C6 are the layout of IDF v5.5.4
//! components/soc/esp32c3/register/soc/apb_saradc_reg.h (C6 uses the same offsets for every
//! register used here: esp32c6 apb_saradc_reg.h Ctrl 0x0:17, PATT_TAB1/2 0x18/0x1c:201/213,
//! DATA 0x2c/0x30:352/364, DMA_CONF 0x50:670). The S3 layout differs (esp32s3 file of the
//! same name: CTRL 0x0:15 -- SAR1_PATT_LEN [18:15]:65, SAR2_PATT_LEN [22:19]:59,
//! SAR1_PATT_P_CLEAR bit23:53, SAR2 bit24:47; SAR1_PATT_TAB1-4 0x18/0x1c/0x20/0x24:197-221,
//! SAR2_PATT_TAB1-4 0x28/0x2c/0x30/0x34:229-253; ADC1_DATA_STATUS 0x40:331, ADC2 0x78:615;
//! INT_ENA/RAW/ST/CLR 0x5c/0x60/0x64/0x68:411/449/487/525; DMA_CONF 0x6c:563) -- see the
//! offset helpers on `SarAdc`.
use crate::{AnalogInputs, Device, RegRam, WriteEffect};
use emu_core::ClockDomain;

/// SENS START rising edge and hardware-owned DONE/DATA. The caller supplies the
/// DATA value retained while START is low and the complete conversion result
/// (DONE and DATA, within bits 16:0).
#[inline(always)]
pub fn sens_oneshot(prev: u32, value: u32, convert: impl FnOnce() -> u32) -> u32 {
    let mut out = value & !0x1_ffff;                                // DATA and DONE are hardware-written
    if value & (1 << 17) == 0 { return out | (value & 0xffff); }    // START low: DONE drops
    if prev & (1 << 17) == 0 {                                      // START rising: convert now
        out |= convert();
    } else {
        out |= prev & 0x1_ffff;                                     // START held high: keep the last result
    }
    out
}

#[derive(Clone, Copy)]
pub enum Calibration {
    S3Adc1,
    S3Adc2,
    C3,
    C6,
}

// ESP-IDF v5.5 components/esp_adc/{esp32s3,esp32c3,esp32c6}/curve_fitting_coefficients.c.
// Coefficients copyright 2019-2024 Espressif Systems (Shanghai) CO LTD.
// Converted to Rust triples; Apache-2.0, see ../LICENSE-ADC.
// S3 ADC1 retains IDF v4.4.7 esp_adc_cal arithmetic from PR #165.
const S3_ADC1: [[(u64, u64, i32); 5]; 4] = [
    [(27856531419538344, 10000000000000000, -1), (50871540569528, 10000000000000000, -1), (9798249589, 1000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(29831022915028695, 10000000000000000, -1), (49393185868806, 10000000000000000, -1), (101379430548, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(23285545746296417, 10000000000000000, -1), (147640181047414, 10000000000000000, -1), (208385525314, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(644403418269478, 1000000000000000, -1), (644334888647536, 10000000000000000, -1), (1297891447611, 10000000000000000, 1), (70769718, 1000000000000000, -1), (13515, 1000000000000000, 1)],
];
const S3_ADC2: [[(u64, u64, i32); 5]; 4] = [
    [(25668651654328927, 10000000000000000, -1), (1353548869615, 10000000000000000, 1), (36615265189, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(23690184690298404, 10000000000000000, -1), (66319894226185, 10000000000000000, -1), (118964995959, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(9452499397020617, 10000000000000000, -1), (200996773954387, 10000000000000000, -1), (259011467956, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(12247719764336924, 10000000000000000, 1), (755717904943462, 10000000000000000, -1), (1478791187119, 10000000000000000, 1), (79672528, 1000000000000000, -1), (15038, 1000000000000000, 1)],
];
const C3: [[(u64, u64, i32); 5]; 4] = [
    [(225966470500043, 1000000000000000, -1), (7265418501948, 10000000000000000, -1), (109410402681, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(4229623392600516, 10000000000000000, 1), (731527490903, 10000000000000000, -1), (88166562521, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(1017859239236435, 1000000000000000, -1), (97159265299153, 10000000000000000, -1), (149794028038, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(14912262772850453, 10000000000000000, -1), (228549975564099, 10000000000000000, -1), (356391935717, 10000000000000000, 1), (179964582, 10000000000000000, -1), (42046, 10000000000000000, 1)],
];
const C6: [[(u64, u64, i32); 5]; 4] = [
    [(0, 0, 0), (0, 0, 0), (0, 0, 0), (0, 0, 0), (0, 0, 0)],
    [(0, 0, 0), (0, 0, 0), (0, 0, 0), (0, 0, 0), (0, 0, 0)],
    [(12217864764388775, 10000000000000000, -1), (1954123107752, 10000000000000000, -1), (6409679727, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
    [(3915910437042445, 10000000000000000, -1), (31536470857564, 10000000000000000, -1), (12493873014, 10000000000000000, 1), (0, 0, 0), (0, 0, 0)],
];

/// Calibrated millivolts with default zero eFuse calibration differences.
/// S3 ADC1 uses IDF 4.4's uint32 product and 1,000,000 scale; the others use IDF 5.5's
/// 65,536 scale. C6 block version 0.3 selects V2; C3 and S3 select V1.
pub fn millivolts(raw: u32, atten: u32, calibration: Calibration) -> u32 {
    let a = (atten & 3) as usize;
    let (digi, mv, coefficients) = match calibration {
        Calibration::S3Adc1 => ([3200, 2400, 1700, 900][a], 850, &S3_ADC1[a]),
        Calibration::S3Adc2 => ([3240, 2410, 1720, 915][a], 850, &S3_ADC2[a]),
        Calibration::C3 => (2000, [400, 550, 750, 1370][a], &C3[a]),
        Calibration::C6 => (if a == 2 { 2900 } else { 2850 }, [750, 1000, 1500, 2800][a], &C6[a]),
    };
    let voltage = match calibration {
        Calibration::S3Adc1 => u64::from(raw.wrapping_mul(1_000_000 * mv / digi)) / 1_000_000,
        _ => u64::from(raw) * u64::from(65536 * mv / digi) / 65536,
    };
    if voltage == 0 { return 0; }
    let mut power = 1u64; let mut error = 0i32;
    for &(coefficient, divisor, sign) in coefficients {
        if divisor == 0 { break; }
        error = error.wrapping_add(((power.wrapping_mul(coefficient) / divisor) as i32).wrapping_mul(sign));
        power = power.wrapping_mul(voltage);
    }
    (voltage as i32).wrapping_sub(error) as u32
}

pub fn voltage_code(volts: f32, atten: u32, calibration: Calibration) -> u32 {
    let want = (volts.max(0.0) * 1000.0) as i64;
    (0..4096).min_by_key(|&raw| (i64::from(millivolts(raw, atten, calibration) as i32) - want).abs()).unwrap()
}

pub struct SarAdc {
    pub analog: AnalogInputs,
    pub now_cycles: u64,
    c6: bool,
    s3: bool,
    /// ESP32-H2 channel table (5 channels: ADC1 ch0..4 = GPIO1..5); layout/calibration
    /// stay the C6 ones (`c6` is also set), only `adc_pin` differs.
    h2: bool,
    /// ESP32-C61 channel table (4 channels: ADC1 ch0..3 = GPIO1/3/4/5); layout/calibration
    /// stay the C6 ones (`c6` is also set), only `adc_pin` differs.
    c61: bool,
    /// ESP32-C5 channel table (6 channels: ADC1 ch0..5 = GPIO1..6); layout/calibration
    /// stay the C6 ones (`c6` is also set), only `adc_pin` differs.
    c5: bool,
    ram: RegRam,
    raw: u32,
    // DIGI continuous state; zero work while idle (tick is clock-gated by `digi_on`).
    patt_idx: u8,
    patt_idx2: u8,
    alter_unit: u8,
    meas: u32,
    eof_count: u32,
    acc: u64,
    fifo: [u32; 16],
    fifo_head: usize,
    fifo_len: u8,
    digi_done: bool,
    digi_overflow: bool,
    /// Cached `digi_on()` for the dispatcher's per-round clock check; refreshed at
    /// every write to CTRL/CTRL2 and at the meas-limit TIMER_EN self-clear (the only
    /// writers of those registers), so the idle ADC costs one field load per check.
    digi_on_cached: bool,
    /// Cached INT_ENA register for `irq_sources`: the matrix refresh reaches here
    /// every round (~75M calls in the C3/C6 hello), and a RegRam read per call
    /// cost more than the compare itself. Only the generic write arm reaches
    /// INT_ENA (0x40, or 0x5c on the S3); refreshed there.
    int_ena_cached: u32,
    /// DIGI monitor threshold crossings since the bus ETM dispatch last drained
    /// them: [above0, above1, below0, below1] (ADC_EVT_EQ_ABOVE/BELOW_THRESHn;
    /// C6 soc_etm_source.h:96-99, C5 :99-102). Counted in `monitor_compare`
    /// alongside the THRESn HIGH/LOW INT_RAW bits; stays 0 on the S3 layout
    /// (its THRES registers live at other offsets and it has no ETM).
    pub etm_thres_fires: [u64; 4],
    /// Host temperature seam (`set_temperature_celsius`, C3/C6/C5/H2 only — the
    /// S3 instance refuses, its TSENS lives in SENS/RTC_CNTL): None preserves the
    /// APB_TSENS_CTRL (+0x58) register-RAM readback exactly.
    temperature_celsius: Option<f32>,
}
impl SarAdc {
    pub fn new(c6: bool, cpu_hz: u64) -> Self {
        Self { analog: AnalogInputs::new(cpu_hz), now_cycles: 0, c6, s3: false, h2: false, c61: false, c5: false, ram: RegRam::new(), raw: 0,
               patt_idx: 0, patt_idx2: 0, alter_unit: 0, meas: 0, eof_count: 0, acc: 0, fifo: [0; 16], fifo_head: 0, fifo_len: 0, digi_done: false, digi_overflow: false, digi_on_cached: false, int_ena_cached: 0, etm_thres_fires: [0; 4], temperature_celsius: None }
    }
    /// The S3 APB SARADC: separate pattern tables and data-status registers per unit and
    /// no ONETIME_SAMPLE register (one-shot runs through RTC SENS on that chip).
    pub fn new_s3(cpu_hz: u64) -> Self { Self { s3: true, ..Self::new(false, cpu_hz) } }
    /// The ESP32-H2 APB SARADC: the C6 register layout and calibration with the H2
    /// channel table (IDF v5.5.4 soc/esp32h2/include/soc/adc_channel.h:8-19: one unit,
    /// channels 0..4 on GPIO1..5; `SOC_ADC_CHANNEL_NUM (5)`, soc_caps.h:120).
    pub fn new_h2(cpu_hz: u64) -> Self { Self { c6: true, h2: true, ..Self::new(true, cpu_hz) } }
    /// The ESP32-C61 APB SARADC: the C6 register layout and calibration with the C61
    /// channel table (IDF v5.5.4 soc/esp32c61/include/soc/adc_channel.h:8-19: one unit,
    /// channels 0..3 on GPIO1/3/4/5; `SOC_ADC_MAX_CHANNEL_NUM (4)`, soc_caps.h:81).
    pub fn new_c61(cpu_hz: u64) -> Self { Self { c6: true, c61: true, ..Self::new(true, cpu_hz) } }
    /// The ESP32-H21 APB SARADC: the C6 register layout and calibration with the H2
    /// channel table (one unit, channels 0..4). The 5-channel count is sourced
    /// (IDF v5.5.4 soc/esp32h21/include/soc/soc_caps.h:106, `SOC_ADC_CHANNEL_NUM (5)`)
    /// but the channel->GPIO mapping is **not**: the H21 `adc_channel.h` carries no
    /// defines, so the H2 table (ADC1 ch0..4 on GPIO1..5) is reused as a clone —
    /// see `esp32h21/H21-DELTA.md` (Deferred ADC row), not H21 silicon truth.
    pub fn new_h21(cpu_hz: u64) -> Self { Self { c6: true, h2: true, ..Self::new(true, cpu_hz) } }
    /// The ESP32-C5 APB SARADC: the C6 register layout and calibration with the C5
    /// channel table (IDF v5.5.4 soc/esp32c5/include/soc/adc_channel.h:9-25: one unit,
    /// channels 0..5 on GPIO1..6 -- NOT the C6 pin=ch table).
    pub fn new_c5(cpu_hz: u64) -> Self { Self { c6: true, c5: true, ..Self::new(true, cpu_hz) } }
    /// Host temperature input in C (APB_SARADC TSENS seam, C3/C6/C5/H2): non-finite
    /// refused, finite clamps to -40..=125 C, mirroring classic/S3/S31. The S3
    /// instance refuses (its TSENS is the SENS block in RTC_CNTL, +0x850 there).
    pub fn set_temperature_celsius(&mut self, celsius: f32) -> bool {
        if self.s3 || !celsius.is_finite() { return false; }
        self.temperature_celsius = Some(celsius.clamp(-40.0, 125.0));
        true
    }
    /// The host temperature currently stored, if any (chip reboot carries it
    /// across, like the analog host seam).
    pub fn temperature_celsius(&self) -> Option<f32> { self.temperature_celsius }
    /// TSENS_OUT raw8 for the APB_TSENS_CTRL (+0x58) read, inverted from the IDF
    /// guest conversion `degree = 0.4386*raw - 27.88*offset - 20.52`
    /// (esp_hw_support sar_periph_ctrl_common.c:97-100; the factor triple is
    /// identical in hal/esp32c3 temperature_sensor_ll.h:33-35, esp32c6 :37-39,
    /// esp32c5 :37-39 and esp32h2 :36-38), then `celsius = degree -
    /// deltaT/10` (esp_driver_tsens temperature_sensor.c parse_temp_sensor_raw_value).
    /// Assumes attribute index 2 (offset 0, -10..80 C; soc/<chip>
    /// temperature_sensor_periph.c:9-16 class in all four) and deltaT = 0, which
    /// an unprogrammed eFuse yields in-sim (each chip's esp_efuse_rtc_calib.c
    /// `esp_efuse_rtc_calib_get_tsens_val` returns 0.0 when the calib version is
    /// not 1). Known gap, as on S3: guest DAC offsets live in regi2c
    /// (I2C_SARADC_TSENS_DAC) and the driver auto-ranges outside -10..80 C; this
    /// model does not consume the regi2c DAC, so out-of-range host temperatures
    /// saturate at the raw8 clamp instead of tracking the DAC-shifted encoding.
    fn temp_raw(&self) -> Option<u32> {
        self.temperature_celsius.map(|t| ((t + 20.52) / 0.4386).round().clamp(0.0, 255.0) as u32)
    }
    // Layout offsets (see the module doc for the header lines). The S3 differs from C3/C6 in
    // the pattern tables (per unit), the data-status registers (not contiguous), the
    // interrupt block and DMA_CONF; CTRL/CTRL2 fields and the INT/DMA_CONF bit layouts match.
    fn dma_conf_off(&self) -> u32 { if self.s3 { 0x6c } else { 0x50 } }
    fn data_off(&self, unit: u32) -> u32 { if self.s3 { if unit == 0 { 0x40 } else { 0x78 } } else { 0x2c + 4 * unit } }
    fn int_ena_off(&self) -> u32 { if self.s3 { 0x5c } else { 0x40 } }
    fn int_raw_off(&self) -> u32 { if self.s3 { 0x60 } else { 0x44 } }
    fn int_st_off(&self) -> u32 { if self.s3 { 0x64 } else { 0x48 } }
    fn int_clr_off(&self) -> u32 { if self.s3 { 0x68 } else { 0x4c } }
    fn patt_tab_off(&self, unit: u32, idx: usize) -> u32 {
        if self.s3 { (if unit == 0 { 0x18 } else { 0x28 }) + 4 * (idx / 4) as u32 } else { 0x18 + 4 * (idx / 4) as u32 }
    }
    fn patt_len(&self, ctrl: u32, unit: u32) -> usize {
        if self.s3 { (((ctrl >> (15 + 4 * unit)) & 0xf) + 1) as usize } else { (((ctrl >> 15) & 7) + 1) as usize }
    }
    fn calibration(&self, unit: u32) -> Calibration {
        if self.s3 { if unit == 0 { Calibration::S3Adc1 } else { Calibration::S3Adc2 } }
        else if self.c6 { Calibration::C6 } else { Calibration::C3 }
    }
    /// ADC pad for a (unit, channel), as the one-shot path maps it. S3: ADC1 ch n is GPIO
    /// n+1, ADC2 ch n is GPIO n+11 (soc/esp32s3 adc_periph.c channel map).
    fn adc_pin(&self, unit: u32, ch: u32) -> Option<u8> {
        if self.h2 {
            // H2: ADC1 ch0..4 = GPIO1..5 (adc_channel.h:8-19); unit 1 and ch5+ do not exist.
            return match (unit, ch) { (0, 0..=4) => Some((ch + 1) as u8), _ => None };
        }
        if self.c61 {
            // C61: ADC1 ch0..3 = GPIO1/3/4/5 (adc_channel.h:8-19); unit 1 and ch4+ do not exist.
            return match (unit, ch) { (0, 0) => Some(1), (0, 1) => Some(3), (0, 2) => Some(4), (0, 3) => Some(5), _ => None };
        }
        if self.c5 {
            // C5: ADC1 ch0..5 = GPIO1..6 (adc_channel.h:9-25); unit 1 and ch6+ do not exist.
            return match (unit, ch) { (0, 0..=5) => Some((ch + 1) as u8), _ => None };
        }
        if self.s3 {
            return match (unit, ch) { (0, 0..=9) => Some((ch + 1) as u8), (1, 0..=9) => Some((ch + 11) as u8), _ => None };
        }
        match (self.c6, (unit << 3) | ch) {
            (true, 0..=6) | (false, 0..=4) => Some(((unit << 3) | ch) as u8),
            (false, 8) => Some(5),
            _ => None,
        }
    }
    /// DIGI work enable: CTRL.START (esp32c3 apb_saradc_reg.h:51-53, bit1) or
    /// CTRL2.TIMER_EN (ibid.:65-67, bit24; the C3 continuous timer trigger).
    fn digi_on(&self) -> bool { self.ram.read(0x00) & 2 != 0 || self.ram.read(0x04) & (1 << 24) != 0 }
    fn digi_stop(&mut self) { self.acc = 0; self.digi_done = false; self.digi_overflow = false; }
    fn fifo_clear(&mut self) { self.fifo_head = 0; self.fifo_len = 0; }
    /// Next DIGI DMA word (type2 packing), or None when the FIFO is empty. The GDMA ADC
    /// trigger (peripheral-select 8, `GDMA_TRIG_PERIPH_ADC0`) drains this FIFO on the C3/C6
    /// buses (`adc_dma_step`); the S3 bus hook is not wired (see esp32s3 mount note).
    pub fn digi_next(&mut self) -> Option<u32> {
        if self.fifo_len == 0 { return None; }
        let v = self.fifo[self.fifo_head];
        self.fifo_head = (self.fifo_head + 1) & 15;
        self.fifo_len -= 1;
        Some(v)
    }
    pub fn digi_fifo_len(&self) -> u32 { u32::from(self.fifo_len) }
    /// DMA_CONF.EOF_NUM [15:0]: conversions per DMA frame. The guest driver
    /// (`adc_hal_digi_dma_link`) builds descriptors with suc_eof=0 and keys
    /// frame completion on this count, so the bus frames the FIFO stream by
    /// it (see `GdmaInCh::receive_adc_frame`).
    pub fn digi_eof_num(&self) -> u32 { self.ram.read(self.dma_conf_off()) & 0xffff }
    /// Sticky: a conversion was dropped (FIFO full, or shed by the per-tick cap).
    /// Cleared by stop, PATT_P_CLEAR, or DMA_CONF.RESET_FSM.
    pub fn digi_overflow(&self) -> bool { self.digi_overflow }
    /// EOF frame complete (EOF_NUM conversions) or MAX_MEAS_NUM limit reached.
    pub fn digi_conv_done(&self) -> bool { self.digi_done }
    /// One pattern step: decode item `patt_idx` (6 bits, packed from bit23 down;
    /// IDF v5.5.4 hal/esp32c3 adc_ll.h adc_ll_digi_set_pattern_table:
    /// atten=item&3, channel=(item>>2)&7, unit=(item>>5)&1), convert through the
    /// same analog seam as one-shot, pack type2 (data12 | ch:3<<13 | unit<<16;
    /// hal adc_types.h:196-202 esp32c3 branch) into the unit's data-status register
    /// (esp32c3 apb_saradc_reg.h:270 ADC1_DATA 0x2c) and the FIFO. Guest values are
    /// masked, never indexed unchecked; an unmapped pad yields raw 0.
    fn digi_convert_once(&mut self) {
        if self.s3 { self.digi_convert_s3(); return; }
        let ctrl = self.ram.read(0x00);
        let len = self.patt_len(ctrl, 0); // SAR_PATT_LEN [17:15] (esp32c3 reg.h:33-38)
        if u32::from(self.patt_idx) as usize >= len { self.patt_idx = 0; }
        let idx = self.patt_idx as usize;
        let tab = self.ram.read(self.patt_tab_off(0, idx)); // PATT_TAB1/2 (reg.h:152/160)
        let item = (tab >> (18 - 6 * (idx & 3))) & 0x3f;
        let (atten, ch, unit) = (item & 3, (item >> 2) & 7, (item >> 5) & 1);
        self.patt_idx = ((idx + 1) % len) as u8;
        self.digi_emit(unit, atten, ch);
    }
    /// S3 pattern step: the per-unit tables have no unit bit (hal/esp32s3 adc_ll.h:267-282
    /// routes each item to its unit's table; items are atten2|channel4). WORK_MODE [4:3]
    /// (reg.h:89) and SAR_SEL bit5 (:83) select the unit(s): 0 = only SAR_SEL's unit,
    /// 1 = both units convert in the step, otherwise (2 = ALTER_UNIT) the units turn.
    fn digi_convert_s3(&mut self) {
        let ctrl = self.ram.read(0x00);
        match (ctrl >> 3) & 3 {
            1 => { self.digi_convert_s3_unit(0); if self.digi_on() { self.digi_convert_s3_unit(1); } }
            0 => self.digi_convert_s3_unit((ctrl >> 5) & 1),
            _ => { let unit = u32::from(self.alter_unit & 1); self.alter_unit ^= 1; self.digi_convert_s3_unit(unit); }
        }
    }
    fn digi_convert_s3_unit(&mut self, unit: u32) {
        let len = self.patt_len(self.ram.read(0x00), unit);
        let idx = {
            let p = if unit == 0 { &mut self.patt_idx } else { &mut self.patt_idx2 };
            if u32::from(*p) as usize >= len { *p = 0; }
            let i = u32::from(*p) as usize;
            *p = ((i + 1) % len) as u8;
            i
        };
        let tab = self.ram.read(self.patt_tab_off(unit, idx));
        let item = (tab >> (18 - 6 * (idx & 3))) & 0x3f;
        self.digi_emit(unit, item & 3, (item >> 2) & 0xf);
    }
    /// DIGI monitor compare for one conversion (unit, ch, raw12): for each
    /// monitor n whose THRES_CTRL enable is set (THRES0_EN bit31 / THRES1_EN
    /// bit30, apb_saradc_reg.h:425-449 — offsets 0x34/0x38/0x3c shared by
    /// C3/C5/C6/H2) and whose THRESn_CTRL channel field matches
    /// `(unit << 3) | channel` (hal/esp32c6 adc_ll.h
    /// `adc_ll_digi_monitor_set_thres`:445), a result above HIGH [17:5]
    /// raises THRESn_HIGH_INT (bit 29-n) and counts the above-thresh ETM
    /// event; below LOW [30:18] raises THRESn_LOW_INT (bit 27-n) likewise
    /// (TRM: "Generated when the ADC data is above/below the threshold" —
    /// strict, equality at a threshold does not fire). The S3 layout keeps
    /// storage only: its THRES registers sit at 0x44+ and it has no ETM.
    fn monitor_compare(&mut self, unit: u32, ch: u32, raw: u32) {
        if self.s3 { return; }
        let ctrl = self.ram.read(0x3c);
        for mon in 0..2u32 {
            if ctrl & (1 << (31 - mon)) == 0 { continue; }
            let c = self.ram.read(0x34 + 4 * mon);
            if c & 0xf != ((unit << 3) | ch) & 0xf { continue; }
            if raw > (c >> 5) & 0x1fff {
                self.raw |= 1 << (29 - mon);
                self.etm_thres_fires[mon as usize] = self.etm_thres_fires[mon as usize].saturating_add(1);
            }
            if raw < (c >> 18) & 0x1fff {
                self.raw |= 1 << (27 - mon);
                self.etm_thres_fires[(2 + mon) as usize] = self.etm_thres_fires[(2 + mon) as usize].saturating_add(1);
            }
        }
    }
    /// One conversion of (unit, atten, ch): convert through the same analog seam as
    /// one-shot, pack type2 into the unit's data-status register and the FIFO, then
    /// the EOF_NUM / MAX_MEAS_NUM bookkeeping. The type2 layout (IDF v5.5.4
    /// components/esp_hal_ana_conv/include/hal/adc_types.h adc_digi_output_data_t):
    /// every branch has data[11:0] plus a reserved bit 12; C3/C2 then put a 3-bit
    /// channel at [15:13] plus unit at bit 16 (:188-206); S3/P4 put a 4-bit channel
    /// at [16:13] plus unit at bit 17 (:208-226); C6/H2/C5/C61/H4 put a 4-bit
    /// channel at [16:13] with NO unit field (:228-245). Packing ch<<12 (a later
    /// IDF header's layout) made the 5.5.4 parser read channel ch>>1 -- ch1
    /// parsed as channel 0, so guest loops filtering on their channel never
    /// printed (S3/C5 FE silence, raw bits unaffected).
    fn digi_emit(&mut self, unit: u32, atten: u32, ch: u32) {
        let cal = self.calibration(unit);
        let raw = self.adc_pin(unit, ch).map_or(0, |pin| {
            self.analog.convert(pin, self.now_cycles, |v| voltage_code(v, atten, cal))
        }) & 0xfff;
        let packed = if self.s3 {
            raw | (ch << 13) | (unit << 17)
        } else if self.c6 {
            raw | (ch << 13)
        } else {
            raw | (ch << 13) | (unit << 16)
        };
        self.monitor_compare(unit, ch, raw);
        self.ram.write(self.data_off(unit), packed);
        self.raw |= 1 << (31 - unit); // ADCn_DONE raw (esp32c3 reg.h:384-386 esp. bit31)
        if self.fifo_len < 16 {
            self.fifo[(self.fifo_head + self.fifo_len as usize) & 15] = packed;
            self.fifo_len += 1;
        } else { self.digi_overflow = true; }
        self.meas = self.meas.wrapping_add(1);
        self.eof_count = self.eof_count.wrapping_add(1);
        let dma = self.ram.read(self.dma_conf_off()); // DMA_CONF (esp32c3 reg.h:497; S3 0x6c:563)
        let eof_num = dma & 0xffff;    // APB_ADC_EOF_NUM [15:0] (reg.h:510-515)
        if eof_num != 0 && self.eof_count >= eof_num { self.eof_count = 0; self.digi_done = true; }
        let ctrl2 = self.ram.read(0x04);
        let max_meas = (ctrl2 >> 1) & 0xff; // MAX_MEAS_NUM [8:1] (reg.h:89-94)
        if ctrl2 & 1 != 0 && max_meas != 0 && self.meas >= max_meas {
            // MEAS_NUM_LIMIT (reg.h:95-100): conversions stop, done raises.
            self.ram.write(0x04, ctrl2 & !(1 << 24));
            self.digi_on_cached = self.digi_on();
            self.digi_done = true;
            self.acc = 0;
        }
        // APB_ADC_TRANS (dma bit31, esp32c3 reg.h:498-503) is DMA intent only here:
        // the FIFO above is its queue until the GDMA ADC trigger drains it.
    }
}
impl Device for SarAdc {
    /// APB ticks only while DIGI runs, so an idle ADC costs the dispatcher's clock
    /// check and nothing else (no deadline: conversions land on ordinary flushes).
    fn clock(&self) -> Option<ClockDomain> { if self.digi_on_cached { Some(ClockDomain::Apb) } else { None } }
    fn tick(&mut self, ticks: u64) {
        if !self.digi_on() { return; }
        self.acc = self.acc.saturating_add(ticks);
        // TIMER_TARGET [23:12] (esp32c3 reg.h:71-76), clamped to >=1 APB tick.
        let interval = (((self.ram.read(0x04) >> 12) & 0xfff).max(1)) as u64;
        let mut n = 0u32;
        while self.acc >= interval && n < 64 && self.digi_on() {
            self.acc -= interval;
            self.digi_convert_once();
            n += 1;
        }
        if self.acc >= interval { self.acc = 0; self.digi_overflow = true; } // shed backlog, never spin
    }
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.int_ena_cached != 0) }
    fn read(&mut self, off: u32) -> u32 {
        if off == self.int_raw_off() { self.raw }
        else if off == self.int_st_off() { self.raw & self.ram.read(self.int_ena_off()) }
        else if off == self.int_clr_off() { 0 }
        // APB_TSENS_CTRL (esp32c3 apb_saradc_reg.h:549 +0x58: TSENS_OUT [7:0] RO,
        // TSENS_IN_INV bit13, TSENS_CLK_DIV [21:14], TSENS_PU bit22; C6/C5/H2 same
        // offsets, esp32c6 apb_saradc_reg.h:736-764): with a host value set, the
        // out byte is the inverted-IDF-conversion raw (inverted again under
        // IN_INV, as the S31 TSENS model does); unset, the register RAM reads
        // back verbatim, exactly as before this seam existed.
        else if off == 0x58 && !self.s3 {
            let stored = self.ram.read(off);
            match self.temp_raw() {
                None => stored,
                Some(raw) => (stored & !0xff) | (if stored & (1 << 13) != 0 { raw ^ 0xff } else { raw }),
            }
        }
        else { self.ram.read(off) }
    }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        // ONETIME_SAMPLE exists only on C3/C6 (on the S3, 0x20 is SAR1_PATT_TAB3).
        if off == 0x20 && !self.s3 {
            let old = self.ram.read(off);
            self.ram.write(off, value);
            if value & !old & (1 << 29) != 0 {
                let channel = (value >> 25) & 15;
                // adc_oneshot_ll_disable_channel (hal/esp32h2 adc_ll.h:800-803, same
                // encoding on C3/C6) selects ((unit<<3)|0xF) — for ADC1 the field
                // reads 0xF: no external channel, internal-GND calibration input.
                // adc_hal_common.c cal_setup:99-113 enables ADC1 on that input and
                // read_cal_channel:115-129 polls ADC1_DONE for the conversion;
                // silicon completes it. Decoding 0xF as unit1/ch7 dropped the
                // conversion (no DONE), hanging the adc_hw_calibration
                // constructor (esp_adc/adc_common.c:62-83) before setup() on
                // chips whose eFuse calib version reads invalid (H2: blk_ver<2,
                // efuse/esp32h2/esp_efuse_rtc_calib.c:20-29). Complete it as a
                // raw-0 conversion on ADC1 (internal ground): the self-cal
                // binary search (adc_hal_common.c:141-185) then converges.
                let unit = channel >> 3;
                if channel == 0xF && value & (1 << 31) != 0 {
                    self.ram.write(self.data_off(0), 0);
                    self.raw |= 1 << 31;
                } else if let Some(pin) = self.adc_pin(unit, channel & 7).filter(|_| value & (1 << (31 - unit)) != 0) {
                    let calibration = self.calibration(unit);
                    let raw = self.analog.convert(pin, self.now_cycles, |v| {
                        voltage_code(v, (value >> 23) & 3, calibration)
                    });
                    self.monitor_compare(unit, channel & 7, raw & 0xfff);
                    self.ram.write(self.data_off(unit), raw);
                    self.raw |= 1 << (31 - unit);
                }
            }
            return WriteEffect::NONE;
        }
        match off {
            // DIGI CTRL (0x00): SAR_PATT_P_CLEAR rising (esp32c3 reg.h:27-32; S3 SAR1 bit23
            // and SAR2 bit24) restarts the pattern; START falling is a stop (done/overflow clear).
            0x00 => {
                let old = self.ram.read(0x00);
                let was = self.digi_on();
                self.ram.write(0x00, value);
                let clear = value & !old & (1 << 23) != 0 || (self.s3 && value & !old & (1 << 24) != 0);
                if clear {
                    self.patt_idx = 0; self.patt_idx2 = 0; self.meas = 0; self.eof_count = 0;
                    self.fifo_clear(); self.digi_done = false; self.digi_overflow = false;
                }
                if was && !self.digi_on() { self.digi_stop(); }
                self.digi_on_cached = self.digi_on();
            }
            // DIGI CTRL2 (0x04): TIMER_EN falling is a stop (clears done/overflow).
            0x04 => {
                let was = self.digi_on();
                self.ram.write(0x04, value);
                if was && !self.digi_on() { self.digi_stop(); }
                self.digi_on_cached = self.digi_on();
            }
            // DMA_CONF: APB_ADC_RESET_FSM (esp32c3 reg.h:504-508) drops queued words.
            x if x == self.dma_conf_off() => {
                self.ram.write(off, value);
                if value & (1 << 30) != 0 { self.fifo_clear(); self.digi_overflow = false; self.eof_count = 0; self.patt_idx = 0; self.patt_idx2 = 0; }
            }
            // INT_CLR: clears raw done bits and conv_done.
            x if x == self.int_clr_off() => {
                self.raw &= !value;
                if value & 0xc000_0000 != 0 { self.digi_done = false; }
            }
            x if x == self.data_off(0) || x == self.data_off(1) || x == self.int_raw_off() || x == self.int_st_off() => {}
            // INT_ENA: the only arm that reaches it; keep the irq_sources cache in step.
            x if x == self.int_ena_off() => { self.ram.write(off, value); self.int_ena_cached = value; }
            _ => self.ram.write(off, value),
        }
        WriteEffect::NONE
    }
}

#[cfg(test)]
mod digi_tests {
    use super::*;
    fn digi() -> SarAdc {
        let mut a = SarAdc::new(false, 160_000_000);
        a.analog.set_raw(0, 0x800);
        a.analog.set_raw(1, 0x400);
        // item0: atten3 ch0 unit0 -> 3<<18; item1: atten2 ch1 unit0 -> 6<<12 (6-bit packing)
        a.write(0x18, (3 << 18) | (6 << 12));
        a.write(0x00, 1 << 15); // SAR_PATT_LEN=1 -> 2 items
        a.write(0x50, (1 << 31) | 2); // APB_ADC_TRANS | EOF_NUM=2
        a.write(0x04, (1 << 24) | (2 << 12)); // TIMER_EN | TIMER_TARGET=2
        a
    }
    #[test]
    fn pattern_conversions_land_in_data_reg_fifo_and_raise_done() {
        let mut a = digi();
        assert_eq!(a.clock(), Some(ClockDomain::Apb));
        a.tick(2);
        assert_eq!(a.read(0x2c), 0x800, "data-status ADC1 holds packed type2 word");
        assert!(!a.digi_conv_done());
        a.tick(2);
        assert_eq!(a.read(0x2c), 0x400 | (1 << 13), "second pattern item: ch1");
        assert!(a.digi_conv_done(), "EOF_NUM=2 reached");
        assert_ne!(a.read(0x44) & (1 << 31), 0, "ADC1_DONE raw bit31");
        assert_eq!(a.digi_next(), Some(0x800));
        assert_eq!(a.digi_next(), Some(0x400 | (1 << 13)));
        assert_eq!(a.digi_next(), None);
        a.write(0x4c, 1 << 31); // INT_CLR ADC1_DONE
        assert!(!a.digi_conv_done());
        assert_eq!(a.read(0x44), 0);
    }
    /// DIGI monitor (apb_saradc_reg.h THRES0/1_CTRL 0x34/0x38, THRES_CTRL 0x3c;
    /// channel = (unit<<3)|ch per adc_ll_digi_monitor_set_thres): ch0 raw
    /// 0x800 over mon0 HIGH 0x700 fires above0; ch1 raw 0x400 under mon1 LOW
    /// 0x500 fires below1; INT_RAW bits 29/26 latch and INT_CLR clears them.
    #[test]
    fn digi_monitor_thresholds_fire_counters_and_int_bits() {
        let mut a = digi();
        a.write(0x34, (0x700 << 5) | (0x100 << 18)); // mon0: ch0, high 0x700, low 0x100
        a.write(0x38, 1 | (0x700 << 5) | (0x500 << 18)); // mon1: ch1, high 0x700, low 0x500
        a.write(0x3c, (1 << 31) | (1 << 30)); // THRES0_EN | THRES1_EN
        a.tick(2); // ch0 = 0x800 > high
        assert_eq!(a.etm_thres_fires, [1, 0, 0, 0]);
        assert_ne!(a.read(0x44) & (1 << 29), 0, "THRES0_HIGH_INT_RAW");
        a.tick(2); // ch1 = 0x400 < low (and channel mismatch for mon0)
        assert_eq!(a.etm_thres_fires, [1, 0, 0, 1]);
        assert_ne!(a.read(0x44) & (1 << 26), 0, "THRES1_LOW_INT_RAW");
        a.write(0x4c, (1 << 29) | (1 << 26)); // INT_CLR
        assert_eq!(a.read(0x44) & ((1 << 29) | (1 << 26)), 0);
        // Disabled monitor (THRES_EN clear) compares nothing.
        let mut b = digi();
        b.write(0x34, (0x700 << 5) | (0x100 << 18));
        b.tick(4);
        assert_eq!(b.etm_thres_fires, [0; 4]);
        assert_eq!(b.read(0x44) & (0xf << 26), 0);
    }
    #[test]
    fn overflow_stop_and_meas_limit_clear_and_halt() {
        let mut a = digi();
        a.write(0x50, (1 << 31) | 0x3fff); // large EOF: no done interference
        a.tick(2 * 20);
        assert_eq!(a.digi_fifo_len(), 16);
        assert!(a.digi_overflow(), "conversions past FIFO capacity drop sticky");
        a.tick(2);
        assert_eq!(a.digi_fifo_len(), 16);
        a.write(0x04, 2 << 12); // TIMER_EN=0: stop
        assert!(!a.digi_overflow() && !a.digi_conv_done(), "stop clears done/overflow");
        assert_eq!(a.clock(), None);
        a.tick(100);
        assert_eq!(a.digi_fifo_len(), 16, "no conversions while stopped");
        // meas-limit: max 3, then TIMER_EN self-clears and conversions halt
        let mut b = digi();
        b.write(0x50, (1 << 31) | 0x3fff);
        b.write(0x04, (1 << 24) | (2 << 12) | (3 << 1) | 1);
        b.tick(2 * 10);
        assert!(b.digi_conv_done());
        assert_eq!(b.read(0x04) & (1 << 24), 0, "TIMER_EN cleared at limit");
        assert_eq!(b.digi_fifo_len(), 3);
    }
    #[test]
    fn garbage_pattern_and_clear_never_panic_and_restart() {
        let mut a = SarAdc::new(false, 160_000_000);
        a.analog.set_raw(0, 0x123);
        a.write(0x00, 7 << 15); // len 8, all-zero items; plus garbage elsewhere later
        a.write(0x18, 0xffff_ffff);
        a.write(0x1c, 0xffff_ffff);
        a.write(0x04, (1 << 24) | (1 << 12) | (255 << 1) | 1);
        a.write(0x50, 0xffff_ffff);
        a.tick(4);
        assert_eq!(a.digi_fifo_len(), 4);
        a.write(0x00, (7 << 15) | (1 << 23)); // PATT_P_CLEAR rising
        assert_eq!(a.digi_fifo_len(), 0);
        a.tick(1);
        assert_eq!(a.digi_fifo_len(), 1);
        // pattern pointer restarted: first item again (item0 of 0xffffffff in 6-bit
        // packing = 0x3f: atten3 ch7 unit1 -> global 15, unmapped -> raw 0, packed ch/unit)
        assert_eq!(a.digi_next(), Some((7 << 13) | (1 << 16)));
    }
    /// S3 layout (esp32s3 apb_saradc_reg.h): SAR1_PATT_TAB1 at 0x18, ADC1 data at 0x40,
    /// INT_RAW/ST/CLR at 0x60/0x64/0x68, DMA_CONF at 0x6c. WORK_MODE=0 + SAR_SEL=0 runs
    /// only ADC1; its ch0/ch1 are GPIO1/GPIO2.
    #[test]
    fn s3_pattern_conversions_land_at_s3_offsets_and_raise_done() {
        let mut a = SarAdc::new_s3(240_000_000);
        a.analog.set_raw(1, 0x800); // ADC1 ch0 = GPIO1
        a.analog.set_raw(2, 0x400); // ADC1 ch1 = GPIO2
        a.write(0x18, (3 << 18) | (6 << 12)); // items: atten3 ch0, atten2 ch1 (6-bit packing, no unit bit)
        a.write(0x00, 1 << 15); // SAR1_PATT_LEN=1 -> 2 items; WORK_MODE=0, SAR_SEL=0
        a.write(0x6c, (1 << 31) | 2); // DMA_CONF: APB_ADC_TRANS | EOF_NUM=2
        a.write(0x5c, 1 << 31); // INT_ENA ADC1_DONE
        a.write(0x04, (1 << 24) | (2 << 12)); // TIMER_EN | TIMER_TARGET=2
        a.tick(2);
        assert_eq!(a.read(0x40), 0x800, "ADC1_DATA_STATUS at S3 0x40");
        assert!(!a.digi_conv_done());
        a.tick(2);
        assert_eq!(a.read(0x40), 0x400 | (1 << 13), "ch1 packs into the 4-bit type2 channel field at [16:13]");
        assert!(a.digi_conv_done(), "EOF_NUM=2 reached");
        assert_ne!(a.read(0x60) & (1 << 31), 0, "INT_RAW at S3 0x60");
        assert_ne!(a.read(0x64) & (1 << 31), 0, "INT_ST at S3 0x64 masked by INT_ENA 0x5c");
        assert_eq!(a.irq_sources(), 1, "the mounted source asserts");
        assert_eq!(a.digi_next(), Some(0x800));
        assert_eq!(a.digi_next(), Some(0x400 | (1 << 13)));
        assert_eq!(a.digi_next(), None);
        a.write(0x68, 1 << 31); // INT_CLR at S3 0x68
        assert!(!a.digi_conv_done());
        assert_eq!(a.read(0x60), 0);
        assert_eq!(a.irq_sources(), 0);
    }
    /// S3 ALTER_UNIT (WORK_MODE=2): the units turn, each walking its own table
    /// (SAR2_PATT_TAB1 0x28) into its own data register (ADC2 at 0x78, GPIO11 for ch0).
    #[test]
    fn s3_alter_unit_turns_between_the_s3_tables() {
        let mut a = SarAdc::new_s3(240_000_000);
        a.analog.set_raw(1, 0x800);  // ADC1 ch0
        a.analog.set_raw(11, 0x600); // ADC2 ch0 = GPIO11
        a.write(0x18, 3 << 18);      // SAR1 item0: atten3 ch0
        a.write(0x28, 3 << 18);      // SAR2 item0: atten3 ch0
        a.write(0x00, 2 << 3);       // WORK_MODE=2 (ALTER); both PATT_LEN fields 0 -> 1 item each
        a.write(0x6c, (1 << 31) | 0x3fff);
        a.write(0x04, (1 << 24) | (2 << 12));
        a.tick(2);
        assert_eq!(a.read(0x40), 0x800, "ADC1 first");
        assert_eq!(a.read(0x78), 0, "ADC2 untouched");
        a.tick(2);
        assert_eq!(a.read(0x78), 0x600 | (1 << 17), "ADC2 second, unit bit17 set, at S3 0x78");
        a.tick(2);
        assert_eq!(a.digi_next(), Some(0x800));
        assert_eq!(a.digi_next(), Some(0x600 | (1 << 17)));
        assert_eq!(a.digi_next(), Some(0x800), "the turn comes back to ADC1");
    }
    /// Guest-sequence produce->parse per IDF adc_continuous_parse_data
    /// (adc_types.h type2, IDF v5.5.4): pattern ch2 with ~2048 counts must
    /// parse back as channel 2 / raw 2048 on S3 (channel [16:13], unit
    /// bit17), C6 and C5 (channel [16:13], no unit field).
    #[test]
    fn digi_words_parse_back_as_channel2_raw2048_on_s3_and_c6() {
        // S3: ADC1 ch2 = GPIO3; item = atten3 | ch2<<2 = 0xB at bits [23:18].
        let mut s = SarAdc::new_s3(240_000_000);
        s.analog.set_raw(3, 0x800);
        s.write(0x18, 0xB << 18);
        s.write(0x00, 0); // SAR1_PATT_LEN=0 (1 item), WORK_MODE=0, SAR_SEL=0
        s.write(0x6c, (1 << 31) | 1); // DMA_CONF TRANS | EOF_NUM=1
        s.write(0x04, (1 << 24) | (1 << 12)); // TIMER_EN | TARGET=1
        s.tick(1);
        let w = s.digi_next().expect("one S3 conversion");
        assert_eq!(w & 0xfff, 0x800, "S3 raw2048");
        assert_eq!((w >> 13) & 0xf, 2, "S3 channel field [16:13] parses as 2");
        assert_eq!((w >> 17) & 1, 0, "S3 unit ADC1 (bit17)");
        // C6: single ADC, ch2 = GPIO2; item = atten3 | ch2<<2 | unit0<<5 = 0xB.
        let mut c = SarAdc::new(true, 160_000_000);
        c.analog.set_raw(2, 0x800);
        c.write(0x18, 0xB << 18);
        c.write(0x00, 0); // SAR_PATT_LEN=0 (1 item)
        c.write(0x50, (1 << 31) | 1); // DMA_CONF TRANS | EOF_NUM=1
        c.write(0x04, (1 << 24) | (1 << 12));
        c.tick(1);
        let w = c.digi_next().expect("one C6 conversion");
        assert_eq!(w & 0xfff, 0x800, "C6 raw2048");
        assert_eq!((w >> 13) & 0xf, 2, "C6 channel field [16:13] parses as 2 (adc_types.h:228,236-238)");
        assert_eq!((w >> 16) & 1, 0, "C6 has no unit field (bit16 reserved, stays 0)");
        // C5: ADC1 ch2 = GPIO3 (adc_channel.h:15-16); same [16:13] packing.
        let mut c5 = SarAdc::new_c5(240_000_000);
        c5.analog.set_raw(3, 0x800);
        c5.write(0x18, 0xB << 18);
        c5.write(0x00, 0);
        c5.write(0x50, (1 << 31) | 1);
        c5.write(0x04, (1 << 24) | (1 << 12));
        c5.tick(1);
        let w = c5.digi_next().expect("one C5 conversion");
        assert_eq!(w & 0xfff, 0x800, "C5 raw2048 from GPIO3");
        assert_eq!((w >> 13) & 0xf, 2, "C5 channel field [16:13] parses as 2");
    }
    /// APB_TSENS_CTRL (+0x58) host seam: unset reads register RAM verbatim; set,
    /// TSENS_OUT [7:0] is the IDF conversion inverted at DAC offset 0
    /// (expected raw computed here from the sourced 0.4386/20.52 factors), other
    /// bits (PU, CLK_DIV) preserved, IN_INV flips the byte.
    #[test]
    fn tsens_host_seam_drives_apb_tsens_ctrl_out() {
        let mut a = SarAdc::new(false, 160_000_000);
        let ctrl = (1 << 22) | (6 << 14) | 0x5a; // TSENS_PU | CLK_DIV=6 | guest-written out stub
        a.write(0x58, ctrl);
        assert_eq!(a.read(0x58), ctrl, "unset: stub readback unchanged");
        let expected = ((37.5f32 + 20.52) / 0.4386).round() as u32;
        assert_eq!(expected, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386)");
        assert!(a.set_temperature_celsius(37.5));
        let v = a.read(0x58);
        assert_eq!(v & 0xff, expected, "TSENS_OUT carries the inverted-IDF raw");
        assert_eq!(v & !0xff, ctrl & !0xff, "PU/CLK_DIV bits preserved");
        // Guest replay (sar_periph_ctrl_common.c:100 at offset 0, deltaT 0):
        // degree = 0.4386*raw - 20.52 truncated, within 1 C of the host value.
        let degree = (0.4386 * expected as f32 - 20.52) as i32;
        assert!((degree as f32 - 37.5).abs() <= 1.0, "guest reads {degree} C for a 37.5 C host");
        assert!(!a.set_temperature_celsius(f32::NAN), "non-finite refused");
        assert_eq!(a.read(0x58) & 0xff, expected, "refusal keeps the previous value");
        a.write(0x58, ctrl | (1 << 13)); // TSENS_IN_INV
        assert_eq!(a.read(0x58) & 0xff, expected ^ 0xff, "IN_INV flips the output byte");
        assert!(a.set_temperature_celsius(1000.0), "finite clamps to 125 C");
        a.write(0x58, ctrl);
        assert_eq!(a.read(0x58) & 0xff, 255, "125 C -> raw8 332 clamps to 255");
        // The S3-layout instance has no APB TSENS (+0x58 is not TSENS_CTRL there).
        let mut s = SarAdc::new_s3(240_000_000);
        assert!(!s.set_temperature_celsius(37.5), "S3 SarAdc instance refuses");
        assert_eq!(s.temperature_celsius(), None);
    }
}

#[cfg(test)]
mod calibration_tests {
    use super::*;
    #[test]
    fn sens_edges_preserve_only_the_selected_hardware_result() {
        let start = 1 << 17;
        let done = 1 << 16;
        assert_eq!(sens_oneshot(start | done | 42, 7, || panic!("low START")), 7);
        assert_eq!(sens_oneshot(start | done | 42, 0, || panic!("S3 low START")), 0);
        assert_eq!(sens_oneshot(42, start | 9, || done | 123), start | done | 123);
        assert_eq!(sens_oneshot(start | done | 42, start | 9, || panic!("held START")), start | done | 42);
    }

    #[test]
    fn idf44_forward_matches_hand_computed_points() {
        // atten3, digi 900: coeff_a = 944444; raw 1000 → v = 944 mV, error = -0 - 60 + 115 - 59 + 10 = 6 → 938
        assert_eq!(millivolts(1000, 3, Calibration::S3Adc1), 938);
        assert_eq!(millivolts(0, 3, Calibration::S3Adc1), 0);
        // All four attenuations against IDF v4.4.7's own C (esp_adc_cal/esp32s3/esp_adc_cal.c +
        // esp_adc_cal_common.c, compiled unchanged): (atten, raw) -> mV at raw 1000 and 3000.
        // The full 4 x 4096 table matched exactly when this was written.
        for (atten, raw, mv) in [(0, 1000, 268), (0, 3000, 796), (1, 1000, 356), (1, 3000, 1058),
                                 (2, 1000, 504), (2, 3000, 1478), (3, 1000, 938), (3, 3000, 2713)] {
            assert_eq!(millivolts(raw, atten, Calibration::S3Adc1), mv, "atten {atten} raw {raw}");
        }
    }
    #[test]
    fn injected_volts_round_trip_through_the_firmware_formula() {
        for mv in [200u32, 500, 1000, 1650, 2500, 3000] {
            let code = voltage_code(mv as f32 / 1000.0, 3, Calibration::S3Adc1);
            let back = millivolts(code, 3, Calibration::S3Adc1) as i64;
            assert!((back - mv as i64).abs() <= 1, "{mv} mV → code {code} → {back} mV");
        }
    }
    #[test]
    fn s3_adc1_preserves_all_12_bit_idf44_values() {
        // FNV-1a of little-endian u32 results from unchanged PR #165, raw 0..4096.
        for (atten, expected) in [0x8d1925107b2b6226, 0x4a688a8ccb028764, 0xdbd6af723f3116ad, 0x169fa60ebe565fba].into_iter().enumerate() {
            let mut hash = 0xcbf29ce484222325u64;
            for raw in 0..4096 {
                for byte in millivolts(raw, atten as u32, Calibration::S3Adc1).to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
            }
            assert_eq!(hash, expected, "atten {atten}");
        }
    }
}
