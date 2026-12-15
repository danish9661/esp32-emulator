//! ESP32-H4 light/deep sleep entry through the PMU, mirroring classic/S3/C3/C6
//! (`esp32s3/src/sleep.rs`, `esp32c6/src/sleep.rs`) semantics on the H4 register
//! layout. The H4 has no RTC_CNTL sleep block: HP sleep is the PMU state
//! machine. `pmu_sleep_start` (esp_hw_support/port/esp32h4/pmu_sleep.c:376-395)
//! latches the deep/light flag, writes the wakeup-enable word, clears the
//! wakeup/reject status and sets `PMU_SLP_WAKEUP_CNTL0.SLEEP_REQ`
//! (`pmu_ll_hp_set_sleep_enable`, hal/esp32h4/include/hal/pmu_ll.h:464-467;
//! CNTL0 at PMU+0x124, SLEEP_REQ bit 31 WT, soc/esp32h4/register/soc/
//! pmu_reg.h:2384,2388 — the H4 offsets are 4 bytes above the C6's 0x120/0x128/
//! 0x140/0x15c, pmu_reg.h:2384,2415,2515,2662), then polls
//! `PMU_HP_EXT.INT_RAW.wakeup` (`pmu_ll_hp_is_sleep_wakeup`, pmu_ll.h:500-503;
//! PMU+0x160 PMU_SOC_WAKEUP_INT_RAW bit 31, pmu_reg.h:2662,2694). Entry here is
//! synchronous at that write, as on S3/C6; the HP_SLEEP power/clock tables the
//! firmware programmed beforehand (PMU+0x68.., pmu_reg.h:868+) are register
//! RAM and their analog sequencing is not simulated.
//! Deep vs light: `pmu_sleep_start` first calls
//! `lp_aon_hal_inform_wakeup_type(dslp)` (pmu_sleep.c:380), which sets/clears
//! bit 0 of `RTC_SLEEP_MODE_REG` (`lp_aon_ll_inform_wakeup_type`,
//! hal/esp32h4/include/hal/lp_aon_ll.h:78-86). On the H4 that macro is
//! LP_AON_STORE8, not the C6's STORE9 (esp_rom/esp32h4/include/esp32h4/rom/
//! rtc.h:66 `RTC_SLEEP_MODE_REG LP_AON_STORE8_REG`; STORE8 at LP_AON+0x20,
//! lp_aon_reg.h:113) — the discriminator used here. Deep sleep also forces
//! PD_CPU/PD_TOP/PD_MEM so the core never returns; light sleep resumes at the
//! next pc with no reset cause.
//! Wake causes live in `PMU_SLP_WAKEUP_STATUS0` (PMU+0x144, RO,
//! pmu_reg.h:2515,2519; `pmu_ll_hp_get_wakeup_cause`, pmu_ll.h:525-528),
//! enabled per-source in `PMU_SLP_WAKEUP_CNTL2` (PMU+0x12c WAKEUP_ENA,
//! pmu_reg.h:2415,2419; pmu_ll.h:480-483). Only the LP-timer source is wired:
//! `RTC_TIMER_TRIG_EN` is `PMU_LP_TIMER_WAKEUP_EN` bit 4
//! (esp_hw_support/include/esp_private/esp_pmu.h:76;
//! port/esp32h4/private_include/pmu_bit_defs.h:17; LP_TIMER TAR0_LO at
//! LP_TIMER+0x0 and TAR_EN0 bit 31, lp_timer_reg.h:17,40), so the latched
//! cause is `1 << 4`. Deep wake reboots with reset cause 5
//! (RESET_REASON_CORE_DEEP_SLEEP, soc/esp32h4/include/soc/reset_reasons.h:33).
//! Named limits: the other CNTL2 sources (EXT1/GPIO/UART/USB/beacon/LP-core,
//! pmu_bit_defs.h:13-24) are not modelled as HP sleep wakes; the PMU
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

    const PMU: u32 = 0x600B_2400;
    const LPT: u32 = 0x600B_5000;
    const LPAON: u32 = 0x600B_2800;
    fn asleep(b: &mut SocBus, deep: bool, target: u64) {
        // lp_timer_hal_set_alarm_target(0, target): TAR0_LO + TAR0_HI|EN.
        b.write32(LPT, target as u32).unwrap();
        b.write32(LPT + 4, (((target >> 32) & 0xffff) as u32) | (1 << 31)).unwrap();
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap(); // CNTL2.WAKEUP_ENA: LP_TIMER (pmu_reg.h:2415)
        if deep { b.write32(LPAON + 0x20, 1).unwrap(); } // STORE8 bit 0: inform_wakeup_type(true) (rtc.h:66, lp_aon_reg.h:113)
        b.write32(PMU + 0x124, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ (pmu_reg.h:2384,2388)
    }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        b.tick(1);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        b.tick(1 << 18); // many slow ticks: crosses TAR0=100, latching the alarm
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.lpsys.sw_reset && b.periph.lpsys.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE lp_timer (STATUS0 +0x144, pmu_reg.h:2515)");
        assert_ne!(b.read32(PMU + 0x160).unwrap() & (1 << 31), 0, "HP SOC_WAKEUP raw latches (INT_RAW +0x160, pmu_reg.h:2662)");
        assert_eq!(b.read32(PMU + 0x124).unwrap() & (1 << 31), 0, "SLEEP_REQ self-clears");
        assert_eq!(b.read32(PMU + 0x12c).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_reboots_with_cause_5() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        b.tick(1 << 18);
        assert!(b.periph.lpsys.sw_reset);
        assert_eq!(b.periph.lpsys.reset_cause, 5);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN);
        assert_eq!(b.read32(PMU + 0x124).unwrap() & (1 << 31), 0);
        // The cause survives the reboot it triggered: LP_CLKRST reports 5 and
        // STATUS0 is carried across (soc.rs reboot), as firmware reads it.
        assert_eq!(esp_soc::SocBus::reboot(&mut b, [0; 6]), 5);
        assert_eq!(b.sleep_mode, 0);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE survives deep reboot");
        assert_eq!(b.read32(0x600B_3010).unwrap() & 0x1f, 5, "LP_CLKRST_RESET_CAUSE (LP_CLKRST 0x600B3000 +0x10, lp_clkrst_reg.h)");
    }

    /// `pmu_sleep_finish` (esp32h4 pmu_sleep.c:415) spins until
    /// `efuse_ll_get_controller_state() == IDLE` (EFUSE_STATUS.STATE == 1)
    /// after every light sleep. The seeded H4 efuse read STATE=0, hanging
    /// the compiled `esp_light_sleep_start` there (sweep-C2 browser:
    /// MCAUSE 0x18 INT_WDT panic + LIGHT_ENTER stall). Mirror of the C6 pin.
    #[test]
    fn efuse_status_reports_controller_idle_for_pmu_sleep_finish() {
        // H4 STATUS is ram 0x1d4 (guest EFUSE+0x1d4 through this mount's
        // delta); CMD sits at ram 0x1d8 so the busy-once intercept must not
        // shadow STATUS.
        let e = crate::periph::efuse_h4([0; 6], 0, 1, 1, 0, 3);
        assert_eq!(e.read(0x1d4) & 0xf, 1, "EFUSE_STATUS.STATE == IDLE");
        assert_eq!(e.cmd_off, 0x1d8, "H4 CMD register offset (efuse_reg.h EFUSE_CMD_REG)");
    }

    /// Guest-sequence light sleep (IDF v5.5.4 sleep_modes.c esp_light_sleep_start
    /// -> esp32h4/pmu_sleep.c pmu_sleep_start): LP-timer alarm armed, wakeup
    /// enable written, SLEEP_REQ set, guest polls PMU INT_RAW SOC_WAKEUP
    /// (PMU+0x160 bit 31). The APB domain must freeze for the whole sleep
    /// (silicon gates HP clocks; esp_timer is re-adjusted after wake), so
    /// TG0's interrupt watchdog must not fire inside the masked poll —
    /// without the freeze the compiled sketch panics MCAUSE 0x18 in the
    /// poll loop before the 500 ms timer wake (sweep-C2 browser, native
    /// repro MEPC in pmu_sleep_start's INT_RAW loop).
    #[test]
    fn guest_sequence_light_sleep_wakes_poll_and_freezes_timg_wdt() {
        let mut b = SocBus::new(1024, [0; 6]);
        let timg0 = 0x6009_0000u32; // H4 TIMG0 block 0x90 (periph.rs device table)
        b.write32(timg0 + 0x4c, 2 << 16).unwrap(); // WDT prescaler 2
        b.write32(timg0 + 0x50, 5).unwrap(); // stage-0 hold 5 steps (10 APB ticks)
        b.write32(timg0 + 0x48, (1 << 31) | (1 << 29)).unwrap(); // WDT_EN, stage 0 interrupt
        b.write32(timg0 + 0x60, 1).unwrap(); // feed
        b.write32(timg0 + 0x70, 4).unwrap(); // INT_ENA watchdog bit 2 (H4: one timer per group)
        b.periph.lpsys.slow_ticks = 99;
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        let mut woke = false;
        for _ in 0..400 {
            b.tick(100_000);
            assert_eq!(b.read32(timg0 + 0x74).unwrap() & 4, 0, "TG0 INT_WDT fired during light sleep: the APB domain must freeze while asleep");
            assert!(!b.periph.lpsys.sw_reset, "no watchdog reset during light sleep");
            if b.sleep_mode == 0 { woke = true; break; }
        }
        assert!(woke, "LP timer woke light sleep within budget");
        assert_ne!(b.read32(PMU + 0x160).unwrap() & (1 << 31), 0, "SOC_WAKEUP raw latched for the guest poll");
        let mut fired = false;
        for _ in 0..10 {
            b.tick(1_000);
            if b.read32(timg0 + 0x74).unwrap() & 4 != 0 { fired = true; break; }
        }
        assert!(fired, "TG0 INT_WDT still fires after wake (not permanently disabled)");
    }

    #[test]
    fn an_awake_chip_has_no_sleep_wake_pending() {
        let mut b = SocBus::new(1024, [0; 6]);
        b.write32(LPT, 100).unwrap();
        b.write32(LPT + 4, 1 << 31).unwrap(); // TAR0_EN
        b.write32(PMU + 0x12c, LP_TIMER_WAKEUP_EN).unwrap();
        b.periph.lpsys.slow_ticks = 99;
        b.tick(1 << 18); // alarm latches awake, as the LP-timer interrupt path does
        assert_ne!(b.periph.lpsys.lp_timer_hp_raw & (1 << 31), 0, "alarm did latch");
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.lpsys.sw_reset);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), 0, "no wakeup cause while awake");
    }
}
