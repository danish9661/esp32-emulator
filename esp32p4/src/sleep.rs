//! ESP32-P4 light/deep sleep entry through the PMU, mirroring the H2 model
//! (`esp32h2/src/sleep.rs`) on the P4 register layout. HP sleep is the PMU state
//! machine. `pmu_sleep_start` (esp_hw_support/port/esp32p4/pmu_sleep.c:389-449)
//! latches the deep/light flag, writes the wakeup-enable word, clears the
//! wakeup/reject status and sets `PMU_SLP_WAKEUP_CNTL0.SLEEP_REQ`
//! (`pmu_ll_hp_set_sleep_enable`, hal/esp32p4/include/hal/pmu_ll.h:496-499;
//! CNTL0 at PMU+0x120, SLEEP_REQ bit 31 WT, register/hw_ver1/soc/pmu_reg.h:2341-2348),
// then polls `PMU_HP_INT_RAW.wakeup` (PMU+0x164 bit 31, pmu_reg.h:2629,2745).
// Entry here is synchronous at that write, as on the H2; the HP_SLEEP
//! power/clock/analog tables the firmware programmed beforehand are register
//! RAM and their analog sequencing is not simulated.
//! Deep vs light: `pmu_sleep_start` first calls
//! `lp_aon_hal_inform_wakeup_type(dslp)` (pmu_sleep.c:391), which sets/clears
//! LP_SYSTEM STORE8 bit 0 (`lp_sys_ll_inform_wakeup_type`,
//! hal/esp32p4/include/hal/lp_sys_ll.h:33-41; `RTC_SLEEP_MODE_REG` is
//! LP_SYSTEM_REG_LP_STORE8_REG, esp_rom/esp32p4/include/esp32p4/rom/rtc.h:79,
//! STORE8 at LP_SYS+0x4c, register/hw_ver1/soc/lp_system_reg.h:369) — the
//! discriminator used here. Deep sleep also forces the digital power domains
//! down (sleep_modes.c deep path) so the core never returns from this call;
//! light sleep resumes at the next pc with no reset cause.
//! Wake causes live in `PMU_SLP_WAKEUP_STATUS0` (PMU+0x144, RO,
//! pmu_reg.h:2484-2490; `pmu_ll_hp_get_wakeup_cause`, pmu_ll.h:557-560),
// enabled per-source in `PMU_SLP_WAKEUP_CNTL2` (PMU+0x128 WAKEUP_ENA,
// pmu_reg.h:2372-2379; pmu_ll.h:512-515). Only the LP-timer source is wired:
// `timer_wakeup_prepare` arms LP_TIMER target 0 (esp_hw_support/sleep_modes.c:
// 1812-1837, lp_timer_ll.h:25-38; TAR0_LO LP_TIMER+0x0 and TAR_EN0 bit 31,
// lp_timer_reg.h:17-43) and `RTC_TIMER_TRIG_EN` is
//! `PMU_LP_TIMER_WAKEUP_EN` bit 13 (esp_hw_support/include/esp_private/
//! esp_pmu.h:76; port/esp32p4/private_include/pmu_bit_defs.h:26), so the
//! latched cause is `1 << 13` and `esp_sleep_get_wakeup_cause` reports
//! ESP_SLEEP_WAKEUP_TIMER (sleep_modes.c `esp_sleep_get_wakeup_cause`).
//! Deep wake reboots with reset cause 5 (RESET_REASON_CORE_DEEP_SLEEP,
//! soc/esp32p4/include/soc/reset_reasons.h:32).
//! Named limits: the other CNTL2 sources (EXT1/GPIO/UART/USB/touch/LP-core,
//! pmu_bit_defs.h:10-35) are not modelled as HP sleep wakes; the PMU
//! sleep-reject path is not modelled (an alarm already latched at SLEEP_REQ
//! wakes at once instead of rejecting).
use crate::bus::SocBus;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

/// PMU_SLP_WAKEUP_CNTL2.WAKEUP_ENA bit 13 (PMU_LP_TIMER_WAKEUP_EN).
const LP_TIMER_WAKEUP_EN: u32 = 1 << 13;

impl SocBus {
    #[inline(never)]
    pub(crate) fn enter_sleep(&mut self) {
        // LP_SYSTEM STORE8 bit 0 (LpAon block 0 +0x4c): set iff deep, see module doc.
        self.sleep_mode = if self.periph.lp.ram[0].read(0x4c) & 1 != 0 { SLEEP_DEEP } else { SLEEP_LIGHT };
        self.timer_wake();
    }

