//! ESP32-S3 light/deep sleep entry, mirroring classic `esp32/src/sleep.rs` semantics on the
//! S3 register layout (shared decode in `esp_periph::rtc_cntl`, `SLEEP_REGS_S3`).
//! Entry is synchronous at SLEEP_EN; analog/power sequencing is not simulated. Deep sleep
//! parks the cores (soc `peripheral_event`) and wakes into the reset path with cause 5;
//! light sleep leaves core state alone (the guest stub's `waiti` halts it) and wake resumes
//! at the next pc with no reset cause. Sources: IDF v5.5.4 soc/esp32s3/register/soc/
//! rtc_cntl_reg.h, hal/esp32s3/include/hal/rtc_cntl_ll.h:22-29,164-167, esp_hw_support/port/
//! esp32s3/rtc_sleep.c:224-232 (DG_WRAP_PD_EN distinguishes deep from light).
use crate::bus::SocBus;
use esp_periph::rtc_cntl::SLEEP_REGS_S3;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

impl SocBus {
    #[inline(never)]
    pub(crate) fn enter_sleep(&mut self) {
        self.sleep_mode = if self.periph.rtc.sleep_is_deep(&SLEEP_REGS_S3) { SLEEP_DEEP } else { SLEEP_LIGHT };
        self.ext0_wake();
        self.timer_wake();
    }

