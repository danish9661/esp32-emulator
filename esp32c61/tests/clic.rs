//! Bus-level CLIC delivery: a systimer alarm routed through the interrupt matrix to
//! external line 3 is claimed by the CLIC as ID 19 and taken by the core in CLIC mode
//! (mtvec mode 3, hardware-vectored through mtvt), and the `mintthresh` CSR masks it
//! until the threshold drops below its level.
//!
//! Register facts (IDF v5.5.4): CLIC at 0x2080_0000, control words at 0x2080_1000
//! (`soc/esp32c61/register/soc/clic_reg.h:16-17,74`); external line n is CLIC ID n+16
//! (`CLIC_EXT_INTR_NUM_OFFSET`, clic_reg.h:14); the C61 is a standard-CLIC target
//! (`INTTHRESH_STANDARD` 1, `MINTTHRESH_CSR` 0x347, `MINTSTATUS_CSR` 0xFB1,
//! components/riscv/include/esp_private/interrupt_clic.h:60-66 — the C61 is named
//! alongside the C5 there); priority lives in the CTL byte bits 7:5 with NLBITS 3
//! (clic_reg.h:160-166), so level 1 reads back as `(1 << 5) | 0x1f`
//! (NLBITS_TO_BYTE, same header). The C61 clic_reg.h is identical to the C5's
//! (verified by diff, 2026-12-15) — see C61-DELTA.md.

use emu_core::Bus as _;
use esp32c61::bus::SRAM_LOW;
use esp32c61::periph::src;

const CLIC: u32 = 0x2080_0000;
const CNT: u32 = SRAM_LOW + 0x1000;
const MAIN: u32 = SRAM_LOW + 0x100;
const HANDLER: u32 = SRAM_LOW + 0x200;
const SYSTIMER_INT_CLR: u32 = 0x6000_a06c;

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
fn words_bytes(words: &[u32]) -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() }

/// A machine whose systimer comparator 0 (100 ticks out) is routed to CLIC ID 19 at
/// priority 1, machine mode, hardware-vectored, enabled — programmed over the bus the
/// way the mask ROM programs it (word stores to the control word; byte stores land in
/// the same model lane by lane).
fn armed() -> esp32c61::Machine {
    let mut m = esp32c61::machine([0; 6], 1024);
    // Table at SRAM_LOW: entry 19 holds the handler address (an SHV fetch reads it).
    let mut table = vec![0u32; 48];
    table[19] = HANDLER;
    m.bus.load_bytes(SRAM_LOW, &words_bytes(&table)).unwrap();
    let mut main = Vec::new();
    put_li(&mut main, T0, SRAM_LOW | 3); // mtvec mode 3: CLIC
    main.push(csrw(MTVEC, T0));
    put_li(&mut main, T0, SRAM_LOW);
    main.push(csrw(MTVT, T0));
    main.push(addi(T0, 0, 8)); // mstatus.MIE
    main.push(csrs(MSTATUS, T0));
    main.push(jal0());
    m.bus.load_bytes(MAIN, &words_bytes(&main)).unwrap();
    let mut handler = Vec::new();
    put_li(&mut handler, T0, CNT);
    handler.push(lw(T1, T0, 0));
    handler.push(addi(T1, T1, 1));
    handler.push(sw(T1, T0, 0));
    put_li(&mut handler, T0, SYSTIMER_INT_CLR);
    put_li(&mut handler, T1, 1);
    handler.push(sw(T1, T0, 0));
    handler.push(MRET);
    m.bus.load_bytes(HANDLER, &words_bytes(&handler)).unwrap();

    let s = &mut m.bus.periph.systimer;
    s.conf = (1 << 30) | (1 << 24);
    s.target[0] = 100;
    s.armed[0] = true;
    s.int_ena = 1;
    m.bus.write32(0x6001_0000 + 4 * src::SYSTIMER_T0 as u32, 19).unwrap(); // map value = CLIC ID 19 (line 3 + 16)
    // CTL priority 1 (bits 31:24 = 1<<5), MODE 3 (bits 23:22), SHV (bit 16), IE (bit 8).
    m.bus.write32(CLIC + 0x1000 + 19 * 4, (1 << 5) << 24 | 3 << 22 | 1 << 16 | 1 << 8).unwrap();
    m.cores[0].pc = MAIN;
    m.max_cycles = 200_000;
    m
}

fn cnt(m: &esp32c61::Machine) -> u32 {
    let o = (CNT - SRAM_LOW) as usize;
    u32::from_le_bytes(m.bus.sram[o..o + 4].try_into().unwrap())
}

#[test]
fn systimer_alarm_is_delivered_through_the_clic() {
    let mut m = armed();
    // cliccfg read-modify-write, the mask ROM's first CLIC touch (`normal_boot`):
    // it reads 0x2080_0000, ORs in 3 << 1 and stores back before mtvec is set.
    let cfg = m.bus.read32(CLIC).unwrap();
    m.bus.write32(CLIC, cfg | 3 << 1).unwrap();
    assert_eq!(m.bus.read32(CLIC).unwrap() & 0x1e, 3 << 1);
    // clicinfo: 48 IDs, CTLBITS 3 (clic_reg.h:45-64).
    assert_eq!(m.bus.read32(CLIC + 4).unwrap(), 48 | 3 << 21);

    m.run(200_000);
    assert_eq!(cnt(&m), 1, "the CLIC must claim ID 19 and vector to the handler once");
    assert_eq!(m.cores[0].mcause, 0x8000_0013, "mcause carries the CLIC ID");
    assert_eq!(m.bus.periph.clic.candidate(), None, "the handler cleared the systimer source");
}

#[test]
fn mintthresh_masks_the_claim_until_it_drops() {
    let mut m = armed();
    // Level 1 threshold byte: an equal-level interrupt is not taken (strictly above).
    m.cores[0].mintthresh = (1 << 5) | 0x1f;
    m.run(50_000);
    assert_eq!(cnt(&m), 0, "mintthresh at the interrupt's level must mask it");
    m.cores[0].mintthresh = 0;
    m.run(200_000);
    assert_eq!(cnt(&m), 1, "dropping the threshold lets the same pending level in");
}
