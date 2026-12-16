//! ECC_MULT, ESP-IDF v5.5.4 components/soc/esp32c61/register/soc/ecc_mult_reg.h
//! lines 14-208: interrupt bit 0 (INT_RAW +0xc :14-24), CONF +0x1c
//! START[0] (:66-75) / RESET[1] (:76-84) / KEY_LENGTH[2] (:85-93) /
//! MOD_BASE[3] (:94-102) / WORK_MODE[7:4] (:103-121) /
//! SECURITY_MODE[8] (:122-130) / VERIFICATION_RESULT[29] (:131-138) /
//! CLK_EN[30] (:139-147) / MEM_CLOCK_GATE_FORCE_ON[31] (:148-156), and
//! K/PX/PY parameter RAM at +0x100/+0x120/+0x140 (:170-186).
//! components/hal/esp32c61/include/hal/ecc_ll.h:79-119 selects modes
//! 0/2/3 (the modes modelled here); Jacobian (4/6/7) and mod-op
//! (8-11) modes and reserved 1/5 are not modelled and never assert
//! INT_RAW. Completion is synchronous; this models arithmetic and
//! register state, not accelerator latency.
use esp_periph::{
    crypto::{bn_mod, bn_modexp, bn_mul},
    Device, WriteEffect,
};

pub(crate) type Number = Vec<u32>;

