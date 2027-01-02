//! ESP32-S31 analog sensor models: SARADC, LP DAC, touch sense and TSENS temperature.
//! Register offsets/bits are ESP-IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643
//! (the revision the rest of this crate cites), fetched from upstream
//! components/soc/esp32s31/register/soc/{reg_base,adc,dac,touch,tsens}_reg.h: bases
//! DR_REG_ADC_BASE 0x20815000, DR_REG_TOUCH_SENS_BASE 0x20816000,
//! DR_REG_TSENS_BASE 0x20818000, DR_REG_LP_DAC_BASE 0x2081a000 (dac_reg.h names it
//! DR_REG_DAC_BASE; no alias exists in this revision's reg_base.h, the LP_ name is
//! the sourced one), control in DR_REG_TOUCH_AON_BASE 0x20705000 (touch_aon_reg.h).
//! Conversion behaviour follows components/esp_hal_ana_conv/esp32s31/include/hal/
//! adc_ll.h at the same revision (one-shot = SW-triggered single pattern item,
//! INT_RAW done bits, DATA_STATUS [21:17]=channel [16:0]=data).

use esp_periph::{AnalogInputs, RegRam};

/// DR_REG_ADC_BASE (reg_base.h). Sizes cover DATE at +0x3fc; the next block
/// (TOUCH_SENS) starts at +0x1000.
pub const ADC_BASE: u32 = 0x2081_5000;

const CTRL_SAR1: u32 = 0x00;
const CTRL_SAR2: u32 = 0x04;
const CTRL2: u32 = 0x08;
const INT_ENA: u32 = 0x64;
const INT_RAW: u32 = 0x68;
const INT_ST: u32 = 0x6c;
const INT_CLR: u32 = 0x70;
const DMA_CONF: u32 = 0x74;
const SAR1_DONE: u32 = 1 << 31;
const SAR2_DONE: u32 = 1 << 30;

/// ADC pad for a (unit, channel): ADC1 ch0..7 = GPIO42..49, ADC2 ch0..7 = GPIO50..57
/// (soc/esp32s31/include/soc/adc_channel.h, ADC1_GPIO42_CHANNEL 0 .. ADC2_GPIO57_CHANNEL 7).
fn adc_pin(unit: u32, ch: u32) -> Option<u8> {
    match (unit, ch) {
        (0, 0..=7) => Some(42 + ch as u8),
        (1, 0..=7) => Some(50 + ch as u8),
        _ => None,
    }
}

/// Inferred volts->code transfer (no S31 calibration exists in the headers: the HAL's
/// adc_oneshot_ll_set_atten is a no-op and adc_ll_digi_set_pattern_table writes the
/// atten bits 0). Linear 0..3.3 V full-scale over codes 0..4095, saturated, like the
/// classic chip's nominal-Vref model in esp32/src/adc.rs. Never panics on guest or
/// host values (NaN converts to 0 through the float-to-int cast).
fn volts_to_raw(volts: f32) -> u32 {
    ((volts.clamp(0.0, 3.3) * 4095.0 / 3.3) + 0.5) as u32
}

/// S31 DIGI SARADC controller (adc_reg.h): CTRL0/CTRL1 are the SAR1/SAR2 trigger
/// controls (TRIGGER_START bit1 WT, TRIGGER_MODE [3:2], PATT_LEN [17:14],
/// PATT_P_CLEAR bit22, CONTINUE_MODE_EN bit25, XPD_SARn_FORCE [27:26]); CTRL2 holds
/// TIMER_TARGET [23:12]/TIMER_EN bit24; pattern tables are per unit at
/// 0x1c..0x28/0x2c..0x38, 6-bit items packed from bit23 down (item = channel<<2,
/// atten bits written 0 by the HAL, adc_ll.h adc_ll_digi_set_pattern_table); results
/// land packed {channel[21:17], data[16:0]} in SARn_DATA_STATUS 0x40/0x44 and in a
/// 16-word FIFO; DMA_CONF 0x74 EOF_NUM [15:0] raises the done state. The layout is
/// S3-like but not the shared SarAdc's, hence this local model over the same
/// AnalogInputs seam the shared model uses.
///
/// DAC loopback: `dac_feed` (synced by the bus from `DacS31::adc_feed_volts`
/// on DAC writes) drives ADC2_CH0/CH1 with the powered SINTX latch voltage
/// when the host has no source on that pad — see `DacS31` for why this is a
/// documented model choice rather than the classic shared-pad route.
///
/// One-shot is the HAL path (adc_oneshot_ll_program_pattern/start): the driver
/// programs item0 and PATT_LEN=0, sets TRIGGER_MODE=SW(2), then pulses
/// TRIGGER_START; the conversion lands in DATA_STATUS and INT_RAW SARn_DONE.
/// Model choice (documented, no timer hardware here): a START write runs one full
/// pattern pass synchronously; with TRIGGER_MODE=SCAN(1) and CTRL2.TIMER_EN up,
/// `tick` adds paced steps (TIMER_TARGET cycles each, capped per call) — the
/// IDF continuous-DMA mode (`adc_ll_digi_set_convert_mode`, adc_ll.h:248-283)
/// sets SCAN and leaves CONTINUE_MODE_EN=0 on both units, so the paced gate
/// accepts SCAN mode OR CONTINUE_MODE_EN (the register-level style); THRES
/// monitor registers are storage only and attenuation is not modelled (above).
/// Wave 2 keeps the ADC threshold ETM events unmounted for the same reason:
/// adc_reg.h gives the THRES0/1 HIGH/LOW/CTRL registers but describes the
/// CHANNEL field only as "need_des", and the esp32s31 adc_ll.h at this
/// revision exposes no threshold-monitor programming to source the
/// channel-match/compare semantics from.
pub struct SarAdcS31 {
    pub analog: AnalogInputs,
    pub now_cycles: u64,
    ram: RegRam,
    raw_int: u32,
    patt_idx: [u8; 2],
    meas: u32,
    eof_count: u32,
    acc: u64,
    fifo: [u32; 16],
    fifo_head: usize,
    fifo_len: u8,
    digi_done: bool,
    digi_overflow: bool,
    /// Conversion steps per unit since the bus ETM dispatch last drained them
    /// (ADC_EVT_ADC1/2_DONE, soc_etm_source.h:262-263). `raw_int` is unchanged.
    pub etm_fires: [u64; 2],
    /// TRIGGER_START writes per unit since the last drain (ADC_EVT_ADC1/2_START,
    /// :260-261; wave 2). Firings are per START write, not per pattern step.
    pub etm_start_fires: [u64; 2],
    /// DAC loopback feed per DAC pad (DAC1 -> ADC2_CH0, DAC2 -> ADC2_CH1),
    /// synced from `DacS31::adc_feed_volts` by the bus on DAC writes;
    /// `None` = that pad's latch is not driving the converter.
    dac_feed: [Option<f32>; 2],
}
impl Default for SarAdcS31 {
    fn default() -> Self { Self::new() }
}
impl SarAdcS31 {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        // Reset defaults from adc_reg.h: PATT_LEN 15 in both CTRLs, TIMER_TARGET 10,
        // PATT_TAB1 0x00f0_0000 per unit, EOF_NUM 255.
        ram.write(CTRL_SAR1, 15 << 14);
        ram.write(CTRL_SAR2, 15 << 14);
        ram.write(CTRL2, 10 << 12);
        ram.write(0x1c, 0x00f0_0000);
        ram.write(0x2c, 0x00f0_0000);
        ram.write(DMA_CONF, 0xff);
        Self { analog: AnalogInputs::new(crate::periph::CPU_HZ), now_cycles: 0, ram, raw_int: 0, patt_idx: [0; 2], meas: 0, eof_count: 0, acc: 0, fifo: [0; 16], fifo_head: 0, fifo_len: 0, digi_done: false, digi_overflow: false, etm_fires: [0; 2], etm_start_fires: [0; 2], dac_feed: [None; 2] }
    }
    fn ctrl(&self, unit: u32) -> u32 { self.ram.read(if unit == 0 { CTRL_SAR1 } else { CTRL_SAR2 }) }
    fn data_off(unit: u32) -> u32 { if unit == 0 { 0x40 } else { 0x44 } }
    fn patt_tab_off(unit: u32, idx: usize) -> u32 { (if unit == 0 { 0x1c } else { 0x2c }) + 4 * (idx / 4) as u32 }
    /// Next DIGI FIFO word (the queue APB_ADC_TRANS feeds; the bus drains it into
    /// the LP-AHB-GDMA IN channel on trigger 0 -- see `S31Bus::adc_dma_step`), or
    /// None when empty.
    /// Update the DAC loopback feed (per DAC pad, in volts; see `DacS31`).
    pub fn set_dac_feed(&mut self, feed: [Option<f32>; 2]) { self.dac_feed = feed; }
    pub fn digi_next(&mut self) -> Option<u32> {
        if self.fifo_len == 0 { return None; }
        let v = self.fifo[self.fifo_head];
        self.fifo_head = (self.fifo_head + 1) & 15;
        self.fifo_len -= 1;
        Some(v)
    }
    pub fn digi_fifo_len(&self) -> u32 { u32::from(self.fifo_len) }
    /// DMA_CONF.EOF_NUM [15:0]: conversions per DMA frame (see the shared
    /// model's `digi_eof_num`); the bus frames the FIFO stream by it.
    pub fn digi_eof_num(&self) -> u32 { self.ram.read(DMA_CONF) & 0xffff }
    pub fn digi_conv_done(&self) -> bool { self.digi_done }
    pub fn digi_overflow(&self) -> bool { self.digi_overflow }
    pub fn timer_on(&self) -> bool { self.ram.read(CTRL2) & (1 << 24) != 0 }
    fn fifo_clear(&mut self) { self.fifo_head = 0; self.fifo_len = 0; }
    fn step(&mut self, unit: u32) {
        let ctrl = self.ctrl(unit);
        let len = (((ctrl >> 14) & 0xf) + 1) as usize;
        let p = &mut self.patt_idx[unit as usize];
        if u32::from(*p) as usize >= len { *p = 0; }
        let idx = usize::from(*p);
        *p = ((idx + 1) % len) as u8;
        let tab = self.ram.read(Self::patt_tab_off(unit, idx));
        let item = (tab >> (18 - 6 * (idx & 3))) & 0x3f;
        let ch = (item >> 2) & 0xf;
        let raw = adc_pin(unit, ch).map_or(0, |pin| {
            // DAC loopback wire: ADC2_CH0/CH1 sample the DAC1/DAC2 latch
            // voltage unless the host drives the pad (the classic seam rule:
            // an explicit host source wins over an on-chip drive).
            let dac_volts = if unit == 1 && ch < 2 { self.dac_feed[ch as usize] } else { None };
            match dac_volts {
                Some(v) if !self.analog.has_input(pin) => self.analog.convert(pin, self.now_cycles, |_| volts_to_raw(v)),
                _ => self.analog.convert(pin, self.now_cycles, volts_to_raw),
            }
        }) & 0xfff;
        // TYPE2 S31 packing (adc_types.h:245-269): data[16:0], channel[20:17], unit bit21.
        let packed = (unit << 21) | (ch << 17) | raw;
        self.ram.write(Self::data_off(unit), packed);
        self.raw_int |= if unit == 0 { SAR1_DONE } else { SAR2_DONE };
        self.etm_fires[unit as usize] = self.etm_fires[unit as usize].saturating_add(1);
        if self.fifo_len < 16 {
            self.fifo[(self.fifo_head + self.fifo_len as usize) & 15] = packed;
            self.fifo_len += 1;
        } else { self.digi_overflow = true; }
        self.meas = self.meas.wrapping_add(1);
        self.eof_count = self.eof_count.wrapping_add(1);
        let eof_num = self.ram.read(DMA_CONF) & 0xffff;
        if eof_num != 0 && self.eof_count >= eof_num { self.eof_count = 0; self.digi_done = true; }
    }
    fn pass(&mut self, unit: u32) {
        let len = (((self.ctrl(unit) >> 14) & 0xf) + 1) as usize;
        for _ in 0..len { self.step(unit); }
    }
    /// Paced steps for TIMER_EN continuous mode; the caller gates on `timer_on`.
    /// Cycles are the SoC tick's CPU cycles (the shared model paces on APB ticks;
    /// the S31 tick has no separate APB domain, documented approximation).
    pub fn tick(&mut self, ticks: u64) {
        self.now_cycles = self.now_cycles.wrapping_add(ticks);
        if !self.timer_on() { return; }
        self.acc = self.acc.saturating_add(ticks);
        let interval = (((self.ram.read(CTRL2) >> 12) & 0xfff).max(1)) as u64;
        let mut n = 0u32;
        while self.acc >= interval && n < 64 {
            self.acc -= interval;
            n += 1;
            for unit in 0..2 {
                // Paced steps follow either documented DIGI programming style:
                // (a) HAL continuous-DMA mode: TRIGGER_MODE=SCAN(1) with
                // CONTINUE_MODE_EN left 0 (adc_ll.h:248-283); (b) the older
                // register-level style: CONTINUE_MODE_EN(25) up with
                // TRIGGER_MODE=0 (e.g. wasm bridge ADC test). Requiring SCAN
                // alone (e69c3203) silently stalled style (b).
                let c = self.ctrl(unit);
                if (c >> 2) & 3 == 1 || c & (1 << 25) != 0 { self.step(unit); }
            }
        }
        if self.acc >= interval { self.acc = 0; self.digi_overflow = true; }
    }
    pub fn irq(&self) -> bool { self.raw_int & self.ram.read(INT_ENA) != 0 }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            INT_RAW => self.raw_int,
            INT_ST => self.raw_int & self.ram.read(INT_ENA),
            INT_CLR => 0,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, value: u32) {
        match off {
            CTRL_SAR1 | CTRL_SAR2 => {
                let unit = if off == CTRL_SAR1 { 0 } else { 1 };
                let old = self.ram.read(off);
                // TRIGGER_STOP/TRIGGER_START/PATT_P_CLEAR are WT (adc_struct.h
                // ctrl0/1): they read back 0, so store them clear -- a stored
                // START bit would re-fire a pattern pass on every later HAL
                // read-modify-write of this register.
                self.ram.write(off, value & !(0x400_003));
                if value & !old & (1 << 22) != 0 {
                    self.patt_idx[unit as usize] = 0;
                    self.meas = 0;
                    self.eof_count = 0;
                    self.fifo_clear();
                    self.digi_done = false;
                    self.digi_overflow = false;
                }
                if value & 1 != 0 {
                    self.raw_int &= !(if unit == 0 { SAR1_DONE } else { SAR2_DONE });
                    self.digi_done = false;
                }
                if value & (1 << 1) != 0 { self.etm_start_fires[unit as usize] = self.etm_start_fires[unit as usize].saturating_add(1); self.pass(unit); }
            }
            DMA_CONF => {
                self.ram.write(off, value & !(1 << 16));
                if value & (1 << 16) != 0 { self.eof_count = 0; }
            }
            INT_CLR => { self.raw_int &= !value; }
            INT_RAW | INT_ST | 0x40 | 0x44 => {}
            _ => self.ram.write(off, value),
        }
    }
}

