//! The LP core: a second RV32 hart in LP RAM, pumped from the bus tick at 16 MHz.
//!
//! The programs below are hand-encoded and run through a real `Machine`: the HP
//! side is a `jal .` spin (so device time flows), and the LP side runs the
//! register sequences IDF's helpers emit — PMU LP_CPU_PWR2 wakeup sources and
//! HP_LP_CPU_COMM trigger (IDF v6.1 fff9895 components/hal/esp32s31/include/hal/
//! lp_core_ll.h; soc/esp32s31/register/soc/pmu_reg.h), RTC_TIMER alarms
//! (rtc_timer_reg.h), LP_SYSTEM_LP_CORE_BOOT_ADDR (lp_system_reg.h:142).

use emu_core::Bus as _;
use esp32s31::bus::{LP_BASE, SRAM_BASE};
use esp32s31::SocBus;

// PMU at 0x20704000: LP_CPU_PWR0 +0x1ac, LP_CPU_PWR1 +0x1b0, LP_CPU_PWR2
// +0x1b4, HP_LP_CPU_COMM +0x1b8, LP_INT_RAW +0x19c (pmu_reg.h:3658,3726,3738,3750,3302).
const PMU_PWR0: u32 = 0x2070_41AC;
const PMU_PWR1: u32 = 0x2070_41B0;
const PMU_PWR2: u32 = 0x2070_41B4;
const PMU_COMM: u32 = 0x2070_41B8;
// RTC_TIMER at 0x20800000: TAR1_LO +0x08, TAR1_HI|EN1 +0x0c, UPDATE +0x10,
// BUF0_LO +0x14, LP_INT_CLR +0x44 (rtc_timer_reg.h:47,60-70,78,125,416).
const RTCT_TAR1_LO: u32 = 0x2080_0008;
const RTCT_TAR1_HI: u32 = 0x2080_000C;
const RTCT_UPDATE: u32 = 0x2080_0010;
const RTCT_BUF0_LO: u32 = 0x2080_0014;
const RTCT_LP_INT_CLR: u32 = 0x2080_0044;
// LP_SYSTEM_LP_CORE_BOOT_ADDR at LP_SYS+0x18 (lp_system_reg.h:142).
const LP_BOOT_ADDR_REG: u32 = 0x2070_0018;