fn add(a: &[u32], b: &[u32], p: &[u32]) -> Number {
    let mut out = Vec::new();
    let mut carry = 0u64;
    for i in 0..a.len().max(b.len()) {
        let v =
            a.get(i).copied().unwrap_or(0) as u64 + b.get(i).copied().unwrap_or(0) as u64 + carry;
        out.push(v as u32);
        carry = v >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    bn_mod(&out, p)
}
fn sub(a: &[u32], b: &[u32], p: &[u32]) -> Number {
    let a = bn_mod(a, p);
    let b = bn_mod(b, p);
    let mut out = vec![0; p.len() + 1];
    let mut carry = 0u64;
    for i in 0..p.len() {
        let v = a.get(i).copied().unwrap_or(0) as u64 + p[i] as u64 + carry;
        out[i] = v as u32;
        carry = v >> 32;
    }
    out[p.len()] = carry as u32;
    let mut borrow = 0i64;
    for (i, word) in out.iter_mut().enumerate() {
        let v = *word as i64 - b.get(i).copied().unwrap_or(0) as i64 - borrow;
        *word = v as u32;
        borrow = i64::from(v < 0);
    }
    bn_mod(&out, p)
}
fn mul(a: &[u32], b: &[u32], p: &[u32]) -> Number {
    bn_mod(&bn_mul(a, b), p)
}
fn zero(a: &[u32]) -> bool {
    a.iter().all(|v| *v == 0)
}

pub(crate) struct Curve {
    pub(crate) p: Number,
    pub(crate) b: Number,
    /// Curve order n (prime); the ECDSA model's verify works modulo n.
    pub(crate) n: Number,
    pub(crate) gx: Number,
    pub(crate) gy: Number,
}
impl Curve {
    /// ECC_MULT_KEY_LENGTH (conf bit 2, ecc_mult_reg.h: KEY_LENGTH): 0 = P-192, 1 = P-256.
    pub(crate) fn new(key_length_256: bool) -> Self {
        if key_length_256 {
            Self {
                p: vec![0xffffffff, 0xffffffff, 0xffffffff, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0xffffffff],
                b: vec![0x27d2604b, 0x3bce3c3e, 0xcc53b0f6, 0x651d06b0, 0x769886bc, 0xb3ebbd55, 0xaa3a93e7, 0x5ac635d8],
                n: vec![0xfc632551, 0xf3b9cac2, 0xa7179e84, 0xbce6faad, 0xffffffff, 0xffffffff, 0x00000000, 0xffffffff],
                gx: vec![0xd898c296, 0xf4a13945, 0x2deb33a0, 0x77037d81, 0x63a440f2, 0xf8bce6e5, 0xe12c4247, 0x6b17d1f2],
                gy: vec![0x37bf51f5, 0xcbb64068, 0x6b315ece, 0x2bce3357, 0x7c0f9e16, 0x8ee7eb4a, 0xfe1a7f9b, 0x4fe342e2],
            }
        } else {
            // P-192: p = 2^192 - 2^64 - 1, b = 0x64210519e59c80e70fa7e9ab72243049feb8deecc146b9b1
            Self {
                p: vec![0xffffffff, 0xffffffff, 0xfffffffe, 0xffffffff, 0xffffffff, 0xffffffff],
                b: vec![0xc146b9b1, 0xfeb8deec, 0x72243049, 0x0fa7e9ab, 0xe59c80e7, 0x64210519],
                n: vec![0xb4d22831, 0x146bc9b1, 0x99def836, 0xffffffff, 0xffffffff, 0xffffffff],
                gx: vec![0x82ff1012, 0xf4ff0afd, 0x43a18800, 0x7cbf20eb, 0xb03090f6, 0x188da80e],
                gy: vec![0x1e794811, 0x73f977a1, 0x6b24cdd5, 0x631011ed, 0xffc8da78, 0x07192b95],
            }
        }
    }
    pub(crate) fn valid(&self, x: &[u32], y: &[u32]) -> bool {
        let p = &self.p;
        if !(x.iter().rev().cmp(p.iter().rev()).is_lt() && y.iter().rev().cmp(p.iter().rev()).is_lt()) {
            return false;
        }
        let rhs = add(
            &sub(&mul(&mul(x, x, p), x, p), &mul(x, &[3], p), p),
            &self.b,
            p,
        );
        zero(&sub(&mul(y, y, p), &rhs, p))
    }
}

pub(crate) struct Point {
    pub(crate) x: Number,
    pub(crate) y: Number,
    pub(crate) z: Number,
}
impl Point {
    pub(crate) fn infinity() -> Self {
        Self { x: vec![], y: vec![], z: vec![] }
    }
    pub(crate) fn double(&self, p: &[u32]) -> Self {
        if zero(&self.z) || zero(&self.y) {
            return Self::infinity();
        }
        let xx = mul(&self.x, &self.x, p);
        let yy = mul(&self.y, &self.y, p);
        let yyyy = mul(&yy, &yy, p);
        let zz = mul(&self.z, &self.z, p);
        let xy = add(&self.x, &yy, p);
        let s = mul(&sub(&sub(&mul(&xy, &xy, p), &xx, p), &yyyy, p), &[2], p);
        let m = mul(&sub(&xx, &mul(&zz, &zz, p), p), &[3], p);
        let x = sub(&mul(&m, &m, p), &mul(&s, &[2], p), p);
        let y = sub(&mul(&m, &sub(&s, &x, p), p), &mul(&yyyy, &[8], p), p);
        let yz = add(&self.y, &self.z, p);
        let z = sub(&sub(&mul(&yz, &yz, p), &yy, p), &zz, p);
        Self { x, y, z }
    }
    pub(crate) fn add_affine(&self, x: &[u32], y: &[u32], p: &[u32]) -> Self {
        if zero(&self.z) {
            return Self { x: x.to_vec(), y: y.to_vec(), z: vec![1] };
        }
        let zz = mul(&self.z, &self.z, p);
        let h = sub(&mul(x, &zz, p), &self.x, p);
        let r = sub(&mul(&mul(y, &self.z, p), &zz, p), &self.y, p);
        if zero(&h) {
            return if zero(&r) {
                self.double(p)
            } else {
                Self::infinity()
            };
        }
        let hh = mul(&h, &h, p);
        let hhh = mul(&h, &hh, p);
        let v = mul(&self.x, &hh, p);
        let nx = sub(&sub(&mul(&r, &r, p), &hhh, p), &mul(&v, &[2], p), p);
        let ny = sub(&mul(&r, &sub(&v, &nx, p), p), &mul(&self.y, &hhh, p), p);
        Self { x: nx, y: ny, z: mul(&self.z, &h, p) }
    }
    pub(crate) fn affine(self, p: &[u32]) -> (Number, Number) {
        if zero(&self.z) {
            return (vec![], vec![]);
        }
        let inv = bn_modexp(&self.z, &sub(p, &[2], p), p);
        let inv2 = mul(&inv, &inv, p);
        (
            mul(&self.x, &inv2, p),
            mul(&mul(&self.y, &inv2, p), &inv, p),
        )
    }
}

/// C61 ECC_MULT: little-endian parameter RAM, P-192/P-256 point validation and scalar multiplication
/// (curve selected by KEY_LENGTH, conf bit 2).
pub struct Ecc {
    mem: [u32; 24],
    conf: u32,
    raw: u32,
    ena: u32,
}
impl Default for Ecc {
    fn default() -> Self {
        Self { mem: [0; 24], conf: 1 << 31, raw: 0, ena: 0 }
    }
}
impl Ecc {
    /// PCR ECC_CONF ECC_RST_EN (pcr_reg.h:1333-1336), pulsed by ecc_ll_reset_register
    /// (hal/esp32c61/include/hal/ecc_ll.h:40-44), returns the accelerator to its reset state.
    pub fn reset(&mut self) { *self = Self::default(); }
    fn calculate(&mut self) {
        // WORK_MODE bits [7:4] (ecc_mult_reg.h:103-121).
        let mode = (self.conf >> 4) & 0xf;
        if !matches!(mode, 0 | 2 | 3) {
            return;
        }
        // KEY_LENGTH bit 2 selects the curve (0 = P-192, 1 = P-256).
        let curve = Curve::new(self.conf & 4 != 0);
        let n = curve.p.len();
        let x = &self.mem[8..8 + n];
        let y = &self.mem[16..16 + n];
        let valid = curve.valid(x, y);
        self.conf &= !1;
        // VERIFICATION_RESULT bit 29 (RO/SS, ecc_mult_reg.h:131-138) is the
        // verification outcome; plain point multiplication (mode 0)
        // verifies nothing and leaves it (inferred).
        if mode != 0 { self.conf = (self.conf & !(1 << 29)) | if valid { 1 << 29 } else { 0 }; }
        if mode != 2 && (mode == 0 || valid) {
            let mut point = Point::infinity();
            for bit in (0..n * 32).rev() {
                point = point.double(&curve.p);
                if self.mem[bit / 32] >> (bit % 32) & 1 != 0 {
                    point = point.add_affine(x, y, &curve.p);
                }
            }
            let (x, y) = point.affine(&curve.p);
            self.mem[8..].fill(0);
            self.mem[8..8 + x.len()].copy_from_slice(&x);
            self.mem[16..16 + y.len()].copy_from_slice(&y);
        }
        self.raw = 1;
    }
}
impl Device for Ecc {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0xc => self.raw,
            0x10 => self.raw & self.ena,
            0x14 => self.ena,
            0x1c => self.conf,
            0x100..=0x15c => self.mem[((off - 0x100) / 4) as usize],
            _ => 0,
        }
    }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        match off {
            0xc | 0x18 => self.raw &= !value,
            0x14 => self.ena = value & 1,
            0x1c => {
                if value & 2 != 0 {
                    self.reset();
                } else {
                    // VERIFICATION_RESULT (bit 29) is RO: a written value
                    // carries the read-back bit, hardware owns it.
                    // SECURITY_MODE (bit 8) is plain R/W storage.
                    self.conf = (value & !(1 << 29)) | (self.conf & (1 << 29));
                    if value & 1 != 0 {
                        self.calculate();
                    }
                }
            }
            0x100..=0x15c => self.mem[((off - 0x100) / 4) as usize] = value,
            _ => {}
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        (self.raw & self.ena) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G256X: &[u32] = &[0xd898c296, 0xf4a13945, 0x2deb33a0, 0x77037d81, 0x63a440f2, 0xf8bce6e5, 0xe12c4247, 0x6b17d1f2];
    const G256Y: &[u32] = &[0x37bf51f5, 0xcbb64068, 0x6b315ece, 0x2bce3357, 0x7c0f9e16, 0x8ee7eb4a, 0xfe1a7f9b, 0x4fe342e2];
    fn write_number(ecc: &mut Ecc, offset: u32, value: &[u32]) {
        for (i, word) in value.iter().enumerate() {
            ecc.write(offset + i as u32 * 4, *word);
        }
    }
    fn read_number(ecc: &mut Ecc, offset: u32, words: usize) -> Number {
        (0..words)
            .map(|i| ecc.read(offset + i as u32 * 4))
            .collect()
    }
    #[test]
    fn scalar_results_match_independent_openssl_vectors() {
        type Vector = (&'static [u32], &'static [u32], &'static [u32], &'static [u32], &'static [u32]);
        let vectors: &[Vector] = &[
            (
                G256X,
                G256Y,
                &[0x02],
                &[0x47669978, 0xa60b48fc, 0x77f21b35, 0xc08969e2, 0x04b51ac3, 0x8a523803, 0x8d034f7e, 0x7cf27b18],
                &[0x227873d1, 0x9e04b79d, 0x3ce98229, 0xba7dade6, 0x9f7430db, 0x293d9ac6, 0xdb8ed040, 0x07775510],
            ),
            (
                G256X,
                G256Y,
                &[0x89abcdef, 0x1234567],
                &[0xda672482, 0x2257323f, 0xd8e93468, 0x00275bca, 0x92a2ac0b, 0x11d5d1aa, 0xb9f52c7f, 0x3988322a],
                &[0xaacd9918, 0x97732034, 0xc8bd90c7, 0x001e3a0e, 0x3d57dc02, 0x0014311c, 0xf116c19c, 0x855b7389],
            ),
        ];
        for &(x, y, key, expected_x, expected_y) in vectors {
            let mut ecc = Ecc::default();
            write_number(&mut ecc, 0x100, key);
            write_number(&mut ecc, 0x120, x);
            write_number(&mut ecc, 0x140, y);
            ecc.write(0x14, 1);
            ecc.write(0x1c, 4 | (3 << 4) | 1); // KEY_LENGTH | WORK_MODE=3 | START
            assert_eq!(ecc.read(0xc), 1);
            assert_eq!(ecc.irq_sources(), 1);
            assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 1 << 29);
            let words = 8;
            assert_eq!(read_number(&mut ecc, 0x120, words), expected_x);
            assert_eq!(read_number(&mut ecc, 0x140, words), expected_y);
            ecc.write(0x18, 1);
            assert_eq!(ecc.irq_sources(), 0);
        }
    }
    #[test]
    fn verification_rejects_off_curve_and_noncanonical_points() {
        let mut ecc = Ecc::default();
        write_number(&mut ecc, 0x120, G256X);
        write_number(&mut ecc, 0x140, G256Y);
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & (1 << 29), 1 << 29);
        ecc.write(0x140, ecc.mem[16] ^ 1);
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & (1 << 29), 0);
        assert_eq!(ecc.read(0xc), 1);
        write_number(
            &mut ecc,
            0x120,
            &[0xffffffff, 0xffffffff, 0xffffffff, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0xffffffff],
        );
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & (1 << 29), 0);
    }
    #[test]
    fn noncanonical_point_congruent_to_valid_point_is_rejected() {
        let mut ecc = Ecc::default();
        // Independently calculated y = sqrt(b) mod p: (0,y) is on P-256.
        write_number(&mut ecc, 0x140, &[0x174f93f4, 0x28bf856a, 0x1dae8717, 0x541c2af3, 0x84a06bb6, 0x2433bd5d, 0x0e2f83d7, 0x66485c78]);
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & (1 << 29), 1 << 29);
        write_number(&mut ecc, 0x120, &[0xffffffff, 0xffffffff, 0xffffffff, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0xffffffff]);
        let before = ecc.mem;
        ecc.write(0x1c, 0x35); // KEY_LENGTH | WORK_MODE=3 | START
        assert_eq!(ecc.read(0x1c) & (1 << 29), 0);
        assert_eq!(ecc.mem, before, "failed verification must not multiply");
        assert_eq!(ecc.read(0xc), 1);
    }

    #[test]
    fn verify_only_preserves_parameters_and_result_is_read_only() {
        let mut ecc = Ecc::default();
        ecc.write(0x1c, 1 << 29); // VERIFICATION_RESULT is RO: write ignored
        assert_eq!(ecc.read(0x1c) & (1 << 29), 0);
        write_number(&mut ecc, 0x120, G256X);
        write_number(&mut ecc, 0x140, G256Y);
        let before = ecc.mem;
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.mem, before);
        ecc.write(0x1c, 0);
        assert_eq!(ecc.read(0x1c) & (1 << 29), 1 << 29);
    }

    #[test]
    fn point_multiplication_leaves_the_verification_result() {
        let mut ecc = Ecc::default();
        write_number(&mut ecc, 0x120, G256X);
        write_number(&mut ecc, 0x140, G256Y);
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 1 << 29);
        // Mode 0 on an off-curve point still multiplies but reports no verification.
        ecc.write(0x140, ecc.mem[16] ^ 1);
        ecc.write(0x1c, 5);
        assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 1 << 29);
        ecc.write(0x1c, 0x25); // KEY_LENGTH | WORK_MODE=2 (verify) | START
        assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 0);
        write_number(&mut ecc, 0x120, G256X);
        write_number(&mut ecc, 0x140, G256Y);
        ecc.write(0x1c, 5);
        assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 0);
    }

    #[test]
    fn zero_scalar_and_group_order_produce_infinity() {
        for key in [&[0][..],
            &[0xfc632551, 0xf3b9cac2, 0xa7179e84, 0xbce6faad, 0xffffffff, 0xffffffff, 0x00000000, 0xffffffff],
        ] {
            let mut ecc = Ecc::default();
            write_number(&mut ecc, 0x100, key);
            write_number(&mut ecc, 0x120, G256X);
            write_number(&mut ecc, 0x140, G256Y);
            ecc.write(0x1c, 5);
            assert!(zero(&ecc.mem[8..]));
            assert_eq!(ecc.read(0xc), 1);
        }
    }
    #[test]
    fn p192_scalar_multiplication_matches_openssl_vector() {
        // KEY_LENGTH=0 selects P-192; WORK_MODE=3 ([7:4]) verifies then multiplies.
        // 2*G192 from the cryptography reference implementation.
        const G192X: &[u32] = &[0x82ff1012, 0xf4ff0afd, 0x43a18800, 0x7cbf20eb, 0xb03090f6, 0x188da80e];
        const G192Y: &[u32] = &[0x1e794811, 0x73f977a1, 0x6b24cdd5, 0x631011ed, 0xffc8da78, 0x07192b95];
        let mut ecc = Ecc::default();
        write_number(&mut ecc, 0x100, &[2]);
        write_number(&mut ecc, 0x120, G192X);
        write_number(&mut ecc, 0x140, G192Y);
        ecc.write(0x1c, (3 << 4) | 1); // WORK_MODE=3 | START
        assert_eq!(ecc.read(0x1c) & ((1 << 29) | 1), 1 << 29);
        assert_eq!(
            read_number(&mut ecc, 0x120, 6),
            [0x6982a888, 0x29a70fb1, 0x1588a3f6, 0xd3553463, 0x28783f2a, 0xdafebf58]
        );
        assert_eq!(
            read_number(&mut ecc, 0x140, 6),
            [0x5c7e93ab, 0x59331afa, 0x141b868f, 0x46b27bbc, 0x993da0fa, 0xdd6bda0d]
        );
    }
    #[test]
    fn unsupported_modes_do_not_report_success_and_reset_clears_interrupts() {
        let mut ecc = Ecc::default();
        ecc.write(0x1c, 0x11); // WORK_MODE=1 (reserved), START
        assert_eq!(ecc.read(0xc), 0);
        ecc.write(0x1c, 0x15); // WORK_MODE=1 + KEY_LENGTH, START
        assert_eq!(ecc.read(0xc), 0);
        ecc.write(0x14, 1);
        ecc.raw = 1;
        ecc.write(0x1c, 2);
        assert_eq!(ecc.irq_sources(), 0);
        assert_eq!(ecc.read(0x1c), 1 << 31);
    }
}
