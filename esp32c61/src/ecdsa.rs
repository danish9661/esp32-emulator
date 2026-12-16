//! ECDSA accelerator, ESP-IDF v5.5.4
//! `soc/esp32c61/register/soc/ecdsa_reg.h`: CONF +0x04 (WORK_MODE[1:0]
//! :18-25, ECC_CURVE[2] :26-32, SOFTWARE_SET_K[3] :33-40,
//! SOFTWARE_SET_Z[4] :41-48, DETERMINISTIC_K[5] :49-56,
//! DETERMINISTIC_LOOP[21:6] :57-63), CLK +0x08, INT_RAW/ST/ENA/CLR
//! +0x0c..0x18 (bits 0..3 :77-207), START +0x1c (START[0] :213-220,
//! LOAD_DONE[1] :221-228, GET_DONE[2] :229-236), STATE +0x20
//! (BUSY[1:0]: 0 IDLE, 1 LOAD, 2 GET, 3 BUSY :242-249), RESULT +0x24
//! (OPERATION_RESULT[0] :255-262, K_VALUE_WARNING[1] :263-270),
//! DATE +0xfc (default 36725040 :276), SHA_MODE +0x200 :287-295,
//! SHA_START/SHA_CONTINUE/SHA_BUSY +0x210..0x218 :300-334, parameter
//! memories MESSAGE +0x280, R +0x340, S +0x360, Z +0x380, QAX +0x3a0,
//! QAY +0x3c0 (:336-370), each 32 bytes of little-endian words.
//! Programming sequences are the HAL's (`components/hal/ecdsa_hal.c`):
//! verify asserts IDLE, writes START, polls LOAD, writes Z/R/S/QAX/QAY,
//! writes LOAD_DONE, polls IDLE, reads RESULT; sign polls LOAD after
//! START, writes Z, polls GET after LOAD_DONE, reads R/S, writes
//! GET_DONE, polls IDLE (export-pubkey shares the sign shape).
//! Completion is synchronous, as in `ecc.rs`: the FSM moves
//! IDLE->LOAD on START; on LOAD_DONE a verify runs the FIPS 186-4
//! check over the parameter memories and lands back in IDLE with
//! RESULT[0], while sign/export land in GET for the R/S (or QAX/QAY)
//! readback and return to IDLE on GET_DONE. Raw interrupt bits follow
//! the same stages (PREP_DONE on START, PROC_DONE when the compute
//! stage finishes, POST_DONE on reaching IDLE).
//!
//! Scope limits, honestly: the verify check reads Z from Z_MEM (the
//! `ECDSA_Z_USER_PROVIDED` path the mbedTLS HW-verify alt and the ROM's
//! `ets_ecdsa_verify` both use); the SHA-peripheral z path
//! (MESSAGE_MEM + SHA_START/SHA_CONTINUE) is storage only with
//! SHA_BUSY reading idle. Sign-generate needs the eFuse private key
//! the HAL selects in `configure_ecdsa_periph`, which this model does
//! not source, so sign/export complete the FSM with RESULT=0 and the
//! parameter memories untouched rather than fabricating a signature.
use crate::ecc::{Curve, Number, Point};
use esp_periph::{
    crypto::{bn_mod, bn_modexp, bn_mul},
    Device, RegRam, WriteEffect,
};

const STATE_IDLE: u32 = 0;
const STATE_LOAD: u32 = 1;
const STATE_GET: u32 = 2;

const INT_PREP_DONE: u32 = 1 << 0;
const INT_PROC_DONE: u32 = 1 << 1;
const INT_POST_DONE: u32 = 1 << 2;

fn is_zero(a: &[u32]) -> bool {
    a.iter().all(|v| *v == 0)
}
fn cmp_limbs(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    let get = |v: &[u32], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n).rev().map(|i| get(a, i).cmp(&get(b, i))).find(|o| *o != std::cmp::Ordering::Equal).unwrap_or(std::cmp::Ordering::Equal)
}
fn sub_two(n: &[u32]) -> Number {
    let mut out = n.to_vec();
    let mut borrow = 2u64;
    for w in out.iter_mut() {
        let v = *w as u64 - borrow;
        *w = v as u32;
        borrow = u64::from(v > u32::MAX as u64);
        if borrow == 0 {
            break;
        }
    }
    out
}
fn scalar_mul(scalar: &[u32], x: &[u32], y: &[u32], p: &[u32]) -> Point {
    let mut point = Point::infinity();
    for bit in (0..scalar.len() * 32).rev() {
        point = point.double(p);
        if scalar[bit / 32] >> (bit % 32) & 1 != 0 {
            point = point.add_affine(x, y, p);
        }
    }
    point
}
fn to_affine(point: Point, p: &[u32]) -> Option<(Number, Number)> {
    let (x, y) = point.affine(p);
    if x.is_empty() && y.is_empty() {
        None
    } else {
        Some((x, y))
    }
}

