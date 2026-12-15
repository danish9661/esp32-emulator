//! LEDC0 and LEDC1: eight low-speed channels and four timers each (soc/esp32s31 ledc_reg.h,
//! reg_base.h DR_REG_LEDC0_BASE / DR_REG_LEDC1_BASE; IDF v6.1 esp_hal_ledc/esp32s31 hal/ledc_ll.h).
//!
//! Modelled: the duty in effect (DUTY_R) and its hardware fades. A duty update (DUTY_START,
//! CONF1 bit 31) loads DUTY as the starting duty and runs the channel's gamma ranges
//! (GAMMA_CONF ENTRY_NUM at 0x100 + 4n; range words at 0x400 + 0x40n: DUTY_INC bit 0,
//! DUTY_CYCLE bits 10:1, SCALE bits 20:11, DUTY_NUM bits 30:21): every DUTY_CYCLE PWM periods
//! the duty moves by SCALE, DUTY_NUM times per range, and the last range raises
//! DUTY_CHNG_END_CHn (INT_RAW bit 4 + n). IDF's `ledc_update_duty` for a plain duty is such an
//! update too (one range, DUTY_NUM 1, SCALE 0), and its fade ISR waits for that interrupt
//! (`ledc_fade_start(.., LEDC_FADE_WAIT_DONE)`).
//!
//! The PWM period comes from the channel's timer (TIMERn_CONF: DUTY_RES bits 4:0, CLK_DIV
//! bits 22:5 with 8 fraction bits, PAUSE bit 23, RST bit 24) and the group's source clock
//! (HP_SYS_CLKRST LEDC_CTRL0 LEDCn_CLK_SRC_SEL: 0 XTAL, 1 RC_FAST, 2 PLL_F80M; `ledc_ll_set_slow_clk_sel`).
//! A paused or reset timer holds the fade, as does a gamma pause (CHn_GAMMA_CONF
//! GAMMA_PAUSE bit 5, cleared by GAMMA_RESUME bit 6; GAMMA_RESTART rewinds a
//! running fade to its first range). The timer counter itself is also tracked
//! (`timer_phase`, in counter*divisor units, read back at TIMERn_VALUE): each wrap counters
//! a TIME_OVF ETM event, each CMP-register match a TIMER_CMP event, and each channel with
//! OVF_CNT_EN counts wraps toward an OVF_CNT_PLS pulse every OVF_NUM+1 wraps (wave 2; the
//! overflow interrupts' raw bits stay unmodelled, as with the wave-1 duty-end counter).
//! Not modelled: the waveform itself (a board sees a pin on or off), HPOINT, sleep retention.
//! Everything else is register storage.

/// LEDC0, LEDC1.
pub const BASE: [u32; 2] = [0x2039_2000, 0x2039_c000];
/// HP_SYS_CLKRST LEDC_CTRL0 (hp_sys_clkrst_reg.h, DR_REG_HP_SYS_CLKRST_BASE 0x2058_7000 + 0x148).
pub const CLK_CTRL: u32 = 0x2058_7148;
/// INT_RAW, INT_ST, INT_ENA, INT_CLR.
const INT_RAW: u32 = 0xc0;
const INT_ST: u32 = 0xc4;
const INT_ENA: u32 = 0xc8;
const INT_CLR: u32 = 0xcc;
const GAMMA_CONF: u32 = 0x100;
const GAMMA_RAM: u32 = 0x400;
/// The duty register's fraction bits (DUTY_CH0 is duty << 4, `ledc_ll_set_duty_int_part`).
const FRACTION: u32 = 4;
const DUTY_MASK: u32 = 0x1ff_ffff;

