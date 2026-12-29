//! ESP32-S31 light/deep sleep entry through the PMU, mirroring C6/C5
//! (`esp32c6/src/sleep.rs`, `esp32c5/src/sleep.rs`) semantics on the S31
//! register layout. ESP-IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643:
//! `pmu_sleep_start` (esp_hw_support/port/esp32s31/pmu_sleep.c:352) latches
//! the deep/light flag via `lp_aon_hal_inform_wakeup_type(dslp)` (pmu_sleep.c:364),
//! writes the wakeup-enable word (`pmu_ll_hp_set_wakeup_enable`,
//! hal/esp32s31/include/hal/pmu_ll.h:552; PMU_SLP_WAKEUP_CNTL2 at PMU+0x158,
//! soc/esp32s31/register/soc/pmu_reg.h:2951,2955), clears wakeup/reject
//! status, then sets `PMU_SLP_WAKEUP_CNTL0.SLEEP_REQ` (`pmu_ll_hp_set_sleep_enable`,
//! pmu_ll.h:536; CNTL0 at PMU+0x150, SLEEP_REQ bit 31 WT, pmu_reg.h:2920,2931)
//! and polls `PMU_INT_RAW.SOC_WAKEUP` (`pmu_ll_hp_is_sleep_wakeup`, pmu_ll.h:592;
//! PMU+0x18c bit 31, pmu_reg.h:3142,3174). Entry here is synchronous at that
//! write, as on C5/C6; the HP_SLEEP/LP_SLEEP power/clock tables programmed
//! beforehand are register storage and their analog sequencing is not simulated.
//! The LP domain (LP RAM, RTC timer) is carried across the deep-wake reboot
//! (`soc.rs` reboot, as on C6): the 2nd-stage bootloader skips reloading RTC
//! segments on a CORE_DEEP_SLEEP wake (esp_image_format.c `should_load`), so
//! RTC_NOINIT_ATTR staging words survive deep sleep end to end.
//! Deep vs light: `inform_wakeup_type` sets bit 0 of `RTC_SLEEP_MODE_REG`,
//! which on the S31 is LP_SYSTEM_STORE8 (esp_rom/esp32s31/include/esp32s31/
//! rom/rtc.h:74; STORE8 at LP_SYS+0x4c, lp_system_reg.h:312) — the
//! discriminator used here (bit 0: 0 = light, 1 = deep, rtc.h:63-74). Deep
//! wake reboots with reset cause 5 (RESET_REASON_CORE_DEEP_SLEEP,
//! soc/esp32s31/include/soc/reset_reasons.h:32); light resumes in place.
//! Wake causes live in `PMU_SLP_WAKEUP_STATUS0` (PMU+0x170 RO,
//! pmu_reg.h:3051,3055; `pmu_ll_hp_get_wakeup_cause`, pmu_ll.h:632). Only the
//! RTC-timer source is wired: `RTC_TIMER_TRIG_EN` is
//! `PMU_RTC_TIMER_WAKEUP_EN` bit 13 (esp_hw_support/include/esp_private/
//! esp_pmu.h:71; port/esp32s31/private_include/pmu_bit_defs.h:26), so the
//! latched cause is `1 << 13` (not C5/C6's `1 << 4`). The alarm itself is
//! RTC_TIMER target 0 (TAR0_LO at RTC_TIMER+0x0, TAR_EN0 bit 31 WT,
//! register/soc/rtc_timer_reg.h:16,36-39), latched into INT_RAW bit 31
//! (rtc_timer_reg.h:185,207-210) by `RtcTimer::advance`.
//! Named limits: the other CNTL2 sources (LP-core/GPIO/UART/USB/EXT1/touch/
//! BOD/beacon, pmu_bit_defs.h:13-34) are not modelled as HP sleep wakes; the
//! PMU sleep-reject path (CNTL1/CNTL4/STATUS1 storage only) is not modelled
//! (an alarm already latched at SLEEP_REQ wakes at once instead of rejecting).
//! LP core: a second RV32IMAC hart in LP RAM (SOC_LP_RAM_LOW 0x2e000000,
//! soc/esp32s31/include/soc/soc.h:163), pumped from the tick as on C5. The
//! S31 has no fixed LP reset vector: HP writes it to
//! `LP_SYSTEM_LP_CORE_BOOT_ADDR` (LP_SYS+0x18, lp_system_reg.h:142; header
//! reset 771751936 = 0x2e00_0080, :143; SOC_LP_CORE_CONFIGURABLE_BOOT_ADDR,
//! soc_caps.h:606) before triggering. Wake sources are PMU_LP_CPU_PWR2
//! .wakeup_en (PMU+0x1b4, pmu_reg.h:3738,3742): HP_CPU bit 1
//! (hal/esp32s31/include/hal/lp_core_ll.h LP_CORE_LL_WAKEUP_SOURCE_HP_CPU)
//! with the HP_SW_TRIGGER raw latch (PMU+0x19c bit 31, pmu_reg.h:3302,3383)
//! set by HP_LP_CPU_COMM.HP_TRIGGER_LP (PMU+0x1b8 bit 31, pmu_reg.h:3750,3761),
//! and LP_TIMER_1 bit 18 (lp_core_ll.h normal wakeup timer; timer 0 is the
//! deep-sleep timer) with RTC_TIMER LP_INT_RAW bit 31 (rtc_timer_reg.h:317,342).
//! LP sleep requests are LP_CPU_PWR1.SLEEP_REQ (PMU+0x1b0 bit 31 WT,
//! pmu_reg.h:3726,3730) gated by LP_CPU_PWR0 SLP_STALL_EN/SLP_RESET_EN
//! (PMU+0x1ac bits 29/30, pmu_reg.h:3658). The S31 LP core is not
//! single-vector (no SOC_LP_CORE_SINGLE_INTERRUPT_VECTOR in soc_caps.h):
//! the pump presents per-cause vectors from IDF v6.1
//! lp_core/port/esp32s31/vector_table.S — PMU SW trigger cause 3, PMU generic
//! cause 25, RTC_TIMER LP alarm cause 27 — each gated by its mie bit (the
//! guest mask 0x3FFF0888, lp_core_interrupt.c:24,31, has bit 30 clear).
//! Named limits: LP UART/IO/ETM wakeup sources have no modelled source yet;
//! the LP clock rate is the C5 pump's 16 MHz (the LP clock-select registers
//! are storage here, so the divider is a stated modelling choice).
use crate::bus::S31Bus;