    /// Called only on entry and from the tick while asleep: one branch while awake.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.periph.rtc.slp_ticks_left(&SLEEP_REGS_S3) == Some(0) { self.wake(1 << 3); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        self.periph.rtc.record_wakeup(&SLEEP_REGS_S3, cause);
        self.sleep_mode = 0;
        if deep {
            self.periph.rtc.reset_cause = 5; // DEEPSLEEP_RESET, as classic
            self.periph.rtc.sw_reset = true;
        }
        self.irq_dirty = true;
    }

    /// Called only on entry, host GPIO changes and board-input delivery, never while awake.
    pub(crate) fn ext0_wake(&mut self) {
        if self.sleep_mode == 0 { return; }
        let rtc = &mut self.periph.rtc;
        // WAKEUP_ENA bit 0 (EXT0) at shift 15; EXT_WAKEUP0_SEL is the RTCIO number
        // (rtc_io_reg.h:2157-2163, bits [31:27] at RTC_IO+0xdc); pad mux is bit 19 at
        // RTC_IO+0x84+4*n for every pad (rtc_io_reg.h, e.g. :728-733).
        // PWC at 0x88: FORCE_PD 18 / FORCE_PU 19 / PD_EN 20 (rtc_cntl_reg.h:1657-1674).
        if rtc.ram.read(0x3c) & (1 << 15) == 0 { return; }
        let pwc = rtc.ram.read(0x88);
        if pwc & (1 << 18) != 0 || pwc & (1 << 20) != 0 && pwc & (1 << 19) == 0 { return; }
        let idx = (rtc.ram.read(0x4dc) >> 27) & 0x1f;
        if idx > 21 || rtc.ram.read(0x484 + 4 * idx) & (1 << 19) == 0 { return; }
        let pin = idx as u8; // RTCIO n is GPIO n for 0..=21 (soc/rtc_io_channel.h, rtc_io_periph.c map)
        let high = rtc.ram.read(0x64) & (1 << 30) != 0; // EXT_WAKEUP0_LV:1240-1245
        if (self.periph.gpio.input & (1u64 << pin) != 0) != high { return; }
        self.wake(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    const RTC: u32 = 0x6000_8000;
    fn asleep(b: &mut SocBus, deep: bool, target: u64) {
        b.write32(RTC + 0x04, target as u32).unwrap(); // SLP_TIMER0
        b.write32(RTC + 0x08, (target >> 32) as u32).unwrap(); // SLP_TIMER1 hi, alarm-en clear as written
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA: RTC_TIMER_TRIG_EN
        b.write32(RTC + 0x90, u32::from(deep) << 31).unwrap(); // DIG_PWC.DG_WRAP_PD_EN
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // STATE0.SLEEP_EN
    }
    fn tick(b: &mut SocBus) { b.tick(1); b.flush_ticks(); }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(1024, 1024, [0; 6]);
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        b.periph.rtc.slow_ticks = 99; tick(&mut b);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        b.periph.rtc.slow_ticks = 100; tick(&mut b);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset && b.periph.rtc.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(RTC + 0x130).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer");
        assert_eq!(b.read32(RTC + 0x18).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
        assert_eq!(b.read32(RTC + 0x3c).unwrap(), 1 << (15 + 3), "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_reboots_with_cause_5() {
        let mut b = SocBus::new(1024, 1024, [0; 6]);
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        b.periph.rtc.slow_ticks = 100; tick(&mut b);
        assert!(b.periph.rtc.sw_reset);
        assert_eq!(b.periph.rtc.reset_cause, 5);
        assert_eq!(b.read32(RTC + 0x130).unwrap() & 0x1ffff, 1 << 3);
        assert_eq!(b.read32(RTC + 0x18).unwrap() & (1 << 31), 0);
    }

    #[test]
    fn ext0_wakes_light_sleep_at_the_active_level() {
        let mut b = SocBus::new(1024, 1024, [0; 6]);
        esp_soc::SocBus::gpio_set_input(&mut b, 2, false);
        b.write32(RTC + 0x3c, 1 << 15).unwrap(); // WAKEUP_ENA EXT0
        b.write32(RTC + 0x64, 1 << 30).unwrap(); // EXT_WAKEUP0_LV high
        b.write32(RTC + 0x4dc, 2 << 27).unwrap(); // RTC_IO EXT_WAKEUP0_SEL = GPIO2
        b.write32(RTC + 0x484 + 8, 1 << 19).unwrap(); // pad2 mux
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // light (DG_WRAP_PD_EN clear)
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        esp_soc::SocBus::gpio_set_input(&mut b, 2, true);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset);
        assert_eq!(b.read32(RTC + 0x130).unwrap() & 0x1ffff, 1, "WAKEUP_CAUSE ext0");
    }

    /// Guest-sequence replica of the compiled `esp_light_sleep_start` sketch
    /// (IDF v5.5.4 sleep_modes.c:1423 esp_light_sleep_start -> rtc_sleep_start,
    /// esp32s3/rtc_sleep.c:274-296): the target is written as the guest writes
    /// it (SLP_TIMER1 carries MAIN_TIMER_ALARM_EN bit 16), INT_CLR clears the
    /// wakeup raw bit before SLEEP_EN, and the guest then polls
    /// RTC_CNTL_INT_RAW.SLP_WAKEUP_INT_RAW (bit 0 at +0x44) until the timer
    /// wake. The wake must latch that bit or the guest spins in the poll
    /// until the RTC watchdog safety net resets the chip (rst:0x10 on pin
    /// f09555bf). Silicon also gates the APB domain for the whole sleep
    /// (IDF adjusts esp_timer after wake because the APB timers stopped):
    /// TG0's interrupt watchdog must not fire while asleep.
    #[test]
    fn guest_sequence_light_sleep_wakes_poll_and_freezes_timg_wdt() {
        let mut b = SocBus::new(1024, 1024, [0; 6]);
        let timg0 = 0x6001_f000u32;
        // TG0 interrupt watchdog (esp32s3/tests/timer_interrupts.rs sequence):
        // prescaler 2, stage-0 hold 5 steps = 10 APB ticks, stage 0 = interrupt.
        b.write32(timg0 + 0x4c, 2 << 16).unwrap();
        b.write32(timg0 + 0x50, 5).unwrap();
        b.write32(timg0 + 0x48, (1 << 31) | (1 << 29)).unwrap();
        b.write32(timg0 + 0x60, 1).unwrap(); // feed
        b.write32(timg0 + 0x70, 4).unwrap(); // INT_ENA watchdog bit
        tick(&mut b);
        let target = b.periph.rtc.slow_ticks + 7_500; // ~50ms at 150 kHz, as the guest computes it
        b.write32(RTC + 0x04, target as u32).unwrap(); // SLP_TIMER0
        b.write32(RTC + 0x08, ((target >> 32) as u32 & 0xffff) | (1 << 16)).unwrap(); // SLP_TIMER1 + MAIN_TIMER_ALARM_EN
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA RTC_TIMER_TRIG_EN
        b.write32(RTC + 0x4c, 1).unwrap(); // INT_CLR SLP_WAKEUP_INT_CLR (rtc_sleep_start entry)
        b.write32(RTC + 0x90, 0).unwrap(); // DIG_PWC.DG_WRAP_PD_EN clear: light sleep
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // STATE0.SLEEP_EN
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 1, 0, "INT_RAW wakeup bit clear at entry");
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000); b.flush_ticks();
            assert_eq!(b.read32(timg0 + 0x74).unwrap() & 4, 0, "TG0 INT_WDT fired during light sleep: the APB domain must freeze while asleep");
            assert!(!b.periph.rtc.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "RTC timer woke light sleep within budget");
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 1, 1, "SLP_WAKEUP_INT_RAW latched for the guest poll (rtc_sleep_start)");
        assert_eq!(b.read32(RTC + 0x130).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer");
        // The freeze is sleep-scoped: awake again, TG0's watchdog counts and fires.
        let mut fired = false;
        for _ in 0..10 {
            b.tick(1_000); b.flush_ticks();
            if b.read32(timg0 + 0x74).unwrap() & 4 != 0 { fired = true; break; }
        }
        assert!(fired, "TG0 INT_WDT still fires after wake (not permanently disabled)");
    }

    #[test]
    fn an_awake_chip_has_no_alarm_pending() {
        let mut b = SocBus::new(1024, 1024, [0; 6]);
        b.write32(RTC + 0x04, 100).unwrap();
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap();
        assert_eq!(b.periph.rtc.slp_ticks_left(&SLEEP_REGS_S3), None);
        b.periph.rtc.slow_ticks = 500; tick(&mut b);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset);
    }
}