/// The group whose register block holds `address`.
pub fn group(address: u32) -> Option<usize> { BASE.iter().position(|&b| address & !0xfff == b) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fade {
    /// the range running, of `ranges`
    range: u32,
    ranges: u32,
    /// steps left in this range
    steps: u32,
    /// CPU cycles run since the last step
    elapsed: u64,
}

#[derive(Clone)]
pub struct Group {
    regs: Vec<u32>,
    duty_r: [u32; 8],
    fade: [Option<Fade>; 8],
    raw: u32,
    /// Duty-change ends per channel since the bus ETM dispatch last drained them
    /// (EVT_DUTY_CHNG_END_CHn, soc_etm_source.h:33-40/:57-64); `raw` is unchanged.
    pub etm_fires: [u64; 8],
    /// OVF_CNT_PLS pulses per channel (EVT_OVF_CNT_PLS_CHn, soc_etm_source.h:41-48/:65-72).
    pub etm_ovf_fires: [u64; 8],
    /// Timer wraps per timer (EVT_TIME_OVF_TIMERn, :49-52/:73-76).
    pub etm_time_ovf_fires: [u64; 4],
    /// CMP matches per timer (EVT_TIMERn_CMP, :53-56/:77-80), against TIMERn_CMP at 0x140+4n.
    pub etm_timer_cmp_fires: [u64; 4],
    /// Timer counter phase in counter*CLK_DIV units (modulus CLK_DIV * 2^DUTY_RES); the
    /// counter value reads back at TIMERn_VALUE (0xa4+8n, ledc_reg.h TIMER0_CNT).
    timer_phase: [u64; 4],
    /// Sub-unit remainder of the phase delta (numerator over cpu_hz), per timer.
    timer_rem: [u64; 4],
    /// Overflow counter per channel (CONF0 OVF_NUM/OVF_CNT_EN, ledc_reg.h CHn_CONF):
    /// wraps since the last OVF_CNT_PLS pulse.
    ovf_cnt: [u32; 8],
    /// Gamma-paused channels (CHn_GAMMA_CONF PAUSE/RESUME WT bits 5/6): a duty
    /// change on such a channel holds while its timer keeps counting.
    gamma_paused: [bool; 8],
}

impl Default for Group {
    fn default() -> Self { Self { regs: vec![0; 0x400], duty_r: [0; 8], fade: [None; 8], raw: 0, etm_fires: [0; 8], etm_ovf_fires: [0; 8], etm_time_ovf_fires: [0; 4], etm_timer_cmp_fires: [0; 4], timer_phase: [0; 4], timer_rem: [0; 4], ovf_cnt: [0; 8], gamma_paused: [false; 8] } }
}

impl Group {
    fn reg(&self, off: u32) -> u32 { self.regs[(off as usize >> 2) & 0x3ff] }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            o if o < 8 * 0x14 && o % 0x14 == 0x10 => self.duty_r[(o / 0x14) as usize],
            o if (0xa4..0xc0).contains(&o) && o % 8 == 4 => self.timer_counter(((o - 0xa4) / 8) as usize),
            INT_RAW => self.raw,
            INT_ST => self.raw & self.reg(INT_ENA),
            INT_CLR => 0,
            _ => self.reg(off),
        }
    }

    pub fn write(&mut self, off: u32, value: u32) {
        let idx = (off as usize >> 2) & 0x3ff;
        match off {
            INT_RAW | INT_ST => {}
            INT_CLR => self.raw &= !value,
            o if o < 8 * 0x14 => {
                let ch = (o / 0x14) as usize;
                match o % 0x14 {
                    // CONF0: PARA_UP (bit 4) clears itself. A plain update without DUTY_START
                    // puts DUTY in effect, unless an update is already running.
                    0x0 => {
                        // PARA_UP (bit 4) and OVF_CNT_RESET (bit 16) are WT/self-clearing
                        // (ledc_reg.h CHn_CONF0); the reset also clears the ovf counter.
                        self.regs[idx] = value & !((1 << 4) | (1 << 16));
                        if value & (1 << 16) != 0 { self.ovf_cnt[ch] = 0; }
                        if value & 1 << 4 != 0 && self.fade[ch].is_none() { self.duty_r[ch] = self.reg(o + 8) & DUTY_MASK; }
                    }
                    // CONF1: DUTY_START (bit 31) clears itself and starts the duty change.
                    0xc => {
                        self.regs[idx] = value & !(1 << 31);
                        if value & 1 << 31 != 0 { self.start(ch); }
                    }
                    0x10 => {}
                    _ => self.regs[idx] = value,
                }
            }
            // TIMERn_CONF: PARA_UP (bit 26) clears itself; RST (bit 24) zeroes the counter.
            o if (0xa0..0xc0).contains(&o) && o % 8 == 0 => {
                self.regs[idx] = value & !(1 << 26);
                if value & (1 << 24) != 0 { let t = ((o - 0xa0) / 8) as usize; self.timer_phase[t] = 0; self.timer_rem[t] = 0; }
            }
            // CHn_GAMMA_CONF (0x100+4n): GAMMA_PAUSE (bit 5) / GAMMA_RESUME (bit 6)
            // are WT (ledc_reg.h:1868ff); they hold/release the channel's fade.
            o if (0x100..0x120).contains(&o) && o % 4 == 0 => {
                let ch = ((o - 0x100) / 4) as usize;
                if value & (1 << 5) != 0 { self.gamma_paused[ch] = true; }
                if value & (1 << 6) != 0 { self.gamma_paused[ch] = false; }
                self.regs[idx] = value & !((1 << 5) | (1 << 6));
            }
            _ => self.regs[idx] = value,
        }
    }

    fn start(&mut self, ch: usize) {
        let base = ch as u32 * 0x14;
        self.duty_r[ch] = self.reg(base + 8) & DUTY_MASK;
        let ranges = (self.reg(GAMMA_CONF + ch as u32 * 4) & 0x1f).max(1);
        self.fade[ch] = Some(Fade { range: 0, ranges, steps: self.range(ch, 0).3, elapsed: 0 });
        self.finish_empty_ranges(ch);
    }

    /// (increase, cycles, scale, steps) of range `r`.
    fn range(&self, ch: usize, r: u32) -> (bool, u32, u32, u32) {
        let w = self.reg(GAMMA_RAM + ch as u32 * 0x40 + r * 4);
        (w & 1 != 0, (w >> 1) & 0x3ff, (w >> 11) & 0x3ff, (w >> 21) & 0x3ff)
    }

    /// Moves past ranges with no steps left; the last one ends the change.
    fn finish_empty_ranges(&mut self, ch: usize) {
        while let Some(f) = self.fade[ch] {
            if f.steps != 0 { return; }
            if f.range + 1 < f.ranges {
                let next = f.range + 1;
                self.fade[ch] = Some(Fade { range: next, steps: self.range(ch, next).3, elapsed: 0, ..f });
            } else {
                self.fade[ch] = None;
                self.raw |= 1 << (4 + ch);
                self.etm_fires[ch] = self.etm_fires[ch].saturating_add(1);
            }
        }
    }

    /// Current counter value of timer `t` (TIMERn_VALUE, ledc_reg.h:1056-1063 for t=0):
    /// phase/divisor, 0 for an unconfigured timer (res 0 or divisor < 1.0).
    pub fn timer_counter(&self, t: usize) -> u32 {
        if t >= 4 { return 0; }
        let conf = self.reg(0xa0 + 8 * t as u32);
        let (res, div) = (conf & 0x1f, u64::from((conf >> 5) & 0x3_ffff));
        if res == 0 || div < 256 { return 0; }
        ((self.timer_phase[t] / div) % (1u64 << res)) as u32
    }

    /// ETM task TIMERn_CAP: latch the timer counter into TIMERn_CNT_CAP (0x150+4n,
    /// ledc_reg.h:2956ff; RO storage here).
    pub fn etm_timer_cap(&mut self, t: usize) {
        if t < 4 { let v = self.timer_counter(t); self.regs[((0x150 + 4 * t as u32) as usize >> 2) & 0x3ff] = v; }
    }

    /// (Re)start generation of channel `ch`'s fading from the DUTY register
    /// value, reading the gamma ranges (direction/cycle/SCALE/steps) live
    /// from GAMMA_RAM — the words the guest last programmed.
    fn restart_fade(&mut self, ch: usize) {
        let base = ch as u32 * 0x14;
        self.duty_r[ch] = self.reg(base + 8) & DUTY_MASK;
        let ranges = (self.reg(GAMMA_CONF + ch as u32 * 4) & 0x1f).max(1);
        self.fade[ch] = Some(Fade { range: 0, ranges, steps: self.range(ch, 0).3, elapsed: 0 });
        self.finish_empty_ranges(ch);
    }

    /// ETM task GAMMA_RESTART_CHn: rewind a running duty change to its first
    /// range at the DUTY register value (a finished or absent change has
    /// nothing to restart; a gamma pause is kept until GAMMA_RESUME).
    pub fn etm_gamma_restart(&mut self, ch: usize) {
        if ch >= 8 || self.fade[ch].is_none() { return; }
        self.restart_fade(ch);
    }

    /// ETM task DUTY_SCALE_UPDATE_CHn (S31 TRM §30.5): restart generation of
    /// the fading PWM according to the newly configured GAMMA_SCALE. Unlike
    /// GAMMA_RESTART this starts a fade even when none is running (the
    /// intended sequence is: fade ends, guest reprograms the GAMMA_RAM
    /// scale, task restarts generation with it). There is no shadow duty/
    /// scale register to latch (ledc_reg.h EVT_TASK_EN0 bit 24+n is the
    /// receive enable only); the ranges are read live, as in `start`.
    pub fn etm_duty_scale_update(&mut self, ch: usize) {
        if ch < 8 { self.restart_fade(ch); }
    }

    /// Advances every timer counter by `cycles` CPU cycles, countering TIME_OVF wraps,
    /// TIMER_CMP matches against TIMERn_CMP (0x140+4n, ledc_reg.h:2908ff) and, per channel
    /// with OVF_CNT_EN (CONF0 bit 15), OVF_CNT_PLS pulses every OVF_NUM+1 wraps (CONF0
    /// bits 14:5, ledc_reg.h:63-75). Paused/reset/unclocked timers hold. The phase is kept
    /// in counter*divisor units so the counter tick rate (source*256/divisor) is exact:
    /// delta = cycles*source*256/cpu_hz with the remainder carried per timer.
    fn advance_timers(&mut self, cycles: u64, source_hz: u64, cpu_hz: u64) {
        if cycles == 0 || source_hz == 0 || cpu_hz == 0 { return; }
        for t in 0..4 {
            let conf = self.reg(0xa0 + 8 * t as u32);
            if conf & (3 << 23) != 0 { continue; }
            let (res, div) = (conf & 0x1f, u64::from((conf >> 5) & 0x3_ffff));
            if res == 0 || div < 256 { continue; }
            let modulus = div * (1u64 << res);
            let num = cycles as u128 * source_hz as u128 * 256 + self.timer_rem[t] as u128;
            let delta = num / cpu_hz as u128;
            self.timer_rem[t] = (num % cpu_hz as u128) as u64;
            let old = self.timer_phase[t] as u128;
            let total = old + delta;
            let wraps = total / modulus as u128;
            self.timer_phase[t] = (total % modulus as u128) as u64;
            // CMP crossings of k*modulus + cmp*divisor in (old, total] (cmp 0 hits at wraps).
            let (cmp, counts) = (u64::from(self.reg(0x140 + 4 * t as u32) & 0xfffff), 1u128 << res);
            if u128::from(cmp) < counts {
                let target = cmp as u128 * div as u128;
                let hits = if target == 0 { wraps } else {
                    let first = if target > old { target } else { target + modulus as u128 * ((old - target) / modulus as u128 + 1) };
                    if first > total { 0 } else { (total - first) / modulus as u128 + 1 }
                };
                self.etm_timer_cmp_fires[t] = self.etm_timer_cmp_fires[t].saturating_add(hits.min(u128::from(u64::MAX)) as u64);
            }
            if wraps == 0 { continue; }
            self.etm_time_ovf_fires[t] = self.etm_time_ovf_fires[t].saturating_add(wraps.min(u128::from(u64::MAX)) as u64);
            for ch in 0..8 {
                let conf0 = self.reg(ch as u32 * 0x14);
                if conf0 & 3 != t as u32 || conf0 & (1 << 15) == 0 { continue; }
                let every = u128::from(((conf0 >> 5) & 0x3ff) + 1);
                let all = u128::from(self.ovf_cnt[ch]) + wraps;
                self.etm_ovf_fires[ch] = self.etm_ovf_fires[ch].saturating_add((all / every).min(u128::from(u64::MAX)) as u64);
                self.ovf_cnt[ch] = (all % every) as u32;
            }
        }
    }

    /// CPU cycles per PWM period of the channel's timer, None while it is paused, held in
    /// reset or unclocked.
    fn period_cycles(&self, ch: usize, source_hz: u64, cpu_hz: u64) -> Option<u64> {
        let timer = self.reg(ch as u32 * 0x14) & 3;
        let conf = self.reg(0xa0 + timer * 8);
        if conf & (3 << 23) != 0 || source_hz == 0 { return None; }
        let (res, div) = (conf & 0x1f, u64::from((conf >> 5) & 0x3_ffff));
        if res == 0 || div < 256 { return None; }
        let cycles = (u128::from(cpu_hz) * (1u128 << res) * u128::from(div)).div_ceil(256 * u128::from(source_hz));
        Some((cycles as u64).max(1))
    }

    /// Runs the duty changes for `cycles` CPU cycles; true when one ended.
    pub fn advance(&mut self, cycles: u64, source_hz: u64, cpu_hz: u64) -> bool {
        self.advance_timers(cycles, source_hz, cpu_hz);
        let raw = self.raw;
        for ch in 0..8 {
            if self.fade[ch].is_none() || self.gamma_paused[ch] { continue; }
            let Some(period) = self.period_cycles(ch, source_hz, cpu_hz) else { continue };
            // Cycles left over at the end of a range carry into the next one.
            let mut budget = cycles;
            while let Some(mut f) = self.fade[ch] {
                let (inc, cyc, scale, _) = self.range(ch, f.range);
                let every = period * u64::from(cyc.max(1));
                f.elapsed += std::mem::take(&mut budget);
                let due = (f.elapsed / every).min(u64::from(f.steps)) as u32;
                if due == 0 { self.fade[ch] = Some(f); break; }
                let delta = u64::from(scale << FRACTION) * u64::from(due);
                let duty = u64::from(self.duty_r[ch]);
                self.duty_r[ch] = if inc { (duty + delta).min(u64::from(DUTY_MASK)) } else { duty.saturating_sub(delta) } as u32;
                f.elapsed -= every * u64::from(due);
                f.steps -= due;
                if f.steps != 0 { self.fade[ch] = Some(f); break; }
                budget = std::mem::take(&mut f.elapsed);
                self.fade[ch] = Some(f);
                self.finish_empty_ranges(ch);
            }
        }
        self.raw != raw
    }

    /// CPU cycles until the next duty step of a running change.
    pub fn cycles_until_step(&self, source_hz: u64, cpu_hz: u64) -> Option<u64> {
        (0..8).filter_map(|ch| {
            if self.gamma_paused[ch] { return None; }
            let f = self.fade[ch]?;
            let every = self.period_cycles(ch, source_hz, cpu_hz)? * u64::from(self.range(ch, f.range).1.max(1));
            Some(every.saturating_sub(f.elapsed).max(1))
        }).min()
    }

    pub fn irq(&self) -> bool { self.raw & self.reg(INT_ENA) != 0 }
    pub fn running(&self) -> bool { self.fade.iter().any(Option::is_some) }
}

