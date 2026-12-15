//! Timer group: two 54-bit timers on APB with prescaler and alarm, the watchdog stage ladder,
//! plus the RTC calibration register.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;
use crate::{APB_HZ, RTC_SLOW_HZ, XTAL_HZ};
use emu_core::ClockDomain;

// ------------------------------------------------------------------ Timer group (T0/T1 + WDT + RTC calibration)
pub struct TimerGroup {
    ram: RegRam,
    /// Timers this group actually has (1 or 2): with 1, the T1 window (+0x24..0x47) is dead
    /// (reads 0, writes ignored) and T1 never ticks or contributes an interrupt bit.
    pub timers_per_group: u8,
    pub t: [Timer; 2],
    pub int_raw: u32, pub int_ena: u32,
    /// A watchdog reset stage (action 2 gated by the CPU-reset-en bits, or 3) expired. Like
    /// `RtcCntl::sw_reset` and the S31 Mwdt's `reset`, this is the model's request; SoCs poll
    /// it in their bus tick to reboot (classic ESP32 does; the interrupt stage needs no path).
    pub wdt_reset: bool,
    /// The WDTCONFIG0 stage action that requested the reset (2 = reset CPU, 3 = reset
    /// system), so the polling SoC can pick the matching reset cause. 0 while none fired.
    pub wdt_reset_action: u32,
    wdt_int_bit: u32, wdt_cfg0: u32, wdt_cfg1: u32, wdt_hold: [u32; 4], wdt_wkey: u32,
    /// RTC calibration rates for RTCCALICFG1's value (XTAL cycles counted over the
    /// programmed number of slow-clock cycles): the shared defaults are the classic
    /// ESP32's (lib.rs XTAL_HZ/RTC_SLOW_HZ); chips with a different XTAL or RC_SLOW
    /// nominal (the H2: 32 MHz XTAL, 136 kHz RC_SLOW, clk_tree_defs.h) set their own
    /// at construction — a wrong pair here skews the guest's `rtc_clk_cal` period
    /// and every slow-clock timeout derived from it (sleep wake targets included).
    pub cali_xtal_hz: u64,
    pub cali_rtc_slow_hz: u64,
    /// Clock-gated (the PMU's HP_SLEEP state gates this block's APB clock on
    /// silicon): timers and the watchdog ladder do not advance. The SoC sets it
    /// for the duration of a modelled sleep; cleared on wake.
    pub frozen: bool,
    /// Cached `(timers mask | wdt bit)` for `irq_sources`, computed once at
    /// construction (both inputs are constructor-fixed): the dispatcher's
    /// before/after source compare reaches here every tick.
    irq_mask: u32,
    wdt_stage: usize, wdt_elapsed: u64, wdt_frac: u64,
}
#[derive(Default, Clone, Copy)]
pub struct Timer { pub config: u32, pub count: u64, pub latch: u64, pub alarm: u64, pub load: u64, pub prescale_acc: u64,
    /// Alarm matches `step` crossed since the owner last drained it (the ETM dispatch on the
    /// C6/P4; other chips never drain it). The `on_alarm` callback still fires once per `step`
    /// call, so interrupt behaviour is unchanged; only this counter sees every autoreload match
    /// a long tick crosses.
    pub alarm_fires: u64,
    /// TnCONFIG.USE_XTAL (bit 9) picks the counter's clock: "1: Use XTAL_CLK as the source clock of timer group. 0: Use
    /// APB_CLK" (IDF v5.5.1 components/soc/esp32s3/register/soc/timer_group_reg.h; esp32c3's is the same). Set on the
    /// chips where the bit selects the clock; the C6 and later select it in PCR, the classic ESP32 has no such bit.
    pub use_xtal_bit: bool }