pub(crate) const SLEEP_LIGHT: u8 = 1;
pub(crate) const SLEEP_DEEP: u8 = 2;

/// PMU_SLP_WAKEUP_CNTL2.WAKEUP_ENA bit 13 (PMU_RTC_TIMER_WAKEUP_EN).
const RTC_TIMER_WAKEUP_EN: u32 = 1 << 13;

impl S31Bus {
    #[inline(never)]
    pub(crate) fn enter_sleep(&mut self) {
        // LP_SYSTEM_STORE8 bit 0 (lp_store[8], LP_SYS+0x4c): set iff deep, see module doc.
        self.sleep_mode = if self.lp_store[8] & 1 != 0 { SLEEP_DEEP } else { SLEEP_LIGHT };
        self.timer_wake();
    }

    /// Called only on entry and from the tick while asleep: one branch while awake.
    pub(crate) fn timer_wake(&mut self) {
        if self.sleep_mode != 0 && self.power.policy.wakeup_enable() & RTC_TIMER_WAKEUP_EN != 0 && self.rtc_timer.hp_raw() & (1 << 31) != 0 { self.wake(RTC_TIMER_WAKEUP_EN); }
    }

    fn wake(&mut self, cause: u32) {
        let deep = self.sleep_mode == SLEEP_DEEP;
        // PMU_SLP_WAKEUP_STATUS0 (+0x170) latches the cause; the SOC_WAKEUP raw
        // bit (INT_RAW +0x18c bit 31) is what firmware polls.
        self.power.policy.set_wakeup_cause(cause);
        self.power.policy.latch_hp_soc_wakeup();
        // SLEEP_REQ is WT/self-clearing (CNTL0 bit 31), so it already reads 0.
        self.sleep_mode = 0;
        if deep {
            // Consumed by `SocBus::poll_chip_reset` (soc.rs): reset cause 5 + sw_reset.
            self.deep_wake = true;
        }
    }
}

