//! ESP32-S3 PIE (coprocessor 3) instructions on WebAssembly SIMD. Q registers stay in
//! CPU memory as 128-bit values; the hot vector loop of the TinyDraw tile kernels needs
//! only aligned 128-bit loads and stores with post-increment, lane compares, bitwise
//! logic and 32-bit lane insertion. Inference dot-product kernels add the signed 8- and
//! 16-bit multiply-accumulate into ACCX, with and without its load, and the ACCX reset.
//! Everything else keeps its interpreter path.
use super::*;
use crate::pie::{extract, Cmp, Kind, LdKind, Mode, Ops, PieInsn, Role, OPS};

const QR: usize = offset_of!(Cpu, qr);
/// CPENABLE bit for PIE.
pub(super) const CP3: u32 = 1 << 3;

fn table(i: &crate::Insn) -> (&'static PieInsn, Ops) {
    let p = &OPS[i.imm as usize];
    (p, extract(i.raw, p))
}

/// EX178: the largest magnitude one `ee.vmulas.s*.accx` can add, `lanes * 2^(2w-2)`.
fn max_dot(w: u8) -> i64 {
    debug_assert!(matches!(w, 8 | 16));
    (128 / w as i64) * (1i64 << (2 * w as u32 - 2))
}

/// EX178: instructions that may run while ACCX is held in a local. `ee.zero.accx` starts
/// the run and the accumulates extend it; the two `.ip` vector moves are admitted because
/// they never read the accumulator and their own miss path spills it. Everything else,
/// `rur.accx_0` above all, forces the memory copy first.
pub(super) fn accx_local_safe(i: &crate::Insn, fast: bool) -> bool {
    i.op == crate::Op::Pie
        && policy::pie(i, fast)
        && matches!(
            OPS[i.imm as usize].kind,
            Kind::ZeroAccx
                | Kind::Vld128(Mode::Ip)
                | Kind::Vst128(Mode::Ip)
                | Kind::Vmulas { accx: true, .. }
        )
}

fn v128_load(g: &mut Gen, offset: usize) {
    g.bytes.extend([0xfd, 0x00]);
    uleb(&mut g.bytes, 0);
    uleb(&mut g.bytes, offset);
}
fn v128_store(g: &mut Gen, offset: usize) {
    g.bytes.extend([0xfd, 0x0b]);
    uleb(&mut g.bytes, 0);
    uleb(&mut g.bytes, offset);
}
/// Push Q register `n`.
fn q(g: &mut Gen, n: i32) {
    g.get(0);
    v128_load(g, QR + 16 * (n as usize & 7));
}
/// Store the v128 on the stack into Q register `n`; the CPU pointer must be below it.
fn set_q(g: &mut Gen, n: i32) {
    v128_store(g, QR + 16 * (n as usize & 7));
}

/// `extract_lane` opcode for width `w` (signed lanes keep their sign extension).
fn extract_op(g: &mut Gen, w: u8, signed: bool) {
    let code: u32 = match (w, signed) {
        (8, true) => 0x15, (8, false) => 0x16,
        (16, true) => 0x18, (16, false) => 0x19,
        _ => 0x1b,
    };
    g.bytes.push(0xfd);
    uleb(&mut g.bytes, code as usize);
}
fn extract_lane(g: &mut Gen, w: u8, k: u8, signed: bool) {
    extract_op(g, w, signed);
    g.bytes.push(k);
}
fn replace_lane(g: &mut Gen, w: u8, k: u8) {
    let code: u32 = match w { 8 => 0x17, 16 => 0x1a, _ => 0x1c };
    g.bytes.push(0xfd);
    uleb(&mut g.bytes, code as usize);
    g.bytes.push(k);
}
/// Push lane `k` of Q register `n` as an i64, sign- or zero-extended.
fn q_lane_i64(g: &mut Gen, n: i32, w: u8, k: u8, signed: bool) {
    q(g, n);
    extract_lane(g, w, k, signed);
    g.op(if signed { 0xac } else { 0xad }); // i64.extend_i32_s / u
}
/// Push SAR & 63 as an i64 shift count (the interpreter masks SAR the same way).
fn sar_i64(g: &mut Gen) {
    g.cpu(SAR);
    g.c(63);
    g.op(0x71);
    g.op(0xad); // i64.extend_i32_u
}
/// Saturate the i64 on the stack to a signed `bits`-wide lane, as `pie::sat`. `select`
/// keeps its first operand when the condition holds (see `accumulate`).
fn sat_i64(g: &mut Gen, bits: u32) {
    let hi = (1i64 << (bits - 1)) - 1;
    let lo = -(1i64 << (bits - 1));
    for (bound, cmp) in [(hi, 0x55u8), (lo, 0x53u8)] { // i64.gt_s, i64.lt_s
        g.set(WIDE);
        g.c64(bound);
        g.get(WIDE);
        g.get(WIDE);
        g.c64(bound);
        g.op(cmp);
        g.op(0x1b); // select
    }
    // The second select's result is already on the stack.
}
/// Sign-extend the low `w` bits of the i32 on the stack to i64 (`pie::sext`).
fn sext_word_i64(g: &mut Gen, w: u8) {
    g.c((32 - w) as u32);
    g.op(0x74); // i32.shl
    g.c((32 - w) as u32);
    g.op(0x75); // i32.shr_s
    g.op(0xac); // i64.extend_i32_s
}
/// Push AR `r` masked to a shift count (`w` 8 -> &31, 16 -> &63), as i64.
fn ar_shift_i64(g: &mut Gen, r: u8, w: u8) {
    g.ar(r);
    g.c(if w == 8 { 31 } else { 63 });
    g.op(0x71);
    g.op(0xad); // i64.extend_i32_u
}
/// Push a zero vector (not into V128): a result being built on the stack.
fn push_zero(g: &mut Gen) {
    g.bytes.extend([0xfd, 0x0c]);
    g.bytes.extend([0; 16]);
}
/// Push lane `k` of Q register `n` as i32 (raw lane bits).
fn q_lane_i32(g: &mut Gen, n: i32, w: u8, k: u8) {
    q(g, n);
    extract_lane(g, w, k, false);
}
/// A zero vector into V128.
fn zero_v128(g: &mut Gen) {
    g.bytes.extend([0xfd, 0x0c]);
    g.bytes.extend([0; 16]);
    g.set(V128);
}