/// Both groups and the source clock their timers count.
#[derive(Clone, Default)]
pub struct Ledc {
    pub groups: [Group; 2],
}

impl Ledc {
    /// The group's source clock from HP_SYS_CLKRST LEDC_CTRL0 (`clk_ctrl`).
    pub fn source_hz(group: usize, clk_ctrl: u32, rc_fast_hz: u64) -> u64 {
        match (clk_ctrl >> if group == 0 { 3 } else { 9 }) & 3 { 0 => 40_000_000, 1 => rc_fast_hz, 2 => 80_000_000, _ => 0 }
    }
    pub fn running(&self) -> bool { self.groups.iter().any(Group::running) }
    pub fn irqs(&self) -> [bool; 2] { [self.groups[0].irq(), self.groups[1].irq()] }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CPU: u64 = 320_000_000;

    /// Timer 1 at 8 bits and 100 kHz from PLL_F80M (divider 80 MHz / 256 / 100 kHz = 3.125,
    /// 800 in 10.8 fixed point), channel 1 on it: the Mosaico BSP's VCC_3V3 soft start.
    fn ramp_group() -> Group {
        let mut g = Group::default();
        g.write(0xa0 + 8, 8 | (800 << 5) | (1 << 26));
        g.write(0x14, 1 | (1 << 2));
        g
    }