/// The LP core's clock as pumped here (see module doc): one LP instruction
/// per `CPU_HZ / LP_HZ` HP cycles, as the C5 pump.
const LP_HZ: u64 = 16_000_000;
/// LP_SYSTEM_LP_CORE_BOOT_ADDR (LP_SYS+0x18); plain storage until the pump reads it.
const LP_BOOT_ADDR_REG: u32 = 0x2070_0018;

impl S31Bus {
    fn lp_boot_addr(&self) -> u32 {
        self.unmodelled.get(&LP_BOOT_ADDR_REG).copied().unwrap_or(crate::bus::LP_BASE + 0x80)
    }

    /// A fresh LP hart at its boot address: the same RV32IMAC core as the
    /// C5 LP hart, hartid 1 (no S31 header names a different LP hart id).
    fn new_lp_cpu(boot: u32) -> riscv_rv32::Cpu {
        let mut c = riscv_rv32::Cpu::new_rv32imac();
        c.hartid = 1;
        c.vec_always = true;
        c.pc = boot;
        c
    }

    /// LP start/wake transitions, evaluated at pump boundaries. An HP trigger
    /// (COMM latch, wakeup_en bit 1) or an LP-timer-1 alarm (LP raw bit 31,
    /// wakeup_en bit 18) powers the core up from held, or wakes it from
    /// sleep — restarting at the boot address when slp_reset_en was set at
    /// sleep entry, resuming in place otherwise.
    fn lp_wake_check(&mut self) {
        let boot = self.lp_boot_addr();
        let en = self.power.policy.lp_wakeup_en();
        let hp_wake = en & (1 << 1) != 0 && self.power.policy.lp_int_raw() & (1 << 31) != 0;
        let tim_wake = en & (1 << 18) != 0 && self.rtc_timer.lp_raw() & (1 << 31) != 0;
        let fire = |p: &mut crate::pmu_policy::PmuPolicy| {
            p.latch_lp_cpu_wakeup();
            p.set_lp_wakeup_cause((hp_wake as u32) << 1 | (tim_wake as u32) << 18);
        };
        if let Some(cpu) = &mut self.lp_cpu {
            if self.lp_asleep && (hp_wake || tim_wake) {
                self.lp_asleep = false;
                fire(&mut self.power.policy);
                if self.lp_sleep_reset {
                    riscv_rv32::Cpu::reset(cpu);
                    cpu.pc = boot;
                }
            }
        } else if hp_wake || tim_wake {
            self.lp_cpu = Some(Self::new_lp_cpu(boot));
            self.lp_asleep = false;
            fire(&mut self.power.policy);
        }
        self.power.policy.lp_stall = self.lp_asleep;
        self.power.policy.lp_waiti = self.lp_cpu.as_ref().is_some_and(|c| c.waiting);
    }