// The XTAL_CLK a timer selects is half the model's fixed APB_CLK, so it counts at half the rate.
const _: () = assert!(APB_HZ == 2 * XTAL_HZ);
impl Timer {
    pub fn read(&self, o: u32) -> u32 {
        match o { 0x0 => self.config, 0x4 => self.latch as u32, 0x8 => (self.latch >> 32) as u32, 0x10 => self.alarm as u32, 0x14 => (self.alarm >> 32) as u32, 0x18 => self.load as u32, 0x1c => (self.load >> 32) as u32, _ => 0 }
    }
    pub fn write(&mut self, o: u32, v: u32, width_mask: u64) {
        match o {
            0x0 => self.config = v,
            0xc => self.latch = self.count,
            0x10 => self.alarm = (self.alarm & !0xffff_ffff) | v as u64, 0x14 => self.alarm = (self.alarm & 0xffff_ffff) | ((v as u64 & (width_mask >> 32)) << 32),
            0x18 => self.load = (self.load & !0xffff_ffff) | v as u64, 0x1c => self.load = (self.load & 0xffff_ffff) | ((v as u64 & (width_mask >> 32)) << 32),
            0x20 => self.count = self.load,
            _ => {}
        }
    }
    /// Advances by `apb_ticks`, calling `on_alarm` when the alarm fires. Inlined so each caller keeps
    /// its own constant `width_mask` (54 bits on S3/C3/C6, 64 on the classic ESP32).
    #[inline(always)]
    pub fn step(&mut self, apb_ticks: u64, width_mask: u64, mut on_alarm: impl FnMut()) {
        let t = self;
        if t.config & (1 << 31) == 0 { return; }   // TIMG_T0_EN
        let div = t.apb_ticks_per_step();
        t.prescale_acc += apb_ticks;
        let inc = t.config & (1 << 30) != 0;   // TIMG_T0_INCREASE
        let alarm = t.alarm;
        // A one-shot alarm armed at or behind the counter fires at once ("If the current count
        // value has exceeded the alarm value, the alarm event will be triggered immediately",
        // IDF v5.5.1 docs/en/api-reference/peripherals/gptimer.rst). esp-rtos arms 0 ticks, on a
        // counter it has just reset to 0, for a wakeup that is already due.
        // One-shot only, on purpose: an auto-reload alarm armed at or behind the counter still
        // waits for the wrap, because firing it at once would also mean modelling the reload that
        // follows. Nothing arms one there: esp-hal 1.2.2's `PeriodicTimer::start` resets the
        // counter to 0 and arms one period ahead, and IDF's gptimer arms ahead too.
        let reached = if inc { t.count >= alarm } else { t.count <= alarm };
        if t.config & (1 << 10) != 0 && t.config & (1 << 29) == 0 && reached {   // ALARM_EN, no autoreload
            on_alarm();
            t.alarm_fires = t.alarm_fires.saturating_add(1);
            t.config &= !(1 << 10);
        }
        // Below the divisor no counter step is due: keep the residual and skip the division,
        // which a tick shorter than the divisor would otherwise pay for a zero quotient.
        if t.prescale_acc < div { return; }
        let mut steps = t.prescale_acc / div;
        t.prescale_acc %= div;
        // Steps to the alarm from `c`, if counting reaches it (not already at or past it).
        let gap = |c: u64| if inc { alarm.checked_sub(c) } else { c.checked_sub(alarm) }.filter(|&d| d > 0);
        if t.config & (1 << 10) != 0 {   // TIMG_T0_ALARM_EN
            if let Some(d) = gap(t.count).filter(|&d| d <= steps) {
                on_alarm();
                steps -= d;
                if t.config & (1 << 29) != 0 {   // autoreload
                    // q256: a tick can be longer than the reload period, so the steps after the
                    // alarm count from `load` and cross again every `gap(load)` steps.
                    t.count = t.load;
                    if let Some(p) = gap(t.load) { t.alarm_fires = t.alarm_fires.saturating_add(1 + steps / p); steps %= p; } else { t.alarm_fires = t.alarm_fires.saturating_add(1); }
                } else { t.alarm_fires = t.alarm_fires.saturating_add(1); t.count = t.alarm; t.config &= !(1 << 10); }
            }
        }
        t.count = if inc { t.count.wrapping_add(steps) & width_mask } else { t.count.wrapping_sub(steps) & width_mask };
    }
    /// Counter steps to an armed alarm that counting will reach, and the prescaler divider.
    #[inline(always)]
    pub fn alarm_gap(&self) -> Option<(u64, u64)> {
        if self.config & (1 << 31) == 0 || self.config & (1 << 10) == 0 { return None; }   // TIMG_T0_EN, ALARM_EN
        let div = self.apb_ticks_per_step();
        let one_shot = self.config & (1 << 29) == 0;
        let steps = if self.config & (1 << 30) != 0 {
            if self.count >= self.alarm { return one_shot.then_some((0, div)) } else { self.alarm - self.count }
        } else if self.count <= self.alarm { return one_shot.then_some((0, div)) } else { self.count - self.alarm };
        Some((steps, div))
    }
    /// The prescaler's divisor from TnCONFIG.DIVIDER: "when TIMGn_Tx_DIVIDER is either 1 or 2, the
    /// clock divisor is 2; when TIMGn_Tx_DIVIDER is 0, the clock divisor is 65536" (the ESP32 TRM,
    /// 11.2.1, as esp-hal 1.2.2 `src/timer/timg.rs` quotes it and computes its ticks). IDF writes 0
    /// for 65536 and never 1 (IDF v5.5.1 components/hal/esp32s3/include/hal/timer_ll.h).
    #[inline(always)]
    fn divisor(config: u32) -> u64 {
        match (config >> 13) & 0xffff { 0 => 65536, 1 => 2, d => u64::from(d) }
    }
    /// APB ticks per counter step: the divisor, doubled when the timer counts XTAL_CLK.
    #[inline(always)]
    fn apb_ticks_per_step(&self) -> u64 {
        Self::divisor(self.config) << u32::from(self.use_xtal_bit && self.config & (1 << 9) != 0)   // TIMG_T0_USE_XTAL
    }
    /// APB ticks to the alarm, saturating: 64-bit counters (classic ESP32) can be further away
    /// than `u64::MAX` APB ticks.
    pub fn deadline(&self) -> Option<u64> {
        self.alarm_gap().map(|(steps, div)| steps.saturating_mul(div).saturating_sub(self.prescale_acc))
    }
}
impl TimerGroup {
    /// TnCONFIG resets to 0x6000_2000: counting up, auto-reload, divider 1 (IDF v5.5.4
    /// components/soc/esp32s3/register/soc/timer_group_reg.h; the C3's and C6's are the same).
    /// esp-hal keeps the divider it finds, so a zero here (divisor 65536) made every alarm shorter
    /// than 1.6 ms round to zero ticks and never fire.
    pub fn new() -> Self { Self::with_wdt_int_bit(2) }
    /// The watchdog's INT_*_TIMERS bit: 2 where both timers exist (S3, P4 and the classic ESP32),
    /// 1 on the C3/C6, which have one timer per group (IDF v5.5.4
    /// components/soc/esp32{s3,c3,c6}/register/soc/timer_group_reg.h TIMG_WDT_INT_ENA_S, and
    /// esp32p4/register/hw_ver3/soc/timer_group_reg.h). The WDT register offsets (WDTCONFIG0
    /// 0x48, WDTCONFIG1 0x4c, stage holds 0x50..0x5c, WDTFEED 0x60, WDTWPROTECT 0x64), the stage
    /// fields (STG0 bits 30:29, STG1 28:27, STG2 26:25, STG3 24:23; 0 off, 1 interrupt,
    /// 2 reset CPU, 3 reset system), WDT_EN (bit 31), the prescaler (WDTCONFIG1 bits 31:16) and
    /// the hold defaults are the same on all of them. Writing WDTFEED feeds; the WPROTECT key
    /// (0x50d8_3aa1) is stored but not enforced, CONF_UPDATE_EN does not latch a pending copy,
    /// USE_XTAL/flashboot mode are ignored, and the counter counts the APB ticks delivered here
    /// (so on the XTAL-sourced C3/C6/P4 it runs at the APB rate, twice the intended rate on
    /// C3/C6): the ESP-IDF task watchdog unlocks around every access and feeds from idle far
    /// inside its timeout either way (IDF v5.5.4 components/hal/wdt_hal_iram.c,
    /// esp_system/task_wdt/task_wdt_impl_timergroup.c).
    pub fn with_wdt_int_bit(bit: u32) -> Self { Self::with_timers_per_group(bit, 2) }
    /// `timers_per_group` 1 (ESP32-C5: `SOC_TIMER_GROUP_TIMERS_PER_GROUP (1U)`, IDF v5.5.4
    /// soc/esp32c5/include/soc/soc_caps.h:509) or 2 (the default for every other user of this
    /// model); any other value collapses to 2 so no layout is silently invented. The C5's
    /// WDT interrupt is INT bit 2 (soc/esp32c5/register/soc/timer_group_reg.h:483-489,
    /// TIMG_WDT_INT_ENA BIT(2), with only TIMG_T0_INT_ENA BIT(0) beside it) — its register
    /// bit 1 does not exist, so a single-timer group here is built with bit 2.
    pub fn with_timers_per_group(bit: u32, timers_per_group: u8) -> Self {
        let t = Timer { config: 0x6000_2000, ..Timer::default() };
        let timers = if timers_per_group == 1 { 1 } else { 2 };
        let wdt_bit = if bit == 1 { 1 } else { 2 };
        TimerGroup { ram: RegRam::new(), timers_per_group: timers, t: [t; 2], int_raw: 0, int_ena: 0, wdt_reset: false, wdt_reset_action: 0,
                     wdt_int_bit: wdt_bit, irq_mask: ((1 << timers) - 1) | (1 << wdt_bit), wdt_cfg0: 0x4c000, wdt_cfg1: 1 << 16,
                     wdt_hold: [26_000_000, 134_217_727, 1_048_575, 1_048_575], wdt_wkey: 0,
                     wdt_stage: 0, wdt_elapsed: 0, wdt_frac: 0, cali_xtal_hz: XTAL_HZ, cali_rtc_slow_hz: RTC_SLOW_HZ, frozen: false }
    }
    fn wdt_counter_reset(&mut self) { self.wdt_stage = 0; self.wdt_elapsed = 0; self.wdt_frac = 0; }
    /// WDTFEED: restart the stage ladder (the raw bits stay until INT_CLR, as the handler's
    /// feed-then-clear sequence in `wdt_hal_handle_intr` expects).
    fn wdt_feed(&mut self) { self.wdt_counter_reset(); self.wdt_reset = false; self.wdt_reset_action = 0; }
    #[inline(always)]
    fn wdt_prescale(&self) -> u64 { ((self.wdt_cfg1 >> 16) & 0xffff).max(1) as u64 }
    #[inline(always)]
    pub fn tick_wdt(&mut self, apb_ticks: u64) {
        if self.wdt_cfg0 >> 31 == 0 || self.wdt_reset || self.wdt_stage >= 4 { return; }
        let prescale = self.wdt_prescale();
        self.wdt_frac = self.wdt_frac.saturating_add(apb_ticks);
        // Prescale 1 (the reset/feed value of WDTCONFIG1) needs no divide pair: the
        // quotient is the whole accumulator and the remainder modulo 1 is 0. The
        // general path pays a u64 divide+modulo on every APB tick (~150M calls in
        // the C3 hello across both groups; tick_wdt was 6.0% of sampled host time
        // in the base binary and 9.8% in the current-tip binary).
        let steps = if prescale == 1 {
            let steps = self.wdt_frac;
            self.wdt_frac = 0;
            steps
        } else if self.wdt_frac < prescale {
            // Below one prescaled step a tick round owes the watchdog nothing: the
            // divide would yield 0 and keep the remainder, so compare instead. (The
            // hello's armed prescaler is > 1, and a 64-cycle round delivers 32 APB
            // ticks, so most rounds land here; the divide line still showed in the
            // post-fast-path profile.)
            0
        } else {
            let steps = self.wdt_frac / prescale;
            self.wdt_frac %= prescale;
            steps
        };
        self.wdt_elapsed = self.wdt_elapsed.saturating_add(steps);
        // Each stage's hold is the duration it lasts (the S31 Mwdt's ladder), so a stage
        // interrupt the handler feeds restarts at stage 0 while an unhandled one walks on.
        while self.wdt_stage < 4 && self.wdt_elapsed >= self.wdt_hold[self.wdt_stage] as u64 {
            let stage = self.wdt_stage;
            self.wdt_elapsed -= self.wdt_hold[stage] as u64;
            self.wdt_stage += 1;
            match (self.wdt_cfg0 >> (29 - 2 * stage as u32)) & 3 {
                1 => self.int_raw |= 1 << self.wdt_int_bit,
                2 if self.wdt_cfg0 & (3 << 12) != 0 => { self.wdt_reset = true; self.wdt_reset_action = 2; }   // APPCPU/PROCPU_RESET_EN
                3 => { self.wdt_reset = true; self.wdt_reset_action = 3; }
                _ => {}
            }
            if self.wdt_reset { break; }
        }
    }
    /// The S3's and C3's group, whose TnCONFIG.USE_XTAL selects XTAL_CLK. esp-hal 1.2.3 sets it on
    /// `TimerGroup::new` (`TimgFunctionClockConfig` defaults to `XtalClk`, src/soc/esp32s3/clocks.rs
    /// `configure_function_clock_impl`); IDF's gptimer keeps APB_CLK, its default source
    /// (`GPTIMER_CLK_SRC_DEFAULT`, components/soc/esp32s3/include/soc/clk_tree_defs.h). This fork's
    /// constructors are parameterised by watchdog interrupt bit, hence the `_int_bit` form
    /// (2 = S3, 1 = C3); `with_use_xtal()` is the S3's.
    pub fn with_use_xtal() -> Self { Self::with_use_xtal_int_bit(2) }
    pub fn with_use_xtal_int_bit(bit: u32) -> Self {
        let mut g = Self::with_wdt_int_bit(bit);
        for t in &mut g.t { t.use_xtal_bit = true; }
        g
    }
    pub fn wdt_config0(&self) -> u32 { self.wdt_cfg0 }
    /// APB ticks to the current stage boundary, for `next_deadline` and the classic adapter.
    #[inline(always)]
    pub fn wdt_deadline(&self) -> Option<u64> {
        if self.frozen || self.wdt_cfg0 >> 31 == 0 || self.wdt_reset || self.wdt_stage >= 4 { return None; }
        let remain = (self.wdt_hold[self.wdt_stage] as u64).saturating_sub(self.wdt_elapsed);
        Some(remain.saturating_mul(self.wdt_prescale()).saturating_sub(self.wdt_frac))
    }
    #[inline(always)]
    pub fn tick(&mut self, apb_ticks: u64) {
        if self.frozen { return; }
        // Const-indexed steps (the dynamic range/slice forms de-inlined this
        // into per-tick outlined calls in the dispatcher): 1-timer groups skip T1.
        let int_raw = &mut self.int_raw;
        match self.timers_per_group {
            1 => self.t[0].step(apb_ticks, (1 << 54) - 1, || *int_raw |= 1),
            _ => {
                self.t[0].step(apb_ticks, (1 << 54) - 1, || *int_raw |= 1);
                self.t[1].step(apb_ticks, (1 << 54) - 1, || *int_raw |= 1 << 1);
            }
        }
        self.tick_wdt(apb_ticks);
    }
    pub fn read(&mut self, off: u32) -> u32 {
        let (i, o) = if off < 0x24 { (0usize, off) } else if off < 0x48 { (1usize, off - 0x24) } else { (2, off) };
        if i == 1 && self.timers_per_group == 1 { return 0; }   // no T1 on a single-timer group
        if i < 2 {
            return self.t[i].read(o);
        }
        match off {
            0x68 => (self.ram.read(off) & !(1 << 15)) | (1 << 15),                       // RTCCALICFG: always RDY
            0x6c => { let n = (self.ram.read(0x68) >> 16) & 0x7fff; ((n as u64 * self.cali_xtal_hz / self.cali_rtc_slow_hz.max(1)) as u32) << 7 }   // RTCCALICFG1 value
            0x48 => self.wdt_cfg0, 0x4c => self.wdt_cfg1,
            0x50 | 0x54 | 0x58 | 0x5c => self.wdt_hold[((off - 0x50) / 4) as usize], 0x64 => self.wdt_wkey,
            0x70 => self.int_ena, 0x74 => self.int_raw, 0x78 => self.int_raw & self.int_ena,
            0xf8 => 0x2006191,
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        let (i, o) = if off < 0x24 { (0usize, off) } else if off < 0x48 { (1usize, off - 0x24) } else { (2, off) };
        if i == 1 && self.timers_per_group == 1 { return; }   // no T1 on a single-timer group
        if i < 2 {
            self.t[i].write(o, v, (1 << 54) - 1);
            return;
        }
        match off {
            // Toggling WDT_EN restarts the countdown, as a feed does; the stage fields in the
            // same write are kept either way.
            0x48 => { let edge = (self.wdt_cfg0 ^ v) & (1 << 31) != 0; self.wdt_cfg0 = v; if edge { self.wdt_counter_reset(); } }
            0x4c => { self.wdt_cfg1 = v; if v & 1 != 0 { self.wdt_frac = 0; } }   // DIVCNT_RST (C3/C6/P4)
            0x50 | 0x54 | 0x58 | 0x5c => self.wdt_hold[((off - 0x50) / 4) as usize] = v,
            0x60 => { self.ram.write(off, v); self.wdt_feed(); }
            0x64 => self.wdt_wkey = v,
            0x70 => self.int_ena = v, 0x7c => self.int_raw &= !v,
            _ => self.ram.write(off, v),
        }
    }
}
impl Default for TimerGroup { fn default() -> Self { Self::new() } }

impl Device for TimerGroup {
    fn read(&mut self, off: u32) -> u32 { TimerGroup::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { TimerGroup::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { (self.int_raw & self.int_ena & self.irq_mask) as u64 }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Apb) }
    #[inline(always)]
    fn tick(&mut self, apb_ticks: u64) { TimerGroup::tick(self, apb_ticks) }
    /// APB ticks until the earliest armed alarm or watchdog stage boundary.
    fn has_deadline(&self) -> bool { true }
    #[inline(always)]
    fn next_deadline(&self) -> Option<u64> {
        if self.frozen { return None; }
        let mut best: Option<u64> = None;
        for (i, t) in self.t.iter().enumerate() {
            if i >= self.timers_per_group as usize { break; }
            let Some((steps, div)) = t.alarm_gap() else { continue };
            let apb = (steps * div).saturating_sub(t.prescale_acc);
            best = Some(best.map_or(apb, |b| b.min(apb)));
        }
        if let Some(apb) = self.wdt_deadline() { best = Some(best.map_or(apb, |b| b.min(apb))); }
        best
    }
}

#[cfg(test)]
mod prescaler_tests {
    use super::Timer;
    use super::{TimerGroup, RTC_SLOW_HZ, XTAL_HZ};

