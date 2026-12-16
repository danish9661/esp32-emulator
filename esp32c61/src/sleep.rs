//! ESP32-C61 light/deep sleep entry through the PMU, mirroring classic/S3/C3
//! (`esp32s3/src/sleep.rs`) semantics on the C61 register layout. The C61 has no
//! RTC_CNTL sleep block (IDF v5.5.4 `soc/esp32c61/register/soc/` carries no
//! `rtc_cntl_reg.h`; zero `RTC_CNTL` hits there): HP sleep is the PMU state
//! machine. `pmu_sleep_start` (esp_hw_support/port/esp32c61/pmu_sleep.c:363-386)
//! latches the deep/light flag, writes the wakeup-enable word, clears the
//! wakeup/reject status and sets `PMU_SLP_WAKEUP_CNTL0.SLEEP_REQ`
//! (`pmu_ll_hp_set_sleep_enable`, hal/esp32c61/include/hal/pmu_ll.h:465;
//! CNTL0 at PMU+0x124, SLEEP_REQ bit 31 WT, soc/esp32c61/register/soc/
//! pmu_reg.h:2360), then polls `PMU_HP_EXT.INT_RAW.wakeup` (PMU+0x160
//! PMU_SOC_WAKEUP_INT_RAW bit 31, pmu_reg.h:2631; `pmu_ll_hp_is_sleep_wakeup`
//! pmu_ll.h:501). Entry here is
//! synchronous at that write, as on S3; the HP_SLEEP power/clock tables the
//! firmware programmed beforehand (PMU+0x68.., pmu_reg.h:837+) are register
//! RAM and their analog sequencing is not simulated.
//! Deep vs light: `pmu_sleep_start` first calls
//! `lp_aon_hal_inform_wakeup_type(dslp)` (pmu_sleep.c:363), which sets/clears
//! LP_AON_STORE8 bit 0 (`lp_aon_ll_inform_wakeup_type`,
//! hal/esp32c61/include/hal/lp_aon_ll.h:78-86; `RTC_SLEEP_MODE_REG` is
//! LP_AON_STORE8, esp_rom/esp32c61/include/esp32c61/rom/rtc.h:75; STORE8 at
//! LP_AON+0x20, soc/esp32c61/register/soc/lp_aon_reg.h:113) — the discriminator used here, in place
//! of S3's DIG_PWC.DG_WRAP_PD_EN. Deep sleep also forces PD_CPU/PD_TOP/PD_MEM
//! (sleep_modes.c:1260-1261) so the core never returns; light sleep resumes
//! at the next pc with no reset cause.
//! Wake causes live in `PMU_SLP_WAKEUP_STATUS0` (PMU+0x144, RO,
//! pmu_reg.h:2491; `pmu_ll_hp_get_wakeup_cause`, pmu_ll.h:526),
//! enabled per-source in `PMU_SLP_WAKEUP_CNTL2` (PMU+0x12c WAKEUP_ENA,
//! pmu_reg.h:2391; pmu_ll.h:481). Only the LP-timer source is wired:
//! `timer_wakeup_prepare` arms LP_TIMER target 0 (sleep_modes.c:1812-1837,
//! lp_timer_hal.c:18-23, lp_timer_ll.h:25-38; TAR0_LO PMU..LP_TIMER+0x0 and
//! TAR_EN0 bit 31, lp_timer_reg.h:14-43) and `RTC_TIMER_TRIG_EN` is
//! `PMU_LP_TIMER_WAKEUP_EN` bit 4 (esp_hw_support/include/esp_private/
//! esp_pmu.h:76; port/esp32c61/private_include/pmu_bit_defs.h:17), so the
//! latched cause is `1 << 4`. Deep wake reboots with reset cause 5
//! (RESET_REASON_CORE_DEEP_SLEEP, soc/esp32c61/include/soc/reset_reasons.h:33).
//! Named limits: the other CNTL2 sources (EXT1/GPIO/UART/USB/beacon/LP-core,
//! pmu_bit_defs.h:13-25) are not modelled as HP sleep wakes; the PMU
//! sleep-reject path is not modelled (an alarm already latched at SLEEP_REQ
//! wakes at once instead of rejecting).
use crate::bus::SocBus;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

/// PMU_SLP_WAKEUP_CNTL2.WAKEUP_ENA bit 4 (PMU_LP_TIMER_WAKEUP_EN).
const LP_TIMER_WAKEUP_EN: u32 = 1 << 4;

impl SocBus {
    #[inline(never)]
    pub(crate) fn enter_sleep(&mut self) {
        // LP_AON_STORE8 bit 0 (LpSys +0x420): set iff deep, see module doc.
        self.sleep_mode = if self.periph.lpsys.ram.read(0x420) & 1 != 0 { SLEEP_DEEP } else { SLEEP_LIGHT };
        self.timer_wake();
    }

