//! Directed S8 reductions, checked against both the table executor and a scalar dot product.
use super::*;

struct Case {
    name: String,
    x: [i8; 16],
    y: [i8; 16],
    initial: i64,
}

pub(super) fn run_tests() -> u32 {
    use crate::pie::Role::{As, Imm, Qu, Qx, Qy};

    let mut cases = Vec::new();
    // Every lane must reach the reduction, including both widening-multiply halves.
    for lane in 0..16 {
        let mut x = [0; 16];
        let mut y = [0; 16];
        x[lane] = -128;
        y[lane] = if lane % 2 == 0 { -128 } else { 127 };
        cases.push(Case { name: format!("lane-{lane}"), x, y, initial: 0 });
    }
    let high = (1i64 << 39) - 1;
    let low = -(1i64 << 39);
    for (name, x, y, initial) in [
        ("maximum-dot", [-128; 16], [-128; 16], 0),
        ("negative-dot", [-128; 16], [127; 16], 0),
        ("saturate-high", [-128; 16], [-128; 16], high - 1),
        ("saturate-low", [-128; 16], [127; 16], low + 1),
        ("just-below-high", [-128; 16], [-128; 16], high - 262_145),
        ("just-above-low", [-128; 16], [127; 16], low + 260_097),
    ] {
        cases.push(Case { name: name.into(), x, y, initial });
    }

    let mut tests = 0;
    // The load form must multiply the old operands even when Qu replaces Qx or Qy.
    for load_q in [None, Some(0), Some(1), Some(2)] {
        let encoded = match load_q {
            None => asm::pie("ee.vmulas.s8.accx", &[(Qx, 0), (Qy, 1)]),
            Some(q) => asm::pie("ee.vmulas.s8.accx.ld.ip",
                &[(Qx, 0), (Qy, 1), (Qu, q), (As, 4), (Imm, 16)]),
        };
        let mut bytes = [0; 4];
        bytes[..encoded.len()].copy_from_slice(&encoded);
        let decoded = crate::decode::decode(BASE, bytes);
        assert_eq!(decoded.op, Op::Pie);
        let mut block = [BlockInsn {
            insn: decoded, max_ar: crate::exec::max_ar(&decoded), straddle: false, off: 0,
        }, insn(Op::Nop)];
        let mut cc = CodeCache::new(0).unwrap();
        let code = compile(&mut cc, &mut block, BASE, true).expect("S8 dot must compile");
        for _ in 0..HOT { ready(&cc, code, 0); }
        assert!(ready(&cc, code, 0));

        for case in &cases {
            // One instruction takes the checked body; two take the whole-block body.
            for budget in [1, 2] {
                let context = format!("S8 {} load_q={load_q:?} budget={budget}", case.name);
                CONTEXT.with(|c| *c.borrow_mut() = context.clone());
                let (mut reference, mut actual) = (cpu(0), cpu(0));
                for c in [&mut reference, &mut actual] {
                    c.cpenable = 1 << 3;
                    c.qr[0] = u128::from_le_bytes(case.x.map(|v| v as u8));
                    c.qr[1] = u128::from_le_bytes(case.y.map(|v| v as u8));
                    // The unused high bits must be ignored on read and cleared on write.
                    c.accx = [case.initial as u32, ((case.initial >> 32) & 0xff) as u32 | 0xa5a5_a500];
                    c.set_ar(4, BASE + 0x1000);
                }
                let (mut reference_ram, mut actual_ram) = (Ram::new(true, false), Ram::new(true, false));
                let fm = actual_ram.fast_mem();
                // SAFETY: code is ready, entry zero is valid and both helpers and mapping
                // belong to the exclusively borrowed test bus.
                let result = unsafe {
                    run(&cc, code, &mut actual, &mut actual_ram, &Helpers::new::<Ram>(), budget, 0, fm)
                };
                assert_eq!(result & 0xffff, budget, "{context}");
                assert!(actual.jit_trap.is_none(), "{context}");
                for bi in block.iter().take(budget as usize) {
                    let mut instruction = bi.insn;
                    if instruction.op == Op::Pie {
                        // Clear the packed marker: use the independent table executor.
                        instruction.r = 0;
                    }
                    exec_insn(&mut reference, &mut reference_ram, &instruction).unwrap();
                }
                same(&reference, &actual);

                let dot: i64 = case.x.iter().zip(&case.y)
                    .map(|(&x, &y)| i64::from(x) * i64::from(y)).sum();
                let expected = (case.initial + dot).clamp(low, high);
                assert_eq!(actual.accx, [expected as u32, ((expected >> 32) & 0xff) as u32], "{context}");
                assert_eq!(reference_ram.ram.mem, actual_ram.ram.mem, "{context}");
                tests += 1;
            }
        }
    }
    tests
}