    /// Called only on entry and from the tick while asleep: one branch while awake.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.periph.pmu.read(0x128) & LP_TIMER_WAKEUP_EN != 0 && self.periph.lp.lp_timer_hp_raw & (1 << 31) != 0 { self.wake(LP_TIMER_WAKEUP_EN); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        // PMU_SLP_WAKEUP_STATUS0 (+0x144) latches the cause; the HP
        // SOC_WAKEUP raw bit (INT_RAW +0x164 bit 31) is what firmware polls.
        self.periph.pmu.write(0x144, cause);
        self.periph.pmu.hp_int_raw |= 1 << 31;
        // SLEEP_REQ is write-only/self-clearing (CNTL0 bit 31 WT).
        let cntl0 = self.periph.pmu.read(0x120);
        self.periph.pmu.write(0x120, cntl0 & !(1 << 31));
        self.sleep_mode = 0;
        if deep {
            self.periph.lp.reset_cause = 5; // RESET_REASON_CORE_DEEP_SLEEP
            self.periph.lp.sw_reset = true;
        }
        self.irq_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    const PMU: u32 = 0x5011_5000;
    const LPT: u32 = 0x5011_2000;
    const LPSYS: u32 = 0x5011_0000;
    fn asleep(b: &mut SocBus, deep: bool, target: u64) {
        // lp_timer_hal_set_alarm_target(0, target): TAR0_LO + TAR0_HI|EN.
        b.write32(LPT, target as u32).unwrap();
        b.write32(LPT + 4, (((target >> 32) & 0xffff) as u32) | (1 << 31)).unwrap();
        b.write32(PMU + 0x128, LP_TIMER_WAKEUP_EN).unwrap(); // WAKEUP_ENA: LP_TIMER
        if deep { b.write32(LPSYS + 0x4c, 1).unwrap(); } // STORE8 bit 0: inform_wakeup_type(true)
        b.write32(PMU + 0x120, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ
    }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = SocBus::new(1024, [0; 6], (1, 0));
        b.periph.lp.slow_ticks = 99;
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        b.tick(1);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "not before the alarm");
        assert!(b.periph.timg.iter().all(|g| g.frozen), "TIMG clock-gated by the PMU sleep FSM while asleep (bus tick)");
        b.tick(4096); // > one 2647-cycle slow tick: crosses TAR0=100, latching the alarm
        assert_eq!(b.sleep_mode, 0);
        b.tick(1);
        assert!(b.periph.timg.iter().all(|g| !g.frozen), "TIMG clock restored on wake");
        assert!(!b.periph.lp.sw_reset && b.periph.lp.reset_cause == 1, "resume keeps the old cause");
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE lp_timer");
        assert_ne!(b.read32(PMU + 0x164).unwrap() & (1 << 31), 0, "HP SOC_WAKEUP raw latches");
        assert_eq!(b.read32(PMU + 0x120).unwrap() & (1 << 31), 0, "SLEEP_REQ self-clears");
        assert_eq!(b.read32(PMU + 0x128).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_reboots_with_cause_5() {
        let mut b = SocBus::new(1024, [0; 6], (1, 0));
        b.periph.lp.slow_ticks = 99;
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        b.tick(4096);
        assert!(b.periph.lp.sw_reset);
        assert_eq!(b.periph.lp.reset_cause, 5);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN);
        assert_eq!(b.read32(PMU + 0x120).unwrap() & (1 << 31), 0);
        // The cause survives the reboot it triggered: LP_CLKRST reports 5 and
        // STATUS0 is carried across (soc.rs reboot), as firmware reads it.
        assert_eq!(esp_soc::SocBus::reboot(&mut b, [0; 6]), 5);
        assert_eq!(b.sleep_mode, 0);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), LP_TIMER_WAKEUP_EN, "WAKEUP_CAUSE survives deep reboot");
        assert_eq!((b.read32(0x5011_1000 + 0x10).unwrap() >> 7) & 0x3f, 5, "LP_CLKRST_RESET_CAUSE (+0x10)");
    }

    #[test]
    fn an_awake_chip_has_no_sleep_wake_pending() {
        let mut b = SocBus::new(1024, [0; 6], (1, 0));
        b.write32(LPT, 100).unwrap();
        b.write32(LPT + 4, 1 << 31).unwrap(); // TAR0_EN
        b.write32(PMU + 0x128, LP_TIMER_WAKEUP_EN).unwrap();
        b.periph.lp.slow_ticks = 99;
        b.tick(4096); // alarm latches awake, as the LP-timer interrupt path does
        assert_ne!(b.periph.lp.lp_timer_hp_raw & (1 << 31), 0, "alarm did latch");
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.periph.lp.sw_reset);
        assert_eq!(b.read32(PMU + 0x144).unwrap(), 0, "no wakeup cause while awake");
    }
}
