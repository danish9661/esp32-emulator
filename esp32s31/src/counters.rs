//! S31 pulse counters (PCNT0/PCNT1) over the shared `esp_periph::Pcnt` model.
//!
//! Bases and register map: ESP-IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643
//! `soc/esp32s31/register/soc/reg_base.h:30,49` (DR_REG_PCNT0_BASE 0x2038_9000,
//! DR_REG_PCNT1_BASE 0x2039_d000; `REG_PCNT_BASE(i)` stride 0x1_4000 in
//! `pcnt_reg.h:17`) and `pcnt_reg.h` (U0_CONF0 at +0x0, CONF3 at +0xc, U1_CONF0
//! at +0x10, CNT at +0x40, INT_RAW +0x50, STATUS +0x60, CTRL +0x70, DATE +0xfc
//! default 37822848 at pcnt_reg.h DATE). Interrupt sources 114/115
//! (`soc/esp32s31/include/soc/interrupts.h` ETS_PCNT0/1_INTR_SOURCE).
//!
//! The shared model knows the classic/C6/P4 stride of three CONF words per
//! unit; the S31 adds CONF3 (CNT_H_STEP/L_STEP) as a fourth, so the guest
//! stride is 16 bytes. This wrapper translates guest offsets onto the P4
//! layout (same 4 units, same CONF0/1/2 fields: NEG/POS/HCTRL/LCTRL modes at
//! bits 16+, threshold enables at bits 11-15, CONF1 thres0/1, CONF2 h/l_lim)
//! and keeps CONF3 as plain storage: the step-on-limit reload is not applied,
//! as in the shared P4 model. Matrix signal indices are per-instance
//! (`soc/esp32s31/include/soc/gpio_sig_map.h`): PCNT0 pulse 141+4*ch+u,
//! control 149+4*ch+u (lines 291-321); PCNT1 pulse 204+4*ch+u (416-430),
//! control 72+4*ch+u (156-170); the model numbers PCNT0's pair, so PCNT1
//! indices are translated in `edge`. The RST_IN inputs (PCNT0 63-66, PCNT1
//! 37-40) are not modelled, as in the shared model.
use std::collections::BTreeMap;

/// DR_REG_PCNT0_BASE / DR_REG_PCNT1_BASE (reg_base.h:30,49).
pub const PCNT: [u32; 2] = [0x2038_9000, 0x2039_d000];
/// PCNT_DATE default (pcnt_reg.h DATE, default 37822848).
pub const PCNT_DATE: u32 = 0x0241_2180;
/// ETS_PCNT0_INTR_SOURCE, ETS_PCNT1_INTR_SOURCE (interrupts.h).
pub const PCNT_SOURCE: [usize; 2] = [114, 115];