    /// `Timer::step` as it was before the sub-divisor early return: it always divides.
    fn reference(t: &mut Timer, apb_ticks: u64, width_mask: u64, alarms: &mut u32) {
        if t.config & (1 << 31) == 0 { return; }
        let div = Timer::divisor(t.config);
        t.prescale_acc += apb_ticks;
        let mut steps = t.prescale_acc / div;
        t.prescale_acc %= div;
        let inc = t.config & (1 << 30) != 0;
        let alarm = t.alarm;
        let reached = if inc { t.count >= alarm } else { t.count <= alarm };
        if t.config & (1 << 10) != 0 && t.config & (1 << 29) == 0 && reached {
            *alarms += 1;
            t.config &= !(1 << 10);
        }
        if steps == 0 { return; }
        let gap = |c: u64| if inc { alarm.checked_sub(c) } else { c.checked_sub(alarm) }.filter(|&d| d > 0);
        if t.config & (1 << 10) != 0 {
            if let Some(d) = gap(t.count).filter(|&d| d <= steps) {
                *alarms += 1;
                steps -= d;
                if t.config & (1 << 29) != 0 {
                    t.count = t.load;
                    if let Some(p) = gap(t.load) { steps %= p; }
                } else { t.count = t.alarm; t.config &= !(1 << 10); }
            }
        }
        t.count = if inc { t.count.wrapping_add(steps) & width_mask } else { t.count.wrapping_sub(steps) & width_mask };
    }