/// DR_REG_LP_DAC_BASE (reg_base.h) at 0x2081a000; dac_reg.h addresses the
/// same block as DR_REG_DAC_BASE (no such alias in reg_base.h this revision).
pub const DAC_BASE: u32 = 0x2081_a000;

const DAC_PAD_CFG: u32 = 0x00;
const DAC_PDMA_CFG: u32 = 0x08;
const DAC_PDMA_TIMER_CFG: u32 = 0x0c;
const DAC_DATA_OUTPUT_CFG: u32 = 0x10;
const DAC_SINTX_DATA: u32 = 0x1c;
const DAC_INT_RAW: u32 = 0x30;
const DAC_INT_ST: u32 = 0x34;
const DAC_INT_ENA: u32 = 0x38;
const DAC_INT_CLR: u32 = 0x3c;
const DAC_PDMA_EMPTY: u32 = 1 << 31;
/// ASSUMED (unsourced): PDMA FIFO depth in u16 samples (user-directed
/// best-effort 2026-12-16). No header at IDF master f4af9832 states a DAC
/// FIFO length (soc_caps.h FIFO caps are UART/LP-UART only, :513-514);
/// see docs/evidence/s31-dac-pdma-streaming/README.md.
const DAC_FIFO_DEPTH: usize = 16;

