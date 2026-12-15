//! Bus/core-level CLINT_M delivery: guest writes to msip and mtimecmp are taken by the
//! core as CLIC IDs 3 and 7 (the core-local sources), gated by the CLIC IE/level words
//! for those IDs like any external ID, and de-asserted by clearing the source (msip,
//! or mtimecmp written ahead).
//!
//! Register facts (IDF v5.5.4): CLINT_M at 0x2000_0000
//! (`soc/esp32c61/register/soc/reg_base.h:63`), msip +0x0, mtimecmplo/hi +0x4000/+0x4004,
//! mtimectl +0x4010, mtimelo/hi +0xbff8/+0xbffc
//! (`soc/esp32c61/register/soc/clint_reg.h:14,22,30,38,58,66` — the file is identical to
//! the C5's, verified by diff 2026-12-15); the mtimeload pair at +0x4008/+0x400c and the
//! SAM/EN-reset detail are carried from the esp32c5 `ClintM` pattern and are not
//! re-sourced from a C61 TRM here (see C61-DELTA.md). `mtime` is modelled at CPU rate
//! (see `MTIME_HZ` in periph.rs), so 100_000 mtime ticks below are 100_000 bus cycles.

use emu_core::Bus as _;
use esp32c61::bus::SRAM_LOW;

const CLIC: u32 = 0x2080_0000;
const CLINT: u32 = 0x2000_0000;
const CNT_SW: u32 = SRAM_LOW + 0x1000;
const CNT_TMR: u32 = SRAM_LOW + 0x1010;
const MAIN: u32 = SRAM_LOW + 0x100;
const HANDLER_SW: u32 = SRAM_LOW + 0x200;
const HANDLER_TMR: u32 = SRAM_LOW + 0x300;