    fn state(t: &Timer, alarms: u32) -> (u32, [u64; 5], u32) {
        (t.config, [t.count, t.latch, t.alarm, t.load, t.prescale_acc], alarms)
    }

    #[test]
    fn short_prescaler_advances_match_division_reference() {
        // Divider fields 0 and 1 encode 65536 and 2. A rewritten divider can leave a residual at
        // or above the new divisor; a zero-tick step must still consume it.
        for field in [0u32, 1, 2, 3, 40, 80, 65535] {
            let div = Timer::divisor(field << 13);
            for mask in [(1u64 << 54) - 1, u64::MAX] {
                for flags in 0..16u32 {
                    for residual in [0, div - 1, div, 2 * div + 1] {
                        for alarm in [97, 100, 103] {
                            let config = (field << 13) | ((flags & 1) << 31) | (((flags >> 1) & 1) << 30) | (((flags >> 2) & 1) << 29) | (((flags >> 3) & 1) << 10);
                            let mut a = Timer { config, count: 100, latch: 123, alarm, load: 100, prescale_acc: residual, alarm_fires: 0, use_xtal_bit: false };
                            let mut b = a;
                            let (mut got, mut want) = (0, 0);
                            for ticks in [0, 1, div - 1, 1, div, 3 * div, u32::MAX as u64] {
                                a.step(ticks, mask, || got += 1);
                                reference(&mut b, ticks, mask, &mut want);
                                assert_eq!(state(&a, got), state(&b, want), "field={field} flags={flags} residual={residual} alarm={alarm} ticks={ticks}");
                            }
                        }
                    }
                }
            }
        }
        let mut seed = 0x1234_5678_9abc_def0u64;
        for i in 0..100_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut a = Timer { config: seed as u32, count: seed.rotate_left(7), latch: seed, alarm: seed.rotate_left(23), load: seed.rotate_left(41), prescale_acc: (seed >> 32) & 0x1ffff, alarm_fires: 0, use_xtal_bit: false };
            let mut b = a;
            let (mut got, mut want) = (0, 0);
            let mask = if i & 1 == 0 { u64::MAX } else { (1u64 << 54) - 1 };
            let ticks = (seed >> 13) & 0x3ffff;
            a.step(ticks, mask, || got += 1);
            reference(&mut b, ticks, mask, &mut want);
            assert_eq!(state(&a, got), state(&b, want), "case={i}");
        }
    }

