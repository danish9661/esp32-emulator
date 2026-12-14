//! The LP core: a second RV32 hart in LP SRAM, pumped from the bus tick at 16 MHz.
//!
//! The programs below are hand-encoded (the encoders are five lines each) and run through a
//! real `Machine`: the HP side is either a `jal .` spin loop (so device time flows) or a
//! small program of its own, and the LP side runs the exact register sequences IDF's
//! `ulp_lp_core_*` helpers emit — PMU trigger/comm registers (IDF v5.5.4
//! components/soc/esp32c5/register/soc/pmu_reg.h), LP timer alarm registers
//! (lp_timer_reg.h), LP UART FIFO (lp_uart_struct.h). Register addresses are the silicon
//! ones; nothing here reaches into model internals except to read back results.

use emu_core::Bus as _;
use esp32c5::bus::{LP_RESET_VECTOR, LP_SRAM_LOW, SRAM_LOW, SocBus};
use esp_soc::SocBus as _;

// PMU at 0x600B0000 (pmu_reg.h offsets, 4 bytes above the C6's): HP_INT_RAW
// +0x160 (:2662), HP_INT_ENA +0x168 (:2742), HP_INT_CLR +0x16c (:2782), LP_INT_RAW
// +0x170 (:2822), LP_INT_ENA +0x178 (:3000), LP_INT_CLR +0x17c (:3089), LP_CPU_PWR0
// +0x180 (:3178), LP_CPU_PWR1 +0x184 (:3246), HP_LP_CPU_COMM +0x188 (:3265).
const PMU_HP_INT_RAW: u32 = 0x600B_0160;
const PMU_HP_INT_ENA: u32 = 0x600B_0168;
const PMU_HP_INT_CLR: u32 = 0x600B_016C;
const PMU_LP_INT_RAW: u32 = 0x600B_0170;
const PMU_LP_INT_ENA: u32 = 0x600B_0178;
const PMU_LP_INT_CLR: u32 = 0x600B_017C;
const PMU_PWR0: u32 = 0x600B_0180;
const PMU_PWR1: u32 = 0x600B_0184;
const PMU_COMM: u32 = 0x600B_0188;
// LP_TIMER at 0x600B0C00 (lp_timer_reg.h): TAR1_LO +0x08, TAR1_HI +0x0C, UPDATE +0x10,
// BUF0_LO +0x14, INT_RAW +0x28, LP_INT_ENA +0x40, LP_INT_CLR +0x44.
const LPT_TAR1_LO: u32 = 0x600B_0C08;
const LPT_TAR1_HI: u32 = 0x600B_0C0C;
const LPT_UPDATE: u32 = 0x600B_0C10;
const LPT_BUF0_LO: u32 = 0x600B_0C14;
const LPT_INT_RAW: u32 = 0x600B_0C28;
const LPT_LP_INT_ENA: u32 = 0x600B_0C40;
const LPT_LP_INT_CLR: u32 = 0x600B_0C44;
// LP_UART at 0x600B1400: FIFO +0x00, STATUS +0x1C.
const LPU_FIFO: u32 = 0x600B_1400;
const LPU_STATUS: u32 = 0x600B_141C;