pub struct PcntS31 {
    inner: esp_periph::Pcnt,
    /// CONF3 words (CNT_H_STEP/L_STEP) per unit, stored, not applied.
    step: [u32; 4],
    extra: BTreeMap<u32, u32>,
}
impl Default for PcntS31 {
    fn default() -> Self {
        Self { inner: esp_periph::Pcnt::new(esp_periph::PcntLayout::P4), step: [0; 4], extra: BTreeMap::new() }
    }
}
impl PcntS31 {
    pub fn new() -> Self { Self::default() }
    pub fn irq(&self) -> bool { self.inner.irq() }
    /// Guest offset -> shared-model offset, or a wrapper-stored word.
    fn model_off(off: u32) -> Option<u32> {
        match off {
            0x000..=0x03f if off % 16 != 12 => Some((off / 16) * 12 + off % 16),
            0x40..=0x4c => Some(0x30 + (off - 0x40)),
            0x50..=0x5f => Some(0x40 + (off - 0x50)),
            0x60..=0x6f => Some(0x50 + (off - 0x60)),
            0x70 => Some(0x60),
            _ => None,
        }
    }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0xfc => PCNT_DATE,
            0x000..=0x03f if off % 16 == 12 => self.step[(off / 16) as usize],
            _ => match Self::model_off(off) {
                Some(m) => self.inner.read(m),
                None => self.extra.get(&off).copied().unwrap_or(0),
            },
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0xfc => {}
            0x000..=0x03f if off % 16 == 12 => self.step[(off / 16) as usize] = v,
            _ => match Self::model_off(off) {
                Some(m) => self.inner.write(m, v),
                None => { self.extra.insert(off, v); }
            },
        }
    }
    /// One matrix input edge on `pin` at `level`; `sig(idx)` resolves a true
    /// S31 matrix signal index to (pin, level), None when unrouted.
    pub fn edge(&mut self, instance: usize, pin: u8, level: bool, sig: &dyn Fn(u32) -> Option<(u8, bool)>) {
        self.inner.gpio_edge(pin, level, &|idx| {
            let true_idx = if instance == 0 { idx }
                else if (141..149).contains(&idx) { 204 + (idx - 141) }
                else if (149..157).contains(&idx) { 72 + (idx - 149) }
                else { idx };
            sig(true_idx)
        });
    }
    /// Like [`edge`], passing an APB-cycle timestamp into the PCNT glitch filter.
    pub fn edge_at(&mut self, instance: usize, pin: u8, level: bool, at_cycles: u64, sig: &dyn Fn(u32) -> Option<(u8, bool)>) {
        self.inner.gpio_edge_at(pin, level, at_cycles, &|idx| {
            let true_idx = if instance == 0 { idx }
                else if (141..149).contains(&idx) { 204 + (idx - 141) }
                else if (149..157).contains(&idx) { 72 + (idx - 149) }
                else { idx };
            sig(true_idx)
        });
    }
}

/// DR_REG_MCPWM0..3_BASE (reg_base.h:22-25).
pub const MCPWM: [u32; 4] = [0x2038_1000, 0x2038_2000, 0x2038_3000, 0x2038_4000];
/// ETS_PWM0..3_INTR_SOURCE (interrupts.h).
pub const MCPWM_SOURCE: [usize; 4] = [14, 15, 16, 17];
/// HP_SYS_CLKRST MCPWMn_CTRL0 (hp_sys_clkrst_reg.h MCPWM0_CTRL0 at
/// DR_REG_HP_SYS_CLKRST_BASE+0x124, then +4 each): APB_CLK_EN bit 0, RST_EN
/// bit 1, CLK_SRC_SEL bits 4:3, CLK_EN bit 5, CLK_DIV_NUM bits 13:6.
pub const MCPWM_CTRL: [u32; 4] = [0x2058_7124, 0x2058_7128, 0x2058_712c, 0x2058_7130];
/// Generator output signals per instance (gpio_sig_map.h PWMn_CH{m}_{A,B}_PAD_OUT_IDX):
/// operator-major, A then B. PWM2/PWM3 are not contiguous runs.
pub const MCPWM_SIGNALS: [[u32; 6]; 4] = [
    [89, 90, 91, 92, 93, 94],
    [95, 96, 97, 98, 99, 100],
    [86, 87, 88, 110, 111, 112],
    [113, 114, 115, 134, 135, 136],
];
/// (instance, channel) of a generator output signal.
pub fn mcpwm_channel(signal: u32) -> Option<(usize, usize)> {
    MCPWM_SIGNALS.iter().enumerate().find_map(|(i, row)| row.iter().position(|&s| s == signal).map(|ch| (i, ch)))
}