    /// RTCCALICFG1's value is the XTAL cycles counted over the programmed number
    /// of slow-clock cycles (MAX at RTCCALICFG bits 22:16, value at bits 22:7):
    /// the shared classic pair by default, the chip's own pair when set (the H2:
    /// 32 MHz / 136 kHz — with the classic pair its `rtc_clk_cal` period is off by
    /// ~12% and a 500 ms sleep target lands at ~440 ms of slow-clock time).
    #[test]
    fn rtccali_value_uses_the_instance_rates() {
        let mut g = TimerGroup::new();
        g.write(0x68, 10 << 16); // CALI_MAX = 10 slow cycles
        assert_eq!(g.read(0x6c), (((10u64 * XTAL_HZ / RTC_SLOW_HZ) as u32) << 7), "shared classic defaults");
        g.cali_xtal_hz = 32_000_000;
        g.cali_rtc_slow_hz = 136_000;
        assert_eq!(g.read(0x6c), (((10u64 * 32_000_000 / 136_000) as u32) << 7), "H2 silicon pair");
    }

    /// A frozen group (PMU-gated clock) neither counts its timers nor advances
    /// the watchdog ladder, and reports no deadline.
    #[test]
    fn frozen_group_does_not_tick() {
        use crate::Device as _;
        let mut g = TimerGroup::new();
        g.write(0x10, 5); // T0 alarm
        g.write(0x00, (1 << 31) | (1 << 30) | (1 << 10) | (10 << 13)); // T0 enable + increase + alarm_en, divider 10
        assert_eq!(g.next_deadline(), Some(50));
        g.frozen = true;
        assert_eq!(g.next_deadline(), None);
        g.tick(100);
        assert_eq!(g.t[0].count, 0, "timer did not count while frozen");
        assert_eq!(g.int_raw & 1, 0, "no alarm fired while frozen");
        g.frozen = false;
        g.tick(100);
        assert_ne!(g.int_raw & 1, 0, "alarm fires again after thaw");
    }