/// Push one packed `ee.cmul.s16` pair (SAR-shifted real in the low half, imaginary high)
/// as i32, exactly `pie::cmul_s16_pair`. Lanes `l`,`l+1` of Q registers `x` and `y`.
fn cmul_pair(g: &mut Gen, x: i32, y: i32, l: u8, conj: bool) {
    let prod = |g: &mut Gen, a: i32, b: i32, la: u8, lb: u8| {
        q_lane_i64(g, a, 16, la, true);
        q_lane_i64(g, b, 16, lb, true);
        g.op(0x7e); // i64.mul
    };
    let pack = |g: &mut Gen| {
        sar_i64(g);
        g.op(0x87); // i64.shr_s
        g.op(0xa7); // i32.wrap_i64
        g.c(0xffff);
        g.op(0x71); // i32.and
    };
    prod(g, x, y, l, l); // xr*yr
    prod(g, x, y, l + 1, l + 1); // xi*yi
    g.op(if conj { 0x7c } else { 0x7d }); // re = xr*yr +/- xi*yi
    g.set(WIDE);
    prod(g, x, y, l, l + 1); // xr*yi
    prod(g, x, y, l + 1, l); // xi*yr
    g.op(if conj { 0x7d } else { 0x7c }); // im = xr*yi -/+ xi*yr
    pack(g);
    g.c(16);
    g.op(0x74); // i32.shl <<16
    g.get(WIDE);
    pack(g);
    g.op(0x72); // i32.or
}

/// Compute the `ee.v*` lane result of Qx/Qy into V128, exactly `exec_table` (saturating
/// adds/subs in the lane width, SAR-shifted multiplies). Nothing is committed here, so a
/// following memory probe miss can re-execute the whole instruction from intact inputs.
fn arith_result(g: &mut Gen, o: &Ops, op: crate::pie::ArithOp, w: u8) {
    use crate::pie::ArithOp::*;
    match (op, w) {
        // No i32x4 saturating add in WASM: lane-wise in i64, clamped, as `pie::sat`.
        (Adds | Subs, 32) => {
            zero_v128(g);
            for lane in 0..4u8 {
                g.get(V128);
                q_lane_i64(g, o.get(Role::Qx), 32, lane, true);
                q_lane_i64(g, o.get(Role::Qy), 32, lane, true);
                g.op(if op == Adds { 0x7c } else { 0x7d }); // i64.add / sub
                sat_i64(g, 32);
                g.op(0xa7); // i32.wrap_i64
                replace_lane(g, 32, lane);
                g.set(V128);
            }
        }
        // (a*b) >> SAR per lane in i64; unsigned products shift logically on the same bit
        // pattern, exactly the interpreter's `as u64 >> sar`.
        (Mul { signed }, _) => {
            zero_v128(g);
            for lane in 0..(128 / w) {
                g.get(V128);
                q_lane_i64(g, o.get(Role::Qx), w, lane, signed);
                q_lane_i64(g, o.get(Role::Qy), w, lane, signed);
                g.op(0x7e); // i64.mul
                sar_i64(g);
                g.op(if signed { 0x87 } else { 0x88 }); // i64.shr_s / shr_u
                g.op(0xa7);
                replace_lane(g, w, lane);
                g.set(V128);
            }
        }
        _ => {
            q(g, o.get(Role::Qx));
            q(g, o.get(Role::Qy));
            let code: u32 = match (op, w) {
                (Adds, 8) => 0x6f, (Subs, 8) => 0x72, (Min, 8) => 0x76, (Max, 8) => 0x78,
                (Adds, 16) => 0x8f, (Subs, 16) => 0x92, (Min, 16) => 0x96, (Max, 16) => 0x98,
                (Min, 32) => 0xb6, (Max, 32) => 0xb8,
                _ => unreachable!("PIE arithmetic was checked before emission"),
            };
            g.bytes.push(0xfd);
            uleb(&mut g.bytes, code as usize);
            g.set(V128);
        }
    }
}

/// The `.ld.incp` / `.st.incp` tail of an Arith form (vmem's probe pattern): commit the
/// destination first (interpreter order — a `.st` therefore stores the new value when
/// Qv aliases it), then the 16-byte transfer and As += 16. A probe miss writes nothing
/// and the fallback interpreter re-executes from the intact Qx/Qy.
fn arith_mem(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, dst: i32, store: bool) {
    let a = o.get(Role::As) as u8;
    g.ar(a);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    // Any nonzero approximate-PIE mode prices these in the interpreter helper.
    g.cpu(offset_of!(Cpu, approximate_pie_mode));
    g.c(0);
    g.op(0x47); // i32.ne
    g.bytes.extend([0x0d, 0]);
    memory::probe(g, 16, store);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, store, 4);
    g.get(0);
    g.get(V128);
    set_q(g, dst);
    if store {
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        q(g, o.get(Role::Qv));
        v128_store(g, 0);
        memory::record_store(g, 4);
    } else {
        g.get(0);
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        v128_load(g, 0);
        set_q(g, o.get(Role::Qu));
    }
    g.ar(a);
    g.c(16);
    g.op(0x6a);
    g.set_ar(a);
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}

