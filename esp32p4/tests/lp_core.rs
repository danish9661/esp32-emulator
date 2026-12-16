//! The LP core: a second RV32 hart in LP RAM, pumped from the bus tick at 16 MHz.
//!
//! The programs below are hand-encoded (the encoders are five lines each) and run through a
//! real `Machine`: the HP side is a `jal .` spin loop (so device time flows), and the LP
//! side runs the register sequences IDF's `ulp_lp_core_*` helpers emit — PMU trigger/comm
//! and LP power registers (IDF v5.5.4 components/soc/esp32p4/register/hw_ver1/soc/pmu_reg.h,
//! hal/esp32p4/include/hal/lp_core_ll.h), LP timer alarm registers (lp_timer_reg.h).
//! Register addresses are the silicon ones; nothing here reaches into model internals
//! except to read back results. The P4 LP core is not single-vector (no
//! SOC_LP_CORE_SINGLE_INTERRUPT_VECTOR in soc_caps.h): the SW trigger presents cause 3
//! and the LP timer cause 27, the jumps at those indices of IDF's esp32p4 LP vector
//! table (components/ulp/lp_core/lp_core/port/esp32p4/vector_table.S).

use emu_core::Bus as _;
use esp32p4::bus::{LP_RAM_LOW, LP_RESET_VECTOR, L2MEM_LOW, SocBus};

// PMU at 0x50115000 (pmu_reg.h offsets): HP_INT_RAW +0x164 (:2629), HP_INT_ST +0x168,
// HP_INT_ENA +0x16c (:2877), HP_INT_CLR +0x170 (:3001), LP_INT_RAW +0x174 (:3125),
// LP_INT_ENA +0x17c (:3401), LP_INT_CLR +0x180 (:3539), LP_CPU_PWR0 +0x184 (:3677),
// LP_CPU_PWR1 +0x188 (:3745, SLEEP_REQ bit 31), LP_CPU_PWR2 +0x18c (:3757, WAKEUP_EN),
// HP_LP_CPU_COMM +0x19c (:3805, LP_TRIGGER_HP bit 30, HP_TRIGGER_LP bit 31).
const PMU_HP_INT_RAW: u32 = 0x5011_5164;
const PMU_HP_INT_ST: u32 = 0x5011_5168;
const PMU_HP_INT_ENA: u32 = 0x5011_516C;
const PMU_HP_INT_CLR: u32 = 0x5011_5170;
const PMU_LP_INT_RAW: u32 = 0x5011_5174;
const PMU_LP_INT_ENA: u32 = 0x5011_517C;
const PMU_LP_INT_CLR: u32 = 0x5011_5180;
const PMU_PWR0: u32 = 0x5011_5184;
const PMU_PWR1: u32 = 0x5011_5188;
const PMU_PWR2: u32 = 0x5011_518C;
const PMU_COMM: u32 = 0x5011_519C;
// LP_TIMER at 0x50112000 (lp_timer_reg.h): TAR1_LO +0x08, TAR1_HI +0x0C, UPDATE +0x10
// (MAIN_TIMER_UPDATE bit 28, :80-86), BUF0_LO +0x14, INT_RAW +0x28, LP_INT_ENA +0x40,
// LP_INT_CLR +0x44.
const LPT_TAR1_LO: u32 = 0x5011_2008;
const LPT_TAR1_HI: u32 = 0x5011_200C;
const LPT_UPDATE: u32 = 0x5011_2010;
const LPT_BUF0_LO: u32 = 0x5011_2014;
const LPT_INT_RAW: u32 = 0x5011_2028;
const LPT_LP_INT_ENA: u32 = 0x5011_2040;
const LPT_LP_INT_CLR: u32 = 0x5011_2044;
// Wakeup sources (hal/esp32p4/include/hal/lp_core_ll.h): HP_CPU bit 22, LP_TIMER_1 bit 18.
const WAKE_HP_CPU: u32 = 1 << 22;
const WAKE_LP_TIMER: u32 = 1 << 18;
// LP interrupt causes (vector_table.S): SW trigger 3, LP timer 27.
const CAUSE_SW: u32 = 3;
const CAUSE_LPT: u32 = 27;