/// S31 LP DAC (dac_reg.h): PAD_CFG +0x0 (XPD_PADn bits 1/8, DIV_NUM [29:14]),
/// CALI_RESULT +0x4 (pad codes [11:0]/[23:12]), PDMA_CFG +0x8 (RESET_FIFO bit1
/// WT, TRANS bit2), DATA_OUTPUT_CFG +0x10 (PADn_DATA_SEL bits 0/1),
/// SINTX_DATA +0x1c (DC_1 [11:0], DC_2 [23:12] — the pad output codes in
/// sine-tone mode), PDMA_EMPTY INT_RAW bit31 at +0x30. At the pinned
/// revision there is no dac_ll bound output register for the S31
/// (dac_oneshot.c calls dac_ll_update_output_value, undefined for this chip
/// in esp_hal_ana_conv), so the model is the sourced register latch: writes
/// stick, WT bits read 0, `sintx_dc` exposes the latched codes.
///
/// DAC-to-SARADC loopback (model choice pinned by the s31-fixtures#2 lane):
/// the S31 DAC pads are GPIO4/GPIO5 (esp_hal_ana_conv esp32s31 dac_periph.c
/// `dac_channel_io_num[0] = 4, [1] = 5`; datasheet analog pin table) and the
/// SARADC pads are GPIO42..57 (adc_channel.h), so unlike the classic ESP32
/// (GPIO25/26 are DAC1/2 and ADC2 ch8/9) no pad is shared. Silicon's internal
/// route is PAD_CFG EN_ADC_MUX_PADn (dac_struct.h bits 2/9; post-pin
/// dac_ll_enable_adc_mux, "for internal testing only") whose ADC channel no
/// sourced header names — the TRM DAC chapter is still "[to be added later]"
/// (see BLOCKED below). The model therefore wires a powered (XPD_PADn),
/// SINTX-selected (DATA_OUTPUT_CFG bit clear) latch to ADC2_CH0/CH1 at
/// code*3.3/4095 V (`adc_feed_volts`, synced into the SARADC by the bus on
/// DAC writes; an explicit host source on the ADC pad wins, the classic seam
/// rule), so a guest raw readback reflects the latched code through the
/// SARADC's linear transfer. Re-pin the channel when a TRM DAC chapter
/// sources the mux. (Post-pin
/// IDF has since added an S31 dac_ll.h; PDMA streaming is implemented
/// below with ASSUMED depth/EMPTY semantics — see the PDMA paragraph.)
///
/// PDMA streaming implemented 2026-12-16 (user-directed best-effort;
/// evidence `docs/evidence/s31-dac-pdma-streaming/README.md`). Sourced
/// mechanics (IDF master f4af983252113df11271926ef5b845251592cf7d,
/// re-verified this lane): samples are unshifted u16 codes, 2 B/sample
/// (SOC_DAC_RESOLUTION 12 > 8, dac_continuous.c:503-522,584-592);
/// ALTER rotates one sample per pad alternately, SIMUL drives every
/// PDMA-selected pad with each sample (dac_types.h:64-74; dac_reg.h
/// ALTER comment :164-168, requires both DATA_SEL bits); data path is
/// LP-AHB-GDMA TX on trigger DAC0=1 (gdma_channel.h:35,66; generic/
/// dac_dma.c:114), started before `dac_ll_dma_enable_timer(true)`
/// (TIMER_EN+TRANS together, dac_dma.c:180-188, dac_ll.h:546-555;
/// completion is GDMA-side, dac_dma.c:133-136, never the DAC interrupt);
/// RESET_FIFO on enable/disable (dac_dma.c:170-178).
///
/// ASSUMED (unsourced): (1) FIFO depth — `DAC_FIFO_DEPTH` = 16 u16
/// samples, held in a byte-pairing queue fed by the bus's GDMA refill
/// (`S31Bus::dac_dma_step`, trigger 1); no header/driver at master
/// states a depth (soc_caps.h:513-514 UART/LP-UART only; dac_ll.h's
/// only FIFO helper is dac_ll_dma_reset_fifo :568-573). (2)
/// PDMA_EMPTY (INT_RAW bit31, dac_reg.h:400-406, description literally
/// "need_des"): modelled as a latched bit set by a timer pop that finds
/// the FIFO empty (underrun), cleared via INT_CLR (WTC), re-asserted by
/// the next underrun pop; outputs hold their last code while empty.
/// The GDMA refill itself is trigger-driven by FIFO space (the
/// watermark the hardware compares against is unknowable; space-based
/// refill is observationally equivalent for guests that only consume
/// the stream). (3) Timer pacing: one pop per TIMER_TARGET CPU cycles
/// (the dac_hs_clk domain is not modelled; cf. the SARADC tick note).
/// When a TRM DAC chapter publishes the depth/level, only (1)/(2)
/// change. The SINTX latch path above is unchanged when PDMA is off
/// or a pad selects SINTX.
///
/// Pre-implementation audit history (was BLOCKED, re-checked
/// 2026-12-13): the PDMA streaming engine was not implemented because
/// two of its four defining facts were unsourced, not for lack of a
/// GDMA mount (the LP-AHB-GDMA OUT channel on DAC0 trigger 1,
/// esp_hal_dma/esp32s31 gdma_channel.h:34-35,65-66 at both revs below,
/// is mounted in `bus.rs`). dac_reg.h (identical at both revs except
/// the DR_REG_DAC_BASE->DR_REG_LP_DAC_BASE rename) sources only
/// register names/bits: PDMA_CFG +0x8 (ALTER bit0 :164-172, RESET_FIFO
/// bit1 WT :173-180, TRANS bit2 :181-188), PDMA_TIMER_CFG +0xc
/// (TIMER_EN bit0 :194-201, TIMER_TARGET [24:1] default 2 :202-208),
/// DATA_OUTPUT_CFG +0x10 (PADn_DATA_SEL PDMA-vs-SINTX :214-229),
/// PDMA_EMPTY INT_RAW bit31 (:400-406, comment literally "need_des").
///
/// Sourced post-pin (IDF release/v6.1 f055aa2808c74600d73215977dc53365f2b4010d
/// and master 2ef4b3a9efb42740056f535aa2ff3312f8434c38, 2026-12-09; dac_ll.h,
/// generic/dac_dma.c, CMakeLists.txt and dac_continuous.c verified
/// byte-identical between the two revs; absent at pin v6.1
/// fff9895c82d744c7237be8847347bdd1b07c6643 — pin tree 26174 paths/101 dac
/// paths with S31 dac_reg.h+dac_struct.h only, 0 SOC_DAC in soc_caps, no
/// S31 dac_dma.c in CMakeLists; master tree 28511 paths/109 dac paths):
/// (a) sample format at driver/DMA-buffer level — SOC_DAC_SUPPORTED 1,
/// SOC_DAC_HS_RESOLUTION 10, SOC_DAC_RESOLUTION 12 (soc_caps.h:28,170-171),
/// both >8 so dac_priv_chan_cfg_get_bitwidth (dac_priv_common.h:100-106)
/// selects uint16 codes, 2 bytes/sample, stored unshifted
/// (dac_continuous.c:512-528,584-590; SOC_DAC_DMA_16BIT_ALIGN undefined for
/// S31 — only esp32's soc_caps.h defines it — so no left-shift-8 packing;
/// the FIFO's own pop width is still nowhere stated); (b) ALTER rotation
/// unit = one sample (dac_types.h:64-74 ALTER: A B C.. -> pad0 A C E / pad1
/// B D F; dac_ll_dma_enable_alternate_mode, dac_ll.h:558-565); (c) timer
/// domain/cadence — output rate = dac_hs_clk / max(TARGET,1)
/// (dac_ll_dma_set_timer_target, dac_ll.h:528-539), dac_hs_clk =
/// RTC_FAST|XTAL (LP_PERI_CLKRST lp_dac_clk_sel) / (lp_dac_div_num+1)
/// (dac_ll.h:59-97), TIMER_EN=0 -> no data output (dac_reg.h:194-196);
/// dac_ll_dma_enable_timer sets PDMA_TIMER_EN+PDMA_TRANS together (:546-555).
///
/// Still unsourced after exhaustive search:
/// (d) FIFO depth — no SOC_DAC FIFO-length cap in soc_caps (master caps
/// define UART/I2S FIFO lengths, no DAC one), no depth field in
/// dac_reg.h/dac_struct.h, dac_ll.h exposes only dac_ll_dma_reset_fifo;
/// (e) PDMA_EMPTY level/watermark — no helper in dac_ll.h and
/// generic/dac_dma.c never touches the DAC interrupt block (completion is
/// GDMA on_trans_done/on_trans_total_eof, generic/dac_dma.c:133-136).
/// TRM: ESP32-S31 TRM pre-release v0.2 (2026-11-18, 1332pp) lists ch.58 DAC
/// "[to be added later]" at 90% with no DAC register chapter (25 "DAC"
/// hits in 150712 extracted lines, none DAC-register content; base map
/// 0x2081_A000 only); datasheet v0.6 §4.2.3.4 (p81) gives three feature
/// bullets and no FIFO/EMPTY; esp-technical-reference-manual-latex
/// ESP32-S31 (96 entries) has no DAC folder. esp-periph has no DAC/PDMA
/// model to reuse. Generating FIFO words now would invent (d) and (e), so
/// TRANS stays accepted-but-inert and PDMA_EMPTY never raises, until a TRM
/// DAC chapter or an ll helper sources the depth and the EMPTY level.
///
/// Rechecked 2026-12-14, still blocked, no new source: the S31 TRM fetched
/// again from documentation.espressif.com is bit-identical to the audit
/// above (Pre-release v0.2, 2026-11-18, 1332pp, sha256
/// 87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9), so
/// ch.58 is still "[to be added later]" at 90% (Release Status, p4) with no
/// DAC chapter body; `PDMA_EMPTY` and `DAC.*FIFO` score 0 hits, and the 22
/// word-`DAC` hits are the base map (0x2081_A000, p322) and the unrelated
/// I2S PDM/DAC output mode. IDF master is likewise unchanged
/// (2ef4b3a9efb42740056f535aa2ff3312f8434c38, the rev above):
/// esp_hal_ana_conv/esp32s31/include/hal/dac_ll.h (579 lines) still exposes
/// only dac_ll_dma_reset_fifo for the FIFO (its last helper, :567-573), no
/// depth/empty helper; soc_caps.h FIFO lengths are UART/LP-UART only
/// (:512-513); dac_reg.h PDMA_EMPTY is still "need_des" (:396-406).
///
/// Rechecked 2026-12-15, still blocked, no new source (fresh sparse
/// fetches this date): IDF release/v6.1 `f055aa2808c74600d73215977dc53365f2b4010d`
/// (2026-12-09) and master `5b795ce66ff460733a2b44a0c0dae1172a8222a3`
/// (2026-12-14, superseding the 12-14 master rev above) — dac_ll.h (579
/// lines) and dac_reg.h are byte-identical between the two revs; soc_caps.h
/// differs between them (EMAC-retention/cache/RISCV_TRACE caps) but its DAC
/// caps are untouched (`SOC_DAC_SUPPORTED 1` :28, `SOC_DAC_CHAN_NUM 2` /
/// `SOC_DAC_HS_RESOLUTION 10` / `SOC_DAC_RESOLUTION 12` :175-177 in v6.1) and
/// the only FIFO-length caps remain UART/LP-UART (v6.1 :506-507);
/// dac_struct.h:321-333 still types `pdma_empty_int_raw` R/WTC/SS with the
/// description literally "need_des" — the access type is sourced, the
/// trigger condition (empty vs watermark, level vs latched) is not. The
/// S31 TRM was re-fetched from documentation.espressif.com on 2026-12-15
/// and is bit-identical to the audits above (sha256
/// 87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9):
/// ch.58 DAC still "[to be added later]", `PDMA_EMPTY` 0 hits in the
/// extracted text, the only LP-DAC mention is the base-map row
/// 0x2081_A000. The sibling sbc-emu S31 implementation (HEAD 932065b) has
/// no DAC model to cite-diff either: its `analog.rs` is the analog-I2C
/// master (0x2010_F800), and `2081a000`/`LP_DAC` score 0 hits across its
/// esp32s31 sources. Depth and EMPTY semantics remain unsourced, so the
/// sourced-format-only slice is not implemented either: accepting GDMA
/// bytes into an unbounded staging queue would fabricate the FIFO-full
/// backpressure/completion timing, and pacing pops needs the dac_hs_clk
/// domain this tick does not model. TRANS stays accepted-but-inert.
///
/// Rechecked again 2026-12-15 (later lane, after the paragraph above),
/// still blocked, no new source — full source table in
/// `docs/evidence/s31-dac-pdma-2026-12-15/README.md`: IDF master is
/// still 5b795ce6 (2026-12-14) and release/v6.1 still f055aa28; the
/// newer tags v6.1.1/v6.2-beta1/v6.3-dev/v6.0.3 and the CN TRM are
/// likewise unsourced (`dac_reg.h` byte-identical to master, `need_des`
/// intact, no SOC_DAC FIFO cap), esp-chip-errata has no DAC entry,
/// QEMU/esp-emulator/Zephyr/esp-pac/upstream sbc-emu have no S31 DAC
/// PDMA model, and the ROM ELF exposes only PHY dac_* routines.
/// Depth and EMPTY semantics remain the two blocking facts.
/// (Superseded 2026-12-16: implemented user-directed with the ASSUMED
/// depth/EMPTY semantics at the head of this doc; see
/// docs/evidence/s31-dac-pdma-streaming/README.md.)
pub struct DacS31 {
    ram: RegRam,
    raw_int: u32,
    fifo: [u16; DAC_FIFO_DEPTH],
    fifo_head: usize,
    fifo_len: usize,
    /// Low byte held for an odd trailing GDMA byte (samples are u16 LE).
    pending_byte: Option<u8>,
    /// Last code popped to each pad by the PDMA path (None until a pop
    /// routes a sample there).
    pdma_out: [Option<u32>; 2],
    /// Next pad for ALTER rotation.
    alter_pad: usize,
    acc: u64,
}
impl Default for DacS31 {
    fn default() -> Self { Self::new() }
}
impl DacS31 {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0x3fc, 2_426_393); // DAC_DATE default (dac_reg.h)
        ram.write(DAC_PDMA_TIMER_CFG, 2 << 1); // TIMER_TARGET default 2 (dac_reg.h:202-208)
        Self { ram, raw_int: 0, fifo: [0; DAC_FIFO_DEPTH], fifo_head: 0, fifo_len: 0, pending_byte: None, pdma_out: [None; 2], alter_pad: 0, acc: 0 }
    }
    /// Samples currently queued in the PDMA FIFO.
    pub fn fifo_len(&self) -> usize { self.fifo_len }
    /// GDMA bytes the FIFO can still accept (paired into u16 samples; a
    /// held low byte completes with the next byte).
    pub fn byte_capacity(&self) -> usize {
        let free = DAC_FIFO_DEPTH - self.fifo_len;
        if free == 0 { 0 } else if self.pending_byte.is_some() { 2 * free - 1 } else { 2 * free }
    }
    /// Queue GDMA bytes as u16 LE samples (masked to 12 bits at pop).
    /// Returns the bytes consumed; stops when the FIFO is full with a
    /// sample boundary reached (a trailing odd byte is held).
    pub fn push_bytes(&mut self, bytes: &[u8]) -> usize {
        let mut n = 0;
        for &b in bytes {
            if self.fifo_len >= DAC_FIFO_DEPTH { break; }
            match self.pending_byte.take() {
                Some(lo) => {
                    let tail = (self.fifo_head + self.fifo_len) % DAC_FIFO_DEPTH;
                    self.fifo[tail] = u16::from(lo) | u16::from(b) << 8;
                    self.fifo_len += 1;
                }
                None => self.pending_byte = Some(b),
            }
            n += 1;
        }
        n
    }
    /// PDMA timer running: TIMER_EN and TRANS together (the pair
    /// `dac_ll_dma_enable_timer` sets, dac_ll.h:546-555).
    pub fn timer_running(&self) -> bool {
        self.ram.read(DAC_PDMA_TIMER_CFG) & 1 != 0 && self.ram.read(DAC_PDMA_CFG) & (1 << 2) != 0
    }
    fn pop_one(&mut self) {
        if self.fifo_len == 0 {
            // ASSUMED (unsourced) PDMA_EMPTY semantics: latched on a pop
            // from the empty FIFO (see struct doc).
            self.raw_int |= DAC_PDMA_EMPTY;
            return;
        }
        let code = u32::from(self.fifo[self.fifo_head]) & 0xfff;
        self.fifo_head = (self.fifo_head + 1) % DAC_FIFO_DEPTH;
        self.fifo_len -= 1;
        let sel = self.ram.read(DAC_DATA_OUTPUT_CFG);
        let alter = self.ram.read(DAC_PDMA_CFG) & 1 != 0;
        let both = sel & 0b11 == 0b11;
        if alter && both {
            self.pdma_out[self.alter_pad] = Some(code);
            self.alter_pad ^= 1;
        } else {
            for (pad, out) in self.pdma_out.iter_mut().enumerate() {
                if sel >> pad & 1 != 0 { *out = Some(code); }
            }
        }
    }
    /// Paced PDMA pops: one sample per TIMER_TARGET cycles (CPU cycles
    /// stand in for the dac_hs_clk domain; see struct doc), capped per
    /// call like the SARADC tick.
    pub fn tick(&mut self, cycles: u64) {
        if !self.timer_running() { return; }
        self.acc = self.acc.saturating_add(cycles);
        let interval = (((self.ram.read(DAC_PDMA_TIMER_CFG) >> 1) & 0xff_ffff).max(1)) as u64;
        let mut n = 0u32;
        while self.acc >= interval && n < 64 {
            self.acc -= interval;
            n += 1;
            self.pop_one();
        }
        if self.acc >= interval { self.acc = 0; }
    }
    /// Voltages the powered pads present to the SARADC loopback wire,
    /// per DAC pad: `Some(code * 3.3 / 4095)` while XPD_PADn (PAD_CFG
    /// bits 1/8) is set and the pad's source is driven — the SINTX latch
    /// (PADn_DATA_SEL clear) or the last PDMA pop routed there
    /// (PADn_DATA_SEL set) — else `None`.
    pub fn adc_feed_volts(&self) -> [Option<f32>; 2] {
        let pad_cfg = self.ram.read(DAC_PAD_CFG);
        let sel = self.ram.read(DAC_DATA_OUTPUT_CFG);
        let (dc1, dc2) = self.sintx_dc();
        let feed = |pad: u32, code: u32| -> Option<f32> {
            if pad_cfg >> (1 + 7 * pad) & 1 == 0 { return None; }
            if sel >> pad & 1 != 0 {
                self.pdma_out[pad as usize].map(|c| c as f32 * 3.3 / 4095.0)
            } else {
                Some(code as f32 * 3.3 / 4095.0)
            }
        };
        [feed(0, dc1), feed(1, dc2)]
    }
    /// Latched DC_1/DC_2 output codes (SINTX_DATA fields, 12-bit each).
    pub fn sintx_dc(&self) -> (u32, u32) {
        let v = self.ram.read(DAC_SINTX_DATA);
        (v & 0xfff, (v >> 12) & 0xfff)
    }
    pub fn irq(&self) -> bool { self.raw_int & self.ram.read(DAC_INT_ENA) != 0 }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            DAC_INT_RAW => self.raw_int,
            DAC_INT_ST => self.raw_int & self.ram.read(DAC_INT_ENA),
            DAC_INT_CLR => 0,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, value: u32) {
        match off {
            DAC_PDMA_CFG => {
                // RESET_FIFO bit1 is WT (dac_reg.h:173-180): clear the
                // queue (and a held pairing byte / ALTER phase), read 0.
                if value & (1 << 1) != 0 {
                    self.fifo_head = 0;
                    self.fifo_len = 0;
                    self.pending_byte = None;
                    self.alter_pad = 0;
                }
                self.ram.write(off, value & !(1 << 1));
            }
            DAC_INT_CLR => { self.raw_int &= !value; }
            DAC_INT_RAW | DAC_INT_ST => {}
            _ => self.ram.write(off, value),
        }
    }
}