/// The `ee.src.q` byte shift of {Qs1,Qs0} by SAR_BYTE into V128 (EX155 swizzle pair).
fn srcq_result(g: &mut Gen, o: &Ops) {
    // Bytes k of the result are bytes k+n of Qs0:Qs1, n = SAR_BYTE & 15. A swizzle yields
    // zero for an index above 15, so each half selects only its own bytes.
    g.cpu(offset_of!(Cpu, sar_byte));
    g.c(15);
    g.op(0x71);
    g.bytes.extend([0xfd, 0x0f]); // i8x16.splat
    g.bytes.extend([0xfd, 0x0c]);
    g.bytes.extend(0u8..16);
    g.bytes.extend([0xfd, 0x6e]); // i8x16.add
    g.set(V128);
    q(g, o.get(Role::Qs0));
    g.get(V128);
    g.bytes.extend([0xfd, 0x0e]); // i8x16.swizzle
    q(g, o.get(Role::Qs1));
    g.get(V128);
    g.bytes.extend([0xfd, 0x0c]);
    g.bytes.extend([16u8; 16]);
    g.bytes.extend([0xfd, 0x71]); // i8x16.sub
    g.bytes.extend([0xfd, 0x0e]);
    g.bytes.extend([0xfd, 0x50]); // v128.or
    g.set(V128);
}

/// The `.ld` tail of `ee.src.q.ld.*`: commit the shifted Qs0, load Qu, post-increment.
/// Any nonzero approximate-PIE mode prices this in the interpreter (modes 1 and 2), so
/// those fall back before anything is committed (the result sits only in V128).
fn srcq_ld_mem(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, xp: bool) {
    let a = o.get(Role::As) as u8;
    g.ar(a);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    g.cpu(offset_of!(Cpu, approximate_pie_mode));
    g.c(0);
    g.op(0x47); // i32.ne
    g.bytes.extend([0x0d, 0]);
    memory::probe(g, 16, false);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, false, 4);
    g.get(0);
    g.get(V128);
    set_q(g, o.get(Role::Qs0));
    g.get(0);
    g.get(TLB);
    g.load(offset_of!(TlbEntry, base));
    g.get(REL);
    g.op(0x6a);
    v128_load(g, 0);
    set_q(g, o.get(Role::Qu));
    g.ar(a);
    if xp { g.ar(o.get(Role::Ad) as u8); } else { g.c(o.get(Role::Imm) as u32); }
    g.op(0x6a);
    g.set_ar(a);
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}

/// `ld.qr` / `st.qr`: a 128-bit transfer at As + Imm (16-aligned, no post-increment).
/// Mode 1 prices these in the interpreter, as in vmem.
fn qr_mem(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, store: bool) {
    let a = o.get(Role::As) as u8;
    g.ar(a);
    g.c(o.get(Role::Imm) as u32);
    g.op(0x6a);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    g.cpu(offset_of!(Cpu, approximate_pie_mode));
    g.c(1);
    g.op(0x46); // i32.eq
    g.bytes.extend([0x0d, 0]);
    memory::probe(g, 16, store);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, store, 4);
    if store {
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        q(g, o.get(Role::Qs));
        v128_store(g, 0);
        memory::record_store(g, 4);
    } else {
        g.get(0);
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        v128_load(g, 0);
        set_q(g, o.get(Role::Qu));
    }
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}

/// `ee.vldbc.<w>`: broadcast the loaded lane to every lane of Qu, then post by mode.
fn ldbc_mem(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, w: u8, mode: Mode) {
    let bytes = (w / 8) as u32;
    let a = o.get(Role::As) as u8;
    g.ar(a);
    g.c(!(bytes - 1));
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    memory::probe(g, bytes, false);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, false, bytes.div_ceil(4) as u8);
    g.get(TLB);
    g.load(offset_of!(TlbEntry, base));
    g.get(REL);
    g.op(0x6a);
    g.op(match w { 8 => 0x2d, 16 => 0x2f, _ => 0x28 }); // i32.load8_u / load16_u / load
    uleb(&mut g.bytes, 0);
    uleb(&mut g.bytes, 0);
    g.set(TMP);
    zero_v128(g);
    for lane in 0..(128 / w) {
        g.get(V128);
        g.get(TMP);
        replace_lane(g, w, lane);
        g.set(V128);
    }
    g.get(0);
    g.get(V128);
    set_q(g, o.get(Role::Qu));
    match mode {
        Mode::None => {}
        Mode::Ip => {
            g.ar(a);
            g.c(o.get(Role::Imm) as u32);
            g.op(0x6a);
            g.set_ar(a);
        }
        Mode::Xp => {
            g.ar(a);
            g.ar(o.get(Role::Ad) as u8);
            g.op(0x6a);
            g.set_ar(a);
        }
        Mode::Incp => unreachable!("Ldbc has no Incp mode"),
    }
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}

/// Probe-guarded 16-byte store of the V128 result for the FFT store forms: `tail` runs
/// inside the success block after the store (interpreter commit order), then As +/-= 16.
fn fft_store16(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, dec: bool, tail: impl FnOnce(&mut Gen)) {
    let a = o.get(Role::As) as u8;
    g.ar(a);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    memory::probe(g, 16, true);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, true, 4);
    g.get(TLB);
    g.load(offset_of!(TlbEntry, base));
    g.get(REL);
    g.op(0x6a);
    g.get(V128);
    v128_store(g, 0);
    memory::record_store(g, 4);
    tail(g);
    g.ar(a);
    g.c(16);
    g.op(if dec { 0x6b } else { 0x6a }); // i32.sub / add
    g.set_ar(a);
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}