const T0: u32 = 5;
const T1: u32 = 6;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn lw(rd: u32, rs1: u32, off: i32) -> u32 { (((off as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03 }
fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn jalr(rd: u32, off: i32) -> u32 {
    let o = off as u32;
    (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) | (((o >> 12) & 0xFF) << 12) | (rd << 7) | 0x6F
}
fn jal(off: i32) -> u32 { jalr(0, off) }
fn csrw(csr: u32, rs1: u32) -> u32 { ((csr & 0xFFF) << 20) | (rs1 << 15) | (1 << 12) | 0x73 }
fn csrs(csr: u32, rs1: u32) -> u32 { ((csr & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | 0x73 }
const WFI: u32 = 0x1050_0073;
const MRET: u32 = 0x3020_0073;
const MTVEC: u32 = 0x305;
const MIE: u32 = 0x304;
const MSTATUS: u32 = 0x300;

/// `li rd, v` (lui+addi with the usual sign-adjusted low half).
fn put_li(code: &mut Vec<u32>, rd: u32, v: u32) {
    let hi = v.wrapping_add(0x800) >> 12;
    let lo = v.wrapping_sub(hi << 12) as i32;
    code.push(lui(rd, hi));
    code.push(addi(rd, rd, lo));
}
/// `sw val, addr` through t0/t1 (handlers clobber them; test mains hold nothing live in t0/t1 across WFI).
fn put_store_imm(code: &mut Vec<u32>, addr: u32, val: u32) {
    put_li(code, T0, addr);
    put_li(code, T1, val);
    code.push(sw(T1, T0, 0));
}
/// Vectored mtvec + one interrupt source enabled + global interrupt enable, as
/// `ulp_lp_core_intr_enable` leaves it (the source's mie bit).
fn put_mtvec_and_intr(code: &mut Vec<u32>, vec_base: u32, cause: u32) {
    put_li(code, T0, vec_base | 1);
    code.push(csrw(MTVEC, T0));
    put_li(code, T0, 1 << cause);
    code.push(csrw(MIE, T0));
    code.push(addi(T0, 0, 8));
    code.push(csrs(MSTATUS, T0));
}
fn to_bytes(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

/// A 32-entry vector table at `base` whose entries jump to handler word indices in `code`
/// (code loads at `code_base`); entries not in `handlers` jump to themselves (panic spin).
fn vector_table(base: u32, code_base: u32, handlers: &[(u32, usize)]) -> Vec<u8> {
    let mut words = vec![0u32; 32];
    for i in 0..32 {
        let at = base + 4 * i as u32;
        let target = handlers.iter().find(|&&(e, _)| e == i as u32).map_or(at, |&(_, idx)| code_base + 4 * idx as u32);
        words[i as usize] = jalr(0, (target as i32).wrapping_sub(at as i32));
    }
    to_bytes(&words)
}

fn machine_with_hp_spin(flash: usize) -> esp32p4::Machine {
    let mut m = esp32p4::machine([0; 6], flash);
    m.bus.load_bytes(L2MEM_LOW, &to_bytes(&[jal(0)])).unwrap();
    m.cores[0].pc = L2MEM_LOW;
    m
}
fn run_hp(m: &mut esp32p4::Machine, insns: u64) { m.run(insns); }
fn start_lp(bus: &mut SocBus) {
    // HP role (ulp_lp_core_run): enable the HP-CPU wakeup source, then pulse HP_TRIGGER_LP.
    bus.write32(PMU_PWR2, WAKE_HP_CPU).unwrap();
    bus.write32(PMU_COMM, 1 << 31).unwrap();
}
fn lp_word(bus: &SocBus, addr: u32) -> u32 {
    let o = (addr - LP_RAM_LOW) as usize;
    u32::from_le_bytes(bus.lp_ram[o..o + 4].try_into().unwrap())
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

const CNT: u32 = 0x5010_FF00;

#[test]
fn lp_core_boots_and_hp_reads_shared_lp_ram() {
    let mut m = machine_with_hp_spin(1024);
    let prog = counter_program(CNT);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&prog)).unwrap();
    // Held before the trigger: HP cycles alone change nothing.
    run_hp(&mut m, 50_000);
    assert_eq!(lp_word(&m.bus, CNT), 0, "LP core ran before its PMU trigger");
    assert!(m.bus.lp_cpu.is_none());
    start_lp(&mut m.bus);
    run_hp(&mut m, 200_000);
    let n = lp_word(&m.bus, CNT);
    assert!(n > 100, "LP counter too small: {n} (pump starved?)");
    assert_eq!(m.bus.read32(CNT).unwrap(), n, "HP and LP must share the LP RAM view");
    assert!(m.bus.lp_steps > 0);
}

#[test]
fn pmu_sw_interrupt_hp_to_lp_counts_each_trigger() {
    // main: mtvec + SW-cause interrupt on, then WFI forever. handler (entry 3):
    // count++, clear LP SW raw, mret.
    let mut c = Vec::new();
    put_mtvec_and_intr(&mut c, LP_RAM_LOW, CAUSE_SW);
    let wfi_at = c.len();
    c.push(WFI);
    c.push(jal(((wfi_at as i32) - (c.len() as i32)) * 4));
    let handler_at = c.len();
    put_li(&mut c, T0, CNT);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, PMU_LP_INT_CLR, 1 << 31);
    c.push(MRET);
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&c)).unwrap();
    m.bus.load_bytes(LP_RAM_LOW, &vector_table(LP_RAM_LOW, LP_RESET_VECTOR, &[(CAUSE_SW, handler_at)])).unwrap();
    m.bus.write32(PMU_LP_INT_ENA, 1 << 31).unwrap();   // ulp_lp_core_sw_intr_enable(true)
    start_lp(&mut m.bus);
    run_hp(&mut m, 50_000);
    assert_eq!(lp_word(&m.bus, CNT), 1, "entry trigger should deliver one SW interrupt");
    m.bus.write32(PMU_COMM, 1 << 31).unwrap();
    run_hp(&mut m, 50_000);
    m.bus.write32(PMU_COMM, 1 << 31).unwrap();
    run_hp(&mut m, 50_000);
    assert_eq!(lp_word(&m.bus, CNT), 3);
    assert_eq!(m.bus.read32(PMU_LP_INT_RAW).unwrap() & (1 << 31), 0, "handler must clear the SW raw");
}

#[test]
fn lp_timer_alarm_interrupts_lp_core_and_latches_hp_raw() {
    // main: snapshot counter, TAR1 = snapshot + 200 slow ticks, enable LP alarm int, WFI loop.
    let mut c = Vec::new();
    put_store_imm(&mut c, LPT_UPDATE, 1 << 28); // MAIN_TIMER_UPDATE is bit 28 (lp_timer_reg.h:80-86)
    put_li(&mut c, T0, LPT_BUF0_LO);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 200));
    put_li(&mut c, T0, LPT_TAR1_LO);
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_TAR1_HI, 1 << 31);
    put_store_imm(&mut c, LPT_LP_INT_ENA, 1 << 31);
    put_mtvec_and_intr(&mut c, LP_RAM_LOW, CAUSE_LPT);
    let wfi_at = c.len();
    c.push(WFI);
    c.push(jal(((wfi_at as i32) - (c.len() as i32)) * 4));
    let handler_at = c.len();
    put_li(&mut c, T0, CNT);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_LP_INT_CLR, 1 << 31);
    c.push(MRET);
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&c)).unwrap();
    m.bus.load_bytes(LP_RAM_LOW, &vector_table(LP_RAM_LOW, LP_RESET_VECTOR, &[(CAUSE_LPT, handler_at)])).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 2_000_000);   // 200 slow ticks: one RtcSlow tick per 2647 CPU cycles
    assert_eq!(lp_word(&m.bus, CNT), 1, "LP timer alarm should interrupt exactly once");
    assert_ne!(m.bus.read32(LPT_INT_RAW).unwrap() & (1 << 31), 0, "HP-side alarm raw latches too");
    assert_eq!(m.bus.read32(LPT_LP_INT_ENA).unwrap(), 1 << 31);
}

