//! ESP32-C3 light/deep sleep entry, mirroring classic `esp32/src/sleep.rs` and the S3 mount
//! (`esp32s3/src/sleep.rs`) on the C3 register layout (shared decode in
//! `esp_periph::rtc_cntl`, `SLEEP_REGS_C3`). Entry is synchronous at SLEEP_EN; analog/power
//! sequencing is not simulated. Deep sleep parks the core (soc `peripheral_event`) and wakes
//! into the reset path with cause 5; light sleep leaves core state alone (the guest stub's
//! `wfi`/poll halts it) and wake resumes at the next pc with no reset cause.
//! Sources (IDF v5.5.4, verified against the headers): soc/esp32c3/register/soc/
//! rtc_cntl_reg.h — SLP_TIMER0 0x04 (:158), SLP_TIMER1 0x08 (:166, SLP_VAL_HI [15:0] with
//! MAIN_TIMER_ALARM_EN bit 16), STATE0.SLEEP_EN bit 31 at 0x18 (:222-228), WAKEUP_STATE.
//! WAKEUP_ENA [31:15] at 0x3c (:554-560), DIG_PWC at 0x88 (:1327) with DG_WRAP_PD_EN bit 31
//! (:1328-1333) and DG_WRAP_FORCE_PU/PD bits 20/19 (:1370-1381), SLP_WAKEUP_CAUSE at 0xf8
//! (:2171-2177, bits [16:0]); esp_hw_support/port/esp32c3/rtc_sleep.c:213,221 sets
//! DG_WRAP_PD_EN iff deep sleep (the shared `sleep_is_deep` discriminator); port/esp32c3/
//! include/soc/rtc.h:664-665 (RTC_GPIO_TRIG_EN bit 2, RTC_TIMER_TRIG_EN bit 3). Unlike the
//! S3, the C3 has no EXT0 (`SOC_PM_SUPPORT_EXT0_WAKEUP` absent, soc_caps.h): its equivalent
//! is the GPIO deep-sleep wakeup for pins 0..=5 (rtc_cntl_reg.h GPIO_WAKEUP at 0x110,
//! :2343-2433; hal/esp32c3/include/hal/gpio_ll.h:704-714), mounted here as `gpio_wake`. The
//! C3 PWC register at 0x84 (:1319-1325) carries only PAD_FORCE_HOLD bit 21 — there are no
//! rtc_peri PD_EN/FORCE bits to gate on as the S3's PWC check does. Deep
//! entry differs from light before SLEEP_EN: `rtc_deep_sleep_start`
//! (esp_hw_support/port/esp32c3/rtc_sleep.c:280-353, poll at :309-314) first
//! runs the SYSTEM RTC fast-memory CRC; that synchronous completion is
//! mounted in the bus write path (`rtc_fastmem_crc` in bus.rs) over
//! `rtc_slow`, the C3's only RTC memory (soc.h:164-167) — without it the
//! guest spins in `.Lwaitcrc` and the interrupt watchdog panics (see the
//! guest-sequence test below).
use crate::bus::SocBus;
use esp_periph::rtc_cntl::SLEEP_REGS_C3;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

impl SocBus {
    #[inline(never)]
    pub(crate) fn enter_sleep(&mut self) {
        self.sleep_mode = if self.periph.rtc.sleep_is_deep(&SLEEP_REGS_C3) { SLEEP_DEEP } else { SLEEP_LIGHT };
        self.gpio_wake();
        self.timer_wake();
    }