pub(super) fn emit(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, cp_enabled: bool) {
    let (p, o) = table(&bi.insn);
    if !cp_enabled {
        g.guard_coprocessor(CP3, bi, pc, next, last);
    }
    match p.kind {
        Kind::Andq | Kind::Orq | Kind::Xorq => {
            g.get(0);
            q(g, o.get(Role::Qx));
            q(g, o.get(Role::Qy));
            g.bytes.extend([0xfd, match p.kind { Kind::Andq => 0x4e, Kind::Orq => 0x50, _ => 0x51 }]);
            set_q(g, o.get(Role::Qa));
        }
        Kind::Notq => {
            g.get(0);
            q(g, o.get(Role::Qx));
            g.bytes.extend([0xfd, 0x4d]);
            set_q(g, o.get(Role::Qa));
        }
        Kind::ZeroQ => {
            g.get(0);
            g.bytes.extend([0xfd, 0x0c]);
            g.bytes.extend([0; 16]);
            set_q(g, o.get(Role::Qa));
        }
        Kind::ZeroQacc => {
            for off in [offset_of!(Cpu, qacc_l), offset_of!(Cpu, qacc_h)] {
                for k in 0..5 {
                    g.cpu_const(off + 4 * k, 0);
                }
            }
        }
        Kind::MoviA => {
            q(g, o.get(Role::Qs));
            extract_lane(g, 32, (o.get(Role::Sel) & 3) as u8, false);
            g.set_ar(o.get(Role::Au) as u8);
        }
        Kind::MoviQ => {
            g.get(0);
            q(g, o.get(Role::Qu));
            g.ar(o.get(Role::As) as u8);
            g.bytes.extend([0xfd, 0x1c, (o.get(Role::Sel) & 3) as u8]);
            set_q(g, o.get(Role::Qu));
        }
        Kind::Vcmp { cmp, w } => {
            g.get(0);
            q(g, o.get(Role::Qx));
            q(g, o.get(Role::Qy));
            // i8x16 / i16x8 / i32x4: eq, then lt_s and gt_s (signed lanes, as the TRM defines)
            let base = match w { 8 => 0x23, 16 => 0x2d, _ => 0x37 };
            g.bytes.extend([0xfd, base + match cmp { Cmp::Eq => 0, Cmp::Lt => 2, Cmp::Gt => 4 }]);
            set_q(g, o.get(Role::Qa));
        }
        Kind::SrcQ { qup, ld: Mode::None } => {
            srcq_result(g, &o);
            if qup {
                // Qs0 takes the old Qs1 after Qa is written, in the interpreter's order.
                g.get(0);
                q(g, o.get(Role::Qs1));
            }
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qa));
            if qup {
                set_q(g, o.get(Role::Qs0));
            }
        }
        Kind::SrcQ { ld: Mode::Ip, .. } => {
            srcq_result(g, &o);
            srcq_ld_mem(g, bi, pc, next, last, &o, false);
        }
        Kind::SrcQ { ld: Mode::Xp, .. } => {
            srcq_result(g, &o);
            srcq_ld_mem(g, bi, pc, next, last, &o, true);
        }
        Kind::Ldbc { w, mode } => ldbc_mem(g, bi, pc, next, last, &o, w, mode),
        Kind::LdQr => qr_mem(g, bi, pc, next, last, &o, false),
        Kind::StQr => qr_mem(g, bi, pc, next, last, &o, true),
        Kind::Vsr32 | Kind::Vsl32 => {
            // Lane shift by SAR & 63; 32 and above clears. WASM takes the count modulo 32.
            g.get(0);
            q(g, o.get(Role::Qs));
            g.cpu(SAR);
            g.bytes.extend([0xfd, if p.kind == Kind::Vsr32 { 0xad } else { 0xab }, 0x01]); // i32x4.shr_u / shl
            g.c(0);
            g.cpu(SAR);
            g.c(0x20);
            g.op(0x71);
            g.op(0x45);
            g.op(0x6b);
            g.bytes.extend([0xfd, 0x11]); // i32x4.splat
            g.bytes.extend([0xfd, 0x4e]);
            set_q(g, o.get(Role::Qa));
        }
        Kind::Arith { op, w, ld, st } => {
            let dst = if o.has(Role::Qz) { o.get(Role::Qz) } else { o.get(Role::Qa) };
            arith_result(g, &o, op, w);
            if ld {
                arith_mem(g, bi, pc, next, last, &o, dst, false);
            } else if st {
                arith_mem(g, bi, pc, next, last, &o, dst, true);
            } else {
                g.get(0);
                g.get(V128);
                set_q(g, dst);
            }
        }
        Kind::Vrelu { w } => {
            // Lanes <= 0 become (v * sext(Ax)) >> (Ay & mask); positive lanes keep v (pie.rs).
            q(g, o.get(Role::Qs));
            g.set(V128);
            for lane in 0..(128 / w) {
                g.get(V128);
                q_lane_i64(g, o.get(Role::Qs), w, lane, true);
                g.set(WIDE);
                g.get(WIDE);
                g.ar(o.get(Role::Ax) as u8);
                sext_word_i64(g, w);
                g.op(0x7e); // i64.mul
                ar_shift_i64(g, o.get(Role::Ay) as u8, w);
                g.op(0x87); // i64.shr_s
                g.get(WIDE);
                g.get(WIDE);
                g.c64(0);
                g.op(0x57); // i64.le_s
                g.op(0x1b); // select
                g.op(0xa7);
                replace_lane(g, w, lane);
                g.set(V128);
            }
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qs));
        }
        Kind::Vprelu { w } => {
            // As Vrelu, with the per-lane Qy value as the multiplier (pie.rs).
            q(g, o.get(Role::Qx));
            g.set(V128);
            for lane in 0..(128 / w) {
                g.get(V128);
                q_lane_i64(g, o.get(Role::Qx), w, lane, true);
                g.set(WIDE);
                g.get(WIDE);
                q_lane_i64(g, o.get(Role::Qy), w, lane, true);
                g.op(0x7e);
                ar_shift_i64(g, o.get(Role::Ay) as u8, w);
                g.op(0x87);
                g.get(WIDE);
                g.get(WIDE);
                g.c64(0);
                g.op(0x57);
                g.op(0x1b);
                g.op(0xa7);
                replace_lane(g, w, lane);
                g.set(V128);
            }
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qz));
        }
        Kind::CmulS16 { ld: false, st: false } => {
            // Two complex pairs of the Sel-selected 64-bit half into Qz (pie::cmul_s16_pair);
            // the .ld/.st memory forms stay with the interpreter (see wasm_policy).
            q(g, o.get(Role::Qz));
            g.set(V128);
            let sel = (o.get(Role::Sel) & 3) as u8;
            let base = if sel & 1 == 0 { 0 } else { 4 };
            for p in 0..2u8 {
                g.get(V128);
                cmul_pair(g, o.get(Role::Qx), o.get(Role::Qy), base + 2 * p, sel & 2 != 0);
                replace_lane(g, 32, base / 2 + p);
                g.set(V128);
            }
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qz));
        }
        Kind::Vzip { w } | Kind::Vunzip { w } => {
            // Both outputs read Qs0/Qs1, so build Qs1's result on the stack first, then
            // Qs0's above it; no store happens until every lane of both is extracted
            // (the in-place operands alias the destinations).
            let zip = p.kind == Kind::Vzip { w };
            for out1 in [true, false] {
                push_zero(g);
                let n = 128 / w;
                for j in 0..n {
                    let (src_lane, reg) = if zip {
                        ((if out1 { n / 2 } else { 0 }) + j / 2, if j % 2 == 0 { Role::Qs0 } else { Role::Qs1 })
                    } else {
                        let half = n / 2;
                        (2 * (j % half) + u8::from(out1), if j < half { Role::Qs0 } else { Role::Qs1 })
                    };
                    q_lane_i32(g, o.get(reg), w, src_lane);
                    replace_lane(g, w, j);
                }
            }
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qs0));
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qs1));
        }
        Kind::R2bf => {
            // Splices of Qx/Qy per Sel (pie.rs): qa0 = [a+b, a-b] over lanes 0..3, qa1 likewise
            // over 4..7. Built on the stack (qa1 first) and stored last, as for Vzip.
            use Role::{Qx, Qy};
            let (a, b) = if o.get(Role::Sel) & 1 == 0 {
                ([(Qx, 0), (Qx, 1), (Qx, 2), (Qx, 3), (Qy, 0), (Qy, 1), (Qy, 2), (Qy, 3)],
                 [(Qx, 4), (Qx, 5), (Qx, 6), (Qx, 7), (Qy, 4), (Qy, 5), (Qy, 6), (Qy, 7)])
            } else {
                ([(Qx, 0), (Qx, 1), (Qx, 4), (Qx, 5), (Qy, 0), (Qy, 1), (Qy, 4), (Qy, 5)],
                 [(Qx, 2), (Qx, 3), (Qx, 6), (Qx, 7), (Qy, 2), (Qy, 3), (Qy, 6), (Qy, 7)])
            };
            for second in [true, false] {
                push_zero(g);
                for j in 0..8u8 {
                    let idx = (j % 4) as usize + 4 * second as usize;
                    q_lane_i32(g, o.get(a[idx].0), 16, a[idx].1);
                    q_lane_i32(g, o.get(b[idx].0), 16, b[idx].1);
                    g.op(if j < 4 { 0x6a } else { 0x6b }); // i32.add / sub
                    replace_lane(g, 16, j);
                }
            }
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qa0));
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qa1));
        }
        Kind::Slci | Kind::Srci => {
            // Static byte shift of the {Qs1,Qs0} pair by (Sar+1) bytes (pie.rs); the .xxp
            // forms take the count from AR at run time and post-increment by Ad, which this
            // emitter has no 256-bit runtime swizzle for, so they stay declined.
            let bs = (o.get(Role::Sar) as u32 + 1) as usize;
            let left = p.kind == Kind::Slci;
            for hi in [true, false] {
                push_zero(g);
                for k in 0..16u8 {
                    let j = 16 * hi as usize + k as usize;
                    let src = if left { (j >= bs).then(|| j - bs) } else { (j + bs < 32).then(|| j + bs) };
                    match src {
                        None => g.c(0),
                        Some(s) if s < 16 => q_lane_i32(g, o.get(Role::Qs0), 8, s as u8),
                        Some(s) => q_lane_i32(g, o.get(Role::Qs1), 8, (s - 16) as u8),
                    }
                    replace_lane(g, 8, k);
                }
            }
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qs0));
            g.set(V128);
            g.get(0);
            g.get(V128);
            set_q(g, o.get(Role::Qs1));
        }
        Kind::SrsAccx => {
            // ACCX is in memory here: the emitter flushes a held accumulator before every
            // instruction that is not accx_local_safe. Shift, store back canonically, and
            // saturate into Au, in the interpreter's order (pie.rs).
            g.get(0);
            g.op(0x29); // i64.load
            uleb(&mut g.bytes, 2);
            uleb(&mut g.bytes, ACCX);
            g.c64(24);
            g.op(0x86); // i64.shl (sign-extend the low 40 bits, as in accumulate)
            g.c64(24);
            g.op(0x87); // i64.shr_s
            g.ar(o.get(Role::As) as u8);
            g.c(63);
            g.op(0x71);
            g.op(0xad); // i64.extend_i32_u
            g.op(0x87); // i64.shr_s
            g.set(WIDE);
            g.get(0);
            g.get(WIDE);
            g.c64((1i64 << 40) - 1);
            g.op(0x83); // i64.and
            g.op(0x37); // i64.store
            uleb(&mut g.bytes, 2);
            uleb(&mut g.bytes, ACCX);
            g.get(WIDE);
            sat_i64(g, 32);
            g.op(0xa7); // i32.wrap_i64
            g.set_ar(o.get(Role::Au) as u8);
        }
        Kind::R2bfSt => {
            // Stored lanes are (x+y)>>sar4 at lane k (current exec_table); qa0 = x-y commits
            // after the store, inside the probe block.
            zero_v128(g);
            let sh = (o.get(Role::Sar) & 3) as u32;
            for lane in 0..8u8 {
                g.get(V128);
                q(g, o.get(Role::Qx));
                extract_lane(g, 16, lane, true);
                q(g, o.get(Role::Qy));
                extract_lane(g, 16, lane, true);
                g.op(0x6a); // i32.add
                g.c(sh);
                g.op(0x75); // i32.shr_s
                replace_lane(g, 16, lane);
                g.set(V128);
            }
            let (x, y, qa0) = (o.get(Role::Qx), o.get(Role::Qy), o.get(Role::Qa0));
            fft_store16(g, bi, pc, next, last, &o, false, |g| {
                zero_v128(g);
                for lane in 0..8u8 {
                    g.get(V128);
                    q_lane_i32(g, x, 16, lane);
                    q_lane_i32(g, y, 16, lane);
                    g.op(0x6b); // i32.sub
                    replace_lane(g, 16, lane);
                    g.set(V128);
                }
                g.get(0);
                g.get(V128);
                set_q(g, qa0);
            });
        }
        Kind::FftVstR32Decp => {
            // 32-bit words reversed, halves intact, each lane arithmetic >> sar2 (exec_table).
            zero_v128(g);
            let sh = (o.get(Role::Sar) & 1) as u32;
            for w in 0..4u8 {
                for h in 0..2u8 {
                    g.get(V128);
                    q(g, o.get(Role::Qv));
                    extract_lane(g, 16, 2 * (3 - w) + h, true);
                    g.c(sh);
                    g.op(0x75); // i32.shr_s
                    replace_lane(g, 16, 2 * w + h);
                    g.set(V128);
                }
            }
            fft_store16(g, bi, pc, next, last, &o, true, |_| {});
        }
        Kind::Vld128(Mode::Ip) => vmem(g, bi, pc, next, last, &o, false, None, false, false),
        Kind::Vld128(Mode::Xp) => vmem(g, bi, pc, next, last, &o, false, None, true, false),
        Kind::Vst128(Mode::Ip) => vmem(g, bi, pc, next, last, &o, true, None, false, false),
        Kind::Vst128(Mode::Xp) => vmem(g, bi, pc, next, last, &o, true, None, true, false),
        Kind::LdUsar(Mode::Ip) => vmem(g, bi, pc, next, last, &o, false, None, false, true),
        Kind::LdUsar(Mode::Xp) => vmem(g, bi, pc, next, last, &o, false, None, true, true),
        Kind::ZeroAccx => {
            if g.accx_ok {
                // EX178: start a run. The memory copy stays stale until `accx_spill`,
                // which every exit, join and foreign reader emits first.
                g.c64(0);
                g.set(ACC);
                g.accx_live = true;
                g.accx_head = 0;
            } else {
                g.cpu_const(ACCX, 0);
                g.cpu_const(ACCX + 4, 0);
            }
        }
        Kind::Vmulas { w, ld: LdKind::None, .. } => accumulate(g, w, o.get(Role::Qx), o.get(Role::Qy)),
        Kind::Vmulas { w, ld: LdKind::Ip, .. } => {
            let (x, y) = (o.get(Role::Qx), o.get(Role::Qy));
            vmem(g, bi, pc, next, last, &o, false, Some((w, x, y)), false, false);
        }
        _ => unreachable!("PIE instruction was checked before emission"),
    }
}