/// FIPS 186-4 6.4 verification over the curve the CONF curve bit
/// selects. Inverses use Fermat's little theorem (the curve order
/// is prime), as the shared ECC model's field inversions do.
/// Out-of-range or off-curve inputs verify as false, never a panic.
fn ecdsa_verify(curve: &Curve, z: &[u32], r: &[u32], s: &[u32], qx: &[u32], qy: &[u32]) -> bool {
    let (n, p) = (&curve.n, &curve.p);
    if is_zero(r) || is_zero(s) || cmp_limbs(r, n) != std::cmp::Ordering::Less || cmp_limbs(s, n) != std::cmp::Ordering::Less {
        return false;
    }
    if !curve.valid(qx, qy) {
        return false;
    }
    let w = bn_modexp(s, &sub_two(n), n);
    let e = bn_mod(z, n);
    let u1 = bn_mod(&bn_mul(&e, &w), n);
    let u2 = bn_mod(&bn_mul(r, &w), n);
    let p1 = to_affine(scalar_mul(&u1, &curve.gx, &curve.gy, p), p);
    let p2 = to_affine(scalar_mul(&u2, qx, qy, p), p);
    let sum = match (p1, p2) {
        (Some(a), Some(b)) => {
            let pa = Point { x: a.0, y: a.1, z: vec![1] };
            to_affine(pa.add_affine(&b.0, &b.1, p), p)
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    match sum {
        Some((x, _)) => cmp_limbs(&bn_mod(&x, n), r) == std::cmp::Ordering::Equal,
        None => false,
    }
}

/// ECDSA block at 0x6008_E000: the FSM + verify engine above, with
/// the register/memory layout in the module comment. `reset()` is
/// the PCR_ECDSA_CONF rst_en pulse (`pcr_reg.h:1380`,
/// `ecdsa_ll_reset_register` hal/esp32c61/include/hal/ecdsa_ll.h:96-104).
pub struct Ecdsa {
    ram: RegRam,
    raw: u32,
    state: u32,
    result: u32,
}
impl Default for Ecdsa {
    fn default() -> Self {
        Self::new()
    }
}
impl Ecdsa {
    pub fn new() -> Self {
        let mut ram = RegRam::new();
        ram.write(0xfc, 36725040); // ECDSA_DATE reset default (ecdsa_reg.h:276)
        Self { ram, raw: 0, state: STATE_IDLE, result: 0 }
    }
    pub fn reset(&mut self) {
        *self = Self::new();
    }
    fn ena(&self) -> u32 {
        self.ram.read(0x14) & 0xf
    }
    fn param(&self, off: u32, words: usize) -> Number {
        (0..words).map(|i| self.ram.read(off + i as u32 * 4)).collect()
    }
    fn verify(&self) -> bool {
        // ECC_CURVE bit 2 of CONF: 0 = P-192, 1 = P-256 (ecdsa_reg.h:26-32).
        let curve = Curve::new(self.ram.read(0x04) & 4 != 0);
        let words = curve.p.len();
        ecdsa_verify(
            &curve,
            &self.param(0x380, words), // Z_MEM
            &self.param(0x340, words), // R_MEM
            &self.param(0x360, words), // S_MEM
            &self.param(0x3a0, words), // QAX_MEM
            &self.param(0x3c0, words), // QAY_MEM
        )
    }
    fn start_write(&mut self, v: u32) {
        if v & 1 != 0 && self.state == STATE_IDLE {
            self.state = STATE_LOAD;
            self.raw |= INT_PREP_DONE;
        }
        if v & 2 != 0 && self.state == STATE_LOAD {
            self.raw |= INT_PROC_DONE;
            match self.ram.read(0x04) & 3 {
                // WORK_MODE 0: signature verify (ecdsa_reg.h:18-21).
                0 => {
                    self.result = u32::from(self.verify());
                    self.state = STATE_IDLE;
                    self.raw |= INT_POST_DONE;
                }
                // 1: sign generate, 2: export public key — the HAL
                // readback stage (see module scope note).
                1 | 2 => {
                    self.result = 0;
                    self.state = STATE_GET;
                }
                _ => {
                    self.result = 0;
                    self.state = STATE_IDLE;
                }
            }
        }
        if v & 4 != 0 && self.state == STATE_GET {
            self.state = STATE_IDLE;
            self.raw |= INT_POST_DONE;
        }
    }
}
impl Device for Ecdsa {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x0c => self.raw,
            0x10 => self.raw & self.ena(),
            0x18 => 0, // INT_CLR is WT
            0x1c => 0, // START bits are WT/self-clearing
            0x20 => self.state,
            0x24 => self.result,
            0x210 | 0x214 | 0x218 => 0, // SHA_START/CONTINUE (WT), SHA_BUSY idle
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x04 => self.ram.write(off, v & 0x003f_ffff), // CONF bits[21:0]
            0x08 => self.ram.write(off, v & 1),           // CLK_GATE_FORCE_ON
            0x0c => self.raw &= !v,                       // INT_RAW is RO/WTC
            0x10 => {}
            0x14 => self.ram.write(off, v & 0xf), // INT_ENA bits[3:0]
            0x18 => self.raw &= !(v & 0xf),       // INT_CLR
            0x1c => self.start_write(v),
            0x20 | 0x24 => {} // STATE/RESULT are RO
            0xfc => self.ram.write(off, v & 0x0fff_ffff), // DATE[27:0]
            0x200 => self.ram.write(off, v & 7),          // SHA_MODE[2:0]
            0x210 | 0x214 | 0x218 => {}
            _ => self.ram.write(off, v),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        u64::from(self.raw & self.ena() != 0)
    }
}