/// One S31 MCPWM group over the shared model. The S31 block is the C6 block
/// without the leading group CLK_CFG word (mcpwm_reg.h TIMER0_CFG0 at +0x0,
/// OPERATOR_TIMERSEL at +0x34, UPDATE_CFG at +0x108, INT_ENA +0x10c, RAW
/// +0x110, ST +0x114, CLR +0x118; C6 has CLK_CFG at +0x0 and everything +4),
/// so every guest offset maps to model offset+4; the model's group-prescale
/// word then never receives a guest write (factor 1) and the PCR prescale
/// rides in `source_hz` instead (`sync_clock`). Timers, operators and
/// comparators are the shared model's 3+3+2x2; capture, fault, carrier and
/// dead-time waveforms beyond the model's checks stay register storage.
pub struct McpwmS31 {
    inner: esp_periph::Mcpwm,
    frac: u64,
    /// Wave-2 ETM counters the shared model does not count: [timer] TIMER_STOP,
    /// [3 + timer] timer TEA, [6 + timer] timer TEB (soc_etm_source.h:88-102
    /// per group). STOP is the start-mode 3/4 -> 0 transition the shared tick
    /// makes at the wrap (its TIMERn_STOP raw bit); TEA/TEB count crossings of
    /// the active timer timestamps in `advance`.
    extra_fires: [u64; 9],
    /// Active timer timestamp A/B per timer (TIMERn_CFG2/CFG3 shadow at guest
    /// 0x14c/0x150 + 8n, mcpwm_reg.h:5313ff; header default 255). Latched from
    /// the shadow on an immediate-method write, on the TIMER_A/B_UP ETM task,
    /// at a wrap for TEZ-method, and on sync for Sync-method updates.
    timer_cmp_active: [[u32; 2]; 3],
}
impl Default for McpwmS31 {
    fn default() -> Self {
        Self { inner: esp_periph::Mcpwm::new(0, 9), frac: 0, extra_fires: [0; 9], timer_cmp_active: [[255; 2]; 3] }
    }
}
impl McpwmS31 {
    pub fn new() -> Self { Self::default() }
    pub fn read(&mut self, off: u32) -> u32 { esp_periph::Device::read(&mut self.inner, off + 4) }
    pub fn write(&mut self, off: u32, v: u32) {
        esp_periph::Device::write(&mut self.inner, off + 4, v);
        // TIMERn_CFG2/3 (guest 0x14c+8n / 0x150+8n): an Immediate update method
        // (bits 17:16 = 0) latches the shadow timestamp A/B straight to active.
        for t in 0..3u32 {
            for ab in 0..2u32 {
                if off == 0x14c + 8 * t + 4 * ab && v >> 16 & 3 == 0 {
                    self.timer_cmp_active[t as usize][ab as usize] = v & 0xffff;
                }
            }
        }
    }
    pub fn irq(&self) -> bool { esp_periph::Device::irq_sources(&self.inner) != 0 }
    pub fn clock_on(&self) -> bool { self.inner.clock_enabled }
    /// (frequency, duty) of generator `channel` (see `esp_periph::Mcpwm::generator_output`).
    pub fn output(&self, channel: usize, invert: bool) -> Option<(f64, u32)> { self.inner.generator_output(channel, invert) }
    /// ETM source counters since the bus dispatch last drained them (TEZ/TEP/operator compares).
    pub fn etm_fires_take(&mut self) -> [u64; 12] { std::mem::take(&mut self.inner.etm_fires) }
    /// Wave-2 ETM counters since the bus dispatch last drained them.
    pub fn etm_extra_take(&mut self) -> [u64; 9] { std::mem::take(&mut self.extra_fires) }
    /// ETM tasks TIMER_SYN / TIMER_PERIOD_UP / CMPR_UP on the shared model.
    pub fn etm_sync(&mut self, timer: usize) {
        self.inner.etm_sync(timer);
        // A Sync-method timer timestamp (CFG2/3 upmethod bit 1) latches on sync.
        if timer < 3 {
            for ab in 0..2 {
                let shadow = self.read(0x14c + 8 * timer as u32 + 4 * ab as u32);
                if shadow >> 16 & 3 & 2 != 0 { self.timer_cmp_active[timer][ab] = shadow & 0xffff; }
            }
        }
    }
    /// ETM task GEN_STOP: freeze the shared model's timers (outputs unchanged).
    pub fn etm_gen_stop(&mut self) { self.inner.etm_gen_stop(); }
    pub fn etm_period_up(&mut self, timer: usize) { self.inner.etm_period_up(timer); }
    pub fn etm_cmpr_up(&mut self, oper: usize, cmp: usize) { self.inner.etm_cmpr_up(oper, cmp); }
    /// ETM task TIMER{t}_{A,B}_UP: latch the shadow timestamp into the active register.
    pub fn etm_timer_up(&mut self, timer: usize, ab: usize) {
        if timer < 3 && ab < 2 {
            self.timer_cmp_active[timer][ab] = self.read(0x14c + 8 * timer as u32 + 4 * ab as u32) & 0xffff;
        }
    }
    /// ETM task TZ{n}_OST: toggle TZ_FORCE_OST (FHn_CFG1 bit 4, guest 0x68+0x38n;
    /// mcpwm_reg.h:1378ff, the ll trigger is the same toggle). The fault-action
    /// waveform itself stays register storage, as in the shared model.
    pub fn etm_tz_ost(&mut self, oper: usize) {
        if oper < 3 { let off = 0x68 + 0x38 * oper as u32; let v = self.read(off); self.write(off, v ^ (1 << 4)); }
    }
    /// ETM task CLR{n}_OST: set TZ_CLR_OST (FHn_CFG1 bit 0; the ll clear drives 0 then 1).
    pub fn etm_clr_ost(&mut self, oper: usize) {
        if oper < 3 { let off = 0x68 + 0x38 * oper as u32; let v = self.read(off); self.write(off, v | 1); }
    }
    /// ETM task CAP{n}: set CAPn_SW (CAP_CHn_CFG bit 12, guest 0xec+4n). The capture
    /// timer/value registers stay storage in the shared model (counters.rs header).
    pub fn etm_cap(&mut self, channel: usize) {
        if channel < 3 { let off = 0xec + 4 * channel as u32; let v = self.read(off); self.write(off, v | (1 << 12)); }
    }
    /// HP_SYS_CLKRST MCPWMn_CTRL0 sync: the group runs only with APB_CLK_EN and
    /// CLK_EN set, from CLK_SRC_SEL (esp_hal_mcpwm/esp32s31 mcpwm_ll.h
    /// `mcpwm_ll_group_set_clock_source`: 0 XTAL, 1 RC_FAST, 2 PLL_F160M)
    /// divided by CLK_DIV_NUM+1 (`mcpwm_ll_group_set_clock_prescale`).
    pub fn sync_clock(&mut self, ctrl: u32, rc_fast_hz: u64) {
        self.inner.clock_enabled = ctrl & 1 != 0 && ctrl & (1 << 5) != 0;
        let src = match (ctrl >> 3) & 3 { 0 => 40_000_000, 1 => rc_fast_hz, 2 => 160_000_000, _ => 0 };
        if src != 0 { self.inner.source_hz = src / (u64::from((ctrl >> 6) & 0xff) + 1); }
    }
    /// Advance by `cycles` of the `time_hz` machine clock on the model's
    /// Apb tick rate (`tick_hz`, 80 MHz), carrying the remainder.
    pub fn advance(&mut self, cycles: u64, time_hz: u64) {
        if cycles == 0 || time_hz == 0 { return; }
        // Snapshot per timer for the wave-2 counters: CFG1 start mode, counter
        // value, TEZ count, shadow period/timestamps. The shared tick then runs
        // one batch; a one-shot timer stops inside it exactly as the shared
        // model's TIMER_STOP raw bit records.
        let mut before = [(0u32, 0u32, 0u64, 0u64, [0u32; 2], [0u32; 2]); 3];
        for t in 0..3 {
            let period = u64::from(((self.read(16 * t as u32) >> 8) & 0xffff) + 1);
            let shadows = [self.read(0x14c + 8 * t as u32), self.read(0x150 + 8 * t as u32)];
            before[t] = (self.read(4 + 16 * t as u32), self.read(0xc + 16 * t as u32), self.inner.etm_fires[t], period, shadows, self.timer_cmp_active[t]);
        }
        let total = self.frac as u128 + cycles as u128 * self.inner.tick_hz as u128;
        self.frac = (total % time_hz as u128) as u64;
        esp_periph::Device::tick(&mut self.inner, (total / time_hz as u128) as u64);
        for t in 0..3 {
            let (cfg1, counter, tez, period, shadows, active) = before[t];
            let wraps = self.inner.etm_fires[t].saturating_sub(tez);
            let after_mode = self.read(4 + 16 * t as u32) & 7;
            if (3..=4).contains(&(cfg1 & 7)) && after_mode == 0 && wraps > 0 {
                self.extra_fires[t] = self.extra_fires[t].saturating_add(1);
            }
            // Timer TEA/TEB crossings in (counter, wraps*period + counter']: the
            // up-counting shared model only (A/B_DIR set: no count), a target at
            // or past the period never matches, target 0 matches at each wrap.
            let end = wraps as u128 * period as u128 + u128::from(self.read(0xc + 16 * t as u32));
            for ab in 0..2 {
                if shadows[ab] & (1 << 18) != 0 { continue; }
                let target = u128::from(active[ab]);
                let hits = if target >= period as u128 { 0 } else if target == 0 { wraps as u128 } else {
                    let start = u128::from(counter);
                    let first = if target > start { target } else { target + period as u128 * ((start - target) / period as u128 + 1) };
                    if first > end { 0 } else { (end - first) / period as u128 + 1 }
                };
                let slot = &mut self.extra_fires[3 + t + 3 * ab];
                *slot = slot.saturating_add(hits.min(u128::from(u64::MAX)) as u64);
                // TEZ-method timestamps latch at the wrap, after this span counts.
                if wraps > 0 && shadows[ab] >> 16 & 3 & 1 != 0 {
                    self.timer_cmp_active[t][ab] = shadows[ab] & 0xffff;
                }
            }
        }
    }
}