/// Push extract_lane of the i32x4 in V128 for lanes 0..4, each sign-extended and added to the
/// i64 on the stack.
fn add_i32_lanes(g: &mut Gen) {
    for lane in 0..4 {
        g.get(V128);
        g.bytes.extend([0xfd, 0x1b, lane]); // i32x4.extract_lane
        g.op(0xac); // i64.extend_i32_s
        g.op(0x7c); // i64.add
    }
}

/// Flush before opening a conditional memory path: both the fast operation and its
/// interpreter fallback must start from the same authoritative accumulator state.
fn prepare_accumulate(g: &mut Gen, w: u8) {
    if g.accx_live && g.accx_head > ((1i64 << 39) - 1) - max_dot(w) {
        g.accx_flush();
    }
}

/// ACCX += Σ x·y over the signed `w`-bit lanes of Q registers `x` and `y`, saturated to 40
/// bits: exactly `pie::exec_packed`. The products are widening vector multiplies over the low
/// and high halves. Signed-8 products sum in 32 bits (at most 16 * 128 * 128);
/// signed-16 products and ACCX need 64 bits.
fn accumulate(g: &mut Gen, w: u8, x: i32, y: i32) {
    // EX178: after the `ee.zero.accx` that dominates this run the accumulator is exactly
    // the sum of the products added since, whose magnitudes `accx_head` bounds. While that
    // bound stays inside [-2^39, 2^39-1] neither the 40-bit sign extension of the old value
    // nor the two saturating selects can change anything, so the sum can live in a local.
    prepare_accumulate(g, w);
    let step = max_dot(w);
    let held = g.accx_live;
    if held {
        g.accx_head += step;
    }
    if w == 8 {
        // i8·i8 fits i16; two products per i32 lane after the pairwise add, and the whole
        // dot product fits i32 (EX042 s8 reduction), so it is widened once.
        for high in [false, true] {
            q(g, x);
            q(g, y);
            g.bytes.extend([0xfd, if high { 0x9d } else { 0x9c }, 0x01]); // i16x8.extmul_{low,high}_i8x16_s
            g.bytes.extend([0xfd, 0x7e]); // i32x4.extadd_pairwise_i16x8_s
            if high {
                g.get(V128);
                g.bytes.extend([0xfd, 0xae, 0x01]); // i32x4.add
            }
            g.set(V128);
        }
        for lane in 0..4 {
            g.get(V128);
            g.bytes.extend([0xfd, 0x1b, lane]); // i32x4.extract_lane
            if lane != 0 { g.op(0x6a); } // i32.add
        }
        g.op(0xac); // i64.extend_i32_s
        if held {
            g.get(ACC);
            g.op(0x7c); // i64.add
        }
    } else {
        // i16·i16 fits i32; eight products, summed in 64 bits on top of the held value.
        if held { g.get(ACC); } else { g.c64(0); }
        for high in [false, true] {
            q(g, x);
            q(g, y);
            g.bytes.extend([0xfd, if high { 0xbd } else { 0xbc }, 0x01]); // i32x4.extmul_{low,high}_i16x8_s
            g.set(V128);
            add_i32_lanes(g);
        }
    }
    if held {
        g.set(ACC);
        return;
    }
    // The two ACCX words are contiguous. Sign-extend their low 40 bits, ignoring
    // the unused upper bits of accx[1].
    g.get(0);
    g.op(0x29); // i64.load
    uleb(&mut g.bytes, 2);
    uleb(&mut g.bytes, ACCX);
    g.c64(24);
    g.op(0x86);
    g.c64(24);
    g.op(0x87); // i64.shr_s
    g.op(0x7c); // i64.add
    // Saturate: min(v, 2^39-1), then max(v, -2^39). `select` keeps its first operand when
    // the condition holds.
    for (bound, cmp) in [((1i64 << 39) - 1, 0x55u8), (-(1i64 << 39), 0x53u8)] { // i64.gt_s, i64.lt_s
        g.set(WIDE);
        g.c64(bound);
        g.get(WIDE);
        g.get(WIDE);
        g.c64(bound);
        g.op(cmp);
        g.op(0x1b); // select
    }
    g.set(WIDE);
    // Store the canonical 40-bit value, leaving accx[1]'s unused bits zero.
    g.get(0);
    g.get(WIDE);
    g.c64((1i64 << 40) - 1);
    g.op(0x83);
    g.op(0x37); // i64.store
    uleb(&mut g.bytes, 2);
    uleb(&mut g.bytes, ACCX);
}