fn decoded(name: &str, operands: &[(crate::pie::Role, i32)]) -> BlockInsn {
    let encoded = asm::pie(name, operands);
    let mut bytes = [0; 4];
    bytes[..encoded.len()].copy_from_slice(&encoded);
    let i = crate::decode::decode(BASE, bytes);
    BlockInsn { insn: i, max_ar: crate::exec::max_ar(&i), straddle: false, off: 0 }
}

/// Keep the backing allocation valid while limiting only the published fast mapping.
/// The slow bus can still serve every load, so these cases check fallback without an
/// out-of-allocation access even if a range check regresses.
fn whole_block(mut block: Vec<BlockInsn>, span: u32, setup: impl Fn(&mut Cpu)) -> (Cpu, u32) {
    let n = block.len() as u32;
    let mut cc = CodeCache::new(0).unwrap();
    let code = compile(&mut cc, &mut block, BASE, true).expect("PIE block must compile");
    for _ in 0..HOT { ready(&cc, code, 0); }
    assert!(ready(&cc, code, 0));
    let (mut reference, mut actual) = (cpu(0), cpu(0));
    for c in [&mut reference, &mut actual] {
        c.cpenable = 1 << 3;
        c.blocks.observed = true; // Exercise the emitted whole block, without region formation.
        setup(c);
    }
    let (mut ra, mut rb) = (Ram::new(true, false), Ram::new(true, false));
    rb.tlb[tlb_index(BASE)].hi = BASE + span;
    rb.tlb[tlb_index(BASE)].span = span;
    let mut retired = 0;
    while retired < n {
        let fm = rb.fast_mem();
        // SAFETY: this is a sequential instruction boundary in the ready block and the
        // helper table belongs to this live test bus. Memory helpers may return early.
        let result = unsafe { run(&cc, code, &mut actual, &mut rb, &Helpers::new::<Ram>(), n - retired, retired, fm) };
        let done = result & 0xffff;
        assert!(done > 0 && done <= n - retired);
        assert!(actual.jit_trap.is_none());
        retired += done;
    }
    for bi in &block {
        let mut i = bi.insn;
        i.r = 0; // Independent table executor, rather than packed PIE operands.
        exec_insn(&mut reference, &mut ra, &i).unwrap();
    }
    same(&reference, &actual);
    assert_eq!(ra.ram.mem, rb.ram.mem);
    (actual, rb.slow_reads)
}

pub(super) fn held_and_coalesced() -> u32 {
    use crate::pie::Role::{As, Imm, Qu, Qx, Qy};
    let mut cases = 0;
    for w in [8, 16] {
        for preceding in [10, 62, 63, 64] {
            for loads in [1, 2] {
                for span in [0, 65536] {
                    let mut block = vec![decoded("ee.zero.accx", &[])];
                    for _ in 0..preceding {
                        block.push(decoded(&format!("ee.vmulas.s{w}.accx"), &[(Qx, 0), (Qy, 1)]));
                    }
                    for _ in 0..loads {
                        block.push(decoded(&format!("ee.vmulas.s{w}.accx.ld.ip"),
                            &[(Qx, 0), (Qy, 1), (Qu, 2), (As, 4), (Imm, 16)]));
                    }
                    let (actual, reads) = whole_block(block, span, |c| {
                        c.accx = [0xaabb_ccdd, 0x77];
                        let lanes = if w == 8 { [100u8; 16] } else {
                            let mut lanes = [0; 16];
                            for lane in lanes.as_chunks_mut::<2>().0 { lane.copy_from_slice(&100i16.to_le_bytes()); }
                            lanes
                        };
                        c.qr[0] = u128::from_le_bytes(lanes);
                        c.qr[1] = c.qr[0];
                        c.set_ar(4, BASE + 0x1000);
                    });
                    let expected = (128 / w) * 10000 * (preceding + loads);
                    assert_eq!(actual.accx, [expected, 0]);
                    if span == 0 { assert!(reads > 0, "must execute the slow load path"); }
                    cases += 1;
                }
            }
        }
    }
    for loads in [2, 3, 4] {
        for inside in 1..loads {
            let mut block = vec![decoded("ee.zero.accx", &[])];
            for q in 0..loads {
                block.push(decoded("ee.vld.128.ip", &[(Qu, q), (As, 4), (Imm, 16)]));
            }
            let (_, reads) = whole_block(block, 0x1000 + inside as u32 * 16,
                |c| c.set_ar(4, BASE + 0x1000));
            assert!(reads > 0, "a run beyond the fast mapping must use the slow bus");
            cases += 1;
        }
    }
    cases
}