/// DR_REG_TOUCH_SENS_BASE and DR_REG_TOUCH_AON_BASE (reg_base.h).
pub const TOUCH_SENS_BASE: u32 = 0x2081_6000;
pub const TOUCH_AON_BASE: u32 = 0x2070_5000;

const TOUCH_INT_RAW: u32 = 0x00;
const TOUCH_INT_ST: u32 = 0x04;
const TOUCH_INT_ENA: u32 = 0x08;
const TOUCH_INT_CLR: u32 = 0x0c;
const TOUCH_CHN_STATUS: u32 = 0x10;
const AON_MUX0: u32 = 0x40;
const AON_MUX1: u32 = 0x44;
const TOUCH_SCAN_DONE: u32 = 1 << 0;
const TOUCH_DONE: u32 = 1 << 1;
const TOUCH_ACTIVE: u32 = 1 << 2;
const TOUCH_INACTIVE: u32 = 1 << 3;

/// S31 touch sense (touch_reg.h + touch_aon_reg.h): control lives in TOUCH_AON
/// (MUX0 +0x40: FSM_EN bit29 default 1, START_FORCE bit31; MUX1 +0x44:
/// TOUCH_START [14:0] pad mask; SCAN_CTRL1 +0x4, thresholds +0x48.. all plain
/// storage), results in TOUCH_SENS STATUS_0..14 (PADn_DATA [15:0] at +0x14+4n)
/// and CHN_STATUS +0x10 (PAD_ACTIVE [14:0], MEAS_DONE bit15, SCAN_CURR [19:16]).
/// A START_FORCE write runs one measurement synchronously.
/// Counts are inferred, exactly as on the classic chip (esp32/src/adc.rs
/// measure_touch): untouched 1000, touched 300 — a model choice, not silicon
/// calibration. Host seam mirrors classic `set_touch_input` by pad index
/// (0..15 here). PAD_ACTIVE reports pads with a non-zero TOUCH_START bit; an
/// all-zero TOUCH_START measures all 15 pads (documented model choice: the FSM
/// scan map in SCAN_CTRL1 is storage only). INT_RAW bits SCAN_DONE/DONE set on
/// every measurement, ACTIVE when any measured pad is touched else INACTIVE.
pub struct TouchS31 {
    aon: RegRam,
    sens: RegRam,
    raw_int: u32,
    touched: [bool; 15],
}
impl Default for TouchS31 {
    fn default() -> Self { Self::new() }
}
impl TouchS31 {
    pub fn new() -> Self {
        let mut aon = RegRam::new();
        aon.write(AON_MUX0, 1 << 29); // TOUCH_FSM_EN default 1 (touch_aon_reg.h:650)
        let mut sens = RegRam::new();
        sens.write(TOUCH_CHN_STATUS, 15 << 16); // SCAN_CURR default 15 (touch_reg.h CHN_STATUS)
        Self { aon, sens, raw_int: 0, touched: [false; 15] }
    }
    /// Host touch seam by pad index 0..15 (bool = accepted), mirroring the
    /// classic chip's `set_touch_input` shape.
    pub fn set_touch_input(&mut self, pad: u8, touched: bool) -> bool {
        let Some(slot) = self.touched.get_mut(usize::from(pad)) else { return false; };
        *slot = touched;
        true
    }
    fn measure(&mut self) {
        let mask = self.aon.read(AON_MUX1) & 0x7fff;
        let mask = if mask == 0 { 0x7fff } else { mask };
        let mut any_touched = false;
        for pad in 0..15usize {
            if mask & (1 << pad) == 0 { continue; }
            let count = if self.touched[pad] { 300 } else { 1000 };
            any_touched |= self.touched[pad];
            let off = 0x14 + 4 * pad as u32;
            let old = self.sens.read(off);
            self.sens.write(off, (old & !0xffff) | count);
        }
        self.sens.write(TOUCH_CHN_STATUS, mask | (1 << 15));
        self.raw_int |= TOUCH_SCAN_DONE | TOUCH_DONE;
        if any_touched {
            self.raw_int |= TOUCH_ACTIVE;
            self.raw_int &= !TOUCH_INACTIVE;
        } else {
            self.raw_int |= TOUCH_INACTIVE;
            self.raw_int &= !TOUCH_ACTIVE;
        }
    }
    pub fn irq(&self) -> bool { self.raw_int & self.sens.read(TOUCH_INT_ENA) != 0 }
    pub fn read_aon(&mut self, off: u32) -> u32 { self.aon.read(off) }
    pub fn write_aon(&mut self, off: u32, value: u32) {
        self.aon.write(off, value);
        if off == AON_MUX0 && value & (1 << 31) != 0 { self.measure(); }
    }
    pub fn read_sens(&mut self, off: u32) -> u32 {
        match off {
            TOUCH_INT_RAW => self.raw_int,
            TOUCH_INT_ST => self.raw_int & self.sens.read(TOUCH_INT_ENA),
            TOUCH_INT_CLR => 0,
            _ => self.sens.read(off),
        }
    }
    pub fn write_sens(&mut self, off: u32, value: u32) {
        match off {
            TOUCH_INT_CLR => { self.raw_int &= !value; }
            TOUCH_INT_RAW | TOUCH_INT_ST | TOUCH_CHN_STATUS => {}
            _ => {
                // STATUS_0..14 are read-only results; other offsets latch.
                if !(0x14..0x50).contains(&off) { self.sens.write(off, value); }
            }
        }
    }
}