    /// Called only on entry and from the tick while asleep: one branch while awake.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.periph.pmu.read(0x12c) & LP_TIMER_WAKEUP_EN != 0 && self.periph.lpsys.lp_timer_hp_raw & (1 << 31) != 0 { self.wake(LP_TIMER_WAKEUP_EN); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        // PMU_SLP_WAKEUP_STATUS0 (+0x144) latches the cause; the HP
        // SOC_WAKEUP raw bit (INT_RAW +0x160 bit 31) is what firmware polls.
        self.periph.pmu.write(0x144, cause);
        self.periph.pmu.hp_int_raw |= 1 << 31;
        // SLEEP_REQ is write-only/self-clearing (CNTL0 bit 31 WT).
        let cntl0 = self.periph.pmu.read(0x124);
        self.periph.pmu.write(0x124, cntl0 & !(1 << 31));
        self.sleep_mode = 0;
        if deep {
            self.periph.lpsys.reset_cause = 5; // RESET_REASON_CORE_DEEP_SLEEP
            self.periph.lpsys.sw_reset = true;
        }
        self.irq_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    const PMU: u32 = 0x600B_0000;
    const LPT: u32 = 0x600B_0C00;
    const LPAON: u32 = 0x600B_1000;
    fn asleep(b: &mut SocBus, deep: bool, target: u64) {
        // lp_timer_hal_set_alarm_target(0, target): TAR0_LO + TAR0_HI|EN.
        b.write32(LPT, target as u32).unwrap();
        b.write32(LPT + 4, (((target >> 32) & 0xffff) as u32) | (1 << 31)).unwrap();
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap(); // WAKEUP_ENA: LP_TIMER
        if deep { b.write32(LPAON + 0x20, 1).unwrap(); } // STORE8 bit 0: inform_wakeup_type(true)
        b.write32(PMU + 0x124, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ
    }
    fn tick(b: &mut SocBus) { b.tick(1); }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        tick(&mut b);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        b.tick(4096); // > one 1067-cycle slow tick: crosses TAR0=100, latching the alarm
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.lpsys.sw_reset && b.periph.lpsys.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE lp_timer");
        assert_ne!(b.read32(PMU + 0x160).unwrap() & (1 << 31), 0, "HP SOC_WAKEUP raw latches");
        assert_eq!(b.read32(PMU + 0x124).unwrap() & (1 << 31), 0, "SLEEP_REQ self-clears");
        assert_eq!(b.read32(PMU + 0x12c).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_reboots_with_cause_5() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        b.tick(4096);
        assert!(b.periph.lpsys.sw_reset);
        assert_eq!(b.periph.lpsys.reset_cause, 5);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN);
        assert_eq!(b.read32(PMU + 0x124).unwrap() & (1 << 31), 0);
        // The cause survives the reboot it triggered: LP_CLKRST reports 5 and
        // STATUS0 is carried across (soc.rs reboot), as firmware reads it.
        assert_eq!(esp_soc::SocBus::reboot(&mut b, [0; 6]), 5);
        assert_eq!(b.sleep_mode, 0);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE survives deep reboot");
        assert_eq!(b.read32(PMU + 0x410).unwrap() & 0x1f, 5, "LP_CLKRST_RESET_CAUSE (+0x10)");
    }

