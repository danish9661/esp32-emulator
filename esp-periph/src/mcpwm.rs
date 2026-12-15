//! MCPWM register model for independently routed, up-counting PWM generators.
use crate::{Device, Gpio, RegRam, WriteEffect, APB_HZ};
use emu_core::ClockDomain;

pub struct Mcpwm {
    regs: RegRam,
    timers: [u32; 3],
    compare: [[u32; 2]; 3],
    pending: [[bool; 2]; 3],
    phase: [u64; 3],
    clock_remainder: [u64; 3],
    raw: u32,
    pub clock_enabled: bool,
    pub source_hz: u64,
    /// The rate of the ticks `tick` counts (its Apb clock domain): 80 MHz, 40 MHz on the P4, 32 MHz on the H2.
    pub tick_hz: u64,
    signal_base: u32,
    matrix_bits: u32,
    /// ETM event matches since the owner last drained them: [timer] TEZ, [3 + timer] TEP (this
    /// up-counting model reaches the peak and zero at the same wrap), [6 + oper*2 + cmp]
    /// comparator TEA/TEB. Counts every crossing a long tick spans; `raw` is unchanged.
    pub etm_fires: [u64; 12],
    /// ETM GEN_STOP latch (C6 TRM Table 36.3-8: all timers stop counting, PWM
    /// outputs remain unchanged): `tick` is frozen while set. Cleared by a
    /// guest TIMERn_CFG1 start transition (start field >= 2 from < 2), the
    /// model's timer-start path. No GEN_STOP register bit exists to latch
    /// (mcpwm_reg.h TASK_GEN_STOP_EN is the receive enable only).
    gen_stopped: bool,
}
impl Mcpwm {
    pub fn new(signal_base: u32, matrix_bits: u32) -> Self {
        let mut regs = RegRam::new();
        regs.write(0x10c, 0x55);
        for i in 0..3 {
            regs.write(4 + i * 16, 255 << 8);
            regs.write(0x4c + i * 0x38, 32);
            regs.write(0x58 + i * 0x38, 3 << 15);
        }
        Self { regs, timers: [255 << 8; 3], compare: [[0; 2]; 3], pending: [[false; 2]; 3],
            phase: [0; 3], clock_remainder: [0; 3], raw: 0, clock_enabled: false, source_hz: 160_000_000, tick_hz: APB_HZ, signal_base, matrix_bits, etm_fires: [0; 12], gen_stopped: false }
    }
    fn timer_for(&self, operator: usize) -> usize { ((self.regs.read(0x38) >> (operator * 2)) & 3) as usize }
    fn settings(&self, timer: usize) -> Option<(u64, u64)> {
        if !self.clock_enabled || timer >= 3 { return None; }
        let control = self.regs.read(8 + timer as u32 * 16);
        if control & 7 < 2 || control & 7 > 4 || (control >> 3) & 3 != 1 { return None; }
        let divider = ((self.regs.read(0) & 255) + 1) as u64 * ((self.timers[timer] & 255) + 1) as u64;
        Some((divider, ((self.timers[timer] >> 8) & 65535) as u64 + 1))
    }
    fn latch(&mut self, operator: usize, events: u32, force: bool) {
        let global = self.regs.read(0x10c);
        if global & 1 == 0 || global & (1 << (2 + operator * 2)) == 0 { return; }
        let base = 0x3c + operator as u32 * 0x38;
        for cmp in 0..2 {
            let method = (self.regs.read(base) >> (cmp * 4)) & 15;
            if force || method == 0 || (method & 8 == 0 && method & events != 0) {
                self.compare[operator][cmp] = self.regs.read(base + 4 + cmp as u32 * 4) & 65535;
                self.pending[operator][cmp] = false;
            }
        }
    }
    /// ETM task MCPWM_TASK_GEN_STOP: all timers stop counting; generator
    /// outputs remain unchanged (`generator_output` is not gated — the TRM
    /// response, C6 Table 36.3-8 / S31 Table 31.3-8). As with the sibling
    /// tasks here, the TASK_EN receive enable bit is not consulted.
    pub fn etm_gen_stop(&mut self) { self.gen_stopped = true; }
    /// ETM task MCPWM_TASK_TIMER{t}_SYN: restart the timer counter at zero.
    pub fn etm_sync(&mut self, timer: usize) {
        if timer < 3 { self.phase[timer] = 0; self.clock_remainder[timer] = 0; }
    }
    /// ETM task MCPWM_TASK_TIMER{t}_PERIOD_UP: load the pending period register into the timer.
    pub fn etm_period_up(&mut self, timer: usize) {
        if timer < 3 { self.timers[timer] = self.regs.read(4 + timer as u32 * 16); }
    }
    /// ETM task MCPWM_TASK_CMPR{o}_{A,B}_UP: latch one compare register now, whatever its
    /// update method (the `latch` above with force, for this comparator only).
    pub fn etm_cmpr_up(&mut self, operator: usize, cmp: usize) {
        if operator >= 3 || cmp >= 2 { return; }
        let global = self.regs.read(0x10c);
        if global & 1 == 0 || global & (1 << (2 + operator * 2)) == 0 { return; }
        let base = 0x3c + operator as u32 * 0x38;
        self.compare[operator][cmp] = self.regs.read(base + 4 + cmp as u32 * 4) & 65535;
        self.pending[operator][cmp] = false;
    }
    pub fn output(&self, gpio: &Gpio, pin: u8) -> Option<(f64, u32)> {
        let route = *gpio.func_out_sel.get(pin as usize)?;
        if gpio.enable & (1u64 << pin) == 0 { return None; }
        let channel = (route & ((1 << self.matrix_bits) - 1)).checked_sub(self.signal_base)? as usize;
        self.generator_output(channel, route & (1 << self.matrix_bits) != 0)
    }
    /// The (frequency, duty) of generator `channel` (operator * 2 + generator)
    /// with the resolved routing already applied, for SoCs whose matrix output
    /// signals are not one contiguous run per instance (S31 PWM2/PWM3) or whose
    /// pads are not the shared `Gpio`. `invert` is the matrix output invert.
    pub fn generator_output(&self, channel: usize, invert: bool) -> Option<(f64, u32)> {
        if channel >= 6 { return None; }
        let operator = channel / 2;
        let generator = channel % 2;
        let (divider, period) = self.settings(self.timer_for(operator))?;
        let base = 0x3c + operator as u32 * 0x38;
        // Carrier modulation, dead time and alternate source routing do not describe a servo pulse.
        if self.regs.read(base + 0x28) & 1 != 0 || self.regs.read(base + 0x1c) & 0x7f00 != 0 { return None; }
        if self.regs.read(base + 0x1c) & (1 << (15 + generator)) == 0 { return None; }
        let force = (self.regs.read(base + 0x10) >> (6 + generator * 2)) & 3;
        let action = self.regs.read(base + 0x14 + generator as u32 * 4);
        if action & ((3 << 2) | (15 << 8)) != 0 { return None; }
        let mut high = match force {
            1 => 0,
            2 => period,
            _ => {
                let empty = action & 3;
                let mut selected = None;
                for (cmp, &tick) in self.compare[operator].iter().enumerate() {
                    let compare_action = (action >> (4 + cmp * 2)) & 3;
                    if compare_action == 0 { continue; }
                    if selected.is_some() { return None; }
                    let tick = tick as u64;
                    if tick > period { return None; }
                    selected = Some(match (empty, compare_action) {
                        (2, 1) => tick,
                        (1, 2) => period - tick,
                        _ => return None,
                    });
                }
                selected?
            }
        };
        if invert { high = period - high; }
        Some((self.source_hz as f64 / divider as f64 / period as f64, ((high * 65535 + period / 2) / period) as u32))
    }
}
impl Device for Mcpwm {
    fn read(&mut self, off: u32) -> u32 {
        if (0x10..=0x30).contains(&off) && off.is_multiple_of(16) {
            let timer = ((off - 0x10) / 16) as usize;
            return self.settings(timer).map_or(0, |(divider, _)| (self.phase[timer] / divider) as u32);
        }
        for operator in 0..3 {
            if off == 0x3c + operator as u32 * 0x38 {
                return self.regs.read(off) & !0x300
                    | ((self.pending[operator][0] as u32) << 8)
                    | ((self.pending[operator][1] as u32) << 9);
            }
        }
        match off {
            0x114 => self.raw,
            0x118 => self.raw & self.regs.read(0x110),
            0x11c => 0,
            _ => self.regs.read(off),
        }
    }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        match off {
            0x114 | 0x118 => {}
            0x11c => self.raw &= !value,
            0x10c => {
                let changed = self.regs.read(off) ^ value;
                self.regs.write(off, value);
                if changed & 2 != 0 {
                    for timer in 0..3 {
                        self.timers[timer] = self.regs.read(4 + timer as u32 * 16);
                    }
                }
                for operator in 0..3 {
                    if changed & (2 | (1 << (3 + operator * 2))) != 0 { self.latch(operator, 0, true); }
                }
            }
            _ => {
                let old = self.regs.read(off);
                self.regs.write(off, value);
                for timer in 0..3 {
                    if off == 4 + timer as u32 * 16 && value & (3 << 24) == 0 { self.timers[timer] = value; }
                    if off == 8 + timer as u32 * 16 && value & 7 >= 2 && old & 7 < 2 { self.phase[timer] = 0; self.gen_stopped = false; }
                }
                for operator in 0..3 {
                    let base = 0x3c + operator as u32 * 0x38;
                    if off == base + 4 || off == base + 8 {
                        self.pending[operator][((off - base - 4) / 4) as usize] = true;
                        self.latch(operator, 0, false);
                    }
                }
            }
        }
        WriteEffect::NONE
    }
    fn clock(&self) -> Option<ClockDomain> { if (0..3).any(|timer| self.settings(timer).is_some()) { Some(ClockDomain::Apb) } else { None } }
    fn irq_sources(&self) -> u64 { u64::from(self.raw & self.regs.read(0x110) != 0) }
    fn tick(&mut self, ticks: u64) {
        if self.gen_stopped { return; } // GEN_STOP: timers stop counting (outputs unchanged)
        for timer in 0..3 {
            let Some((divider, period)) = self.settings(timer) else { continue; };
            let scaled = self.clock_remainder[timer] as u128 + ticks as u128 * self.source_hz as u128;
            self.clock_remainder[timer] = (scaled % self.tick_hz.max(1) as u128) as u64;
            let old = self.phase[timer] as u128;
            let total = old + scaled / self.tick_hz.max(1) as u128;
            let wrap = (divider * period) as u128;
            let full = total >= wrap;
            let wraps = (total / wrap) as u64;
            self.etm_fires[timer] = self.etm_fires[timer].saturating_add(wraps);
            self.etm_fires[3 + timer] = self.etm_fires[3 + timer].saturating_add(wraps);
            for operator in 0..3 {
                if self.timer_for(operator) != timer { continue; }
                for cmp in 0..2 {
                    let target = self.compare[operator][cmp] as u128 * divider as u128;
                    if (old < target && total >= target) || full { self.raw |= 1 << (15 + operator + cmp * 3); }
                    // Crossings of target, k*wrap + target in (old, total]; a zero compare
                    // matches at each wrap.
                    let fires: u64 = if target == 0 { wraps } else if total >= target {
                        let first = if old < target { target } else { target + wrap * ((old - target) / wrap + 1) };
                        if first > total { 0 } else { ((total - first) / wrap + 1) as u64 }
                    } else { 0 };
                    let slot = &mut self.etm_fires[6 + operator * 2 + cmp];
                    *slot = slot.saturating_add(fires);
                }
                if full { self.latch(operator, 3, false); }
            }
            self.phase[timer] = (total % wrap) as u64;
            if full {
                self.raw |= (1 << (timer + 3)) | (1 << (timer + 6));
                let cfg = self.regs.read(4 + timer as u32 * 16);
                if cfg & (1 << 24) != 0 { self.timers[timer] = cfg; }
                let control = self.regs.read(8 + timer as u32 * 16);
                if control & 7 != 2 {
                    self.regs.write(8 + timer as u32 * 16, control & !7);
                    self.raw |= 1 << timer;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcpwm_latches_compare_at_timer_boundary_and_routes_generator() {
        let mut pwm = Mcpwm::new(160, 9);
        pwm.clock_enabled = true;
        pwm.write(0, 15);
        pwm.write(4, (19999 << 8) | 9);
        pwm.write(0x3c, 1);
        pwm.write(0x40, 1500);
        pwm.write(0x50, 2 | (1 << 4));
        pwm.write(8, 2 | (1 << 3));
        let mut gpio = Gpio::new();
        gpio.enable = 1 << 4;
        gpio.func_out_sel[4] = 160;
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 0)));
        assert_ne!(pwm.read(0x3c) & 256, 0);
        pwm.tick(1_600_000);
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 4915)));
        assert_eq!(pwm.read(0x3c) & 256, 0);
        pwm.write(0x40, 2000);
        pwm.tick(100_000);
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 4915)));
        assert_eq!(pwm.read(0x10), 1250);
        pwm.tick(1_500_000);
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 6554)));
        pwm.write(0x110, 1 << 3);
        assert_ne!(pwm.irq_sources(), 0);
        pwm.write(0x11c, 1 << 3);
        assert_eq!(pwm.irq_sources(), 0);
        gpio.func_out_sel[4] = 166;
        assert!(pwm.output(&gpio, 4).is_none());
        gpio.func_out_sel[4] = 160 | (1 << 9);
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 58982)));
        gpio.enable = 0;
        assert!(pwm.output(&gpio, 4).is_none());
        gpio.enable = 1 << 4;
        pwm.clock_enabled = false;
        assert!(pwm.output(&gpio, 4).is_none());
    }
    /// On the P4 the Apb ticks are 40 MHz: a 50 Hz period (PLL_F160M / 16 / 10, 20000 counts) is
    /// 800000 of them, and the compare loaded at the first wrap takes effect then.
    #[test]
    fn forty_megahertz_ticks_keep_the_period() {
        let mut pwm = Mcpwm::new(89, 9);
        pwm.clock_enabled = true;
        pwm.tick_hz = 40_000_000;
        pwm.write(0, 15);
        pwm.write(4, (19999 << 8) | 9);
        pwm.write(0x3c, 1);
        pwm.write(0x40, 1500);
        pwm.write(0x50, 2 | (1 << 4));
        pwm.write(8, 2 | (1 << 3));
        let mut gpio = Gpio::with_pins(57);
        gpio.enable = 1;
        gpio.func_out_sel[0] = 89;
        pwm.tick(400_000);
        assert_eq!(pwm.read(0x10), 10000);
        assert_eq!(pwm.output(&gpio, 0), Some((50.0, 0)));
        pwm.tick(400_000);
        assert_eq!(pwm.output(&gpio, 0), Some((50.0, 4915)));
    }
    #[test]
    fn generators_keep_independent_compare_values_and_reject_unsupported_waveforms() {
        let mut pwm = Mcpwm::new(166, 9);
        pwm.clock_enabled = true;
        pwm.write(0, 15);
        pwm.write(4, (19999 << 8) | 9);
        pwm.write(8, 2 | (1 << 3));
        pwm.write(0x40, 1000);
        pwm.write(0x44, 2000);
        pwm.write(0x50, 2 | (1 << 4));
        pwm.write(0x54, 2 | (1 << 6));
        let mut gpio = Gpio::new();
        gpio.enable = (1 << 4) | (1 << 5);
        gpio.func_out_sel[4] = 166;
        gpio.func_out_sel[5] = 167;
        assert_eq!(pwm.output(&gpio, 4), Some((50.0, 3277)));
        assert_eq!(pwm.output(&gpio, 5), Some((50.0, 6554)));
        pwm.write(0x64, 1);
        assert!(pwm.output(&gpio, 4).is_none());
        pwm.write(0x64, 0);
        pwm.write(8, 2 | (2 << 3));
        assert!(pwm.output(&gpio, 4).is_none());
    }
    #[test]
    fn dead_time_and_extra_generator_actions_have_no_snapshot() {
        let mut pwm = Mcpwm::new(87, 8);
        pwm.clock_enabled = true;
        pwm.write(4, 99 << 8);
        pwm.write(8, 2 | (1 << 3));
        pwm.write(0x40, 25);
        pwm.write(0x44, 75);
        pwm.write(0x50, 2 | (1 << 4));
        pwm.write(0x54, 2 | (1 << 6));
        let mut gpio = Gpio::new();
        gpio.enable = 1;
        for generator in 0..2 {
            gpio.func_out_sel[0] = 87 + generator;
            let expected = pwm.output(&gpio, 0);
            assert!(expected.is_some());
            pwm.write(0x58, (3 << 15) & !(1 << (15 + generator)));
            assert!(pwm.output(&gpio, 0).is_none());
            pwm.write(0x58, 3 << 15);
            let off = 0x50 + generator * 4;
            let action = pwm.read(off);
            for shift in [2, 8, 10] {
                for value in 1..=3 {
                    pwm.write(off, action | (value << shift));
                    assert!(pwm.output(&gpio, 0).is_none());
                }
            }
            pwm.write(off, action);
            assert_eq!(pwm.output(&gpio, 0), expected);
        }
    }
    /// GEN_STOP (C6 TRM Table 36.3-8): timers stop counting and outputs remain
    /// unchanged; a guest TIMER_CFG1 start transition restarts counting.
    #[test]
    fn gen_stop_freezes_counters_but_not_outputs_until_timer_restart() {
        let mut pwm = Mcpwm::new(160, 9);
        pwm.clock_enabled = true;
        pwm.write(0, 15);
        pwm.write(4, (19999 << 8) | 9);
        pwm.write(0x3c, 1);
        pwm.write(0x40, 1500);
        pwm.write(0x50, 2 | (1 << 4));
        pwm.write(8, 2 | (1 << 3));
        let mut gpio = Gpio::new();
        gpio.enable = 1 << 4;
        gpio.func_out_sel[4] = 160;
        pwm.tick(1_600_000);
        let out = pwm.output(&gpio, 4);
        assert_eq!(out, Some((50.0, 4915)));
        let (count, fires) = (pwm.read(0x10), pwm.etm_fires);
        pwm.etm_gen_stop();
        pwm.tick(3_200_000);
        assert_eq!(pwm.read(0x10), count, "GEN_STOP: timers stop counting");
        assert_eq!(pwm.etm_fires, fires, "no TEZ/TEP/compare crossings while stopped");
        assert_eq!(pwm.output(&gpio, 4), out, "PWM signals remain unchanged");
        // Restart path: TIMER0_CFG1 start field 0 -> 2 (the model's start edge).
        pwm.write(8, 1 << 3);
        pwm.write(8, 2 | (1 << 3));
        pwm.tick(160_000); // 160k APB ticks = 320k source ticks / divider 160
        assert_eq!(pwm.read(0x10), 2000, "counting again after the start write");
    }
    #[test]
    fn source_clock_scales_frequency_and_counter() {
        let mut pwm = Mcpwm::new(87, 8);
        pwm.clock_enabled = true;
        pwm.source_hz = 40_000_000;
        pwm.write(4, 99 << 8);
        pwm.write(8, 2 | (1 << 3));
        pwm.write(0x40, 50);
        pwm.write(0x50, 2 | (1 << 4));
        let mut gpio = Gpio::new();
        gpio.enable = 1;
        gpio.func_out_sel[0] = 87;
        assert_eq!(pwm.output(&gpio, 0), Some((400_000.0, 32768)));
        pwm.tick(1);
        assert_eq!(pwm.read(0x10), 0);
        pwm.tick(1);
        assert_eq!(pwm.read(0x10), 1);
    }
}
