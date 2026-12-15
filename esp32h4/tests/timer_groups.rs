//! ESP32-H4 timer groups: one timer per group (`SOC_TIMER_GROUP_TIMERS_PER_GROUP (1U)`,
//! IDF v5.5.4 soc/esp32h4/include/soc/soc_caps.h:509). T1 registers (the +0x24..0x47 window
//! `timer_group_reg.h` never defines for T1 on this chip) are dead, T0 alarm and the WDT
//! (INT bit 2, `TIMG_WDT_INT_ENA` BIT(2) timer_group_reg.h:483-489) still work, and the
//! shared model's default (two timers) is unchanged for the other chips.
use esp32h4::periph::Peripherals;
use esp_periph::{Device, TimerGroup};

const TIMG0: u32 = 0x6009_0000;
const TIMG1: u32 = 0x6009_1000;

#[test]
fn h4_timer_groups_have_one_timer_and_t1_registers_are_dead() {
    let mut p = Peripherals::new([0; 6]);
    for g in &p.timg { assert_eq!(g.timers_per_group, 1); }
    for base in [TIMG0, TIMG1] {
        // Writing the whole T1 window (CONFIG..LOAD, +0x24..0x44) stores nothing.
        for off in (0x24..0x48).step_by(4) { p.write32(base + off, 0xffff_ffff); }
        for off in (0x24..0x48).step_by(4) { assert_eq!(p.read32(base + off), 0, "T1 +{off:#x} must read 0"); }
        // T0 config reset value is live (0x6000_2000, the shared model's header default).
        assert_eq!(p.read32(base), 0x6000_2000, "T0CONFIG at {base:#x}"); // header default: DIVIDER 1<<13 | AUTORELOAD<<29 | INCREASE<<30 (timer_group_reg.h)
    }
}

#[test]
fn h4_t0_alarm_fires_on_int_bit0_and_wdt_on_int_bit2() {
    let mut p = Peripherals::new([0; 6]);
    let g = &mut p.timg[0];
    // T0 alarm: enable, count up, divider field 2, alarm_en; alarm at 5.
    g.write(0x10, 5);
    g.write(0x00, (1 << 31) | (1 << 30) | (2 << 13) | (1 << 10));
    g.tick(10);
    assert_eq!(g.read(0x74) & 1, 1, "T0 alarm sets INT_RAW bit 0");
    assert_eq!(g.read(0x74) & 2, 0, "dead T1 sets no INT_RAW bit 1");
    g.write(0x70, 1);
    assert_eq!(Device::irq_sources(g), 1, "device source 0 (TG0_T0)");
    g.write(0x7c, 1);
    // WDT stage 0 = interrupt after 2 prescaled ticks (prescaler 1).
    g.write(0x4c, 1 << 16);
    g.write(0x50, 2);
    g.write(0x48, (1 << 31) | (1 << 29));
    g.write(0x60, 1);
    g.tick(2);
    assert_eq!(g.read(0x74), 4, "WDT sets INT_RAW bit 2 on the H4");
    assert_eq!(Device::irq_sources(g), 0, "masked until enabled");
    g.write(0x70, 4);
    assert_eq!(Device::irq_sources(g), 4, "device index 2 maps to TG0_WDT via NO_SOURCE slot");
    // INT_ST follows ENA; clearing bit 2 leaves bit 0 alone.
    assert_eq!(g.read(0x78), 4);
    g.write(0x7c, 4);
    assert_eq!(g.read(0x74), 0);
}

#[test]
fn shared_timer_group_default_keeps_two_timers_for_other_chips() {
    // Default-preserving: `new()`/`with_wdt_int_bit` still model T0+T1 (S3/C3/C6/P4/classic).
    let mut g = TimerGroup::new();
    assert_eq!(g.timers_per_group, 2);
    g.write(0x24, (1 << 31) | (1 << 30) | (2 << 13) | (1 << 10));
    g.write(0x34, 5);
    g.tick(10);
    assert_eq!(g.read(0x74), 2, "T1 alarm still fires in the default two-timer model");
    let mut g = TimerGroup::with_wdt_int_bit(1);
    assert_eq!(g.timers_per_group, 2);
    g.write(0x24, 0x1234_5678);
    assert_eq!(g.read(0x24) & 0xffff_fffe, 0x1234_5678 & 0xffff_fffe);
}