    /// Guest-sequence light sleep (IDF v5.5.4 sleep_modes.c:1423 ->
    /// esp32c61/pmu_sleep.c:364-386 pmu_sleep_start): the LP-timer alarm is
    /// armed, the wakeup-enable word and the deep/light flag are written,
    /// SLEEP_REQ is set, and the guest polls PMU_HP_EXT.INT_RAW's SOC_WAKEUP
    /// bit (PMU+0x160 bit 31) until the wake. The APB domain must freeze for
    /// the whole sleep (silicon gates the HP clocks; IDF re-adjusts
    /// esp_timer after wake because the APB timers stopped), so TG0's
    /// interrupt watchdog must not fire while asleep.
    #[test]
    fn guest_sequence_light_sleep_wakes_poll_and_freezes_timg_wdt() {
        let mut b = SocBus::new(1024, [0; 6]);
        let timg0 = 0x6000_8000u32; // C61 TIMG0 block 0x08 (periph.rs device table)
        b.write32(timg0 + 0x4c, 2 << 16).unwrap(); // WDT prescaler 2
        b.write32(timg0 + 0x50, 5).unwrap(); // stage-0 hold 5 steps (10 APB ticks)
        b.write32(timg0 + 0x48, (1 << 31) | (1 << 29)).unwrap(); // WDT_EN, stage 0 interrupt
        b.write32(timg0 + 0x60, 1).unwrap(); // feed
        b.write32(timg0 + 0x70, 2).unwrap(); // INT_ENA watchdog bit (C3/C61 WDT int bit 1)
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000);
            assert_eq!(b.read32(timg0 + 0x74).unwrap() & 2, 0, "TG0 INT_WDT fired during light sleep: the APB domain must freeze while asleep");
            assert!(!b.periph.lpsys.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "LP timer woke light sleep within budget");
        assert_ne!(b.read32(PMU + 0x160).unwrap() & (1 << 31), 0, "SOC_WAKEUP raw latched for the guest poll");
        let mut fired = false;
        for _ in 0..10 {
            b.tick(1_000);
            if b.read32(timg0 + 0x74).unwrap() & 2 != 0 { fired = true; break; }
        }
        assert!(fired, "TG0 INT_WDT still fires after wake (not permanently disabled)");
    }

    /// `pmu_sleep_finish` (pmu_sleep.c) returns only once
    /// `efuse_ll_get_controller_state() == IDLE` (EFUSE_STATUS.STATE == 1).
    /// The seeded C61 efuse read STATE=0 (reset), so a compiled
    /// `esp_light_sleep_start` spun there after the timer wake until the
    /// interrupt watchdog panicked (native repro: MEPC in pmu_sleep_finish).
    #[test]
    fn efuse_status_reports_controller_idle_for_pmu_sleep_finish() {
        let e = crate::periph::efuse_c61([0; 6], 0, 1, 1, 0, 3);
        assert_eq!(e.read(0x1d0) & 0xf, 1, "EFUSE_STATUS.STATE == IDLE");
    }

    /// C61 silicon offsets (evidence E3): CNTL0 +0x124, CNTL2 +0x12c,
    /// STATUS0 +0x144, INT_RAW +0x160 (IDF v5.5.4
    /// soc/esp32c61/register/soc/pmu_reg.h:2360,2391,2491,2631). The guest
    /// writes WAKEUP_ENA/SLEEP_REQ there and polls INT_RAW bit 31
    /// (`pmu_ll_hp_is_sleep_wakeup`, hal/esp32c61/include/hal/pmu_ll.h:501-504);
    /// at the cloned C6 offsets (+0x120/+0x128/+0x140/+0x15c) sleep never
    /// engages and this fails at the first assert.
    #[test]
    fn guest_sequence_c61_offsets_light_sleep_enters_and_timer_wakes() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        // lp_timer_hal_set_alarm_target(0, 100): TAR0_LO + TAR0_HI|EN.
        b.write32(LPT, 100).unwrap();
        b.write32(LPT + 4, 1 << 31).unwrap();
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap(); // SLP_WAKEUP_CNTL2.WAKEUP_ENA
        b.write32(PMU + 0x124, 1 << 31).unwrap(); // SLP_WAKEUP_CNTL0.SLEEP_REQ
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "C61 +0x124 SLEEP_REQ engages light sleep");
        b.tick(4096); // crosses TAR0=100: LP-timer alarm wakes
        assert_eq!(b.sleep_mode, 0, "timer wake returns");
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "SLP_WAKEUP_STATUS0 cause");
        assert_ne!(b.read32(PMU + 0x160).unwrap() & (1 << 31), 0, "INT_RAW SOC_WAKEUP bit 31 latched");
        assert_eq!(b.read32(PMU + 0x124).unwrap() & (1 << 31), 0, "SLEEP_REQ self-clears");
    }

    /// Deep/light discriminator at the C61 register: `pmu_sleep_start` first
    /// calls `lp_aon_ll_inform_wakeup_type(dslp)` (pmu_ll.h, via
    /// hal/esp32c61/include/hal/lp_aon_ll.h:78-86), which sets bit 0 of
    /// `RTC_SLEEP_MODE_REG` — on the C61 that is LP_AON_STORE8 at LP_AON+0x20
    /// (esp-IDF v5.5.4 esp_rom/esp32c61/include/esp32c61/rom/rtc.h:75;
    /// soc/esp32c61/register/soc/lp_aon_reg.h:113), not STORE9 (+0x24).
    /// Reading STORE9 misclassifies deep as light: the wake resumes into
    /// `ESP_INFINITE_LOOP()` instead of rebooting (native stop pc after
    /// C61_SLEEP_DEEP_ARM). At STORE9 this fails: no reset is taken.
    #[test]
    fn guest_sequence_c61_deep_sleep_reboots_via_store8() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        b.write32(LPT, 100).unwrap();
        b.write32(LPT + 4, 1 << 31).unwrap();
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap();
        b.write32(LPAON + 0x20, 1).unwrap(); // LP_AON_STORE8 bit 0: inform_wakeup_type(true)
        b.write32(PMU + 0x124, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ
        assert_eq!(b.sleep_mode, SLEEP_DEEP, "STORE8 bit0 at LP_AON+0x20 engages deep sleep");
        b.tick(4096);
        assert!(b.periph.lpsys.sw_reset, "deep timer wake reboots");
        assert_eq!(b.periph.lpsys.reset_cause, 5);
    }

    #[test]
    fn an_awake_chip_has_no_sleep_wake_pending() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.write32(LPT, 100).unwrap();
        b.write32(LPT + 4, 1 << 31).unwrap(); // TAR0_EN
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap();
        b.periph.lpsys.slow_ticks = 99;
        b.tick(4096); // alarm latches awake, as the LP-timer interrupt path does
        assert_ne!(b.periph.lpsys.lp_timer_hp_raw & (1 << 31), 0, "alarm did latch");
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.lpsys.sw_reset);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), 0, "no wakeup cause while awake");
    }
}