const T0: u32 = 5;
const T1: u32 = 6;
fn lui(rd: u32, imm20: u32) -> u32 { ((imm20 & 0xFFFFF) << 12) | (rd << 7) | 0x37 }
fn addi(rd: u32, rs1: u32, imm: i32) -> u32 { (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13 }
fn lw(rd: u32, rs1: u32, off: i32) -> u32 { (((off as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03 }
fn sw(rs2: u32, rs1: u32, off: i32) -> u32 { ((((off as u32) >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | (((off as u32) & 0x1F) << 7) | 0x23 }
fn jal0() -> u32 { 0x0000_006f }
fn csrw(csr: u32, rs1: u32) -> u32 { ((csr & 0xFFF) << 20) | (rs1 << 15) | (1 << 12) | 0x73 }
fn csrs(csr: u32, rs1: u32) -> u32 { ((csr & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | 0x73 }
const MRET: u32 = 0x3020_0073;
const MTVEC: u32 = 0x305;
const MTVT: u32 = 0x307;
const MSTATUS: u32 = 0x300;

fn put_li(code: &mut Vec<u32>, rd: u32, v: u32) {
    let hi = v.wrapping_add(0x800) >> 12;
    let lo = v.wrapping_sub(hi << 12) as i32;
    code.push(lui(rd, hi));
    code.push(addi(rd, rd, lo));
}
fn bytes(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

fn bump_handler(code: &mut Vec<u32>, cnt: u32) {
    put_li(code, T0, cnt);
    code.push(lw(T1, T0, 0));
    code.push(addi(T1, T1, 1));
    code.push(sw(T1, T0, 0));
}

/// A machine in CLIC mode (mtvec mode 3, hardware-vectored through mtvt), machine mode,
/// MIE set. `main_extra` runs after that setup, then the core loops forever. The software
/// handler (table[3]) counts and clears msip; the timer handler (table[7]) counts and
/// writes mtimecmp ahead to MAX (the de-assert).
fn armed(main_extra: &[u32]) -> esp32c61::Machine {
    let mut m = esp32c61::machine([0; 6], 1024);
    let mut table = vec![0u32; 48];
    table[3] = HANDLER_SW;
    table[7] = HANDLER_TMR;
    m.bus.load_bytes(SRAM_LOW, &bytes(&table)).unwrap();
    let mut main = Vec::new();
    put_li(&mut main, T0, SRAM_LOW | 3); // mtvec mode 3: CLIC
    main.push(csrw(MTVEC, T0));
    put_li(&mut main, T0, SRAM_LOW);
    main.push(csrw(MTVT, T0));
    main.push(addi(T0, 0, 8)); // mstatus.MIE
    main.push(csrs(MSTATUS, T0));
    main.extend_from_slice(main_extra);
    main.push(jal0());
    m.bus.load_bytes(MAIN, &bytes(&main)).unwrap();

    let mut sw_h = Vec::new();
    bump_handler(&mut sw_h, CNT_SW);
    put_li(&mut sw_h, T0, CLINT);
    put_li(&mut sw_h, T1, 0);
    sw_h.push(sw(T1, T0, 0)); // clear msip
    sw_h.push(MRET);
    m.bus.load_bytes(HANDLER_SW, &bytes(&sw_h)).unwrap();

    let mut tm_h = Vec::new();
    bump_handler(&mut tm_h, CNT_TMR);
    put_li(&mut tm_h, T0, CLINT + 0x4000);
    put_li(&mut tm_h, T1, 0xffff_ffff);
    tm_h.push(sw(T1, T0, 0)); // mtimecmplo = MAX: timer pending drops
    tm_h.push(sw(T1, T0, 4)); // mtimecmphi = MAX
    tm_h.push(MRET);
    m.bus.load_bytes(HANDLER_TMR, &bytes(&tm_h)).unwrap();

    m.cores[0].pc = MAIN;
    m.max_cycles = 2_000_000;
    m
}

/// CLIC control word for `id`: level 1, machine mode, SHV, IE (bits as in tests/clic.rs).
fn clic_enable(m: &mut esp32c61::Machine, id: u32) {
    m.bus.write32(CLIC + 0x1000 + id * 4, (1 << 5) << 24 | 3 << 22 | 1 << 16 | 1 << 8).unwrap();
}
fn cnt(m: &esp32c61::Machine, at: u32) -> u32 {
    let o = (at - SRAM_LOW) as usize;
    u32::from_le_bytes(m.bus.sram[o..o + 4].try_into().unwrap())
}
fn mtime(m: &mut esp32c61::Machine) -> u64 {
    m.bus.read32(CLINT + 0xbff8).unwrap() as u64 | ((m.bus.read32(CLINT + 0xbffc).unwrap() as u64) << 32)
}
fn load_mtime(m: &mut esp32c61::Machine, v: u64) {
    m.bus.write32(CLINT + 0x400c, (v >> 32) as u32).unwrap();
    m.bus.write32(CLINT + 0x4008, v as u32).unwrap();
}
fn set_cmp(m: &mut esp32c61::Machine, v: u64) {
    // hi first, so no intermediate compare value can expire early.
    m.bus.write32(CLINT + 0x4004, (v >> 32) as u32).unwrap();
    m.bus.write32(CLINT + 0x4000, v as u32).unwrap();
}

#[test]
fn msip_write_delivers_software_interrupt_id3() {
    let mut main = Vec::new();
    put_li(&mut main, T0, CLINT);
    put_li(&mut main, T1, 1);
    main.push(sw(T1, T0, 0)); // msip = 1: software interrupt pending
    let mut m = armed(&main);
    clic_enable(&mut m, 3);
    assert_eq!(m.bus.periph.clic.candidate(), None, "nothing pending before the guest writes msip");

    m.run(200_000);
    assert_eq!(cnt(&m, CNT_SW), 1, "the guest msip write must be taken once");
    assert_eq!(cnt(&m, CNT_TMR), 0);
    assert_eq!(m.cores[0].mcause, 0x8000_0003, "mcause carries CLIC ID 3, not an external line");
    assert_eq!(m.bus.read32(CLINT).unwrap(), 0, "the handler cleared msip");
    assert_eq!(m.bus.periph.clic.candidate(), None, "no re-delivery after the clear");
}

#[test]
fn mtimecmp_in_future_fires_id7_after_ticks() {
    let mut m = armed(&[]);
    clic_enable(&mut m, 7);
    load_mtime(&mut m, 0);
    set_cmp(&mut m, 100_000);

    m.run(50_000);
    assert_eq!(cnt(&m, CNT_TMR), 0, "mtime has not reached the compare yet");
    m.run(300_000);
    assert_eq!(cnt(&m, CNT_TMR), 1, "crossing mtimecmp must fire the timer interrupt once");
    assert_eq!(m.cores[0].mcause, 0x8000_0007, "mcause carries CLIC ID 7");
    assert_eq!(cnt(&m, CNT_SW), 0);
    assert!(mtime(&mut m) >= 100_000, "mtime kept counting past the compare");
}

#[test]
fn mtimecmp_in_past_fires_id7() {
    let mut m = armed(&[]);
    clic_enable(&mut m, 7);
    load_mtime(&mut m, 1000);
    set_cmp(&mut m, 500); // already expired: mtip pending at once

    m.bus.periph.refresh_lines();
    assert!(m.bus.periph.clic.pending(7), "a past compare reads back as clicintip[7] pending");
    m.run(200_000);
    assert_eq!(cnt(&m, CNT_TMR), 1, "the expired compare must be taken once");
    assert_eq!(m.cores[0].mcause, 0x8000_0007);
}

#[test]
fn mtip_clears_on_cmp_write_ahead_and_ie_gates_the_candidate() {
    let mut m = esp32c61::machine([0; 6], 1024);
    load_mtime(&mut m, 1000);
    set_cmp(&mut m, 500);
    m.bus.periph.refresh_lines();
    assert_eq!(m.bus.read32(CLIC + 0x1000 + 7 * 4).unwrap() & 1, 1, "clicintip[7] pending");
    assert_eq!(m.bus.periph.clic.candidate(), None, "IE[7] clear: pending but not a candidate");

    clic_enable(&mut m, 7);
    assert_eq!(m.bus.periph.clic.candidate().map(|(id, _)| id), Some(7));
    set_cmp(&mut m, 2000); // ahead of mtime=1000
    m.bus.periph.refresh_lines();
    assert_eq!(m.bus.read32(CLIC + 0x1000 + 7 * 4).unwrap() & 1, 0, "write-ahead de-asserts clicintip[7]");
    assert_eq!(m.bus.periph.clic.candidate(), None);
}

#[test]
fn mtime_load_readback_is_monotonic_and_sam_latches() {
    let mut m = esp32c61::machine([0; 6], 1024);
    assert_eq!(mtime(&mut m), 0);
    load_mtime(&mut m, 0x1_ffff_fff0);
    assert_eq!(mtime(&mut m), 0x1_ffff_fff0);
    m.bus.tick(0x20);
    assert_eq!(mtime(&mut m), 0x2_0000_0010, "the counter carried into the high half");
    let before = mtime(&mut m);
    m.bus.tick(100);
    assert_eq!(mtime(&mut m), before + 100);

    // MTIME_SAM=1: reading mtimelo samples the upper half; a boundary crossed before the
    // mtimehi read still returns the sampled (old) high half.
    load_mtime(&mut m, 0x0_ffff_fff8);
    m.bus.write32(CLINT + 0x4010, (1 << 4) | 1).unwrap();
    assert_eq!(m.bus.read32(CLINT + 0xbff8).unwrap(), 0xffff_fff8);
    m.bus.tick(16);
    assert_eq!(m.bus.read32(CLINT + 0xbffc).unwrap(), 0, "sampled high half, not the live carry");
    m.bus.write32(CLINT + 0x4010, 1).unwrap();
    assert_eq!(mtime(&mut m), 0x1_0000_0008, "SAM=0 reads the live counter again");
}