#[test]
fn lp_timer_wake_restarts_sleeping_lp_core_periodically() {
    const BOOTS: u32 = 0x5010_FF10;
    // main (each boot): clear stale alarm raw (lp_core_startup does this), count the boot,
    // arm TAR1 = snapshot + 200, then PWR2 = wakeup_en(LP timer) | PWR1 sleep_req and spin —
    // the reset-at-sleep sequence `ulp_lp_core_halt` on top of a timer wakeup.
    let mut c = Vec::new();
    put_store_imm(&mut c, LPT_LP_INT_CLR, 1 << 31);
    put_li(&mut c, T0, BOOTS);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_UPDATE, 1 << 28); // MAIN_TIMER_UPDATE is bit 28 (lp_timer_reg.h:80-86)
    put_li(&mut c, T0, LPT_BUF0_LO);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 200));
    put_li(&mut c, T0, LPT_TAR1_LO);
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_TAR1_HI, 1 << 31);
    put_store_imm(&mut c, PMU_PWR2, WAKE_LP_TIMER);
    put_store_imm(&mut c, PMU_PWR1, 1 << 31);   // LP_CPU_SLEEP_REQ
    let spin_at = c.len();
    c.push(jal(((spin_at as i32) - (c.len() as i32)) * 4));
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&c)).unwrap();
    // HP role (ulp_lp_core_run): stall at sleep + reset at sleep; first start is the HP
    // trigger (wakeup_en bit 22), after which main's own PWR2 write selects the timer wake.
    m.bus.write32(PMU_PWR0, (1 << 29) | (1 << 30)).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 4_000_000);
    let boots = lp_word(&m.bus, BOOTS);
    assert!(boots >= 3, "timer-woken reboots keep recurring: got {boots}");
}

