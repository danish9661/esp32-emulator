//! C3 light/deep sleep entry mounted on the shared Machine (bus-level timing and causes
//! are pinned in `esp32c3::sleep`'s unit tests): light entry at STATE0.SLEEP_EN resumes
//! execution at the next pc with no reset cause; deep entry wakes into the reset path
//! (cause 5, `Stop::SwReset` on the next run). RTC literals cite IDF v5.5.4
//! soc/esp32c3/register/soc/rtc_cntl_reg.h (SLP_TIMER0/1 :158/:166, STATE0 :222),
//! DIG_PWC at 0x88 (:1327), SLP_WAKEUP_CAUSE at 0xf8 (:2171).
use emu_core::Bus as _;

const RTC: u32 = 0x6000_8000;
const ENTRY: u32 = esp32c3::bus::IRAM_LOW;

fn enter(bus: &mut esp32c3::bus::SocBus, deep: bool, target: u64) {
    bus.write32(RTC + 0x04, target as u32).unwrap(); // SLP_TIMER0
    bus.write32(RTC + 0x08, (target >> 32) as u32).unwrap(); // SLP_TIMER1 (alarm-en clear)
    bus.write32(RTC + 0x3c, 1 << (15 + 3)).unwrap(); // WAKEUP_ENA RTC_TIMER_TRIG_EN
    bus.write32(RTC + 0x88, u32::from(deep) << 31).unwrap(); // DIG_PWC.DG_WRAP_PD_EN
    bus.write32(RTC + 0x18, 1 << 31).unwrap(); // STATE0.SLEEP_EN
}

fn at_alarm(bus: &mut esp32c3::bus::SocBus, ticks: u64) {
    bus.periph.rtc.slow_ticks = ticks;
    bus.tick(1);
}

#[test]
fn light_sleep_timer_wake_resumes_at_the_next_pc() {
    let mut m = esp32c3::machine([0; 6], 1024);
    // addi s0,s0,1; jal zero,-4: a deterministic counter that never traps by itself.
    m.bus.load_bytes(ENTRY, &[0x13, 0x04, 0x14, 0x00, 0x6f, 0xf0, 0xdf, 0xff]).unwrap();
    m.cores[0].pc = ENTRY;
    enter(&mut m.bus, false, 100);
    at_alarm(&mut m.bus, 100);
    assert_eq!(m.bus.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer");
    assert!(!m.bus.periph.rtc.sw_reset && m.bus.periph.rtc.reset_cause == 1);
    m.max_cycles = 4096;
    let stop = m.run(4096);
    assert!(!matches!(stop, esp32c3::Stop::SwReset), "light wake is not a reset");
    assert!(m.cores[0].pc == ENTRY || m.cores[0].pc == ENTRY + 4, "resumed inside the loop at {:#x}", m.cores[0].pc);
    assert!(m.cores[0].x[8] > 0, "execution resumed after the wake");
}

#[test]
fn deep_sleep_timer_wake_reboots_with_cause_5() {
    let mut m = esp32c3::machine([0; 6], 1024);
    m.bus.load_bytes(ENTRY, &[0x13, 0x04, 0x14, 0x00, 0x6f, 0xf0, 0xdf, 0xff]).unwrap();
    m.cores[0].pc = ENTRY;
    enter(&mut m.bus, true, 100);
    at_alarm(&mut m.bus, 100);
    assert!(m.bus.periph.rtc.sw_reset);
    assert_eq!(m.bus.periph.rtc.reset_cause, 5);
    assert_eq!(m.bus.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE timer");
    assert_eq!(m.bus.read32(RTC + 0x18).unwrap() & (1 << 31), 0, "SLEEP_EN clears");
    assert_eq!(m.reboot(), 5, "the reset path reports DEEPSLEEP_RESET");
    assert!(!m.bus.periph.rtc.sw_reset, "reboot consumed the pending reset");
}

#[test]
fn deep_wakeup_cause_survives_reboot_in_rtc_ram() {
    let mut m = esp32c3::machine([0; 6], 1024);
    m.bus.load_bytes(ENTRY, &[0x13, 0x04, 0x14, 0x00, 0x6f, 0xf0, 0xdf, 0xff]).unwrap();
    m.cores[0].pc = ENTRY;
    enter(&mut m.bus, true, 100);
    at_alarm(&mut m.bus, 100);
    assert_eq!(m.bus.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "timer wake cause latched");
    assert_eq!(m.reboot(), 5);
    assert_eq!(m.bus.read32(RTC + 0xf8).unwrap() & 0x1ffff, 1 << 3, "WAKEUP_CAUSE preserved across reboot");
}