/// DR_REG_RMT_BASE (reg_base.h:18). The S31 register map is the S3 map the
/// shared `esp_periph::Rmt` implements (rmt_reg.h CHnDATA +0x0, CHnCONF0
/// +0x20, RX CONF0/1 +0x30, STATUS +0x50/+0x60, INT +0x70, carrier +0x80,
/// TX_LIM +0xa0, RX_LIM +0xb0, SYS_CONF +0xc0, memory window +0x800), except
/// DATE (+0xcc, default 35655953 = 0x0220_1111, rmt_reg.h:2788), which the bus
/// overrides. ETS_RMT_INTR_SOURCE 22 (interrupts.h). Matrix signals
/// RMT_SIG_INn/OUTn_IDX 246+n (gpio_sig_map.h:496-503).
pub const RMT: u32 = 0x2035_5000;
pub const RMT_DATE: u32 = 0x0220_1111;
pub const RMT_SOURCE: usize = 22;
/// RMT_SIG_IN0_IDX / RMT_SIG_OUT0_IDX; channels follow.
pub const RMT_SIG0: u32 = 246;

/// The level a GPIO-matrix input signal carries, from its FUNC_IN_SEL_CFG word
/// (gpio_reg.h GPIO_FUNC0_IN_SEL_CFG at DR_REG_GPIO_BASE+0x2f4+4*idx: pin
/// bits 7:0 with 0x80 constantly high and 0xc0 constantly low, invert bit 8,
/// SIG_IN_SEL bit 9; the S31 `Pads` model does not claim these registers, so
/// guest writes land in the bus's unmodelled storage). `sampled` is the pads'
/// sampled input levels (bank words). Without SIG_IN_SEL the signal bypasses
/// the matrix to a native IO_MUX function, which `Pads` does not model: None.
pub fn route_level(sel: &BTreeMap<u32, u32>, sig: u32, sampled: &[u32; 2]) -> Option<(u8, bool)> {
    let cfg = sel.get(&(crate::pads::GPIO_BASE + 0x2f4 + 4 * sig)).copied()?;
    if cfg & (1 << 9) == 0 { return None; }
    let pin = cfg & 0xff;
    let level = match pin {
        0x80 => true,
        0xc0 => false,
        p if p < 62 => sampled[(p / 32) as usize] >> (p % 32) & 1 != 0,
        _ => return None,
    };
    Some((pin as u8, level ^ (cfg & (1 << 8) != 0)))
}