    /// Called only on entry and from the tick while asleep: one branch while awake.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.periph.rtc.slp_ticks_left(&SLEEP_REGS_C3) == Some(0) { self.wake(1 << 3); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        self.periph.rtc.record_wakeup(&SLEEP_REGS_C3, cause);
        self.sleep_mode = 0;
        if deep {
            self.periph.rtc.reset_cause = 5; // DEEPSLEEP_RESET, as classic/S3
            self.periph.rtc.sw_reset = true;
        }
        self.irq_dirty = true;
    }

    /// The C3 analogue of the S3's EXT0 wake: a GPIO0..=5 deep-sleep wakeup pin at its
    /// configured level. Called only on entry, host GPIO changes and board-input delivery,
    /// never while awake. WAKEUP_ENA bit 2 (RTC_GPIO_TRIG_EN) at shift 15+2 in WAKEUP_STATE
    /// (0x3c); at GPIO_WAKEUP (0x110) pin n is enabled at bit 31-n with its 3-bit int type at
    /// 23-3n (rtc_cntl_reg.h:2344-2414). `gpio_ll_deepsleep_wakeup_enable` sets the enable
    /// together with GPIO_PIN_CLK_GATE (bit 7, :2416-2421) and accepts only level types
    /// (hal/gpio_types.h:85-86: LOW_LEVEL=4, HIGH_LEVEL=5); the enable bit therefore implies
    /// the clock gate in practice and is not gated on separately. A waking pin latches its
    /// GPIO_WAKEUP_STATUS bit (:2428-2433) before the wake cause is recorded.
    pub(crate) fn gpio_wake(&mut self) {
        if self.sleep_mode == 0 { return; }
        let rtc = &mut self.periph.rtc;
        if rtc.ram.read(0x3c) & (1 << (15 + 2)) == 0 { return; }
        let wakeup = rtc.ram.read(0x110);
        for pin in 0..6u32 {
            if wakeup & (1 << (31 - pin)) == 0 { continue; }
            let ty = (wakeup >> (23 - 3 * pin)) & 7;
            if ty != 4 && ty != 5 { continue; } // LOW_LEVEL / HIGH_LEVEL only (gpio_ll contract)
            if (self.periph.gpio.input & (1u64 << pin) != 0) != (ty == 5) { continue; }
            rtc.ram.write(0x110, wakeup | (1 << pin));
            self.wake(1 << 2);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    const RTC: u32 = 0x6000_8000;
    fn asleep(b: &mut SocBus, deep: bool, target: u64) {
        b.write32(RTC + 0x04, target as u32).unwrap(); // SLP_TIMER0 (:158)
        b.write32(RTC + 0x08, (target >> 32) as u32).unwrap(); // SLP_TIMER1 hi, alarm-en clear as written
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA: RTC_TIMER_TRIG_EN
        b.write32(RTC + 0x88, u32::from(deep) << 31).unwrap(); // DIG_PWC.DG_WRAP_PD_EN (:1327)
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // STATE0.SLEEP_EN (:222)
    }
    fn tick(b: &mut SocBus) { b.tick(1); }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(1024, [0; 6]);
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        b.periph.rtc.slow_ticks = 99; tick(&mut b);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        b.periph.rtc.slow_ticks = 100; tick(&mut b);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset && b.periph.rtc.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer (:2171)");
        assert_eq!(b.read32(RTC + 0x18).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
        assert_eq!(b.read32(RTC + 0x3c).unwrap(), 1 << (15 + 3), "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_reboots_with_cause_5() {
        let mut b = SocBus::new(1024, [0; 6]);
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        b.periph.rtc.slow_ticks = 100; tick(&mut b);
        assert!(b.periph.rtc.sw_reset);
        assert_eq!(b.periph.rtc.reset_cause, 5);
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3);
        assert_eq!(b.read32(RTC + 0x18).unwrap() & (1 << 31), 0);
    }

    #[test]
    fn gpio_wakes_light_sleep_at_the_active_level() {
        let mut b = SocBus::new(1024, [0; 6]);
        esp_soc::SocBus::gpio_set_input(&mut b, 2, false);
        b.write32(RTC + 0x3c, 1 << (15 + 2)).unwrap(); // WAKEUP_ENA RTC_GPIO_TRIG_EN
        // GPIO_WAKEUP (0x110): pin2 enable bit 29, HIGH_LEVEL (5) at shift 17, CLK_GATE bit 7.
        b.write32(RTC + 0x110, (1 << 29) | (5 << 17) | (1 << 7)).unwrap();
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // light (DG_WRAP_PD_EN clear)
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        esp_soc::SocBus::gpio_set_input(&mut b, 2, true);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset);
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 2, "WAKEUP_CAUSE gpio");
        assert_eq!(b.read32(RTC + 0x110).unwrap() & 0x3f, 1 << 2, "GPIO_WAKEUP_STATUS pin2");
    }

    /// Guest-sequence replica of the compiled `esp_light_sleep_start` sketch
    /// (IDF v5.5.4 sleep_modes.c:1423 -> esp32c3/rtc_sleep.c rtc_sleep_start):
    /// SLP_TIMER1 carries MAIN_TIMER_ALARM_EN bit 16 as the guest writes it,
    /// INT_CLR clears the wakeup raw bit before SLEEP_EN, and the guest polls
    /// RTC_CNTL_INT_RAW.SLP_WAKEUP_INT_RAW (bit 0 at +0x44) until the timer
    /// wake. Without the latch the guest spins in that poll (crash dump on
    /// pin f09555bf); the APB domain must also freeze while asleep (TG0's
    /// interrupt watchdog must not fire), as on classic/S3.
    #[test]
    fn guest_sequence_light_sleep_wakes_poll_and_freezes_timg_wdt() {
        let mut b = SocBus::new(1024, [0; 6]);
        let timg0 = 0x6001_f000u32;
        b.write32(timg0 + 0x4c, 2 << 16).unwrap(); // WDT prescaler 2
        b.write32(timg0 + 0x50, 5).unwrap(); // stage-0 hold 5 steps (10 APB ticks)
        b.write32(timg0 + 0x48, (1 << 31) | (1 << 29)).unwrap(); // WDT_EN, stage 0 interrupt
        b.write32(timg0 + 0x60, 1).unwrap(); // feed
        b.write32(timg0 + 0x70, 2).unwrap(); // INT_ENA watchdog bit (C3/C6 WDT int bit 1)
        tick(&mut b);
        let target = b.periph.rtc.slow_ticks + 7_500; // ~50ms at 150 kHz
        b.write32(RTC + 0x04, target as u32).unwrap(); // SLP_TIMER0
        b.write32(RTC + 0x08, ((target >> 32) as u32 & 0xffff) | (1 << 16)).unwrap(); // SLP_TIMER1 + MAIN_TIMER_ALARM_EN
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA RTC_TIMER_TRIG_EN
        b.write32(RTC + 0x4c, 1).unwrap(); // INT_CLR SLP_WAKEUP_INT_CLR (entry)
        b.write32(RTC + 0x88, 0).unwrap(); // DIG_PWC.DG_WRAP_PD_EN clear: light sleep
        b.write32(RTC + 0x18, 1 << 31).unwrap(); // STATE0.SLEEP_EN
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 1, 0, "INT_RAW wakeup bit clear at entry");
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000);
            assert_eq!(b.read32(timg0 + 0x74).unwrap() & 2, 0, "TG0 INT_WDT fired during light sleep: the APB domain must freeze while asleep");
            assert!(!b.periph.rtc.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "RTC timer woke light sleep within budget");
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 1, 1, "SLP_WAKEUP_INT_RAW latched for the guest poll");
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer");
        let mut fired = false;
        for _ in 0..10 {
            b.tick(1_000);
            if b.read32(timg0 + 0x74).unwrap() & 2 != 0 { fired = true; break; }
        }
        assert!(fired, "TG0 INT_WDT still fires after wake (not permanently disabled)");
    }

    /// Guest-sequence replica of the FE light-then-deep sketch on the deep
    /// path only C3 takes: IDF v5.5.4 sleep_modes.c deep_sleep_start calls
    /// esp32c3/rtc_sleep.c `rtc_deep_sleep_start` (sleep_modes.c:911-917),
    /// which before SLEEP_EN programs SYSTEM_RTC_FASTMEM_CONFIG
    /// (SYSTEM+0x48; IDF v5.5.4 soc/esp32c3/register/soc/system_reg.h:
    /// 734-758: CRC_FINISH bit31 RO, CRC_LEN [30:20], CRC_ADDR [19:9],
    /// CRC_START bit8), polls CRC_FINISH (rtc_sleep.c:309-314), clears START
    /// from the FINISH-masked read, stores SYSTEM_RTC_FASTMEM_CRC (+0x4c,
    /// system_reg.h:760-766) into RTC_CNTL STORE7 (+0xc4; esp_rom/esp32c3/
    /// rom/rtc.h:55,66), sets SLEEP_EN and polls INT_RAW reject|wakeup
    /// (rtc_cntl_reg.h:661-672). Light sleep's `rtc_sleep_start` has no CRC
    /// step, nor does the S3's deep path or the C6/C5 PMU path, which is why
    /// only the C3 deep entry spun in `.Lwaitcrc` until the interrupt
    /// watchdog panicked (FE pin 1b3a5525). The C3 has only the one 8 KiB
    /// RTC memory (soc/esp32c3/include/soc/soc.h:164-167: "ESP32-C3 only has
    /// RTC slow memory" at 0x5000_0000, the engine's `rtc_slow`), so the
    /// guest range addr 0 / len 0x7ff words (rtc_sleep.c:299-300) is the
    /// whole buffer. The timer wake must reboot with DEEPSLEEP cause 5
    /// (rst:0x5; firmware reports esp_reset_reason 8 on that boot) and the
    /// timer WAKEUP_CAUSE latched (firmware ESP_SLEEP_WAKEUP_TIMER 4).
    #[test]
    fn guest_sequence_light_then_deep_sleep_crc_entry_timer_wake() {
        let mut b = SocBus::new(1024, [0; 6]);
        let timg0 = 0x6001_f000u32;
        let sys = 0x600c_0000u32;
        // Interrupt watchdog armed as the Arduino guest leaves it (see the
        // light-sequence test above): prescaler 2, stage-0 hold 5, fed.
        b.write32(timg0 + 0x4c, 2 << 16).unwrap();
        b.write32(timg0 + 0x50, 5).unwrap();
        b.write32(timg0 + 0x48, (1 << 31) | (1 << 29)).unwrap();
        b.write32(timg0 + 0x60, 1).unwrap();
        b.write32(timg0 + 0x70, 2).unwrap();
        tick(&mut b);
        // Non-trivial RTC-memory contents (the wake stub lives here), so the
        // CRC result below is a real function of the configured range. The
        // polynomial is the shared CRC-32/ISO-HDLC approximation the classic
        // mount uses (esp32/src/periph.rs memory_crc): the hardware
        // polynomial is not in the IDF headers.
        b.rtc_slow[..16].copy_from_slice(b"123456789abc\x00\x00\x00\x00");
        b.rtc_slow[0x1ff0..].copy_from_slice(b"wake-stub-tail!!");
        let expected_crc = esp_soc::wifi::fcs(&b.rtc_slow);
        // Light stage, guest order: timer arm, WAKEUP_ENA, INT_CLR, DIG_PWC
        // clear (rtc_sleep.c:221), SLEEP_EN.
        let target = b.periph.rtc.slow_ticks + 7_500;
        b.write32(RTC + 0x04, target as u32).unwrap();
        b.write32(RTC + 0x08, ((target >> 32) as u32 & 0xffff) | (1 << 16)).unwrap();
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap();
        b.write32(RTC + 0x4c, 1).unwrap();
        b.write32(RTC + 0x88, 0).unwrap();
        b.write32(RTC + 0x18, 1 << 31).unwrap();
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000);
            assert_eq!(b.read32(timg0 + 0x74).unwrap() & 2, 0, "TG0 INT_WDT fired during light sleep");
            assert!(!b.periph.rtc.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "RTC timer woke light sleep within budget");
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "light WAKEUP_CAUSE timer");
        // Deep stage: re-arm the timer and the wakeup enables, clear the
        // wakeup/reject raw bits, then the rtc_deep_sleep_start CRC entry.
        let target = b.periph.rtc.slow_ticks + 7_500;
        b.write32(RTC + 0x04, target as u32).unwrap();
        b.write32(RTC + 0x08, ((target >> 32) as u32 & 0xffff) | (1 << 16)).unwrap();
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA RTC_TIMER_TRIG_EN
        b.write32(RTC + 0x4c, 0x3).unwrap(); // INT_CLR SLP_WAKEUP | SLP_REJECT (rtc_sleep.c deep entry)
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 0x3, 0, "INT_RAW reject|wakeup clear at deep entry");
        b.write32(RTC + 0x88, 1 << 31).unwrap(); // DIG_PWC.DG_WRAP_PD_EN: deep (rtc_sleep.c:213)
        let cfg = 0x7ff << 20; // CRC_ADDR 0, CRC_LEN 0x7ff words (rtc_sleep.c:299-300,342-343)
        b.write32(sys + 0x48, cfg).unwrap();
        b.write32(sys + 0x48, cfg | (1 << 8)).unwrap(); // CRC_START
        let mut finished = false;
        for _ in 0..100 {
            tick(&mut b);
            if b.read32(sys + 0x48).unwrap() & (1 << 31) != 0 { finished = true; break; }
        }
        assert!(finished, "guest .Lwaitcrc poll: CRC_FINISH (SYSTEM+0x48 bit31) never set after CRC_START");
        let conf = b.read32(sys + 0x48).unwrap();
        assert_eq!(conf & (1 << 8), 1 << 8, "START remains set until the guest clears it");
        b.write32(sys + 0x48, conf & (1 << 31) & !(1 << 8)).unwrap(); // guest clear-START step
        let result = b.read32(sys + 0x4c).unwrap();
        assert_eq!(result, expected_crc, "CRC_RES over RTC memory words 0..=0x7ff");
        b.write32(RTC + 0xc4, result).unwrap(); // RTC_MEMORY_CRC_REG = STORE7
        assert_eq!(b.read32(RTC + 0xc4).unwrap(), result, "STORE7 holds the fastmem CRC");
        // SLEEP_EN: deep entry, then the guest INT_RAW poll is parked by the
        // sleep state until the RTC timer wakes the chip into reset.
        b.write32(RTC + 0x18, 1 << 31).unwrap();
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000);
            if b.sleep_mode == 0 { woke = true; break; }
            assert!(!b.periph.rtc.sw_reset, "no reset before the deep timer alarm");
        }
        assert!(woke, "RTC timer woke deep sleep within budget");
        assert!(b.periph.rtc.sw_reset);
        assert_eq!(b.periph.rtc.reset_cause, 5, "DEEPSLEEP_RESET rst:0x5 (firmware esp_reset_reason=8)");
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer (ESP_SLEEP_WAKEUP_TIMER=4)");
        assert_eq!(b.read32(RTC + 0x44).unwrap() & 1, 1, "SLP_WAKEUP_INT_RAW latched");
        assert_eq!(b.read32(RTC + 0x18).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
        // FINISH/result are hardware-owned (classic memory_crc precedent).
        assert_eq!(b.read32(sys + 0x48).unwrap() & (1 << 31), 0, "clear-START write cleared FINISH");
        b.write32(sys + 0x4c, !result).unwrap();
        assert_eq!(b.read32(sys + 0x4c).unwrap(), result, "CRC_RES is read-only");
        b.write32(sys + 0x48, cfg | (1 << 31)).unwrap();
        assert_eq!(b.read32(sys + 0x48).unwrap() & (1 << 31), 0, "FINISH cannot be forged without START");
        // The deep reboot reports cause 5 and carries WAKEUP_CAUSE + STORE7.
        assert_eq!(esp_soc::SocBus::reboot(&mut b, [0; 6]), 5);
        assert_eq!(b.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE preserved across reboot");
        assert_eq!(b.read32(RTC + 0x38).unwrap() & 0x3f, 5, "RESET_STATE publishes DEEPSLEEP (rst:0x5)");
        assert_eq!(b.read32(RTC + 0xc4).unwrap(), expected_crc, "STORE7 preserved across reboot");
    }

    #[test]
    fn an_awake_chip_has_no_alarm_pending() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.write32(RTC + 0x04, 100).unwrap();
        b.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap();
        assert_eq!(b.periph.rtc.slp_ticks_left(&SLEEP_REGS_C3), None);
        b.periph.rtc.slow_ticks = 500; tick(&mut b);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.rtc.sw_reset);
    }
}