/// EX178 s1: a straight-line run of PIE post-increment vector loads through one base
/// register. Each address is `(ar[As] & !15) + offsets[k]`, because the hardware ignores
/// the low four address bits and every `.ip` immediate is a multiple of 16 (`pie_table.rs`
/// scales Role::Imm by 16), so one range probe over `span` bytes stands for all of them.
pub(super) struct Run {
    pub len: usize,
    /// Bytes from the first address to the end of the last access.
    span: u32,
    /// Sum of the post-increments, applied to the base register once at the end.
    total: u32,
    base: u8,
    offsets: Vec<u32>,
}

/// Longest coalescable run starting at `bis[0]`, if it is worth a shared probe.
pub(super) fn coalesce(bis: &[BlockInsn], fast: bool) -> Option<Run> {
    use std::sync::atomic::Ordering::Relaxed;
    // The inline data-cache probe and the fetch ring add per-access work that a shared
    // probe cannot carry; neither is on in the benchmarked configuration.
    if super::CACHE_PROBES.load(Relaxed) || super::FETCH_RING.load(Relaxed) {
        return None;
    }
    // A positive immediate keeps the offsets inside the probed range and increasing.
    let load = |bi: &BlockInsn| -> Option<(u8, u32)> {
        if bi.insn.op != crate::Op::Pie || !policy::pie(&bi.insn, fast) {
            return None;
        }
        let (p, o) = table(&bi.insn);
        let ip = matches!(p.kind, Kind::Vld128(Mode::Ip) | Kind::Vmulas { accx: true, ld: LdKind::Ip, .. });
        let imm = o.get(Role::Imm);
        (ip && imm > 0).then(|| ((o.get(Role::As) & 15) as u8, imm as u32))
    };
    let mut offsets: Vec<u32> = Vec::new();
    let mut total = 0u32;
    let mut base = None;
    for bi in bis {
        let Some((b, imm)) = load(bi) else { break };
        // One base register only: its post-increments are the sole writes to it, so the
        // addresses stay statically known for the whole run.
        if *base.get_or_insert(b) != b || total + 16 > 4096 {
            break;
        }
        offsets.push(total);
        total += imm;
    }
    (offsets.len() >= 2).then(|| Run {
        len: offsets.len(),
        span: offsets[offsets.len() - 1] + 16,
        total,
        base: base.unwrap(),
        offsets,
    })
}