    /// `ledc_set_fade_with_time(0 -> 255, 50 ms)` at 100 kHz: 5000 periods over 255 steps of 1
    /// gives DUTY_CYCLE 19, so 255 x 19 periods = 48.45 ms; the duty climbs one LSB per 19
    /// periods and DUTY_CHNG_END_CH1 (bit 5) rises with the last step.
    #[test]
    fn fade_steps_the_duty_and_ends_with_the_interrupt() {
        let mut g = ramp_group();
        let period = g.period_cycles(1, 80_000_000, CPU).unwrap();
        assert_eq!(period, 3200, "10 us at 320 MHz");
        g.write(INT_ENA, 1 << 5);
        g.write(0x14 + 8, 0);
        g.write(GAMMA_CONF + 4, 1);
        g.write(GAMMA_RAM + 0x40, 1 | (19 << 1) | (1 << 11) | (255 << 21));
        g.write(0x14 + 0xc, 1 << 31);
        assert_eq!(g.read(0x14 + 0xc) >> 31, 0, "DUTY_START clears itself");
        g.write(0x14, 1 | (1 << 2) | (1 << 4));                     // PARA_UP: does not restart
        assert!(g.running());
        assert!(!g.advance(19 * period - 1, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 0);
        assert!(!g.advance(1, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 1 << FRACTION);
        assert_eq!(g.cycles_until_step(80_000_000, CPU), Some(19 * period));
        assert!(!g.advance(253 * 19 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 254 << FRACTION);
        assert!(!g.irq());
        assert!(g.advance(19 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 255 << FRACTION);
        assert!(g.irq() && !g.running());
        assert_eq!(g.read(INT_ST), 1 << 5);
        g.write(INT_CLR, 1 << 5);
        assert!(!g.irq());
    }

    /// A plain duty update (`ledc_update_duty`: one range, DUTY_NUM 1, SCALE 0) puts the duty in
    /// effect at once and ends one period later; two ranges run in order, down then up.
    #[test]
    fn plain_update_and_multi_range_fade() {
        let mut g = ramp_group();
        let period = g.period_cycles(1, 80_000_000, CPU).unwrap();
        g.write(0x14 + 8, 100 << FRACTION);
        g.write(GAMMA_CONF + 4, 1);
        g.write(GAMMA_RAM + 0x40, 1 | (1 << 1) | (1 << 21));
        g.write(0x14 + 0xc, 1 << 31);
        assert_eq!(g.read(0x14 + 0x10), 100 << FRACTION);
        assert!(g.advance(period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 100 << FRACTION);
        assert_eq!(g.read(INT_RAW), 1 << 5);
        g.write(INT_CLR, 1 << 5);
        g.write(GAMMA_CONF + 4, 2);
        g.write(GAMMA_RAM + 0x40, (2 << 1) | (10 << 11) | (3 << 21));   // down 3 x 10, every 2 periods
        g.write(GAMMA_RAM + 0x44, 1 | (1 << 1) | (5 << 11) | (2 << 21)); // up 2 x 5, every period
        g.write(0x14 + 0xc, 1 << 31);
        assert!(!g.advance(6 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 70 << FRACTION);
        assert!(g.advance(2 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 80 << FRACTION);
        // all in one batch, from the start again
        g.write(INT_CLR, 1 << 5);
        g.write(0x14 + 8, 100 << FRACTION);
        g.write(0x14 + 0xc, 1 << 31);
        assert!(g.advance(100 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 80 << FRACTION);
    }

    /// A paused timer holds the change; the source clock follows LEDCn_CLK_SRC_SEL.
    #[test]
    fn paused_timer_holds_and_source_select() {
        let mut g = ramp_group();
        g.write(0x14 + 8, 0);
        g.write(GAMMA_CONF + 4, 1);
        g.write(GAMMA_RAM + 0x40, 1 | (1 << 1) | (1 << 11) | (4 << 21));
        g.write(0x14 + 0xc, 1 << 31);
        g.write(0xa0 + 8, 8 | (800 << 5) | (1 << 23));
        assert!(!g.advance(1 << 30, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 0);
        assert_eq!(g.cycles_until_step(80_000_000, CPU), None);
        g.write(0xa0 + 8, 8 | (800 << 5));
        assert!(g.advance(4 * 3200, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 4 << FRACTION);
        assert_eq!(Ledc::source_hz(0, 2 << 3, 17_500_000), 80_000_000);
        assert_eq!(Ledc::source_hz(1, 1 << 9, 17_500_000), 17_500_000);
        assert_eq!(Ledc::source_hz(1, 2 << 3, 17_500_000), 40_000_000);
    }

    /// Wave 2: the timer counter wraps once per period (TIME_OVF), crosses CMP=128 once
    /// per period (TIMER_CMP), and channel 1 (OVF_NUM 2, OVF_CNT_EN) pulses every third
    /// wrap (OVF_CNT_PLS); a paused timer counters nothing and holds its value.
    #[test]
    fn timer_counter_counts_overflow_cmp_and_ovf_pulses() {
        let mut g = ramp_group();
        // Channel 1 on timer 1 (ramp_group), OVF_NUM 2 + OVF_CNT_EN; CMP of timer 1 = 128.
        g.write(0x14, 1 | (1 << 2) | (2 << 5) | (1 << 15));
        g.write(0x144, 128);
        assert_eq!(g.timer_counter(1), 0);
        assert!(!g.advance(1600, 80_000_000, CPU), "half a 3200-cycle period: no fade, no raw");
        assert_eq!(g.read(0xac), 128, "TIMER1_VALUE at half period");
        assert_eq!(g.etm_timer_cmp_fires[1], 1);
        assert_eq!(g.etm_time_ovf_fires[1], 0);
        assert!(!g.advance(1600, 80_000_000, CPU));
        assert_eq!(g.read(0xac), 0, "wrapped");
        assert_eq!(g.etm_time_ovf_fires[1], 1);
        assert_eq!(g.etm_timer_cmp_fires[1], 1, "cmp crossed once in the first period");
        assert_eq!(g.etm_ovf_fires[1], 0, "ovf_cnt 1 of 3");
        g.advance(2 * 3200, 80_000_000, CPU);
        assert_eq!(g.etm_time_ovf_fires[1], 3);
        assert_eq!(g.etm_timer_cmp_fires[1], 3);
        assert_eq!(g.etm_ovf_fires[1], 1, "third wrap pulses OVF_CNT_PLS");
        // OVF_CNT_RESET (CONF0 bit 16, WT) clears the counter and reads back clear.
        g.advance(2 * 3200, 80_000_000, CPU);
        assert_eq!(g.etm_ovf_fires[1], 1);
        g.write(0x14, 1 | (1 << 2) | (2 << 5) | (1 << 15) | (1 << 16));
        assert_eq!(g.read(0x14) & (1 << 16), 0, "OVF_CNT_RESET self-clears");
        g.advance(2 * 3200, 80_000_000, CPU);
        assert_eq!(g.etm_ovf_fires[1], 1, "counter restarted: two wraps do not pulse");
        g.advance(3200, 80_000_000, CPU);
        assert_eq!(g.etm_ovf_fires[1], 2, "third wrap after reset pulses");
        // Paused timer holds its counter and counters nothing.
        let held = g.timer_counter(1);
        g.write(0xa0 + 8, 8 | (800 << 5) | (1 << 23));
        let (ovf, cmp) = (g.etm_time_ovf_fires[1], g.etm_timer_cmp_fires[1]);
        g.advance(10 * 3200, 80_000_000, CPU);
        assert_eq!(g.timer_counter(1), held);
        assert_eq!((g.etm_time_ovf_fires[1], g.etm_timer_cmp_fires[1]), (ovf, cmp));
    }

    /// Wave 2 tasks at model level: TIMER_CAP latches the counter, a guest
    /// GAMMA_PAUSE write (WT bit 5) holds the fade (timer still counts, WT
    /// bits read clear), GAMMA_RESUME releases it, and GAMMA_RESTART rewinds
    /// a running change to the DUTY value and first range.
    #[test]
    fn gamma_pause_resume_restart_and_timer_cap() {
        let mut g = ramp_group();
        g.advance(1600, 80_000_000, CPU);
        g.etm_timer_cap(1);
        assert_eq!(g.read(0x154), 128, "TIMER1_CNT_CAP latched at half period");
        g.write(0x14 + 8, 0);
        g.write(GAMMA_CONF + 4, 1);
        g.write(GAMMA_RAM + 0x40, 1 | (1 << 1) | (1 << 11) | (4 << 21));
        g.write(0x14 + 0xc, 1 << 31);
        assert!(!g.advance(3200, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 1 << FRACTION);
        g.write(GAMMA_CONF + 4, 1 | (1 << 5)); // GAMMA_PAUSE
        assert_eq!(g.read(GAMMA_CONF + 4) & (1 << 5), 0, "WT bit reads clear");
        assert_eq!(g.cycles_until_step(80_000_000, CPU), None);
        g.advance(4 * 3200, 80_000_000, CPU);
        assert_eq!(g.read(0x14 + 0x10), 1 << FRACTION, "paused fade holds");
        assert!(g.etm_time_ovf_fires[1] > 0, "timer itself kept counting while paused");
        g.write(GAMMA_CONF + 4, 1 | (1 << 6)); // GAMMA_RESUME
        g.advance(3200, 80_000_000, CPU);
        assert_eq!(g.read(0x14 + 0x10), 2 << FRACTION);
        g.etm_gamma_restart(1);
        assert_eq!(g.read(0x14 + 0x10), 0, "restart rewinds to DUTY");
        assert!(g.advance(4 * 3200, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 4 << FRACTION, "restarted fade runs to its end");
    }

    /// DUTY_SCALE_UPDATE (S31 TRM §30.5): after a fade ends, the guest
    /// reprograms the GAMMA_RAM scale; the task restarts generation from
    /// DUTY with the new scale (no shadow register — ranges read live).
    #[test]
    fn duty_scale_update_restarts_fade_with_new_scale() {
        let mut g = ramp_group();
        let period = g.period_cycles(1, 80_000_000, CPU).unwrap();
        g.write(0x14 + 8, 0);
        g.write(GAMMA_CONF + 4, 1);
        g.write(GAMMA_RAM + 0x40, 1 | (1 << 1) | (1 << 11) | (4 << 21));
        g.write(0x14 + 0xc, 1 << 31);
        assert!(g.advance(4 * period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 4 << FRACTION, "first fade ended at scale 1 x4");
        assert!(!g.running());
        g.write(INT_CLR, 1 << 5);
        // Reprogram scale 10, two steps; no DUTY_START — the ETM task starts it.
        g.write(GAMMA_RAM + 0x40, 1 | (1 << 1) | (10 << 11) | (2 << 21));
        g.etm_duty_scale_update(1);
        assert!(g.running());
        assert_eq!(g.read(0x14 + 0x10), 0, "generation restarts from DUTY");
        assert!(!g.advance(period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 10 << FRACTION, "one step of the new scale");
        assert!(g.advance(period, 80_000_000, CPU));
        assert_eq!(g.read(0x14 + 0x10), 20 << FRACTION, "second step ends the fade");
    }
}
