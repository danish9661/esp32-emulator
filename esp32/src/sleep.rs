//! Classic light/deep sleep, mirroring the S3/C3 mounts on the classic
//! register layout. Sources: ESP-IDF v5.5.4 components/soc/esp32/
//! register/soc/rtc_cntl_reg.h and components/esp_hw_support/port/esp32/rtc_sleep.c.
//! Entry is synchronous at SLEEP_EN; analog sequencing/delays are not simulated.
//! Deep sleep parks the cores (soc `peripheral_event`) and wakes into the reset
//! path with cause 5; light sleep parks both cores retained (the RTC FSM gates
//! the CPU/APB clocks at SLEEP_EN) and wake un-parks them at the next pc with
//! no reset cause.
use crate::bus::SocBus;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

impl SocBus {
    #[inline(never)]
    pub(crate) fn enter_deep_sleep(&mut self) {
        let rtc = &self.periph.rtc.0.ram;
        if rtc.read(0x84) & (1 << 31) == 0 {
            // DIG_PWC.DG_WRAP_PD_EN clear: light sleep (rtc_sleep.c sets it
            // iff deep). Track the mode so the timer/EXT0 wake below can
            // resume without a reset, mirroring esp32s3/esp32c3 sleep.rs.
            self.sleep_mode = SLEEP_LIGHT;
            self.ext0_wake();
            self.timer_wake();
            return;
        }
        self.sleep_mode = SLEEP_DEEP;
        // PWC: SLOWMEM PD_EN/FORCE_PU/FORCE_PD = 17/16/15;
        // FASTMEM = 14/13/12 (rtc_cntl_reg.h:1153-1188).
        // Powered-down RAM becomes zero: deterministic model choice, not silicon contents.
        let pwc = rtc.read(0x80);
        if pwc & (1 << 15) != 0 || pwc & (1 << 17) != 0 && pwc & (1 << 16) == 0 {
            self.rtc_slow.fill(0);
            self.written(0x5000_0000, self.rtc_slow.len());
        }
        if pwc & (1 << 12) != 0 || pwc & (1 << 14) != 0 && pwc & (1 << 13) == 0 {
            self.rtc_fast.fill(0);
            self.written(0x400c_0000, self.rtc_fast.len());
        }
        // The powered-down digital domain cannot keep running a timer watchdog
        // or DMA/radio/PWM engines. Use their existing reset/clock gates once at
        // entry; no sleep condition is added to any device tick.
        self.periph.timg = std::array::from_fn(crate::timers::ClassicTimer::new);
        self.periph.wifi.clock_enabled = false;
        self.periph.ledc.clock_enabled = false;
        self.periph.rmt.clock_enabled = false;
        for i2s in &mut self.periph.i2s {
            i2s.clock_enabled = false;
        }
        // The RTC watchdog keeps counting unless WDT_PAUSE_IN_SLP, but its CPU and system-reset stages
        // reset nothing: two D0WDQ6 v1.0 boards sleep through them to the timer wake (EX276).
        self.periph.rtc.0.deep_sleep = true;
        self.deep_sleep = true;
        self.ext0_wake();
        self.timer_wake();
    }

    /// ULP WAKE hook (ulp.rs): called from a ULP slice when the guest executes
    /// END/wakeup. Wakes deep sleep only when the ULP source is enabled in
    /// WAKEUP_ENA (bit 9 of the cause bitmap: guest 0x38 = internal 0x34,
    /// field shift 11; soc/rtc.h:593 RTC_ULP_TRIG_EN) and
    /// RTC_CNTL_ULP_CP_WAKEUP_FORCE_EN (STATE0 0x18 bit 21, rtc_cntl_reg.h:289,
    /// set by rtc_cntl_ll_ulp_wakeup_enable) is on. WAKE with FORCE_EN clear
    /// takes the ulp.rs MIN_SLP_VAL latch and lands in ulp_wake_when_ready.
    pub(crate) fn ulp_wake(&mut self) {
        if !self.deep_sleep {
            return;
        }
        let rtc = &self.periph.rtc.0;
        if rtc.ram.read(0x34) & (1 << (11 + 9)) == 0 || rtc.ram.read(0x18) & (1 << 21) == 0 {
            return;
        }
        self.wake(1 << 9);
    }