/// Emit `run` twice: once behind a single range probe against one TLB entry, once exactly
/// as the per-access path would. Inside the coalesced copy no access can miss, fault or
/// reach a helper, so the intermediate values of the base register are unobservable and
/// the post-increments collapse into one addition. A probe that fails for any reason (the
/// run crosses an entry, the mapping is absent, the PIE price mode is on) falls into the
/// second copy, where faults are still raised by exactly the instruction that causes them.
pub(super) fn emit_run(g: &mut Gen, bis: &[BlockInsn], pc0: u32, extras: &[u8], run: &Run, block_end: bool) {
    let mut pcs = Vec::with_capacity(run.len + 1);
    let mut pc = pc0;
    for bi in bis {
        pcs.push(pc);
        pc = pc.wrapping_add(bi.insn.len as u32);
    }
    pcs.push(pc);
    let entry_pending = g.pending;
    let held = (g.accx_live, g.accx_head);
    g.begin_block(); // join
    g.begin_block(); // per-access copy
    g.ar(run.base);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    // Mode 1 prices PIE memory operations in the interpreter, exactly as `vmem` does.
    g.cpu(offset_of!(Cpu, approximate_pie_mode));
    g.c(1);
    g.op(0x46);
    g.bytes.extend([0x0d, 0]);
    // run_inner always supplies a live TLB or the all-empty sentinel.
    memory::probe(g, run.span, false);
    g.get(TLB);
    g.load(offset_of!(TlbEntry, base));
    g.get(REL);
    g.op(0x6a);
    g.set(HOSTP);
    for (k, bi) in bis.iter().enumerate() {
        g.last_pc = pcs[k];
        g.straddle = bi.straddle;
        g.wait_price = extras[k] as u32;
        g.price(g.wait_price);
        let (p, o) = table(&bi.insn);
        // The accumulate reads Qx and Qy before the load overwrites Qu, which may alias.
        if let Kind::Vmulas { w, .. } = p.kind {
            accumulate(g, w, o.get(Role::Qx), o.get(Role::Qy));
        }
        g.get(0);
        g.get(HOSTP);
        v128_load(g, run.offsets[k] as usize);
        set_q(g, o.get(Role::Qu));
        g.advance();
    }
    g.ar(run.base);
    g.c(run.total);
    g.op(0x6a);
    g.set_ar(run.base);
    g.bytes.extend([0x0c, 1]);
    g.end();
    (g.accx_live, g.accx_head) = held;
    for (k, bi) in bis.iter().enumerate() {
        g.last_pc = pcs[k];
        g.straddle = bi.straddle;
        g.wait_price = extras[k] as u32;
        g.price(g.wait_price);
        emit(g, bi, pcs[k], pcs[k + 1], block_end && k + 1 == run.len, true);
        g.advance();
    }
    g.end();
    // Both copies retire the whole run; `end` restored the count at the join.
    g.pending = entry_pending + run.len as u32;
}

