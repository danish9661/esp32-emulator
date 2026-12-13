//! Targeted FPU arithmetic on the ESP32-S31 core (RV32IMAFC): exact add/sub/mul
//! and int<->float conversions plus an flw/fsw round-trip, hand-encoded
//! (RV32F encodings: opcode OP-FP 0x53; funct7 0x00 fadd.s, 0x04 fsub.s,
//! 0x08 fmul.s, 0x68 fcvt.s.w, 0x60 fcvt.w.s; OP-FLOAD 0x07 / OP-FSTORE 0x27
//! funct3 010 — matching decode.rs:440-460). The broad rounding/flag matrix
//! lives in semantics.rs (`f_arithmetic_rounds_flags_and_canonicalises`, P4
//! core); this cell pins the S31 core's F datapath with exact results.
use riscv_rv32::state::{csr, mstatus};
use riscv_rv32::{step, Cpu, FlatRam};

const BASE: u32 = 0x4038_0000;
const DATA: u32 = BASE + 0x800;

fn fop(rd: u32, rs1: u32, rs2: u32, funct7: u32) -> u32 {
    (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (rd << 7) | 0x53
}
fn flw(rd: u32, rs1: u32) -> u32 { (rs1 << 15) | (2 << 12) | (rd << 7) | 0x07 }
fn fsw(rs2: u32, rs1: u32) -> u32 { (rs2 << 20) | (rs1 << 15) | (2 << 12) | 0x27 }

#[test]
fn s31_fpu_exact_arithmetic_and_conversions() {
    let mut cpu = Cpu::new_esp32s31();
    assert_ne!(cpu.read_csr(csr::MISA) & (1 << 5), 0, "S31 misa carries F");
    assert!(cpu.has_f());
    // f1 = fcvt.s.w x11(-7); f2 = fcvt.s.w x12(3); f3 = fadd f1+f2; f4 = fsub f2-f1;
    // f5 = fmul f1*f2; x13 = fcvt.w.s f5; fsw f5,0(x10); flw f6,0(x10)
    let prog: [u32; 8] = [
        fop(1, 11, 0, 0x68),  // fcvt.s.w f1, x11
        fop(2, 12, 0, 0x68),  // fcvt.s.w f2, x12
        fop(3, 1, 2, 0x00),   // fadd.s f3, f1, f2
        fop(4, 2, 1, 0x04),   // fsub.s f4, f2, f1
        fop(5, 1, 2, 0x08),   // fmul.s f5, f1, f2
        fop(13, 5, 0, 0x60),  // fcvt.w.s x13, f5
        fsw(5, 10),
        flw(6, 10),
    ];
    let mut ram = FlatRam::new(BASE, 64 * 1024);
    for (i, w) in prog.iter().enumerate() {
        ram.mem[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    cpu.pc = BASE;
    cpu.write_csr(csr::MSTATUS, cpu.mstatus | mstatus::FS_INITIAL);
    cpu.x[11] = (-7i32) as u32;
    cpu.x[12] = 3;
    cpu.x[10] = DATA;
    for _ in 0..8 { step(&mut cpu, &mut ram).unwrap(); }
    assert_eq!(cpu.f[1], (-7.0f32).to_bits());
    assert_eq!(cpu.f[2], 3.0f32.to_bits());
    assert_eq!(cpu.f[3], (-4.0f32).to_bits(), "fadd.s -7 + 3");
    assert_eq!(cpu.f[4], 10.0f32.to_bits(), "fsub.s 3 - -7");
    assert_eq!(cpu.f[5], (-21.0f32).to_bits(), "fmul.s -7 * 3");
    assert_eq!(cpu.x[13], (-21i32) as u32, "fcvt.w.s back to int");
    assert_eq!(cpu.f[6], cpu.f[5], "flw/fsw moved the bits unchanged");
    let stored = u32::from_le_bytes(ram.mem[0x800..0x804].try_into().unwrap());
    assert_eq!(stored, cpu.f[5]);
    assert_eq!(cpu.fcsr, 0, "all results exact: no accrued flags");
    assert_eq!(cpu.pc, BASE + 32);
}