/// DR_REG_TSENS_BASE (reg_base.h).
pub const TSENS_BASE: u32 = 0x2081_8000;

const TSENS_CTRL: u32 = 0x00;
const TSENS_INT_RAW: u32 = 0x08;
const TSENS_INT_ST: u32 = 0x0c;
const TSENS_INT_ENA: u32 = 0x10;
const TSENS_INT_CLR: u32 = 0x14;
const TSENS_WAKEUP_CTRL: u32 = 0x24;

/// S31 temperature sensor (tsens_reg.h): CTRL +0x0 mirrors the classic chip's
/// TSENS shape — TSENS_OUT [7:0] RO, TSENS_READY bit8 RO, POWER_UP bit22,
/// POWER_UP_FORCE bit23, CLK_DIV [21:14] (default 6), INT_EN bit12 (default 1),
/// IN_INV bit13 inverts the output. INT_RAW/ST/ENA/CLR bit0 wake block at
/// +0x8..0x14; WAKEUP_CTRL +0x24 thresholds with RO OVER_UPPER bit29 computed
/// against TH_HIGH [21:14]. Host seam mirrors classic
/// `set_temperature_celsius` exactly (non-finite refused, clamp -40..125 C).
/// Transfer: the IDF esp_driver_tsens encoding inverted at attribute offset 0 —
/// raw8 = round((T + 20.52) / 0.4386) clamped 0..255 (guest: degree =
/// 0.4386*raw - 27.88*offset - 20.52, sar_periph_ctrl_common.c:97-100). Every
/// TSENS LL header in IDF v5.5.4 (esp32s2/s3, esp32c2/c3/c5/c6/c61, esp32h2,
/// esp32p4) carries the identical factor triple 0.4386/27.88/20.52
/// (hal/<chip>/temperature_sensor_ll.h:30-32 class), and P4's LP-domain sensor
/// uses the same attribute table (soc/esp32p4/temperature_sensor_periph.c);
/// S31 postdates IDF v5.5.4 (no esp32s31 soc/hal in that tree), so this assumes
/// S31's driver is the same esp_driver_tsens class — re-verify against S31 IDF
/// headers when available. READY asserts when POWER_UP is set and a seam value
/// exists; a POWER_UP rising edge with INT_EN set raises the wake INT_RAW bit.
pub struct TsensS31 {
    ram: RegRam,
    raw_int: u32,
    temperature_celsius: Option<f32>,
}
impl Default for TsensS31 {
    fn default() -> Self { Self::new() }
}
impl TsensS31 {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(TSENS_CTRL, (6 << 14) | (1 << 12) | (1 << 10)); // CLK_DIV, INT_EN, WAKEUP_MASK defaults
        ram.write(TSENS_WAKEUP_CTRL, 255 << 14); // WAKEUP_TH_HIGH default
        ram.write(0x28, 20); // TSENS_SAMPLE_RATE default
        Self { ram, raw_int: 0, temperature_celsius: None }
    }
    /// Host temperature input in °C, mirroring classic `set_temperature_celsius`.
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
    pub fn irq(&self) -> bool { self.raw_int & self.ram.read(TSENS_INT_ENA) != 0 }
    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            TSENS_INT_RAW => self.raw_int,
            TSENS_INT_ST => self.raw_int & self.ram.read(TSENS_INT_ENA),
            TSENS_INT_CLR => 0,
            TSENS_CTRL => {
                let stored = self.ram.read(off);
                let ready = stored & (1 << 22) != 0 && self.temperature_celsius.is_some();
                let mut out = self.temp_raw().unwrap_or(0);
                if stored & (1 << 13) != 0 { out ^= 0xff; }
                (stored & !0x1ff) | out | u32::from(ready) << 8
            }
            TSENS_WAKEUP_CTRL => {
                let stored = self.ram.read(off);
                let over = self.temp_raw().is_some_and(|raw| raw > ((stored >> 14) & 0xff));
                (stored & !(1 << 29)) | u32::from(over) << 29
            }
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, value: u32) {
        match off {
            TSENS_CTRL => {
                let rising = value & !self.ram.read(off) & (1 << 22) != 0;
                self.ram.write(off, value & !0x1ff);
                if rising && value & (1 << 12) != 0 && self.temperature_celsius.is_some() {
                    self.raw_int |= 1;
                }
            }
            TSENS_INT_CLR => { self.raw_int &= !value; }
            TSENS_INT_RAW | TSENS_INT_ST => {}
            _ => self.ram.write(off, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_periph::AnalogSource;

    /// HAL one-shot programming for ADC1 ch0 (GPIO42): pattern item0 = ch<<2 at
    /// [23:18], PATT_LEN 0, TRIGGER_MODE SW(2), then START (adc_ll_s31.h:543-599).
    fn oneshot(a: &mut SarAdcS31, unit: u32, ch: u32) {
        let (ctrl, tab1) = if unit == 0 { (CTRL_SAR1, 0x1c) } else { (CTRL_SAR2, 0x2c) };
        a.write(tab1, ((ch & 0xf) << 2) << 18);
        let programmed = a.read(ctrl) & !((0xf << 14) | (3 << 2) | (1 << 23)) | (1 << 23) | (2 << 2);
        a.write(ctrl, programmed);
        let start = a.read(ctrl) | (1 << 1);
        a.write(ctrl, start);
    }

    #[test]
    fn oneshot_done_and_raw_monotonic_in_voltage() {
        let mut a = SarAdcS31::new();
        let mut prev = 0u32;
        for volts in [0.25f32, 1.0, 2.0, 3.1] {
            a.analog.set(42, AnalogSource::Const(volts)); // ADC1 ch0
            a.write(INT_CLR, SAR1_DONE);
            oneshot(&mut a, 0, 0);
            assert_ne!(a.read(INT_RAW) & SAR1_DONE, 0, "SAR1_DONE at {volts} V");
            let raw = a.read(0x40) & 0x1_ffff;
            assert!(raw > prev, "raw monotonic: {raw} > {prev} at {volts} V");
            assert_eq!(a.read(0x40) >> 17, 0, "channel field 0");
            prev = raw;
        }
        a.analog.set(42, AnalogSource::Const(0.0));
        oneshot(&mut a, 0, 0);
        assert_eq!(a.read(0x40) & 0x1_ffff, 0);
    }

    #[test]
    fn oneshot_unit2_maps_gpio50_and_irq_gates_on_ena() {
        let mut a = SarAdcS31::new();
        a.analog.set(50, AnalogSource::Const(1.65)); // ADC2 ch0
        a.write(INT_ENA, SAR2_DONE);
        assert!(!a.irq());
        oneshot(&mut a, 1, 0);
        assert_ne!(a.read(INT_RAW) & SAR2_DONE, 0);
        assert_eq!(a.read(INT_ST) & SAR2_DONE, SAR2_DONE);
        assert!(a.irq());
        a.write(INT_CLR, SAR2_DONE);
        assert_eq!(a.read(INT_RAW), 0);
        assert!(!a.irq());
        let raw = a.read(0x44) & 0x1_ffff;
        assert!(raw > 1800 && raw < 2300, "1.65 V mid-scale, got {raw}");
    }

    #[test]
    fn digi_pattern_pass_fifo_and_eof() {
        let mut a = SarAdcS31::new();
        a.analog.set(42, AnalogSource::Const(3.3));
        a.analog.set(43, AnalogSource::Const(0.0));
        a.write(0x1c, 1u32 << 14); // item0 ch0 at [23:18], item1 ch1 at [17:12]
        a.write(CTRL_SAR1, (1 << 14) | (1 << 25)); // PATT_LEN 1 -> 2 items, CONTINUE on
        a.write(DMA_CONF, (1 << 31) | 2);
        a.write(CTRL_SAR1, (1 << 14) | (1 << 25) | (1 << 1));
        assert_eq!(a.read(0x40) & 0x1_ffff, 0, "last item ch1 at 0 V");
        assert_eq!(a.read(0x40) >> 17, 1, "channel field carries item1 channel");
        assert!(a.digi_conv_done(), "EOF_NUM=2 reached");
        assert_eq!(a.digi_next(), Some(0xfff));
        assert_eq!(a.digi_next(), Some(1 << 17));
        assert_eq!(a.digi_next(), None);
        // garbage pattern values never panic: unmapped channel reads 0
        a.write(0x1c, 0xffff_ffff);
        a.write(CTRL_SAR1, (15 << 14) | (1 << 1));
        assert_eq!(a.digi_fifo_len(), 16);
        a.write(CTRL_SAR1, (15 << 14) | (1 << 1)); // 17th word onwards drop
        assert!(a.digi_overflow());
    }

    #[test]
    fn bus_mmio_oneshot() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        bus.adc.analog.set(42, AnalogSource::Const(1.65));
        bus.write32(ADC_BASE + 0x1c, 0).unwrap();
        bus.write32(ADC_BASE, (1 << 23) | (2 << 2) | (1 << 1)).unwrap();
        assert_ne!(bus.read32(ADC_BASE + 0x68).unwrap() & SAR1_DONE, 0, "INT_RAW SAR1_DONE via bus");
        let raw = bus.read32(ADC_BASE + 0x40).unwrap() & 0x1_ffff;
        assert!(raw > 1800 && raw < 2300, "bus raw mid-scale, got {raw}");
    }

    /// LP-AHB-GDMA trigger 0 (SOC_GDMA_TRIG_PERIPH_ADC0, esp_hal_dma esp32s31
    /// gdma_channel.h:34) drains DIGI pattern words in order: the full descriptor
    /// closes IN_DONE, the SUC_EOF one adds IN_SUC_EOF (source 164), and an empty
    /// FIFO arm does nothing -- mirroring the C6 `adc_dma_step` test, adapted to the
    /// S31 LP bus (trigger 0, not 8) and its two-descriptor chain in SRAM.
    #[test]
    fn lp_gdma_trigger0_drains_digi_words_in_order_and_eofs() {
        use emu_core::Bus;
        let lp = crate::bus::LP_DMA;
        let (desc, buf) = (crate::bus::SRAM_BASE + 0x100, crate::bus::SRAM_BASE + 0x200);
        fn arm(bus: &mut crate::bus::S31Bus, desc: u32, buf: u32) {
            use emu_core::Bus;
            let lp = crate::bus::LP_DMA;
            bus.write32(desc, (1 << 31) | 8).unwrap();
            bus.write32(desc + 4, buf).unwrap();
            bus.write32(desc + 8, desc + 12).unwrap();
            bus.write32(desc + 12, (1 << 31) | (1 << 30) | 8).unwrap();
            bus.write32(desc + 16, buf + 8).unwrap();
            bus.write32(desc + 20, 0).unwrap();
            bus.write32(lp + 0x08, 0b11).unwrap(); // IN_INT_ENA_CH0: DONE|SUC_EOF (lp_ahb_dma_reg.h:138)
            bus.write32(lp + 0x104, 1 << 12).unwrap(); // IN_CONF1_CH0 CHECK_OWNER (:1055)
            bus.write32(lp + 0x138, 0).unwrap(); // IN_PERI_SEL_CH0: ADC0 trigger 0 (:1335)
            bus.write32(lp + 0x114, desc).unwrap(); // IN_LINK_ADDR_CH0 (:1206)
            bus.write32(lp + 0x110, 1 << 2).unwrap(); // IN_LINK_CH0 START (:1155)
        }
        // Empty FIFO: the armed channel survives and nothing is stored.
        let mut idle = crate::bus::S31Bus::new();
        arm(&mut idle, desc, buf);
        idle.write32(ADC_BASE, 0).unwrap();
        assert_eq!(idle.read32(buf).unwrap(), 0, "no words, no stores");
        assert_eq!(idle.lp_dma.gdma.inp[0].int_raw, 0);
        assert!(idle.lp_dma.gdma.inp[0].running, "the armed channel survives an empty service");

        let mut bus = crate::bus::S31Bus::new();
        bus.adc.analog.set(42, AnalogSource::Const(3.3)); // ADC1 ch0
        bus.adc.analog.set(43, AnalogSource::Const(0.0)); // ADC1 ch1
        bus.write32(ADC_BASE + 0x1c, 1u32 << 14).unwrap(); // item0 ch0, item1 ch1
        bus.write32(ADC_BASE, (1 << 14) | (1 << 25)).unwrap(); // PATT_LEN 1, CONTINUE, no pass yet
        arm(&mut bus, desc, buf);
        // Each START pass queues [0xfff, 1<<17] synchronously and the ADC write drains it.
        bus.write32(ADC_BASE, (1 << 14) | (1 << 25) | (1 << 1)).unwrap();
        assert_eq!(bus.read32(buf).unwrap(), 0xfff, "word0 ch0 full scale");
        assert_eq!(bus.read32(buf + 4).unwrap(), 1 << 17, "word1 ch1 zero");
        assert_eq!(bus.lp_dma.gdma.inp[0].int_raw & 0b01, 0b01, "IN_DONE on the full descriptor");
        assert!(bus.lp_dma.gdma.inp[0].running, "second descriptor still armed");
        bus.write32(ADC_BASE, (1 << 14) | (1 << 25) | (1 << 1)).unwrap();
        let want = [0xfff, 1 << 17, 0xfff, 1 << 17];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(bus.read32(buf + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
        }
        let c = &bus.lp_dma.gdma.inp[0];
        assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE on both descriptors, IN_SUC_EOF on the last");
        assert_eq!(c.eof_desc, desc + 12);
        assert!(!c.running, "the chain ends at the null link");
        assert_eq!(bus.adc.digi_fifo_len(), 0, "the FIFO drained");
        let irq = bus.peripheral_irqs().sources();
        assert!(irq.contains(&(crate::interrupts::LP_DMA_IN_SOURCE, true)), "LP-AHB-PDMA IN0 source routed");
        assert_eq!(lp, 0x2081_9000);
    }

    #[test]
    fn dac_output_register_latches_and_reads_back() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        // SINTX_DATA +0x1c (dac_reg.h:304): DC_1 [11:0], DC_2 [23:12].
        bus.write32(DAC_BASE + 0x1c, 0x800 | (0x123 << 12)).unwrap();
        assert_eq!(bus.read32(DAC_BASE + 0x1c).unwrap(), 0x800 | (0x123 << 12));
        assert_eq!(bus.dac.sintx_dc(), (0x800, 0x123));
        // PAD_CFG XPD bits + DATA_OUTPUT_CFG selects latch too.
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8) | (1 << 14)).unwrap();
        assert_eq!(bus.read32(DAC_BASE).unwrap(), (1 << 1) | (1 << 8) | (1 << 14));
        bus.write32(DAC_BASE + 0x10, 0b11).unwrap();
        assert_eq!(bus.read32(DAC_BASE + 0x10).unwrap(), 0b11);
        // PDMA_CFG RESET_FIFO is write-only: accepted, reads back clear.
        bus.write32(DAC_BASE + 0x08, (1 << 1) | (1 << 2)).unwrap();
        assert_eq!(bus.read32(DAC_BASE + 0x08).unwrap(), 1 << 2);
        assert!(!bus.dac.irq(), "TRANS without TIMER_EN/INT_ENA raises nothing (see DacS31)");
    }

    /// The DAC loopback wire (model choice, `DacS31` doc): the fixture's
    /// latch shape (XPD pads on, SINTX selected, DC_1=0x800/DC_2=0x123)
    /// reads back through ADC2 oneshot as the latched codes, a host source
    /// on the ADC pad wins, and unpowering a pad (or selecting its PDMA
    /// path) disconnects its feed.
    #[test]
    fn dac_sintx_latch_feeds_adc2_oneshot() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap(); // XPD_PAD0 | XPD_PAD1
        bus.write32(DAC_BASE + 0x10, 0).unwrap(); // DATA_OUTPUT_CFG: SINTX
        bus.write32(DAC_BASE + 0x1c, 0x800 | (0x123 << 12)).unwrap();
        assert_eq!(bus.dac.adc_feed_volts(), [Some(0x800 as f32 * 3.3 / 4095.0), Some(0x123 as f32 * 3.3 / 4095.0)]);
        oneshot(&mut bus.adc, 1, 0);
        assert_eq!(bus.adc.read(0x44) & 0x1_ffff, 0x800, "ADC2_CH0 reflects DC_1");
        oneshot(&mut bus.adc, 1, 1);
        assert_eq!(bus.adc.read(0x44) & 0x1_ffff, 0x123, "ADC2_CH1 reflects DC_2");
        // An explicit host source on GPIO50 wins over the DAC drive.
        bus.adc.analog.set(50, AnalogSource::Const(0.0));
        oneshot(&mut bus.adc, 1, 0);
        assert_eq!(bus.adc.read(0x44) & 0x1_ffff, 0, "host pad source wins");
        // Unpowered pad0 feeds nothing; PDMA-select on pad1 disconnects it too.
        let mut bus = crate::bus::S31Bus::new();
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap();
        bus.write32(DAC_BASE + 0x1c, 0x800 | (0x123 << 12)).unwrap();
        bus.write32(DAC_BASE, 1 << 8).unwrap(); // XPD_PAD0 clear
        oneshot(&mut bus.adc, 1, 0);
        assert_eq!(bus.adc.read(0x44) & 0x1_ffff, 0, "unpowered DAC1 feeds nothing");
        bus.write32(DAC_BASE + 0x10, 0b10).unwrap(); // PAD1_DATA_SEL: PDMA
        oneshot(&mut bus.adc, 1, 1);
        assert_eq!(bus.adc.read(0x44) & 0x1_ffff, 0, "PDMA-selected DAC2 feeds nothing");
    }

    /// The same loopback through the continuous (paced) path: TIMER_EN +
    /// TRIGGER_MODE=SCAN steps (`SarAdcS31::tick` -> `step`, the shared
    /// conversion core the one-shot `pass` also uses) sample ADC2_CH0/CH1
    /// from the SINTX latches synced by the bus on DAC writes, and the
    /// packed FIFO words track a latch rewrite (DC_1/DC_2 = 0x800/0x123,
    /// then 0x400/0x7ff) with no host source on GPIO50/51.
    #[test]
    fn dac_sintx_latch_feeds_adc2_continuous_and_tracks() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap(); // XPD_PAD0 | XPD_PAD1
        bus.write32(DAC_BASE + 0x10, 0).unwrap(); // DATA_OUTPUT_CFG: SINTX
        bus.write32(DAC_BASE + 0x1c, 0x800 | (0x123 << 12)).unwrap();
        assert_eq!(bus.dac.sintx_dc(), (0x800, 0x123));
        // ADC2 pattern: item0 ch0 at [23:18], item1 ch1 at [17:12].
        bus.write32(ADC_BASE + 0x2c, 1u32 << 14).unwrap();
        bus.write32(ADC_BASE + CTRL2, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN, TARGET 2
        // CTRL_SAR2: PATT_LEN 1 (2 items), TRIGGER_MODE=SCAN(1), no START pass.
        bus.write32(ADC_BASE + CTRL_SAR2, (1 << 14) | (1 << 2)).unwrap();
        bus.adc.tick(4); // two paced steps (TARGET 2): ch0, then ch1
        let w0 = bus.adc.digi_next().expect("paced step 1 queued");
        let w1 = bus.adc.digi_next().expect("paced step 2 queued");
        assert_eq!((w0 >> 21) & 1, 1, "unit field ADC2");
        assert_eq!((w0 >> 17) & 0xf, 0, "channel field ch0");
        assert_eq!(w0 & 0x1_ffff, 0x800, "continuous ADC2_CH0 reflects DC_1");
        assert_eq!((w1 >> 17) & 0xf, 1, "channel field ch1");
        assert_eq!(w1 & 0x1_ffff, 0x123, "continuous ADC2_CH1 reflects DC_2");
        // Rewrite the latches: the bus re-syncs the feed on the DAC write
        // and the next paced steps track the new codes.
        bus.write32(DAC_BASE + 0x1c, 0x400 | (0x7ff << 12)).unwrap();
        assert_eq!(bus.dac.sintx_dc(), (0x400, 0x7ff));
        bus.adc.tick(4); // ch0, ch1 at the new latch codes
        assert_eq!(bus.adc.digi_next().map(|w| w & 0x1_ffff), Some(0x400), "CH0 tracks new DC_1");
        assert_eq!(bus.adc.digi_next().map(|w| w & 0x1_ffff), Some(0x7ff), "CH1 tracks new DC_2");
    }

    /// Arm LP-AHB-GDMA OUT ch0 on trigger 1 (SOC_GDMA_TRIG_PERIPH_DAC0,
    /// gdma_channel.h:35, LP bus :66) with one EOF descriptor over `codes`
    /// (u16 samples, the sourced driver buffer format).
    fn arm_dac_out(bus: &mut crate::bus::S31Bus, desc: u32, buf: u32, codes: &[u16]) {
        use emu_core::Bus;
        for (i, c) in codes.iter().enumerate() {
            bus.write16(buf + 2 * i as u32, *c).unwrap();
        }
        let n = (codes.len() * 2) as u32;
        bus.write32(desc, (1 << 31) | (1 << 30) | (n << 12) | n).unwrap();
        bus.write32(desc + 4, buf).unwrap();
        bus.write32(desc + 8, 0).unwrap();
        let lp = crate::bus::LP_DMA;
        bus.write32(lp + 0x50, 0xf).unwrap(); // OUT_INT_ENA_CH0
        bus.write32(lp + 0x1b8, 1).unwrap(); // OUT_PERI_SEL_CH0: DAC0 trigger 1
        bus.write32(lp + 0x194, desc).unwrap(); // OUT_LINK_ADDR_CH0
        bus.write32(lp + 0x190, 1 << 1).unwrap(); // OUT_LINK_CH0 START
    }

    /// PDMA streaming (SIMUL, pad0): the u16 table pushed by the LP-GDMA OUT
    /// channel appears sample-by-sample on the DAC->ADC2 loopback in order,
    /// the descriptor closes OUT_DONE|OUT_EOF|OUT_TOTAL_EOF, and the next
    /// pop from the drained FIFO raises PDMA_EMPTY (bit31).
    #[test]
    fn dac_pdma_streams_u16_table_to_adc2_loopback() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        let (desc, buf) = (crate::bus::SRAM_BASE + 0x100, crate::bus::SRAM_BASE + 0x200);
        let codes: [u16; 5] = [0x000, 0x400, 0x800, 0xfff, 0x123];
        // Driver order (generic/dac_dma.c:180-188): GDMA start first, then
        // dac_ll_dma_enable_timer(true) sets PDMA_TIMER_EN+PDMA_TRANS.
        arm_dac_out(&mut bus, desc, buf, &codes);
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap(); // XPD_PAD0 | XPD_PAD1
        bus.write32(DAC_BASE + 0x10, 0b01).unwrap(); // PAD0_DATA_SEL: PDMA
        bus.write32(DAC_BASE + 0x0c, (2 << 1) | 1).unwrap(); // TIMER_TARGET 2, TIMER_EN
        bus.write32(DAC_BASE + 0x08, 1 << 2).unwrap(); // PDMA_TRANS
        bus.write32(DAC_BASE + 0x38, 1 << 31).unwrap(); // PDMA_EMPTY INT_ENA
        for (i, want) in codes.iter().enumerate() {
            bus.dac_step(2); // one timer pop (TARGET 2)
            oneshot(&mut bus.adc, 1, 0);
            assert_eq!(bus.adc.read(0x44) & 0x1_ffff, u32::from(*want), "sample {i} streamed to pad0");
        }
        let c = &bus.lp_dma.gdma.out[0];
        assert_eq!(c.int_raw & 0b1011, 0b1011, "OUT_DONE|OUT_EOF|OUT_TOTAL_EOF");
        assert!(!c.running, "finite chain ends the GDMA channel");
        assert!(!bus.dac.irq(), "no EMPTY while samples remain/are just drained");
        bus.dac_step(2); // pop from the empty FIFO
        assert_ne!(bus.dac.read(DAC_INT_RAW) & (1 << 31), 0, "PDMA_EMPTY latched on underrun");
        assert!(bus.dac.irq(), "PDMA_EMPTY routed with INT_ENA set");
        // Output holds the last sample while underrun.
        assert_eq!(bus.dac.adc_feed_volts()[0], Some(0x123 as f32 * 3.3 / 4095.0));
        // WTC clear; the next underrun pop re-asserts.
        bus.write32(DAC_BASE + 0x3c, 1 << 31).unwrap();
        assert_eq!(bus.dac.read(DAC_INT_RAW) & (1 << 31), 0, "INT_CLR clears PDMA_EMPTY");
        bus.dac_step(2);
        assert_ne!(bus.dac.read(DAC_INT_RAW) & (1 << 31), 0, "underrun pop re-asserts");
    }

    /// PDMA ALTER rotation (dac_types.h:64-74): consecutive samples go to
    /// pad0, pad1, pad0, pad1; SIMUL (ALTER=0) drives both PDMA-selected
    /// pads with every sample.
    #[test]
    fn dac_pdma_alter_rotates_and_simul_drives_both_pads() {
        use emu_core::Bus;
        let (desc, buf) = (crate::bus::SRAM_BASE + 0x100, crate::bus::SRAM_BASE + 0x200);
        let mut bus = crate::bus::S31Bus::new();
        arm_dac_out(&mut bus, desc, buf, &[0x100, 0x200, 0x300, 0x400]);
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap();
        bus.write32(DAC_BASE + 0x10, 0b11).unwrap(); // both pads PDMA
        bus.write32(DAC_BASE + 0x0c, (2 << 1) | 1).unwrap();
        bus.write32(DAC_BASE + 0x08, 1 | 1 << 2).unwrap(); // ALTER + TRANS
        bus.dac_step(2);
        assert_eq!(bus.dac.adc_feed_volts(), [Some(0x100 as f32 * 3.3 / 4095.0), None], "ALTER sample0 -> pad0");
        bus.dac_step(2);
        assert_eq!(bus.dac.adc_feed_volts(), [Some(0x100 as f32 * 3.3 / 4095.0), Some(0x200 as f32 * 3.3 / 4095.0)], "ALTER sample1 -> pad1, pad0 holds");
        bus.dac_step(2);
        assert_eq!(bus.dac.adc_feed_volts()[0], Some(0x300 as f32 * 3.3 / 4095.0), "ALTER sample2 -> pad0");
        // SIMUL: one sample drives both pads.
        let mut bus = crate::bus::S31Bus::new();
        arm_dac_out(&mut bus, desc, buf, &[0x777]);
        bus.write32(DAC_BASE, (1 << 1) | (1 << 8)).unwrap();
        bus.write32(DAC_BASE + 0x10, 0b11).unwrap();
        bus.write32(DAC_BASE + 0x0c, (2 << 1) | 1).unwrap();
        bus.write32(DAC_BASE + 0x08, 1 << 2).unwrap(); // TRANS, ALTER=0
        bus.dac_step(2);
        assert_eq!(bus.dac.adc_feed_volts(), [Some(0x777 as f32 * 3.3 / 4095.0), Some(0x777 as f32 * 3.3 / 4095.0)], "SIMUL sample -> both pads");
    }

    /// Two-entry ADC2 paced pattern in guest HAL item order (item0 at
    /// [23:18], item1 at [17:12], adc_ll.h adc_ll_digi_set_pattern_table):
    /// [ch1, ch0] must alternate GPIO51/GPIO50 raw counts with ch1/ch0/unit2
    /// fields, and reversing the programmed order must reverse the stream.
    /// A crossed engine (reversed items, swapped pads, or a one-step phase
    /// flip) fails the verbatim sequence in both directions.
    #[test]
    fn adc2_two_entry_paced_pattern_both_orders() {
        for (first_ch, first_raw, second_raw) in [(1u32, 0x555u16, 0x111u16), (0, 0x111, 0x555)] {
            let second_ch = 1 - first_ch;
            let mut a = SarAdcS31::new();
            assert!(a.analog.set_raw(50, 0x111)); // ADC2 ch0
            assert!(a.analog.set_raw(51, 0x555)); // ADC2 ch1
            // HAL-faithful tab1 RMW: item i at bits [23-6i .. 18-6i].
            let tab = ((first_ch << 2) << 18) | (second_ch << 2) << 12;
            a.write(0x2c, tab);
            a.write(CTRL2, (1 << 24) | (2 << 12)); // TIMER_EN, TARGET 2
            a.write(CTRL_SAR2, (1 << 14) | (1 << 2)); // PATT_LEN 1, SCAN, no START pass
            a.tick(8); // four paced steps
            let want = [
                (1u32 << 21) | (first_ch << 17) | u32::from(first_raw),
                (1 << 21) | (second_ch << 17) | u32::from(second_raw),
                (1 << 21) | (first_ch << 17) | u32::from(first_raw),
                (1 << 21) | (second_ch << 17) | u32::from(second_raw),
            ];
            let got: Vec<u32> = (0..4).map(|_| a.digi_next().expect("paced word queued")).collect();
            assert_eq!(got, want, "ADC2 pattern [{first_ch},{second_ch}] packed words");
        }
    }

    #[test]
    fn touch_measurement_counts_and_done_via_bus() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        assert!(bus.touch.set_touch_input(0, true));
        assert!(!bus.touch.set_touch_input(15, true), "pads are 0..15");
        bus.write32(TOUCH_AON_BASE + 0x44, 0b11).unwrap(); // TOUCH_START pads 0,1
        bus.write32(TOUCH_AON_BASE + 0x40, (1 << 29) | (1 << 31)).unwrap(); // FSM_EN | START_FORCE
        assert_eq!(bus.read32(TOUCH_SENS_BASE + 0x14).unwrap() & 0xffff, 300, "touched pad0 count");
        assert_eq!(bus.read32(TOUCH_SENS_BASE + 0x18).unwrap() & 0xffff, 1000, "untouched pad1 count");
        let status = bus.read32(TOUCH_SENS_BASE + 0x10).unwrap();
        assert_eq!(status & 0x7fff, 0b11, "PAD_ACTIVE");
        assert_ne!(status & (1 << 15), 0, "MEAS_DONE");
        let raw = bus.read32(TOUCH_SENS_BASE).unwrap();
        assert_ne!(raw & (TOUCH_SCAN_DONE | TOUCH_DONE | TOUCH_ACTIVE), 0);
        assert_eq!(raw & (TOUCH_SCAN_DONE | TOUCH_DONE | TOUCH_ACTIVE), TOUCH_SCAN_DONE | TOUCH_DONE | TOUCH_ACTIVE);
        // INT_ENA gates the routed line; INT_CLR clears raw.
        bus.write32(TOUCH_SENS_BASE + 0x08, TOUCH_DONE).unwrap();
        assert!(bus.touch.irq());
        bus.write32(TOUCH_SENS_BASE + 0x0c, TOUCH_DONE | TOUCH_SCAN_DONE | TOUCH_ACTIVE).unwrap();
        assert_eq!(bus.read32(TOUCH_SENS_BASE).unwrap(), 0);
        assert!(!bus.touch.irq());
        // Release the pad: next measurement is INACTIVE, not ACTIVE.
        assert!(bus.touch.set_touch_input(0, false));
        bus.write32(TOUCH_AON_BASE + 0x40, (1 << 29) | (1 << 31)).unwrap();
        let raw = bus.read32(TOUCH_SENS_BASE).unwrap();
        assert_ne!(raw & TOUCH_INACTIVE, 0);
        assert_eq!(raw & TOUCH_ACTIVE, 0);
        assert_eq!(bus.read32(TOUCH_SENS_BASE + 0x14).unwrap() & 0xffff, 1000);
    }

    #[test]
    fn tsens_seam_value_appears_in_ctrl_out() {
        use emu_core::Bus;
        let mut bus = crate::bus::S31Bus::new();
        // No seam yet: even powered, OUT reads 0 and READY stays clear.
        bus.write32(TSENS_BASE, (1 << 22) | (1 << 12)).unwrap();
        let ctrl = bus.read32(TSENS_BASE).unwrap();
        assert_eq!(ctrl & 0xff, 0);
        assert_eq!(ctrl & (1 << 8), 0, "READY clear without seam");
        assert!(bus.tsens.set_temperature_celsius(75.0));
        assert!(!bus.tsens.set_temperature_celsius(f32::NAN), "non-finite refused");
        // IDF transfer at offset 0: round((75 + 20.52) / 0.4386) = 218; guest replay
        // degree = (0.4386*218 - 20.52) as int = 75.
        let ctrl = bus.read32(TSENS_BASE).unwrap();
        assert_eq!(ctrl & 0xff, 218);
        assert_eq!((0.4386 * 218.0 - 20.52) as i32, 75, "guest conversion replays 75 C");
        assert_ne!(ctrl & (1 << 8), 0, "READY set once powered with seam");
        // POWER_UP rising with INT_EN (default 1) raised the wake raw bit.
        assert_eq!(bus.read32(TSENS_BASE + 0x08).unwrap(), 0, "first power-up predated seam: no int");
        bus.write32(TSENS_BASE, 0).unwrap();
        bus.write32(TSENS_BASE, (1 << 22) | (1 << 12)).unwrap();
        assert_eq!(bus.read32(TSENS_BASE + 0x08).unwrap(), 1);
        assert_eq!(bus.read32(TSENS_BASE + 0x0c).unwrap(), 0, "ST masked while ENA clear");
        bus.write32(TSENS_BASE + 0x10, 1).unwrap();
        assert_eq!(bus.read32(TSENS_BASE + 0x0c).unwrap(), 1);
        assert!(bus.tsens.irq());
        bus.write32(TSENS_BASE + 0x14, 1).unwrap();
        assert_eq!(bus.read32(TSENS_BASE + 0x08).unwrap(), 0);
        // IN_INV (bit13) flips the output; clamp range edges via the seam.
        bus.write32(TSENS_BASE, (1 << 22) | (1 << 12) | (1 << 13)).unwrap();
        assert_eq!(bus.read32(TSENS_BASE).unwrap() & 0xff, 255 - 218);
        assert!(bus.tsens.set_temperature_celsius(1000.0));
        bus.write32(TSENS_BASE, (1 << 22) | (1 << 12)).unwrap();
        assert_eq!(bus.read32(TSENS_BASE).unwrap() & 0xff, 255, "clamped at 125 C -> 332 -> 255");
    }

    #[test]
    fn digi_timer_pacing_steps_on_tick() {
        // Continuous verdict: pattern + FIFO + EOF + TIMER_EN pacing are
        // modelled (adc_reg.h CTRL2 TIMER_TARGET [23:12]/TIMER_EN bit24);
        // the GDMA word drain is the bus test below. Paced steps gate on
        // TRIGGER_MODE=SCAN (the HAL's continuous-DMA mode, adc_ll.h:248-283,
        // which leaves CONTINUE_MODE_EN=0): CONTINUE alone paces nothing.
        let mut a = SarAdcS31::new();
        a.analog.set(42, AnalogSource::Const(3.3));
        a.write(0x1c, 0); // item0: ch0 atten0
        a.write(CTRL_SAR1, 1 << 25); // CONTINUE on only, PATT_LEN 0, no START pass
        a.write(CTRL2, (1 << 24) | (2 << 12)); // TIMER_EN, TARGET 2
        assert!(a.timer_on());
        a.tick(1);
        assert_eq!(a.digi_fifo_len(), 0, "CONTINUE alone is not the run gate");
        a.write(CTRL_SAR1, 1 << 2); // TRIGGER_MODE=SCAN, PATT_LEN 0
        a.tick(1);
        assert_eq!(a.digi_fifo_len(), 1);
        assert_eq!(a.read(0x40) & 0x1_ffff, 0xfff);
        a.tick(6);
        assert_eq!(a.digi_fifo_len(), 4);
        a.write(CTRL2, 2 << 12); // TIMER_EN off: tick is inert
        a.tick(100);
        assert_eq!(a.digi_fifo_len(), 4);
    }
}