    /// FORCE_EN-clear WAKE whose MIN_SLP_VAL window has elapsed (ulp.rs
    /// ulp_wake_op/ulp_tick latch): same WAKEUP_ENA + deep-sleep gates as
    /// ulp_wake, without the FORCE_EN requirement. Minimal additive seam
    /// for the classic ULP delayed wake; ulp_wake above is unchanged.
    pub(crate) fn ulp_wake_when_ready(&mut self) {
        if !self.deep_sleep {
            return;
        }
        let rtc = &self.periph.rtc.0;
        if rtc.ram.read(0x34) & (1 << (11 + 9)) == 0 {
            return;
        }
        self.wake(1 << 9);
    }

    /// Called only on entry and from the tick while asleep. RTC_TIMER_TRIG_EN is bit 3 of the cause:
    /// ESP-IDF v5.5.4 esp_hw_support/port/esp32/include/soc/rtc.h:587.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.periph.rtc.sleep_ticks_left() == Some(0) { self.wake(1 << 3); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        let rtc = &mut self.periph.rtc.0;
        rtc.ram.write(0x34, (rtc.ram.read(0x34) & !0x7ff) | cause);
        // The guest exit path (rtc_sleep_start, rtc_sleep.c:264-268) polls
        // INT_RAW.SLP_WAKEUP_INT_RAW (bit 0, rtc_cntl_reg.h:630) after
        // SLEEP_EN, not WAKEUP_CAUSE: without latching it here the guest
        // spins in that poll until the RTC watchdog safety net bites,
        // even though the wake itself fired. Storage 0x44 is INT_RAW
        // (MMIO +0x40 read path in periph.rs ClassicRtc::read).
        rtc.ram.write(0x44, rtc.ram.read(0x44) | 1);
        rtc.ram.write(0x18, rtc.ram.read(0x18) & !(1 << 31));
        self.sleep_mode = 0;
        if deep {
            rtc.reset_cause = 5; // esp_rom/esp32/include/esp32/rom/rtc.h DEEPSLEEP_RESET
            rtc.sw_reset = true;
        } else {
            // Hardware RTC wakeup un-gates the cores from waiti regardless
            // of interrupt enables (guest polls INT_RAW; SLP_WAKEUP_INT_ENA
            // is typically 0). peripheral_event consumes this one-shot.
            self.periph.rtc.1.set(true);
        }
        self.irq_dirty = true;
    }

    /// Called only on entry and GPIO input changes, never from tick/dispatch.
    pub(crate) fn ext0_wake(&mut self) {
        if self.sleep_mode == 0 {
            return;
        }
        let rtc = &mut self.periph.rtc.0;
        // WAKEUP_ENA[22:11], EXT0 trigger bit 0; WAKEUP_CAUSE[10:0].
        // rtc_cntl_reg.h:505-529; soc/rtc.h RTC_EXT0_TRIG_EN.
        if rtc.ram.read(0x34) & (1 << 11) == 0 {
            return;
        }
        let pwc = rtc.ram.read(0x80);
        // RTC peripheral domain must be powered (PWC PD_EN/FORCE_PU/FORCE_PD).
        if pwc & (1 << 18) != 0 || pwc & (1 << 20) != 0 && pwc & (1 << 19) == 0 {
            return;
        }
        let Some(pin) = self.periph.adc.ext0_pad() else {
            return;
        };
        let high = rtc.ram.read(0x60) & (1 << 30) != 0; // EXT_WAKEUP0_LV
        if (self.periph.gpio.gpio.input & (1 << pin) != 0) != high {
            return;
        }
        // rtc_sleep.c:249-270: only GPIO/SDIO can reject on classic, not EXT0.
        // An already active EXT0 level therefore immediately wakes, not SLP_REJECT.
        self.wake(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    fn asleep_with_alarm_at(b: &mut SocBus, target: u64) {
        b.write32(0x3ff4_8004, target as u32).unwrap(); // RTC_CNTL_SLP_TIMER0_REG
        b.write32(0x3ff4_8008, (target >> 32) as u32).unwrap(); // no MAIN_TIMER_ALARM_EN, as IDF
        b.write32(0x3ff4_8038, 1 << (11 + 3)).unwrap(); // WAKEUP_ENA: RTC_TIMER_TRIG_EN
        b.write32(0x3ff4_8084, 1 << 31).unwrap();
        b.write32(0x3ff4_8018, 1 << 31).unwrap();
    }

    #[test]
    fn the_rtc_timer_wakes_deep_sleep_at_its_alarm() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        asleep_with_alarm_at(&mut b, 100);
        assert!(b.deep_sleep);
        b.periph.rtc.0.slow_ticks = 99;
        b.tick(1);
        assert!(!b.periph.rtc.0.sw_reset, "not before the alarm");
        b.periph.rtc.0.slow_ticks = 100;
        b.tick(1);
        assert!(b.periph.rtc.0.sw_reset);
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 3, "WAKEUP_CAUSE");
        assert_eq!(b.read32(0x3ff4_8018).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
    }

    #[test]
    fn an_alarm_already_past_wakes_at_once() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        b.periph.rtc.0.slow_ticks = 500;
        asleep_with_alarm_at(&mut b, 100);
        assert!(b.periph.rtc.0.sw_reset);
    }

    #[test]
    fn the_timer_wakes_nothing_unless_enabled_as_a_source() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        asleep_with_alarm_at(&mut b, 100);
        b.write32(0x3ff4_8038, 0).unwrap();
        b.periph.rtc.0.slow_ticks = 500;
        b.periph.rtc.0.sw_reset = false;
        b.tick(1);
        assert!(!b.periph.rtc.0.sw_reset);
    }

    #[test]
    fn a_target_never_written_wakes_nothing() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        b.write32(0x3ff4_8084, 1 << 31).unwrap();
        b.write32(0x3ff4_8018, 1 << 31).unwrap();
        b.periph.rtc.0.slow_ticks = 500;
        b.tick(1);
        assert!(b.deep_sleep);
        assert!(!b.periph.rtc.0.sw_reset);
    }

    #[test]
    fn a_chip_awake_has_no_alarm_pending() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        b.write32(0x3ff4_8004, 100).unwrap();
        b.write32(0x3ff4_8038, 1 << (11 + 3)).unwrap();
        assert_eq!(b.periph.rtc.sleep_ticks_left(), None);
    }

    #[test]
    fn an_alarm_past_32_bits_waits_for_its_high_word() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        asleep_with_alarm_at(&mut b, 1 << 32 | 5);
        b.periph.rtc.0.slow_ticks = 5;
        b.tick(1);
        assert!(!b.periph.rtc.0.sw_reset, "the low word alone is not the alarm");
        b.periph.rtc.0.slow_ticks = 1 << 32 | 5;
        b.tick(1);
        assert!(b.periph.rtc.0.sw_reset);
    }

    #[test]
    fn a_timer_wake_keeps_the_wake_enables() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        asleep_with_alarm_at(&mut b, 100);
        b.periph.rtc.0.slow_ticks = 100;
        b.tick(1);
        assert_eq!(b.read32(0x3ff4_8038).unwrap(), 1 << (11 + 3) | 1 << 3, "WAKEUP_ENA kept, WAKEUP_CAUSE timer");
    }

    /// RTC watchdog, WDTCONFIG0..4 at 0x8c..0x9c and WDTWPROTECT at 0xa4: IDF v5.5.5
    /// soc/esp32/register/soc/rtc_cntl_reg.h:1615,1730,1746; stage actions RTC_WDT_STG_SEL_* :1700-1704.
    fn arm_rwdt(b: &mut SocBus, stg0: u32, t0: u32, stg1: u32, t1: u32, pause_in_sleep: bool) {
        b.write32(0x3ff4_80a4, 0x50d8_3aa1).unwrap();
        b.write32(0x3ff4_8090, t0).unwrap();
        b.write32(0x3ff4_8094, t1).unwrap();
        b.write32(0x3ff4_808c, 1 << 31 | stg0 << 28 | stg1 << 25 | u32::from(pause_in_sleep) << 7).unwrap();
    }

    fn slow_ticks(b: &mut SocBus, n: u64) {
        let end = b.periph.rtc.0.slow_ticks + n;
        while b.periph.rtc.0.slow_ticks < end && !b.periph.rtc.0.sw_reset { b.tick(1600); }
    }

    #[test]
    fn a_system_reset_stage_in_deep_sleep_resets_nothing_and_the_next_stage_runs() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        arm_rwdt(&mut b, 3, 100, 4, 200, false);
        asleep_with_alarm_at(&mut b, 10_000);
        slow_ticks(&mut b, 150);
        assert!(!b.periph.rtc.0.sw_reset, "RESET_SYSTEM expired at 100 ticks without a reset");
        slow_ticks(&mut b, 200);
        assert!(b.periph.rtc.0.sw_reset, "stage 1 counted from stage 0's expiry");
        assert_eq!(b.periph.rtc.0.reset_cause, esp_periph::RST_RTCWDT_RTC);
        assert!((300..310).contains(&b.periph.rtc.0.slow_ticks), "{}", b.periph.rtc.0.slow_ticks);
    }

    #[test]
    fn a_cpu_reset_stage_in_deep_sleep_resets_nothing() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        arm_rwdt(&mut b, 2, 100, 0, 0, false);
        asleep_with_alarm_at(&mut b, 1_000);
        slow_ticks(&mut b, 900);
        assert!(!b.periph.rtc.0.sw_reset, "nine CPU-reset stages expired");
        slow_ticks(&mut b, 200);
        assert_eq!(b.periph.rtc.0.reset_cause, 5, "the timer wake, not RTCWDT_CPU_RESET");
    }

    #[test]
    fn an_rtc_reset_stage_ends_deep_sleep() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        arm_rwdt(&mut b, 4, 100, 0, 0, false);
        asleep_with_alarm_at(&mut b, 1_000);
        slow_ticks(&mut b, 101);
        assert!(b.periph.rtc.0.sw_reset);
        assert_eq!(b.periph.rtc.0.reset_cause, esp_periph::RST_RTCWDT_RTC);
    }

    #[test]
    fn pause_in_sleep_holds_the_rtc_watchdog_until_the_timer_wake() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        arm_rwdt(&mut b, 4, 100, 0, 0, true);
        asleep_with_alarm_at(&mut b, 1_000);
        slow_ticks(&mut b, 1_001);
        assert_eq!(b.periph.rtc.0.reset_cause, 5);
    }

    #[test]
    fn awake_the_rtc_watchdog_still_resets_the_system_with_pause_in_sleep_set() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        arm_rwdt(&mut b, 3, 100, 0, 0, true);
        slow_ticks(&mut b, 101);
        assert!(b.periph.rtc.0.sw_reset);
        assert_eq!(b.periph.rtc.0.reset_cause, esp_periph::RST_RTCWDT_SYS);
    }

    #[test]
    fn digital_engines_stop_on_power_down() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        b.write32(0x3ff0_00c0, (1 << 4) | (1 << 21) | (1 << 11) | (1 << 9))
            .unwrap();
        b.write32(0x3ff0_00cc, 0x406).unwrap();
        b.write32(
            0x3ff5_f000,
            (1 << 31) | (1 << 30) | (1 << 11) | (1 << 10) | (2 << 13),
        )
        .unwrap();
        b.write32(0x3ff5_f010, 10).unwrap();
        b.write32(0x3ff5_f098, 1).unwrap();
        assert!(b.periph.wifi.clock_enabled);
        assert!(b.periph.ledc.clock_enabled);
        assert!(b.periph.rmt.clock_enabled);
        assert!(b.periph.i2s.iter().all(|i| i.clock_enabled));
        b.write32(0x3ff4_8084, 1 << 31).unwrap();
        b.write32(0x3ff4_8018, 1 << 31).unwrap();
        b.tick(4096);
        assert_eq!(b.read32(0x3ff5_f09c).unwrap(), 0);
        assert!(!b.periph.wifi.clock_enabled);
        assert!(!b.periph.ledc.clock_enabled);
        assert!(!b.periph.rmt.clock_enabled);
        assert!(b.periph.i2s.iter().all(|i| !i.clock_enabled));
    }

    fn light_asleep_with_alarm_at(b: &mut SocBus, target: u64) {
        b.write32(0x3ff4_8004, target as u32).unwrap(); // RTC_CNTL_SLP_TIMER0_REG
        b.write32(0x3ff4_8008, (target >> 32) as u32).unwrap();
        b.write32(0x3ff4_8038, 1 << (11 + 3)).unwrap(); // WAKEUP_ENA: RTC_TIMER_TRIG_EN
        b.write32(0x3ff4_8084, 0).unwrap(); // DG_WRAP_PD_EN clear: light sleep
        b.write32(0x3ff4_8018, 1 << 31).unwrap(); // STATE0.SLEEP_EN
    }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        light_asleep_with_alarm_at(&mut b, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        assert!(!b.deep_sleep);
        b.periph.rtc.0.slow_ticks = 99;
        b.tick(1);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        b.periph.rtc.0.slow_ticks = 100;
        b.tick(1);
        assert_eq!(b.sleep_mode, 0, "woken at the alarm");
        assert!(!b.periph.rtc.0.sw_reset && b.periph.rtc.0.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 3, "WAKEUP_CAUSE timer");
        assert_eq!(b.read32(0x3ff4_8018).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
        assert_eq!(b.read32(0x3ff4_8038).unwrap(), 1 << (11 + 3) | 1 << 3, "WAKEUP_ENA kept");
    }

    /// Guest-sequence replica: registers written exactly as the compiled
    /// esp_light_sleep_start sketch writes them (SLP_TIMER0 = latch +
    /// 500ms of slow ticks, WAKEUP_STATE = 0x4008, DIG_PWC = 0x20000,
    /// STATE0.SLEEP_EN), then bus cycles ticked organically (no preset
    /// slow_ticks). The timer must wake at +0.5s of CPU time.
    #[test]
    fn guest_sequence_light_sleep_timer_wake_fires() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        b.tick(60_000_000); // ~0.25s: boot + delay(200) stand-in
        let now = b.periph.rtc.0.slow_ticks;
        let target = now + 75_000; // 500ms at 150_000 slow ticks/s
        b.write32(0x3ff4_8004, target as u32).unwrap();
        b.write32(0x3ff4_8008, (target >> 32) as u32).unwrap();
        b.write32(0x3ff4_8038, 0x4008).unwrap();
        b.write32(0x3ff4_8084, 0x0002_0000).unwrap();
        b.write32(0x3ff4_8018, 1 << 31).unwrap();
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        assert_eq!(b.periph.rtc.sleep_ticks_left(), Some(75_000));
        for _ in 0..200 {
            b.tick(1_000_000);
            if b.sleep_mode == 0 { break; }
        }
        assert_eq!(b.sleep_mode, 0, "timer wake fired");
        assert!(b.periph.rtc.1.get(), "peripheral_event must un-wait the cores once");
        assert!(!b.periph.rtc.0.sw_reset, "no reset on light wake");
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1 << 3, "WAKEUP_CAUSE timer visible to guest");
        // rtc_sleep_start polls INT_RAW.SLP_WAKEUP_INT_RAW (MMIO +0x40
        // bit 0) to leave its wait loop; the wake must latch it.
        assert_eq!(b.read32(0x3ff4_8040).unwrap() & 1, 1, "SLP_WAKEUP_INT_RAW latched for the guest poll");
    }

    /// Native reproduction of the compiled-guest light-sleep deadlock
    /// (diag2: PRO in `esp_ipc_isr_waiting_for_finish_cmd`, APP in
    /// `.handle_livelock_int`). Limitation: no guest cores execute here, so
    /// the firmware handshake is driven as the exact register/memory writes
    /// IDF performs and "APP would enter .handle_livelock_int" is asserted
    /// as its trigger condition — TG1_WDT source asserted on APP while the
    /// PRO stall is outstanding. Silicon entry (IDF v5.5.4
    /// esp_light_sleep_start, sleep_modes.c:1445,1447): APP (Arduino
    /// loopTask core) calls esp_ipc_isr_stall_other_cpu, which triggers
    /// FROM_CPU_2 to PRO (esp_ipc_isr_port.c:28-30, DPORT +0xe4); PRO's
    /// highint handler clears that latch (esp_ipc_isr_handler.S:92-94),
    /// sets start_fl and spins in waiting_for_finish_cmd on finish_cmd.
    /// INT_WDT (int_wdt.c:207,221) routes TG1_WDT (source 20) to line 26
    /// (ETS_T1_WDT_INUM, level-5 config) on both cores with a ~20ms stage-0
    /// slice; highint_hdl.S:209 sends a core there into
    /// .handle_livelock_int to sync with the other core — impossible for
    /// PRO, already at PS level 5 inside the IPC handler. On silicon the
    /// RTC sleep FSM gates the CPU/APB clocks for the whole sleep, so TG1
    /// cannot count (IDF only adjusts esp_timer after wake,
    /// sleep_modes.c:1602-1610, because the APB timers stopped); the
    /// engine must likewise freeze TG1 in light sleep and let the RTC
    /// slow timer wake the chip, after which the caller writes
    /// finish_cmd=1 (esp_ipc_isr.c:131) and PRO's handler sets end_fl.
    #[test]
    fn light_sleep_freezes_tg1_int_wdt_so_ipc_release_can_complete() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        let tg1: u32 = 0x3ff6_0000;
        // Route TG1_WDT (source 20) to ETS_T1_WDT_INUM 26 on both cores
        // (int_wdt.c:206-207 per-core esp_rom_route_intr_matrix), and the
        // IPC sources FROM_CPU_2/3 (26/27, interrupts.h:44-45) to
        // ETS_IPC_ISR_INUM 31 (soc.h:230, CHECK_INT_LEVEL_5 config).
        b.write32(0x3ff0_0154, 26).unwrap(); // PRO TG1_WDT map (+0x104 + 4*20)
        b.write32(0x3ff0_0268, 26).unwrap(); // APP TG1_WDT map (+0x218 + 4*20)
        b.write32(0x3ff0_016c, 31).unwrap(); // PRO FROM_CPU_2 map (dport_reg.h:1432)
        b.write32(0x3ff0_0284, 31).unwrap(); // APP FROM_CPU_3 map (dport_reg.h:1992)
        // TG1 interrupt watchdog, tick_hook cadence (int_wdt.c:117-124):
        // prescaler 1, stage0 hold 50k APB ticks (~50ms here) int action,
        // stage1 far away; fed once at entry like the tick hook does.
        b.write32(tg1 + 0x4c, 1 << 16).unwrap(); // WDTCONFIG1 divider 1
        b.write32(tg1 + 0x50, 50_000).unwrap(); // WDTCONFIG2 stage0 hold
        b.write32(tg1 + 0x54, u32::MAX).unwrap(); // stage1 hold
        b.write32(tg1 + 0x60, 1).unwrap(); // WDTFEED
        b.write32(tg1 + 0x48, (1 << 31) | (1 << 29) | (1 << 21)).unwrap(); // EN, stage0 INT, LEVEL_INT_EN
        b.write32(tg1 + 0x98, 1 << 2).unwrap(); // INT_ENA watchdog bit
        // esp_ipc_isr shared flags in DRAM (esp_ipc_isr.c:22-24,35).
        let (finish_cmd, end_fl, start_fl) = (0x3ffe_1000u32, 0x3ffe_1004, 0x3ffe_1008);
        for a in [finish_cmd, end_fl, start_fl] { b.write32(a, 0).unwrap(); }
        // APP stalls PRO: esp_ipc_isr_port_int_trigger(0) writes
        // SYSTEM_CPU_INTR_FROM_CPU_2 (esp_ipc_isr_port.c:30).
        b.write32(0x3ff0_00e4, 1).unwrap();
        assert_ne!(b.periph.cpu_lines(0) & (1 << 31), 0, "IPC_ISR line reaches PRO");
        // PRO handler entry: clears the latch, sets start_fl, then spins on
        // finish_cmd in esp_ipc_isr_waiting_for_finish_cmd.
        b.write32(0x3ff0_00e4, 0).unwrap();
        b.write32(start_fl, 1).unwrap();
        assert_eq!(b.periph.cpu_lines(0) & (1 << 31), 0, "IPC_ISR latch cleared by PRO handler");
        assert_eq!(b.periph.cpu_lines(1) & (1 << 26), 0, "no TG1 int_wdt pending at entry");
        // Light sleep, timer wake in 7500 slow ticks (~50ms at the model's
        // 150kHz RTC slow clock), TG1 stage0 (50ms) would fire first if
        // the APB domain kept counting while asleep.
        b.tick(1_000);
        let target = b.periph.rtc.0.slow_ticks + 7_500;
        b.write32(0x3ff4_8004, target as u32).unwrap();
        b.write32(0x3ff4_8008, (target >> 32) as u32).unwrap();
        b.write32(0x3ff4_8038, 0x4008).unwrap(); // WAKEUP_ENA incl. RTC_TIMER_TRIG_EN
        b.write32(0x3ff4_8084, 0x0002_0000).unwrap(); // DG_WRAP_PD_EN clear: light
        b.write32(0x3ff4_8018, 1 << 31).unwrap(); // STATE0.SLEEP_EN
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        let mut woke = false;
        for _ in 0..200 {
            b.tick(100_000);
            assert_eq!(b.periph.cpu_lines(1) & (1 << 26), 0,
                "TG1 INT_WDT fired during light sleep: APP would take highint into \
                 .handle_livelock_int (highint_hdl.S:209) and spin for PRO, which is \
                 stalled at level 5 in waiting_for_finish_cmd — the diag2 deadlock");
            assert!(!b.periph.rtc.0.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "RTC timer woke light sleep within budget");
        assert_eq!(b.read32(0x3ff4_8040).unwrap() & 1, 1, "SLP_WAKEUP_INT_RAW latched");
        // Wake exit path: stall_resume/release (sleep_modes.c:1629-1633)
        // writes finish_cmd=1 (esp_ipc_isr.c:131); PRO's handler then sets
        // end_fl=1 (esp_ipc_isr_handler.S:115-118) and APP's release loop
        // (esp_ipc_isr.c:133) can complete. Modelled as the same DRAM writes.
        b.write32(finish_cmd, 1).unwrap();
        b.write32(end_fl, 1).unwrap();
        assert_eq!(b.read32(finish_cmd).unwrap(), 1);
        assert_eq!(b.read32(end_fl).unwrap(), 1);
        // The freeze is sleep-scoped: awake again, TG1 counts and fires.
        let mut fired = false;
        for _ in 0..10 {
            b.tick(100_000);
            if b.read32(tg1 + 0x9c).unwrap() & 4 != 0 { fired = true; break; }
        }
        assert!(fired, "TG1 INT_WDT still fires after wake (not permanently disabled)");
    }

    #[test]
    fn ext0_wakes_light_sleep_at_the_active_level() {
        let mut b = SocBus::new(4 << 20, [0; 6]);
        // EXT0 on GPIO0 at low level (adc.ext0_pad default path as in deep tests):
        // enable the source, mux GPIO0 to RTC IO11, then enter light sleep with
        // the pin idle high; driving it low wakes without a reset.
        b.write32(0x3ff4_8498, (1 << 19) | (1 << 13)).unwrap();
        b.write32(0x3ff4_84bc, 11 << 27).unwrap();
        b.write32(0x3ff4_8038, 1 << 11).unwrap(); // WAKEUP_ENA EXT0, low level (EXT_WAKEUP0_LV=0)
        b.write32(0x3ff4_8084, 0).unwrap(); // light sleep
        b.periph.gpio.set_input(0, true);
        b.write32(0x3ff4_8018, 1 << 31).unwrap();
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "no wake while the level is inactive");
        b.periph.gpio.set_input(0, false);
        b.ext0_wake();
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.0.sw_reset);
        assert_eq!(b.read32(0x3ff4_8038).unwrap() & 0x7ff, 1, "WAKEUP_CAUSE ext0");
    }
}