const T0: u32 = 5;
const T1: u32 = 6;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn lw(rd: u32, rs1: u32, off: i32) -> u32 { (((off as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03 }
fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn sb(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn jal(off: i32) -> u32 { jalr(0, off) }
fn jalr(rd: u32, off: i32) -> u32 {
    let o = off as u32;
    (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) | (((o >> 12) & 0xFF) << 12) | (rd << 7) | 0x6F
}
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
/// Vectored mtvec + global interrupt enable, as `ulp_lp_core_intr_enable` leaves it (mie bit 30).
fn put_mtvec_and_intr(code: &mut Vec<u32>, vec_base: u32) {
    put_li(code, T0, vec_base | 1);
    code.push(csrw(MTVEC, T0));
    put_li(code, T0, 1 << 30);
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

fn machine_with_hp_spin(flash: usize) -> esp32c5::Machine {
    let mut m = esp32c5::machine([0; 6], flash);
    m.bus.load_bytes(SRAM_LOW, &to_bytes(&[jal(0)])).unwrap();
    m.cores[0].pc = SRAM_LOW;
    m
}
fn run_hp(m: &mut esp32c5::Machine, insns: u64) { m.run(insns); }
fn start_lp(bus: &mut SocBus) {
    // HP role: enable the HP-CPU wakeup source, then pulse HP_TRIGGER_LP.
    bus.write32(PMU_PWR1, 1).unwrap();
    bus.write32(PMU_COMM, 1 << 31).unwrap();
}
fn lp_word(bus: &SocBus, addr: u32) -> u32 {
    let o = (addr - LP_SRAM_LOW) as usize;
    u32::from_le_bytes(bus.lp_sram[o..o + 4].try_into().unwrap())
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
fn lp_core_boots_and_hp_reads_shared_lp_ram() {
    const CNT: u32 = 0x5000_3F00;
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
    const CNT: u32 = 0x5000_3F00;
    // main: mtvec + ints on, then WFI forever. handler (entry 30): count++, clear LP SW raw, mret.
    let mut c = Vec::new();
    put_mtvec_and_intr(&mut c, LP_SRAM_LOW);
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
    m.bus.load_bytes(LP_SRAM_LOW, &vector_table(LP_SRAM_LOW, LP_RESET_VECTOR, &[(30, handler_at)])).unwrap();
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
fn pmu_sw_interrupt_lp_to_hp_wakes_hp_from_wfi() {
    const LP_CNT: u32 = 0x5000_3F00;
    const HP_CNT: u32 = SRAM_LOW + 0x1000;
    // ---- HP program at SRAM_LOW+0x80, vector table at SRAM_LOW ----
    let hp_base = SRAM_LOW;
    let mut hp = Vec::new();
    // CLIC mode: mtvec mode 3 with mtvt at the table base, MIE on (IDF v5.5.4
    // components/riscv/include/esp_private/interrupt_clic.h:62-67, cpu_start.c mtvt setup).
    put_li(&mut hp, T0, hp_base | 3);
    hp.push(csrw(MTVEC, T0));
    put_li(&mut hp, T0, hp_base);
    hp.push(csrw(0x307, T0)); // MTVT
    hp.push(addi(T0, 0, 8));
    hp.push(csrs(MSTATUS, T0));
    // Route PMU (source 13) to external line 5 and enable the HP SW bit + CLIC ID 21
    // (line 5 + 16) at priority 1, machine mode, hardware-vectored, enabled — one control
    // word (clic_reg.h:74-110) in place of the C6 clone's PLIC stores.
    put_store_imm(&mut hp, 0x6001_0034, 21); // map value = CLIC ID 21 (line 5 + 16)
    put_store_imm(&mut hp, 0x600B_0168, 1 << 29); // PMU_HP_INT_ENA (pmu_reg.h:2742)
    put_store_imm(&mut hp, 0x2080_1000 + 21 * 4, (1 << 5) << 24 | 3 << 22 | 1 << 16 | 1 << 8);
    let hp_wfi = hp.len();
    hp.push(WFI);
    hp.push(jal(((hp_wfi as i32) - (hp.len() as i32)) * 4));
    let hp_handler_at = hp.len();
    put_li(&mut hp, T0, HP_CNT);
    hp.push(lw(T1, T0, 0));
    hp.push(addi(T1, T1, 1));
    hp.push(sw(T1, T0, 0));
    put_store_imm(&mut hp, PMU_HP_INT_CLR, 1 << 29);
    hp.push(MRET);
    // ---- LP program: on LP SW interrupt, count and trigger the HP core back ----
    let mut lp = Vec::new();
    put_mtvec_and_intr(&mut lp, LP_SRAM_LOW);
    let lp_wfi = lp.len();
    lp.push(WFI);
    lp.push(jal(((lp_wfi as i32) - (lp.len() as i32)) * 4));
    let lp_handler_at = lp.len();
    put_li(&mut lp, T0, LP_CNT);
    lp.push(lw(T1, T0, 0));
    lp.push(addi(T1, T1, 1));
    lp.push(sw(T1, T0, 0));
    put_store_imm(&mut lp, PMU_COMM, 1 << 30);          // LP_TRIGGER_HP
    put_store_imm(&mut lp, PMU_LP_INT_CLR, 1 << 31);
    lp.push(MRET);

    let mut m = esp32c5::machine([0; 6], 1024);
    m.bus.load_bytes(hp_base, &vector_table(hp_base, hp_base + 0x80, &[(5, hp_handler_at)])).unwrap();
    // An SHV CLIC entry holds the handler address itself (the core reads mtvt + 4*id).
    m.bus.write32(hp_base + 21 * 4, hp_base + 0x80 + 4 * hp_handler_at as u32).unwrap();
    m.bus.load_bytes(hp_base + 0x80, &to_bytes(&hp)).unwrap();
    m.cores[0].pc = hp_base + 0x80;
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&lp)).unwrap();
    m.bus.load_bytes(LP_SRAM_LOW, &vector_table(LP_SRAM_LOW, LP_RESET_VECTOR, &[(30, lp_handler_at)])).unwrap();
    m.bus.write32(PMU_LP_INT_ENA, 1 << 31).unwrap();
    run_hp(&mut m, 50_000);            // HP reaches WFI
    start_lp(&mut m.bus);              // ping 1
    run_hp(&mut m, 100_000);
    assert_eq!(lp_word(&m.bus, LP_CNT), 1, "LP handler should count the first ping");
    let hp_cnt = u32::from_le_bytes(m.bus.sram[(HP_CNT - SRAM_LOW) as usize..(HP_CNT - SRAM_LOW) as usize + 4].try_into().unwrap());
    assert_eq!(hp_cnt, 1, "HP should have been woken once from WFI");
    assert_eq!(m.bus.read32(PMU_HP_INT_RAW).unwrap() & (1 << 29), 0, "HP handler clears its SW raw");
    m.bus.write32(PMU_COMM, 1 << 31).unwrap();   // ping 2 (LP awake now: SW interrupt path)
    run_hp(&mut m, 100_000);
    assert_eq!(lp_word(&m.bus, LP_CNT), 2);
    let hp_cnt = u32::from_le_bytes(m.bus.sram[(HP_CNT - SRAM_LOW) as usize..(HP_CNT - SRAM_LOW) as usize + 4].try_into().unwrap());
    assert_eq!(hp_cnt, 2);
}

#[test]
fn lp_timer_alarm_interrupts_lp_core_and_latches_hp_raw() {
    const CNT: u32 = 0x5000_3F00;
    // main: snapshot counter, TAR1 = snapshot + 200 slow ticks, enable LP alarm int, WFI loop.
    let mut c = Vec::new();
    put_store_imm(&mut c, LPT_UPDATE, 1 << 27); // MAIN_TIMER_UPDATE is bit 27 (lp_timer_reg.h:80-86)
    put_li(&mut c, T0, LPT_BUF0_LO);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 200));
    put_li(&mut c, T0, LPT_TAR1_LO);
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_TAR1_HI, 1 << 31);
    put_store_imm(&mut c, LPT_LP_INT_ENA, 1 << 31);
    put_mtvec_and_intr(&mut c, LP_SRAM_LOW);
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
    m.bus.load_bytes(LP_SRAM_LOW, &vector_table(LP_SRAM_LOW, LP_RESET_VECTOR, &[(30, handler_at)])).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 500_000);   // 200 slow ticks ≈ 213k HP cycles at the 1067 divider
    assert_eq!(lp_word(&m.bus, CNT), 1, "LP timer alarm should interrupt exactly once");
    assert_ne!(m.bus.read32(LPT_INT_RAW).unwrap() & (1 << 31), 0, "HP-side alarm raw latches too");
    assert_eq!(m.bus.read32(LPT_LP_INT_ENA).unwrap(), 1 << 31);
}

#[test]
fn lp_timer_wake_restarts_sleeping_lp_core_periodically() {
    const BOOTS: u32 = 0x5000_3F10;
    // main (each boot): clear stale alarm raw (lp_core_startup does this), count the boot,
    // arm TAR1 = snapshot + 200, then PWR1 = wakeup_en(LP timer) | sleep_req and spin —
    // the reset-at-sleep sequence `ulp_lp_core_halt` on top of a timer wakeup.
    let mut c = Vec::new();
    put_store_imm(&mut c, LPT_LP_INT_CLR, 1 << 31);
    put_li(&mut c, T0, BOOTS);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_UPDATE, 1 << 27); // MAIN_TIMER_UPDATE is bit 27 (lp_timer_reg.h:80-86)
    put_li(&mut c, T0, LPT_BUF0_LO);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 200));
    put_li(&mut c, T0, LPT_TAR1_LO);
    c.push(sw(T1, T0, 0));
    put_store_imm(&mut c, LPT_TAR1_HI, 1 << 31);
    put_store_imm(&mut c, PMU_PWR1, (1 << 31) | (1 << 4));
    let spin_at = c.len();
    c.push(jal(((spin_at as i32) - (c.len() as i32)) * 4));
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&c)).unwrap();
    // HP role (ulp_lp_core_run): stall at sleep + reset at sleep; first start is the HP
    // trigger (wakeup_en bit 0), after which main's own PWR1 write selects the timer wake.
    m.bus.write32(PMU_PWR0, (1 << 29) | (1 << 30)).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 2_000_000);
    let boots = lp_word(&m.bus, BOOTS);
    assert!(boots >= 3, "timer-woken reboots keep recurring: got {boots}");
}

