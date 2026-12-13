//! ESP32-S3 ULP RISC-V LP core (`esp32s3::ulp_riscv`): hand-encoded RV32IMAC programs loaded
//! at RTC slow memory offset 0 (the `ulp_riscv_load_binary` + `ulp_riscv.ld` ORIGIN 0
//! contract) and started through the HP register sequence
//! `ulp_riscv_config_and_run`'s ESP32S3 branch emits (IDF v5.5.4
//! components/ulp/ulp_riscv/ulp_riscv.c:133): SHUT_RESET_EN + COCPU_CLK_FO, timer off,
//! DONE_FORCE + CLKGATE_EN, timer wakeup source (FORCE_START_TOP clear, SLP_TIMER_EN set),
//! COCPU_SEL cleared last. Programs address RTC memory at LP offset 0-based and RTC
//! registers through the converted window (0x8000 + HP offset, ulp_riscv_register_ops.h:26).
//!
//! One step below is 1600 HP cycles = 1 RTC slow tick (divider 1600) ≈ 117 LP instructions
//! at 17.5 MHz. The FSM interpreter also sees the timer/force edges in these tests and
//! traps on the first RV32 word (opcode nibble 0) without storing; that coexistence is the
//! documented seam in ulp_riscv.rs, not something these tests assert on.
use esp32s3::bus::SocBus;
use xtensa_lx7::bus::Bus as _;

const RTC: u32 = 0x6000_8000;
const ULP_TIMER: u32 = RTC + 0xfc; // SLP_TIMER_EN bit 31
const ULP_CTRL: u32 = RTC + 0x100; // START_TOP 31, FORCE_START_TOP 30
const COCPU_CTRL: u32 = RTC + 0x104; // DONE 25, DONE_FORCE 24, SEL 23, SHUT_RESET_EN 22, CLK_FO 0
const ULP_TIMER_1: u32 = RTC + 0x134; // SLP_CYCLE [31:8]
const INT_RAW: u32 = RTC + 0x44; // COCPU_INT_RAW bit 13
const INT_CLR: u32 = RTC + 0x4c;
const CNT_OFF: u32 = 0x1000; // LP-space offset of the counter word
const CNT_HP: u32 = 0x5000_0000 + CNT_OFF;
const LP_COCPU_CTRL: u32 = 0x8104; // LP-space COCPU_CTRL (0x8000 + 0x104)

const T0: u32 = 5;
const T1: u32 = 6;

fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn lw(rd: u32, rs1: u32, off: i32) -> u32 { (((off as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03 }
fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn or(rd: u32, rs1: u32, rs2: u32) -> u32 { (rs2 << 20) | (rs1 << 15) | (6 << 12) | (rd << 7) | 0x33 }
const T2: u32 = 7;
/// `REG_SET_BIT(reg, bit)` (ulp_riscv_register_ops.h): read-modify-write, never a bare store.
fn put_set_bit(code: &mut Vec<u32>, reg_lp_addr: u32, bit: u32) {
    put_li(code, T0, reg_lp_addr);
    code.push(lw(T1, T0, 0));
    put_li(code, T2, bit);
    code.push(or(T1, T1, T2));
    code.push(sw(T1, T0, 0));
}
fn jal(off: i32) -> u32 {
    let o = off as u32;
    (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) | (((o >> 12) & 0xFF) << 12) | 0x6F
}
fn put_li(code: &mut Vec<u32>, rd: u32, v: u32) {
    let hi = v.wrapping_add(0x800) >> 12;
    let lo = v.wrapping_sub(hi << 12) as i32;
    code.push(lui(rd, hi));
    code.push(addi(rd, rd, lo));
}
fn to_bytes(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

/// Load at LP offset 0 = HP RTC slow base, as `ulp_riscv_load_binary` does.
fn load(b: &mut SocBus, prog: &[u32]) {
    b.load_bytes(0x5000_0000, &to_bytes(prog)).unwrap();
}
fn step(b: &mut SocBus) {
    b.tick(1600);
    b.flush_ticks();
}
fn steps(b: &mut SocBus, n: u32) { for _ in 0..n { step(b); } }
fn step_until(b: &mut SocBus, done: impl Fn(&mut SocBus) -> bool) {
    for _ in 0..200_000 {
        step(b);
        if done(b) {
            return;
        }
    }
    panic!("step_until exhausted");
}
fn cnt(b: &mut SocBus) -> u32 { b.read32(CNT_HP).unwrap() }
fn rmw(b: &mut SocBus, addr: u32, f: impl Fn(u32) -> u32) {
    let v = b.read32(addr).unwrap();
    b.write32(addr, f(v)).unwrap();
}

/// HP role: the ESP32S3 branch of `ulp_riscv_config_and_run` (ulp_riscv.c:133-164),
/// TIMER wakeup source, SEL cleared last.
fn ulp_riscv_start_hp(b: &mut SocBus) {
    rmw(b, COCPU_CTRL, |v| v | (1 << 22) | 1); // SHUT_RESET_EN, COCPU_CLK_FO
    rmw(b, ULP_TIMER, |v| v & !(1 << 31)); // timer off while configuring
    rmw(b, COCPU_CTRL, |v| v | (1 << 24) | (1 << 27)); // DONE_FORCE, CLKGATE_EN
    rmw(b, ULP_CTRL, |v| v & !(1 << 30)); // config_wakeup_source TIMER: no force start
    rmw(b, ULP_TIMER, |v| v | (1 << 31)); // SLP_TIMER_EN
    rmw(b, COCPU_CTRL, |v| v & !(1 << 23)); // SEL=0: RISC-V, last (IDF-4510)
    b.write32(INT_CLR, (1 << 13) | (1 << 17) | (1 << 5)).unwrap();
}

/// LP program: count up forever in [CNT_OFF] (LP-space addressing).
fn counter_program() -> Vec<u32> {
    let mut c = Vec::new();
    put_li(&mut c, T0, CNT_OFF);
    let loop_at = c.len();
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    c.push(jal(((loop_at as i32) - (c.len() as i32)) * 4));
    c
}

/// LP program: increment the counter once, set COCPU_DONE, spin.
fn done_program() -> Vec<u32> {
    let mut c = Vec::new();
    put_li(&mut c, T0, CNT_OFF);
    c.push(lw(T1, T0, 0));
    c.push(addi(T1, T1, 1));
    c.push(sw(T1, T0, 0));
    put_set_bit(&mut c, LP_COCPU_CTRL, 1 << 25); // COCPU_DONE
    c.push(jal(0));
    c
}

#[test]
fn lp_core_boots_at_offset_zero_and_hp_reads_shared_rtc_mem() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &counter_program());
    steps(&mut b, 50);
    assert_eq!(cnt(&mut b), 0, "LP core ran before its COCPU start sequence");
    assert!(b.lp_cpu.is_none());
    ulp_riscv_start_hp(&mut b);
    step_until(&mut b, |b| cnt(b) > 200);
    assert!(b.lp_steps > 0, "pump retired nothing");
    assert!(b.lp_cpu.is_some());
    // The LP hart wrote CNT_OFF in LP space; HP reads the same word at 0x5000_1000,
    // which is the rtc_slow buffer word there.
    let raw = u32::from_le_bytes(b.rtc_slow[CNT_OFF as usize..CNT_OFF as usize + 4].try_into().unwrap());
    assert_eq!(cnt(&mut b), raw);
}

#[test]
fn cocpu_done_parks_hart_and_slp_cycle_timer_restarts_it() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &done_program());
    b.write32(ULP_TIMER_1, 20 << 8).unwrap(); // SLP_CYCLE = 20 slow ticks
    ulp_riscv_start_hp(&mut b);
    step_until(&mut b, |b| cnt(b) >= 1);
    steps(&mut b, 10); // parked: fewer than SLP_CYCLE slow ticks since DONE
    assert_eq!(cnt(&mut b), 1, "DONE-parked hart kept running");
    step_until(&mut b, |b| cnt(b) >= 2); // timer restart from the reset vector
    assert_eq!(cnt(&mut b), 2);
    assert_ne!(b.read32(COCPU_CTRL).unwrap() & (1 << 25), 0, "second run parked on DONE again");
}