/// ZeroQacc clears both QACC halves; MoviA moves Qs lane Sel into Au, against the table executor.
pub(super) fn misc_reg() -> u32 {
    use crate::pie::Role::{Au, Qs, Sel};
    let mut cases = 0;
    whole_block(vec![decoded("ee.zero.qacc", &[]), insn(Op::Nop)], 65536, |c| {
        c.qacc_l = [1, 2, 3, 4, 5];
        c.qacc_h = [u32::MAX, 7, 8, 9, 10];
    });
    cases += 1;
    let pack32 = |lanes: [i32; 4]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u32 as u128) << (32 * k)));
    for sel in 0..4 {
        whole_block(vec![decoded("ee.movi.32.a", &[(Qs, 0), (Au, 5), (Sel, sel)]), insn(Op::Nop)], 65536, |c| {
            c.qr[0] = pack32([0x1122_3344_u32 as i32, -1, i32::MIN, 77]);
            c.set_ar(5, 9);
        });
        cases += 1;
    }
    cases
}

/// Vrelu/Vprelu: non-positive lanes scaled by Ax / per-lane Qy, shifted by Ay; positive lanes
/// and zero stay exact, against the table executor.
pub(super) fn relu_prelu() -> u32 {
    use crate::pie::Role::{Ax, Ay, Qs, Qx, Qy, Qz};
    let mut cases = 0;
    let pack8 = |lanes: [i8; 16]| u128::from_le_bytes(lanes.map(|v| v as u8));
    let pack16 = |lanes: [i16; 8]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u16 as u128) << (16 * k)));
    for (name, x8, x16) in [
        ("ee.vrelu.s8", [-128i8, -1, 0, 1, 127, -128, 5, -5, 0, 100, -100, 2, -2, 63, -64, 127],
            [0i16; 8]),
        ("ee.vrelu.s16", [0i8; 16],
            [-32768i16, -1, 0, 1, 32767, -12345, 222, -222]),
    ] {
        for (ax, ay) in [(0x7fu32, 0u32), (0xffff_ff80, 5), (0x81, 63), (0xffff_8000, 31)] {
            let (x8, x16) = (x8, x16);
            whole_block(vec![decoded(name, &[(Qs, 0), (Ax, 5), (Ay, 6)]), insn(Op::Nop)], 65536, |c| {
                c.qr[0] = if name.ends_with("s8") { pack8(x8) } else { pack16(x16) };
                c.set_ar(5, ax);
                c.set_ar(6, ay);
            });
            cases += 1;
        }
    }
    for (name, x8, y8, x16, y16) in [
        ("ee.vprelu.s8", [-128i8, -1, 0, 1, 127, -64, 5, -5, 0, 100, -100, 2, -2, 63, -64, 127],
            [-128i8, 127, 5, 5, 5, -2, 5, 5, 5, 5, 3, 5, 5, 5, 5, 5], [0i16; 8], [0i16; 8]),
        ("ee.vprelu.s16", [0i8; 16], [0i8; 16],
            [-32768i16, -1, 0, 1, 32767, -12345, 222, -222], [32767i16, -32768, 9, 9, 9, -3, 9, 9]),
    ] {
        for ay in [0u32, 1, 7, 63] {
            whole_block(vec![decoded(name, &[(Qz, 2), (Qx, 0), (Qy, 1), (Ay, 6)]), insn(Op::Nop)], 65536, |c| {
                if name.ends_with("s8") { c.qr[0] = pack8(x8); c.qr[1] = pack8(y8); } else { c.qr[0] = pack16(x16); c.qr[1] = pack16(y16); }
                c.set_ar(6, ay);
            });
            cases += 1;
        }
    }
    cases
}