    /// Run the LP core for this tick's share of its clock, with the fractional
    /// remainder carried across ticks. The hart is taken out of the bus for the
    /// pump (its accesses re-enter through `Bus`) and put back before returning;
    /// a `sleep_req` the LP core writes mid-pump stops the pump at the next
    /// chunk boundary. Nothing runs while the LP core is held or asleep, so an
    /// unused LP core costs one `Option` test per tick.
    pub(crate) fn pump_lp(&mut self, hp_cycles: u64) {
        use emu_core::Core as _;
        self.lp_wake_check();
        if self.lp_cpu.is_none() || self.lp_asleep { return; }
        self.lp_acc += hp_cycles;
        let div = (crate::periph::CPU_HZ / LP_HZ).max(1);
        let steps = self.lp_acc / div;
        self.lp_acc %= div;
        let mut left = steps.min(u32::MAX as u64) as u32;
        let mut cpu = self.lp_cpu.take().unwrap();
        while left > 0 {
            // Per-cause presentation, as on the P4 (the S31 is not single-vector:
            // no SOC_LP_CORE_SINGLE_INTERRUPT_VECTOR in soc_caps.h, and the guest
            // mie mask 0x3FFF0888 has bit 30 clear). Causes are the vector-table
            // indices of IDF v6.1 lp_core/port/esp32s31/vector_table.S: PMU SW
            // trigger (LP_INT bit 31) entry 3, PMU generic entry 25, RTC_TIMER
            // LP alarm (LP_INT_ST bit 31) entry 27 — each gated by its mie bit,
            // which is also what lets WFI wake on a pending source. Sources with
            // no model here (LP UART, SPI, I2C, IO, ...) never present.
            let pmu_st = self.power.policy.lp_int_raw() & self.power.policy.lp_int_ena();
            let src = if pmu_st & (1 << 31) != 0 && cpu.mie & (1 << 3) != 0 { Some(3) }
                else if pmu_st & !(1 << 31) != 0 && cpu.mie & (1 << 25) != 0 { Some(25) }
                else if self.rtc_timer.lp_st() & (1 << 31) != 0 && cpu.mie & (1 << 27) != 0 { Some(27) }
                else { None };
            cpu.set_irq(src);
            if cpu.waiting && cpu.irq.is_none() {
                // WFI with nothing pending: the LP clock runs on (mcycle keeps
                // counting) but no instruction retires.
                cpu.advance_cycles(left);
                break;
            }
            let pending = pmu_st != 0 || self.rtc_timer.lp_st() & (1 << 31) != 0;
            let before = cpu.insn_count;
            let slice = if pending && cpu.irq.is_none() { 1 } else { left };
            let (used, _trap) = cpu.run(self, slice);
            self.lp_steps += cpu.insn_count - before;
            left -= used.min(left);
            if used == 0 { break; }
            if self.power.policy.lp_sleep_req {
                self.power.policy.lp_sleep_req = false;
                if self.power.policy.slp_stall_en() {
                    self.lp_asleep = true;
                    self.lp_sleep_reset = self.power.policy.slp_reset_en();
                    break;
                }
            }
        }
        self.power.policy.lp_waiti = cpu.waiting;
        self.power.policy.lp_stall = self.lp_asleep;
        self.lp_cpu = Some(cpu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Bus as _;

    const PMU: u32 = 0x2070_4000;
    const RTCT: u32 = 0x2080_0000;
    const LPAON: u32 = 0x2070_0000;
    fn asleep(b: &mut S31Bus, deep: bool, target: u64) {
        // lp_timer_hal_set_alarm_target(0, target): TAR0_LO + TAR0_HI|EN.
        b.write32(RTCT, target as u32).unwrap();
        b.write32(RTCT + 4, (((target >> 32) & 0xffff) as u32) | (1 << 31)).unwrap();
        b.write32(PMU + 0x158, RTC_TIMER_WAKEUP_EN).unwrap(); // CNTL2.WAKEUP_ENA: RTC_TIMER
        if deep { b.write32(LPAON + 0x4c, 1).unwrap(); } // STORE8 bit 0: inform_wakeup_type(true)
        b.write32(PMU + 0x150, 1 << 31).unwrap(); // CNTL0.SLEEP_REQ
    }
    /// The SoC tick's two sleep steps (soc.rs): slow-clock advance, then the wake check.
    fn tick(b: &mut S31Bus) {
        b.rtc_timer.advance(200);
        if b.sleep_mode != 0 { b.timer_wake(); }
    }

    #[test]
    fn light_sleep_timer_wake_resumes_without_reset() {
        let mut b = S31Bus::new();
        asleep(&mut b, false, 100);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        tick(&mut b);
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.deep_wake, "light wake keeps running, no reboot");
        assert_eq!(b.read32(PMU + 0x170).unwrap(), RTC_TIMER_WAKEUP_EN, "WAKEUP_CAUSE rtc_timer (STATUS0 +0x170)");
        assert_ne!(b.read32(PMU + 0x18c).unwrap() & (1 << 31), 0, "SOC_WAKEUP raw latches (INT_RAW +0x18c)");
        assert_eq!(b.read32(PMU + 0x150).unwrap() & (1 << 31), 0, "SLEEP_REQ self-clears");
        assert_eq!(b.read32(PMU + 0x158).unwrap(), RTC_TIMER_WAKEUP_EN, "WAKEUP_ENA kept");
    }

    #[test]
    fn deep_sleep_timer_wake_requests_cause_5_reboot() {
        let mut b = S31Bus::new();
        asleep(&mut b, true, 100);
        assert_eq!(b.sleep_mode, SLEEP_DEEP);
        tick(&mut b);
        assert!(b.deep_wake);
        assert_eq!(b.sleep_mode, 0);
        assert_eq!(b.read32(PMU + 0x170).unwrap(), RTC_TIMER_WAKEUP_EN);
        assert_eq!(b.read32(PMU + 0x150).unwrap() & (1 << 31), 0);
    }

    #[test]
    fn an_awake_chip_has_no_sleep_wake_pending() {
        let mut b = S31Bus::new();
        b.write32(RTCT, 100).unwrap();
        b.write32(RTCT + 4, 1 << 31).unwrap(); // TAR0_EN
        b.write32(PMU + 0x158, RTC_TIMER_WAKEUP_EN).unwrap();
        tick(&mut b); // alarm latches awake, as the RTC-timer interrupt path does
        assert_ne!(b.rtc_timer.hp_raw() & (1 << 31), 0, "alarm did latch");
        assert_eq!(b.sleep_mode, 0);
        assert!(!b.deep_wake);
        assert_eq!(b.read32(PMU + 0x170).unwrap(), 0, "no wakeup cause while awake");
    }

    /// `pmu_sleep_finish` (pmu_sleep.c:396) returns only once
    /// `efuse_ll_get_controller_state() == EFUSE_CONTROLLER_STATE_IDLE` (1).
    /// EFUSE_STATUS (+0x1d4) STATE[3:0] defaults to the reset value 0 in the
    /// header table, but the controller idles at 1 after its power-on shadow
    /// load (efuse_reg.h EFUSE_STATE prose), so the blank default must read
    /// idle or a woken guest spins there until the MWDT resets the chip
    /// (s31-sleep fixture: rst:0x7 HP_SYS_HP_WDT0_RESET, no SLEEP_LIGHT_WAKE).
    #[test]
    fn efuse_status_reports_controller_idle_for_pmu_sleep_finish() {
        let mut b = S31Bus::new();
        assert_eq!(b.read32(0x2071_51d4).unwrap() & 0xf, 1, "EFUSE_STATUS.STATE == IDLE (EFUSE base 0x20715000 +0x1d4)");
    }

    #[test]
    fn sleep_entry_without_timer_wakeup_enable_stays_asleep() {
        let mut b = S31Bus::new();
        b.write32(RTCT, 100).unwrap();
        b.write32(RTCT + 4, 1 << 31).unwrap();
        b.write32(PMU + 0x150, 1 << 31).unwrap(); // CNTL2 has no RTC_TIMER bit
        assert_eq!(b.sleep_mode, SLEEP_LIGHT);
        tick(&mut b);
        assert_eq!(b.sleep_mode, SLEEP_LIGHT, "alarm latched but source not enabled");
        assert_eq!(b.read32(PMU + 0x170).unwrap(), 0);
    }
}