#[test]
fn lp_uart_fifo_bytes_reach_the_console_slot_tagged() {
    let mut c = Vec::new();
    put_li(&mut c, T0, LPU_FIFO);
    for b in [b'L' as i32, b'P' as i32, b'\n' as i32] {
        c.push(addi(T1, 0, b));
        c.push(sb(T1, T0, 0));
    }
    c.push(jal(0));
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&c)).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 50_000);
    // `Machine::run` drains every console slot as it goes; slot 3 lands in `console.all`.
    assert!(m.console.all.windows(8).any(|w| w == b"[lp] LP\n"), "LP UART output with [lp] tag in {:?}",
        String::from_utf8_lossy(&m.console.all));
    assert_eq!(m.bus.read32(LPU_STATUS).unwrap(), 0xE000_C000, "STATUS: TX empty, idle levels");
}

#[test]
fn lp_core_is_held_after_chip_reboot_until_retriggered() {
    const CNT: u32 = 0x5000_3F00;
    let prog = counter_program(CNT);
    let mut m = machine_with_hp_spin(1024);
    m.bus.load_bytes(LP_RESET_VECTOR, &to_bytes(&prog)).unwrap();
    start_lp(&mut m.bus);
    run_hp(&mut m, 100_000);
    let before = lp_word(&m.bus, CNT);
    assert!(before > 0);
    m.reboot();
    assert!(m.bus.lp_cpu.is_none(), "chip reset holds the LP core (RAM keeps the count)");
    m.cores[0].pc = SRAM_LOW;
    run_hp(&mut m, 100_000);
    assert_eq!(lp_word(&m.bus, CNT), before, "held LP core must not advance");
    start_lp(&mut m.bus);
    run_hp(&mut m, 100_000);
    assert!(lp_word(&m.bus, CNT) > before, "retrigger restarts it from the reset vector");
}