/// ee.cmul.s16 (register form): both Sel halves and the conjugate bit, SAR edges, preserved
/// Qz lanes, and Qz aliasing Qx, against the table executor.
pub(super) fn cmul_s16() -> u32 {
    use crate::pie::Role::{Qz, Qx, Qy, Sel};
    let mut cases = 0;
    let pack16 = |lanes: [i16; 8]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u16 as u128) << (16 * k)));
    let pack32 = |lanes: [u32; 4]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u128) << (32 * k)));
    let x = [-32768i16, 32767, -1, 2, 12345, -222, 0, 999];
    let y = [32767i16, -32768, -3, 4, -9999, 777, 5, -6];
    for sel in 0..4 {
        for sar in [0u32, 1, 15, 31, 63] {
            for qz in [2, 0] {
                whole_block(vec![decoded("ee.cmul.s16", &[(Qz, qz), (Qx, 0), (Qy, 1), (Sel, sel)]), insn(Op::Nop)], 65536, |c| {
                    c.sar = sar;
                    c.qr[0] = pack16(x);
                    c.qr[1] = pack16(y);
                    c.qr[2] = pack32([0xdead_0001, 0xdead_0002, 0xdead_0003, 0xdead_0004]);
                });
                cases += 1;
            }
        }
    }
    cases
}

/// Vzip/Vunzip at every lane width, in place, against the table executor (every byte of the
/// two source registers is distinct, so any lane permutation shows).
pub(super) fn zip_unzip() -> u32 {
    use crate::pie::Role::{Qs0, Qs1};
    let mut cases = 0;
    let a = u128::from_le_bytes(std::array::from_fn(|k| k as u8));
    let b = u128::from_le_bytes(std::array::from_fn(|k| 0xa0u8.wrapping_add(k as u8)));
    for name in ["ee.vzip.8", "ee.vzip.16", "ee.vzip.32", "ee.vunzip.8", "ee.vunzip.16", "ee.vunzip.32"] {
        for (q0, q1) in [(0, 1), (1, 0), (0, 0)] {
            whole_block(vec![decoded(name, &[(Qs0, q0), (Qs1, q1)]), insn(Op::Nop)], 65536, |c| {
                c.qr[0] = a;
                c.qr[1] = b;
            });
            cases += 1;
        }
    }
    cases
}

/// ee.fft.r2bf.s16: both Sel splices, wrapping s16 add/sub lanes, destinations aliasing the
/// sources, against the (current-semantics) table executor.
pub(super) fn r2bf() -> u32 {
    use crate::pie::Role::{Qa0, Qa1, Qx, Qy, Sel};
    let mut cases = 0;
    let pack16 = |lanes: [i16; 8]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u16 as u128) << (16 * k)));
    let x = [-32768i16, 32767, -1, 2, 100, -200, 300, -400];
    let y = [32767i16, -32768, 5, -6, 700, 800, -900, 1000];
    for sel in 0..2 {
        for (q0, q1) in [(2, 3), (0, 1), (1, 0)] {
            whole_block(vec![decoded("ee.fft.r2bf.s16", &[(Qa0, q0), (Qa1, q1), (Qx, 0), (Qy, 1), (Sel, sel)]), insn(Op::Nop)], 65536, |c| {
                c.qr[0] = pack16(x);
                c.qr[1] = pack16(y);
            });
            cases += 1;
        }
    }
    cases
}

/// ee.slci.2q / ee.srci.2q at byte shifts 1, 2 and 16 (the >=128-bit cases), against the
/// table executor.
pub(super) fn slc_src_i() -> u32 {
    use crate::pie::Role::{Qs0, Qs1, Sar};
    let mut cases = 0;
    let a = u128::from_le_bytes(std::array::from_fn(|k| k as u8));
    let b = u128::from_le_bytes(std::array::from_fn(|k| 0xa0u8.wrapping_add(k as u8)));
    for name in ["ee.slci.2q", "ee.srci.2q"] {
        for sar in [0, 1, 7, 15] {
            whole_block(vec![decoded(name, &[(Qs0, 0), (Qs1, 1), (Sar, sar)]), insn(Op::Nop)], 65536, |c| {
                c.qr[0] = a;
                c.qr[1] = b;
            });
            cases += 1;
        }
    }
    cases
}

