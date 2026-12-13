//! ESP32-C5 light/deep sleep entry through the PMU, mirroring classic/S3/C3/C6
//! (`esp32s3/src/sleep.rs`, `esp32c6/src/sleep.rs`) semantics on the C5 register
//! layout. The C5 has no RTC_CNTL sleep block: HP sleep is the PMU state
//! machine. `pmu_sleep_start` (esp_hw_support/port/esp32c5/pmu_sleep.c:376-395)
//! latches the deep/light flag, writes the wakeup-enable word, clears the
//! wakeup/reject status and sets `PMU_SLP_WAKEUP_CNTL0.SLEEP_REQ`
//! (`pmu_ll_hp_set_sleep_enable`, hal/esp32c5/include/hal/pmu_ll.h:464-467;
//! CNTL0 at PMU+0x124, SLEEP_REQ bit 31 WT, soc/esp32c5/register/soc/
//! pmu_reg.h:2384,2388 — the C5 offsets are 4 bytes above the C6's 0x120/0x128/
//! 0x140/0x15c, pmu_reg.h:2384,2415,2515,2662), then polls
//! `PMU_HP_EXT.INT_RAW.wakeup` (`pmu_ll_hp_is_sleep_wakeup`, pmu_ll.h:500-503;
//! PMU+0x160 PMU_SOC_WAKEUP_INT_RAW bit 31, pmu_reg.h:2662,2694). Entry here is
//! synchronous at that write, as on S3/C6; the HP_SLEEP power/clock tables the
//! firmware programmed beforehand (PMU+0x68.., pmu_reg.h:868+) are register
//! RAM and their analog sequencing is not simulated.
//! Deep vs light: `pmu_sleep_start` first calls
//! `lp_aon_hal_inform_wakeup_type(dslp)` (pmu_sleep.c:380), which sets/clears
//! bit 0 of `RTC_SLEEP_MODE_REG` (`lp_aon_ll_inform_wakeup_type`,
//! hal/esp32c5/include/hal/lp_aon_ll.h:78-86). On the C5 that macro is
//! LP_AON_STORE8, not the C6's STORE9 (esp_rom/esp32c5/include/esp32c5/rom/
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
//! port/esp32c5/private_include/pmu_bit_defs.h:17; LP_TIMER TAR0_LO at
//! LP_TIMER+0x0 and TAR_EN0 bit 31, lp_timer_reg.h:17,40), so the latched
//! cause is `1 << 4`. Deep wake reboots with reset cause 5
//! (RESET_REASON_CORE_DEEP_SLEEP, soc/esp32c5/include/soc/reset_reasons.h:33).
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

    const PMU: u32 = 0x600B_0000;
    const LPT: u32 = 0x600B_0C00;
    const LPAON: u32 = 0x600B_1000;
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
        assert_eq!(b.read32(PMU + 0x410).unwrap() & 0x1f, 5, "LP_CLKRST_RESET_CAUSE (+0x10, lp_clkrst_reg.h:218)");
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