#[test]
fn lp_core_is_held_after_chip_reboot_until_retriggered() {
    let prog = counter_program(CNT);
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&prog)).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 100_000);
    let before = lp_word(&m.bus, CNT);
    assert!(before > 0);
    m.reboot();
    assert!(m.bus.lp_cpu.is_none(), "chip reset holds the LP core (RAM keeps the count)");
    m.cores[0].pc = L2MEM_LOW;
    run_hp(&mut m, 100_000);
    assert_eq!(lp_word(&m.bus, CNT), before, "held LP core must not advance");
    start_lp(&mut m.bus);
    run_hp(&mut m, 100_000);
    assert!(lp_word(&m.bus, CNT) > before, "retrigger restarts it from the reset vector");
}

#[test]
fn lp_core_boots_via_lp_rom_app_boot_addr_as_guest_programs_it() {
    // The real guest path (ulp_lp_core_run, IDF v5.5.4 lp_core.c:73-89): the P4 has
    // an LP ROM (ESP_ROM_HAS_LP_ROM 1, esp_rom_caps.h:22) and the fixture leaves
    // skip_lp_rom_boot unset, so HP writes boot addr = SOC_LP_ROM_LOW (soc.h:178,
    // LP_SYSTEM+0x18, lp_system_reg.h:199) and the app boot addr = reset vector
    // (LP_SYSTEM+0x28, lp_system_reg.h:261) for the LP-ROM bootloader to jump to
    // (lp_core_ll.h:134-142). The engine's LP ROM is unloaded (the rev300 ROM ELF
    // carries no LP-ROM segment), so the pump must trampoline boot-in-ROM to the
    // app address instead of executing zeros there. The other tests never write
    // the boot regs, which is how this gap hid.
    let mut m = machine_with_hp_spin(1024);
    let prog = counter_program(CNT);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&prog)).unwrap();
    m.bus.write32(0x5011_0018, 0x5010_0000).unwrap(); // LP_CPU_BOOT_ADDR = SOC_LP_ROM_LOW
    m.bus.write32(0x5011_0028, LP_RESET_VECTOR).unwrap(); // BOOT_ADDR_HP_LP = app entry
    start_lp(&mut m.bus);
    run_hp(&mut m, 200_000);
    let n = lp_word(&m.bus, CNT);
    assert!(n > 100, "LP app never ran via the LP-ROM trampoline: count {n}");
}

#[test]
fn pmu_comm_registers_latched_and_cleared_per_side() {
    // Register-level truth table for the two comm pulses, without the pump.
    let mut b = SocBus::new(1024, [0; 6], (1, 0));
    b.write32(PMU_COMM, 1 << 31).unwrap();
    assert_ne!(b.read32(PMU_LP_INT_RAW).unwrap() & (1 << 31), 0);
    b.write32(PMU_LP_INT_CLR, 1 << 31).unwrap();
    assert_eq!(b.read32(PMU_LP_INT_RAW).unwrap() & (1 << 31), 0);
    b.write32(PMU_COMM, 1 << 30).unwrap();
    assert_ne!(b.read32(PMU_HP_INT_RAW).unwrap() & (1 << 29), 0);
    b.write32(PMU_HP_INT_ENA, 1 << 29).unwrap();
    assert_ne!(b.read32(PMU_HP_INT_ST).unwrap() & (1 << 29), 0, "PMU_SW_INT_ST follows raw&ena");
    b.write32(PMU_HP_INT_CLR, 1 << 29).unwrap();
    assert_eq!(b.read32(PMU_HP_INT_ST).unwrap() & (1 << 29), 0);
    // PWR2 wakeup_en and PWR1 sleep_req are the pump's inputs, stored separately.
    b.write32(PMU_PWR2, WAKE_HP_CPU | WAKE_LP_TIMER).unwrap();
    assert_eq!(b.read32(PMU_PWR2).unwrap(), WAKE_HP_CPU | WAKE_LP_TIMER);
    b.write32(PMU_PWR1, 1 << 31).unwrap();
    assert!(b.periph.pmu.sleep_req, "PWR1.SLEEP_REQ latches for the pump");
}