/// Aligned 128-bit load or store through the fast mapping, then the post-increment.
/// Mirrors `emit_memory`: nothing is written before every check has passed, and a
/// miss re-executes the whole instruction in the interpreter. `accumulate_first` is the
/// multiply-accumulate of an `ee.vmulas.*.accx.ld.ip`, emitted once the load is known to
/// succeed and before it overwrites Q register Qu, which may be one of its operands.
#[allow(clippy::too_many_arguments)]
fn vmem(g: &mut Gen, bi: &BlockInsn, pc: u32, next: u32, last: bool, o: &Ops, store: bool, accumulate_first: Option<(u8, i32, i32)>, xp: bool, usar: bool) {
    if let Some((w, _, _)) = accumulate_first { prepare_accumulate(g, w); }
    let a = o.get(Role::As) as u8;
    let imm = o.get(Role::Imm) as u32;
    // The hardware ignores the low address bits.
    g.ar(a);
    g.c(!15u32);
    g.op(0x71);
    g.set(ADDR);
    g.begin_block();
    g.begin_block();
    // Mode 1 prices these memory operations in the existing interpreter helper.
    // Keep the experiment simple; the default and SRC.Q.LD-only mode stay fast.
    g.cpu(offset_of!(Cpu, approximate_pie_mode));
    g.c(1);
    g.op(0x46);
    g.bytes.extend([0x0d, 0]);
    memory::probe(g, 16, store);
    #[cfg(feature = "wasm-cache-inline")]
    memory::emit_cache_hit(g, store, 4); // The reference PIE helper performs four words.
    if store {
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        q(g, o.get(Role::Qv));
        v128_store(g, 0);
        // One version page: a 16-byte aligned access never crosses a 256-byte page. The
        // interpreter stores four words, bumping the version four times; match it exactly
        // so version arrays stay identical, not merely both changed.
        memory::record_store(g, 4);
    } else {
        if let Some((w, x, y)) = accumulate_first {
            accumulate(g, w, x, y);
        }
        g.get(0);
        g.get(TLB);
        g.load(offset_of!(TlbEntry, base));
        g.get(REL);
        g.op(0x6a);
        v128_load(g, 0);
        set_q(g, o.get(Role::Qu));
        if usar {
            // sar_byte := the unaligned address's low nibble (pie.rs LdUsar).
            g.get(0);
            g.ar(a);
            g.c(15);
            g.op(0x71);
            g.store(offset_of!(Cpu, sar_byte));
        }
    }
    g.ar(a);
    if xp { g.ar(o.get(Role::Ad) as u8); } else { g.c(imm); }
    g.op(0x6a);
    g.set_ar(a);
    g.bytes.extend([0x0c, 1]);
    g.end();
    g.fallback(bi, pc, next, last, false);
    g.end();
}