const T0: u32 = 5;
const T1: u32 = 6;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn lw(rd: u32, rs1: u32, off: i32) -> u32 { (((off as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03 }
fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn jal(off: i32) -> u32 {
    let o = off as u32;
    (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) | (((o >> 12) & 0xFF) << 12) | 0x6F
}

/// `li rd, v` (lui+addi with the usual sign-adjusted low half).
fn put_li(code: &mut Vec<u32>, rd: u32, v: u32) {
    let hi = v.wrapping_add(0x800) >> 12;
    let lo = v.wrapping_sub(hi << 12) as i32;
    code.push(lui(rd, hi));
    code.push(addi(rd, rd, lo));
}
/// `sw val, addr` through t0/t1.
fn put_store_imm(code: &mut Vec<u32>, addr: u32, val: u32) {
    put_li(code, T0, addr);
    put_li(code, T1, val);
    code.push(sw(T1, T0, 0));
}
fn to_bytes(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

fn machine_with_hp_spin(flash: usize) -> esp32s31::Machine {
    let mut m = esp32s31::machine([0; 6], flash);
    m.bus.load_bytes(SRAM_BASE, &to_bytes(&[jal(0)])).unwrap();
    m.cores[0].pc = SRAM_BASE;
    m
}
fn start_lp(bus: &mut SocBus) {
    // HP role (lp_core_ll_hp_wake_lp): wakeup source HP_CPU (PWR2 bit 1), then
    // pulse HP_TRIGGER_LP (COMM bit 31).
    bus.write32(PMU_PWR2, 1 << 1).unwrap();
    bus.write32(PMU_COMM, 1 << 31).unwrap();
}

/// LP program: count up forever in [addr]. The counter loop needs no interrupts.
fn counter_program(cnt: u32) -> Vec<u32> {
    let mut c = Vec::new();
    put_li(&mut c, T0, cnt);
    let loop_at = c.len();
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    c.push(jal(((loop_at as i32) - (c.len() as i32)) * 4));
    c
}

#[test]
fn lp_core_boots_at_configured_addr_and_hp_reads_shared_lp_ram() {
    const CNT: u32 = LP_BASE + 0x3F00;
    const BOOT: u32 = LP_BASE + 0x100;
    let mut m = machine_with_hp_spin(1024);
    let prog = counter_program(CNT);
    m.bus.load_bytes(BOOT, &to_bytes(&prog)).unwrap();
    m.bus.write32(LP_BOOT_ADDR_REG, BOOT).unwrap(); // LP_SYSTEM_LP_CORE_BOOT_ADDR (soc_caps.h:606)
    // Held before the trigger: HP cycles alone change nothing.
    m.run(50_000);
    assert_eq!(m.bus.read32(CNT).unwrap(), 0, "LP core ran before its PMU trigger");
    assert!(m.bus.inner.lp_cpu.is_none());
    start_lp(&mut m.bus);
    m.run(200_000);
    let n = m.bus.read32(CNT).unwrap();
    assert!(n > 100, "LP counter too small: {n} (pump starved?)");
    assert!(m.bus.inner.lp_steps > 0);
    assert!(m.bus.inner.lp_cpu.is_some());
}

#[test]
fn lp_timer_wake_restarts_sleeping_lp_core_periodically() {
    const BOOTS: u32 = LP_BASE + 0x3F10;
    // main (each boot): clear stale alarm raw, count the boot, arm TAR1 =
    // snapshot + 100 slow ticks, select the LP-timer-1 wake source, request
    // sleep with stall+reset at sleep, then spin (reset-at-sleep sequence).
    let mut c = Vec::new();
    put_store_imm(&mut c, RTCT_LP_INT_CLR, 1 << 31);
    put_li(&mut c, T0, BOOTS);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, RTCT_UPDATE, 1 << 27);
    put_li(&mut c, T0, RTCT_BUF0_LO);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 100));
    put_li(&mut c, T0, RTCT_TAR1_LO);
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, RTCT_TAR1_HI, 1 << 31);
    put_store_imm(&mut c, PMU_PWR2, 1 << 18); // LP_TIMER_1 wakeup source
    put_store_imm(&mut c, PMU_PWR0, (1 << 29) | (1 << 30)); // slp_stall_en | slp_reset_en
    put_store_imm(&mut c, PMU_PWR1, 1 << 31); // LP_CPU_SLEEP_REQ
    let spin_at = c.len();
    c.push(jal(((spin_at as i32) - (c.len() as i32)) * 4));
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_BASE + 0x80, &to_bytes(&c)).unwrap(); // header-reset boot address
    start_lp(&mut m.bus);
    m.run(2_000_000);
    let boots = m.bus.read32(BOOTS).unwrap();
    assert!(boots >= 3, "timer-woken reboots keep recurring: got {boots}");
}

#[test]
fn lp_core_is_held_after_chip_reboot_until_retriggered() {
    const CNT: u32 = LP_BASE + 0x3F00;
    let prog = counter_program(CNT);
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_BASE + 0x80, &to_bytes(&prog)).unwrap();
    start_lp(&mut m.bus);
    m.run(100_000);
    assert!(m.bus.inner.lp_steps > 0);
    m.reboot();
    assert!(m.bus.inner.lp_cpu.is_none(), "chip reset holds the LP core");
    m.bus.load_bytes(SRAM_BASE, &to_bytes(&[jal(0)])).unwrap();
    m.cores[0].pc = SRAM_BASE;
    m.run(100_000);
    assert_eq!(m.bus.inner.lp_steps, 0, "held LP core must not advance");
    assert!(m.bus.inner.lp_cpu.is_none());
    // Retrigger restarts it from the (header-reset) boot address.
    m.bus.load_bytes(LP_BASE + 0x80, &to_bytes(&prog)).unwrap();
    start_lp(&mut m.bus);
    m.run(100_000);
    assert!(m.bus.inner.lp_steps > 0, "retriggered LP core must run again");
}