    #[test]
    fn use_xtal_halves_the_count_rate_on_the_s3_and_c3_only() {
        use super::TimerGroup;
        use crate::{APB_HZ, XTAL_HZ};
        // Enabled, up, one-shot alarm, divider 2, alarm 10: 20 APB ticks on APB_CLK, 40 on XTAL_CLK.
        let cfg = (1 << 31) | (1 << 30) | (1 << 10) | (2 << 13);
        let fires_after = |mut g: TimerGroup, config: u32| {
            g.write(0x0, config); g.write(0x10, 10); g.write(0x70, 1);
            let deadline = g.t[0].deadline();
            let ticks = (1..=100).find(|_| { g.tick(1); g.int_raw & 1 != 0 });
            assert_eq!(ticks, deadline, "the deadline matches when the alarm fires");
            (ticks, g.t[0].count)
        };
        assert_eq!(fires_after(TimerGroup::with_use_xtal(), cfg | (1 << 9)), (Some(40), 10), "XTAL_CLK: half the APB rate");
        assert_eq!(fires_after(TimerGroup::with_use_xtal(), cfg), (Some(20), 10), "APB_CLK");
        assert_eq!(fires_after(TimerGroup::new(), cfg | (1 << 9)), (Some(20), 10), "no USE_XTAL on this chip: bit 9 is ignored");
        assert_eq!(APB_HZ / XTAL_HZ, 2);
        // A 500 ms period as esp-hal programs it (divider 2, XTAL_CLK: 20 MHz) takes 500 ms of APB ticks.
        let mut g = TimerGroup::with_use_xtal();
        g.write(0x0, cfg | (1 << 9)); g.write(0x10, 10_000_000); g.write(0x70, 1);
        g.tick(APB_HZ / 2 - 1); assert_eq!(g.int_raw & 1, 0, "not before 500 ms");
        g.tick(1); assert_eq!(g.int_raw & 1, 1, "at 500 ms");
    }
}