/// ee.srs.accx: ACCX extremes (with junk above bit 39 in memory), shift masking, saturating
/// Au write, and Au aliasing the shift register, against the table executor.
pub(super) fn srs_accx() -> u32 {
    use crate::pie::Role::{Au, As};
    let mut cases = 0;
    for v in [(1i64 << 39) - 1, -(1i64 << 39), 0, -1, 12345] {
        for sh in [0u32, 1, 31, 32, 63, 64] {
            for au in [5u8, 4] {
                whole_block(vec![decoded("ee.srs.accx", &[(Au, au as i32), (As, 4)]), insn(Op::Nop)], 65536, |c| {
                    c.accx = [v as u32, ((v >> 32) & 0xff) as u32 | 0xa5a5_a500];
                    c.set_ar(4, sh);
                    c.set_ar(5, 9);
                });
                cases += 1;
            }
        }
    }
    cases
}

/// Arith .ld.incp/.st.incp forms: through the fast mapping (span 64K) and through the
/// interpreter fallback (span 0), with dst aliasing Qx and, for stores, Qv aliasing dst
/// (the stored value is then the new result, as in exec_table).
pub(super) fn arith_ld_st() -> u32 {
    use crate::pie::Role::{As, Qa, Qu, Qv, Qx, Qy, Qz};
    let mut cases = 0;
    let a = u128::from_le_bytes(std::array::from_fn(|k| (k as u8).wrapping_mul(7).wrapping_add(1)));
    let b = u128::from_le_bytes(std::array::from_fn(|k| 0xf0u8.wrapping_sub(k as u8)));
    let preset = u128::from_le_bytes([0x5a; 16]);
    // (name, destination role is Qz)
    for (name, is_qz) in [
        ("ee.vadds.s8.ld.incp", false), ("ee.vsubs.s16.ld.incp", false), ("ee.vadds.s32.ld.incp", false),
        ("ee.vmul.s8.ld.incp", true), ("ee.vmul.u16.ld.incp", true), ("ee.vmax.s32.ld.incp", false),
        ("ee.vmin.s32.ld.incp", false),
    ] {
        for span in [65536, 0] {
            for dst in [2, 0] {
                let drole = if is_qz { Qz } else { Qa };
                let fields = [(Qu, 3), (As, 4), (drole, dst), (Qx, 0), (Qy, 1)];
                whole_block(vec![decoded(name, &fields), insn(Op::Nop)], span, |c| {
                    c.qr[0] = a;
                    c.qr[1] = b;
                    c.qr[3] = preset;
                    c.sar = 3;
                    c.set_ar(4, BASE + 0x1000);
                });
                cases += 1;
            }
        }
    }
    for (name, is_qz) in [
        ("ee.vmin.s8.st.incp", false), ("ee.vadds.s16.st.incp", false), ("ee.vsubs.s32.st.incp", false),
        ("ee.vmul.s16.st.incp", true), ("ee.vmax.s16.st.incp", false),
    ] {
        for span in [65536, 0] {
            for (dst, qv) in [(2, 3), (0, 1), (3, 3)] {
                let drole = if is_qz { Qz } else { Qa };
                let fields = [(Qv, qv), (As, 4), (drole, dst), (Qx, 0), (Qy, 1)];
                whole_block(vec![decoded(name, &fields), insn(Op::Nop)], span, |c| {
                    c.qr[0] = a;
                    c.qr[1] = b;
                    c.qr[3] = preset;
                    c.sar = 3;
                    c.set_ar(4, BASE + 0x1000);
                });
                cases += 1;
            }
        }
    }
    cases
}