#[test]
fn hp_halt_sequence_stops_the_counter() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &counter_program());
    ulp_riscv_start_hp(&mut b);
    step_until(&mut b, |b| cnt(b) > 100);
    // ulp_riscv_halt (ulp_riscv.c:192): timer_stop + DONE + SHUT_RESET_EN.
    rmw(&mut b, ULP_TIMER, |v| v & !(1 << 31));
    rmw(&mut b, COCPU_CTRL, |v| v | (1 << 25) | (1 << 22));
    let before = cnt(&mut b);
    steps(&mut b, 30);
    assert_eq!(cnt(&mut b), before, "hart advanced after ulp_riscv_halt");
}

#[test]
fn force_start_top_starts_without_the_timer() {
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &counter_program());
    // RISC-V selected, timer never enabled.
    rmw(&mut b, COCPU_CTRL, |v| v | (1 << 24) | (1 << 27) & !(1 << 23));
    steps(&mut b, 20);
    assert_eq!(cnt(&mut b), 0);
    assert!(b.lp_cpu.is_none());
    rmw(&mut b, ULP_CTRL, |v| v | (1 << 31) | (1 << 30)); // START_TOP|FORCE_START_TOP
    step_until(&mut b, |b| cnt(b) > 50);
}

#[test]
fn sw_int_trigger_latches_hp_cocpu_int_raw() {
    let mut c = Vec::new();
    put_set_bit(&mut c, LP_COCPU_CTRL, 1 << 26); // COCPU_SW_INT_TRIGGER
    c.push(jal(0));
    let mut b = SocBus::new(1024, 1024, [0; 6]);
    load(&mut b, &c);
    ulp_riscv_start_hp(&mut b);
    step_until(&mut b, |b| b.read32(INT_RAW).unwrap() & (1 << 13) != 0);
    assert_eq!(b.read32(COCPU_CTRL).unwrap() & (1 << 26), 0, "WO trigger bit must self-clear");
}

#[test]
fn chip_reboot_holds_lp_core_until_retriggered() {
    let mut m = esp32s3::machine([0; 6]);
    load(&mut m.bus, &counter_program());
    ulp_riscv_start_hp(&mut m.bus);
    step_until(&mut m.bus, |b| cnt(b) > 100);
    let before = cnt(&mut m.bus);
    m.reboot();
    assert!(m.bus.lp_cpu.is_none(), "chip reset holds the LP core (RTC ram keeps the count)");
    steps(&mut m.bus, 30);
    assert_eq!(cnt(&mut m.bus), before, "held LP core advanced after reboot");
    // Retrigger state transition: timer off (observed), then on.
    rmw(&mut m.bus, ULP_TIMER, |v| v & !(1 << 31));
    steps(&mut m.bus, 5);
    rmw(&mut m.bus, ULP_TIMER, |v| v | (1 << 31));
    step_until(&mut m.bus, |b| cnt(b) > before);
}