#[test]
fn pmu_comm_registers_latched_and_cleared_per_side() {
    // Register-level truth table for the two comm pulses, without the pump.
    let mut b = SocBus::new(1024, [0; 6]);
    b.write32(PMU_COMM, 1 << 31).unwrap();
    assert_ne!(b.read32(PMU_LP_INT_RAW).unwrap() & (1 << 31), 0);
    b.write32(PMU_LP_INT_CLR, 1 << 31).unwrap();
    assert_eq!(b.read32(PMU_LP_INT_RAW).unwrap() & (1 << 31), 0);
    b.write32(PMU_COMM, 1 << 30).unwrap();
    assert_ne!(b.read32(PMU_HP_INT_RAW).unwrap() & (1 << 29), 0);
    // HP source 13 follows raw&ena through the matrix.
    b.write32(PMU_HP_INT_ENA, 1 << 29).unwrap();
    b.periph.intmtx.map[esp32c5::periph::src::PMU] = 21; // CLIC ID 21 (line 5 + 16)
    assert!(b.refresh_irq());
    assert_eq!(b.periph.clic.input & (1u64 << 21), 1u64 << 21, "PMU source routed to line 5 reaches CLIC ID 21");
    b.write32(PMU_HP_INT_CLR, 1 << 29).unwrap();
    assert!(b.refresh_irq());
    assert_eq!(b.periph.clic.input & (1u64 << 21), 0);
}