/// Vld/Vst.128.xp post-increment by Ad, and LdUsar setting sar_byte from the unaligned
/// address, over fast and fallback spans, against the table executor.
pub(super) fn vmem_xp_usar() -> u32 {
    use crate::pie::Role::{Ad, As, Imm, Qu, Qv};
    let mut cases = 0;
    let preset = u128::from_le_bytes([0x3c; 16]);
    for span in [65536, 0] {
        whole_block(vec![decoded("ee.vld.128.xp", &[(Qu, 2), (As, 4), (Ad, 6)]), insn(Op::Nop)], span, |c| {
            c.set_ar(4, BASE + 0x1000);
            c.set_ar(6, 48);
        });
        cases += 1;
        whole_block(vec![decoded("ee.vst.128.xp", &[(Qv, 1), (As, 4), (Ad, 6)]), insn(Op::Nop)], span, |c| {
            c.qr[1] = preset;
            c.set_ar(4, BASE + 0x1000);
            c.set_ar(6, 48);
        });
        cases += 1;
        whole_block(vec![decoded("ee.ld.128.usar.ip", &[(Qu, 2), (As, 4), (Imm, 16)]), insn(Op::Nop)], span, |c| {
            c.sar_byte = 3;
            c.set_ar(4, BASE + 0x1007);
        });
        cases += 1;
        whole_block(vec![decoded("ee.ld.128.usar.xp", &[(Qu, 2), (As, 4), (Ad, 6)]), insn(Op::Nop)], span, |c| {
            c.sar_byte = 1;
            c.set_ar(4, BASE + 0x100f);
            c.set_ar(6, 32);
        });
        cases += 1;
    }
    cases
}

/// ld.qr/st.qr at signed immediate offsets, and ee.src.q.ld.ip/.xp (Qs0 commit, Qu load,
/// post), over fast and fallback spans, against the table executor.
pub(super) fn qr_srcq_ld() -> u32 {
    use crate::pie::Role::{Ad, As, Imm, Qu, Qs, Qs0, Qs1};
    let mut cases = 0;
    let a = u128::from_le_bytes(std::array::from_fn(|k| k as u8));
    let b = u128::from_le_bytes(std::array::from_fn(|k| 0xa0u8.wrapping_add(k as u8)));
    for span in [65536, 0] {
        for imm in [-32, 0, 48] {
            whole_block(vec![decoded("ld.qr", &[(Qu, 2), (As, 4), (Imm, imm)]), insn(Op::Nop)], span, |c| {
                c.set_ar(4, BASE + 0x1010);
            });
            cases += 1;
            whole_block(vec![decoded("st.qr", &[(Qs, 1), (As, 4), (Imm, imm)]), insn(Op::Nop)], span, |c| {
                c.qr[1] = b;
                c.set_ar(4, BASE + 0x1010);
            });
            cases += 1;
        }
        for sar_byte in [0u32, 5, 15] {
            whole_block(vec![decoded("ee.src.q.ld.ip", &[(Qu, 2), (As, 4), (Imm, 16), (Qs0, 0), (Qs1, 1)]), insn(Op::Nop)], span, |c| {
                c.qr[0] = a;
                c.qr[1] = b;
                c.sar_byte = sar_byte;
                c.set_ar(4, BASE + 0x1000);
            });
            cases += 1;
            whole_block(vec![decoded("ee.src.q.ld.xp", &[(Qu, 2), (As, 4), (Ad, 6), (Qs0, 0), (Qs1, 1)]), insn(Op::Nop)], span, |c| {
                c.qr[0] = a;
                c.qr[1] = b;
                c.sar_byte = sar_byte;
                c.set_ar(4, BASE + 0x1000);
                c.set_ar(6, 32);
            });
            cases += 1;
        }
    }
    cases
}

/// ee.vldbc.8/16/32 in all post modes, over fast and fallback spans, against the table executor.
pub(super) fn ldbc() -> u32 {
    use crate::pie::Role::{Ad, As, Imm, Qu};
    let mut cases = 0;
    for span in [65536, 0] {
        for (name, fields) in [
            ("ee.vldbc.8", vec![(Qu, 2), (As, 4)]),
            ("ee.vldbc.16", vec![(Qu, 2), (As, 4)]),
            ("ee.vldbc.8.ip", vec![(Qu, 2), (As, 4), (Imm, 16)]),
            ("ee.vldbc.32.ip", vec![(Qu, 2), (As, 4), (Imm, 32)]),
            ("ee.vldbc.16.xp", vec![(Qu, 2), (As, 4), (Ad, 6)]),
            ("ee.vldbc.32.xp", vec![(Qu, 2), (As, 4), (Ad, 6)]),
        ] {
            whole_block(vec![decoded(name, &fields), insn(Op::Nop)], span, |c| {
                c.qr[2] = u128::MAX;
                c.set_ar(4, BASE + 0x1002);
                c.set_ar(6, 16);
            });
            cases += 1;
        }
    }
    cases
}

/// ee.fft.r2bf.s16.st.incp and ee.fft.vst.r32.decp: stored-lane order and shifts against the
/// current table executor, qa0 commit after the store, As post +/-16, fast/fallback spans.
pub(super) fn fft_store() -> u32 {
    use crate::pie::Role::{As, Qa0, Qv, Qx, Qy, Sar};
    let mut cases = 0;
    let pack16 = |lanes: [i16; 8]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u16 as u128) << (16 * k)));
    let x = pack16([-32768, 32767, -1, 2, 100, -200, 300, -400]);
    let y = pack16([32767, -32768, 5, -6, 700, 800, -900, 1000]);
    for span in [65536, 0] {
        for sar in [0, 1, 2, 3] {
            whole_block(vec![decoded("ee.fft.r2bf.s16.st.incp", &[(Qa0, 2), (Qx, 0), (Qy, 1), (As, 4), (Sar, sar)]), insn(Op::Nop)], span, |c| {
                c.qr[0] = x;
                c.qr[1] = y;
                c.set_ar(4, BASE + 0x1010);
            });
            cases += 1;
        }
        for sar in [0, 1] {
            whole_block(vec![decoded("ee.fft.vst.r32.decp", &[(Qv, 1), (As, 4), (Sar, sar)]), insn(Op::Nop)], span, |c| {
                c.qr[1] = y;
                c.set_ar(4, BASE + 0x1010);
            });
            cases += 1;
        }
    }
    cases
}

/// 32-bit saturating adds/subs (no WASM i32x4 saturating op) and lane multiplies with the
/// SAR shift, against the table executor, including saturation edges and dst aliasing Qx.
pub(super) fn arith32_mul() -> u32 {
    use crate::pie::Role::{Qa, Qx, Qy};
    let mut cases = 0;
    let pack32 = |lanes: [i32; 4]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u32 as u128) << (32 * k)));
    for name in ["ee.vadds.s32", "ee.vsubs.s32"] {
        for (qa, x, y) in [
            (2, [i32::MAX, i32::MIN, 0, -1], [1, -1, 5, 1]),
            (2, [i32::MAX, i32::MIN, -7, 100], [i32::MAX, i32::MIN, -8, -200]),
            (0, [1, 2, 3, 4], [10, 20, 30, 40]),
        ] {
            whole_block(vec![decoded(name, &[(Qa, qa), (Qx, 0), (Qy, 1)]), insn(Op::Nop)], 65536, |c| {
                c.qr[0] = pack32(x);
                c.qr[1] = pack32(y);
            });
            cases += 1;
        }
    }
    let pack8 = |lanes: [u8; 16]| u128::from_le_bytes(lanes);
    let pack16 = |lanes: [u16; 8]| lanes.iter().enumerate().fold(0u128, |q, (k, v)| q | ((*v as u128) << (16 * k)));
    for (name, x8, y8, x16, y16) in [
        ("ee.vmul.s8", [0x80u8, 0x7f, 0xff, 0x01, 0x80, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            [0x80u8, 0x7f, 0x02, 0x03, 0xff, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
            [0u16; 8], [0u16; 8]),
        ("ee.vmul.u8", [0xffu8, 0x80, 0x7f, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13],
            [0xffu8, 0x80, 0x02, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
            [0u16; 8], [0u16; 8]),
        ("ee.vmul.s16", [0u8; 16], [0u8; 16],
            [0x8000u16, 0x7fff, 0xffff, 1, 0x8000, 2, 3, 4], [0x8000u16, 0x7fff, 2, 3, 0xffff, 5, 6, 7]),
        ("ee.vmul.u16", [0u8; 16], [0u8; 16],
            [0xffffu16, 0x8000, 0x7fff, 1, 2, 3, 4, 5], [0xffffu16, 0x8000, 2, 3, 4, 5, 6, 7]),
    ] {
        for sar in [0u32, 1, 7, 15, 31, 63] {
            for qa in [2, 0] {
                whole_block(vec![decoded(name, &[(crate::pie::Role::Qz, qa), (Qx, 0), (Qy, 1)]), insn(Op::Nop)], 65536, |c| {
                    c.sar = sar;
                    c.qr[0] = if name.ends_with("8") { pack8(x8) } else { pack16(x16) };
                    c.qr[1] = if name.ends_with("8") { pack8(y8) } else { pack16(y16) };
                });
                cases += 1;
            }
        }
    }
    cases
}
