//! S31 key-manager register model plus derivation engine.
//! IDF6.1 fff9895c82d744c7237be8847347bdd1b07c6643: `soc/esp32s31/register/soc/
//! keymng_reg.h`, `components/esp_hal_security/esp32s31/include/hal/key_mgr_ll.h`,
//! `components/esp_security/src/esp_key_mgr.c`; clock/reset via the HP_SYS_CLKRST
//! key_manager_ctrl0 word (`key_mgr_ll.h:58-109`). Reset restores documented
//! register defaults; the block answers only at clock==5 (existing gate).
//!
//! Engine (synchronous): the IDLE/LOAD/GAIN machine esp_key_mgr.c drives —
//! START bit0 at IDLE -> LOAD (PREP_DONE), CONTINUE bit1 at LOAD computes ->
//! GAIN (PROC_DONE, RESULT + KEY_VLD per `keymng_reg.h`), CONTINUE at GAIN ->
//! IDLE (POST_DONE). Modes are the CONF field (`keymng_reg.h` KGEN_MODE):
//! AES (1) unwraps `k2` from k2_info under the init key (SW_INIT_KEY mem if
//! STATIC bit10, else the eFuse KM_INIT_KEY block seeded by the bus layer)
//! and deploys k1 byte-reversed except HMAC — IDF's HAL test generator
//! construction (`gen_key_manager_test_cases.py` in v6.1
//! `components/esp_hal_security/test_apps/crypto/main/key_manager/`).
//! RANDOM (0) and the ECDH0 ephemeral use modelled RNG (per-device counter
//! SHA-256; silicon values are unknowable by construction). ECDH0 (2) exports
//! `k2_G` (xLE||yLE) to ASSIST_INFO at GAIN and deploys `x_be(k2*k1_G)`;
//! ECDH1 (3) unwraps k2 (little-endian scalar) and deploys the same shared x
//! (`km_ecdh0_verify.h`, gen script `compute_ecdh1_x`). RECOVER (4) opens the
//! placeholder recovery blob — NOT the silicon HUK-bound format (HUK/PUF
//! binding is TRM territory; there is no HUK device on this bus yet, HUK_VLD
//! stays 0, and esp_key_mgr.c's HUK-first wrapper still cannot complete).
//! EXPORT (5)/reserved refuse (RESULT 0, nothing deployed). S31-only
//! purposes 13/14/15 (aes/mspi_lsfr/rma_nonce, `keymng_reg.h` KEY_VLD bits
//! 7/8/9) accept AES/RANDOM/RECOVER slots but no ECDH curve ops.
use emu_core::Fault;
pub const BASE: u32 = 0x2050_6000;
pub const CLOCK: u32 = 0x2058_705c;
const P256_N_BE: [u8; 32] = [0xff,0xff,0xff,0xff,0x00,0x00,0x00,0x00,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xff,0xbc,0xe6,0xfa,0xad,0xa7,0x17,0x9e,0x84,0xf3,0xb9,0xca,0xc2,0x3c,0x63,0x25,0x51];
pub struct KeyManager { clock: u32, force_clock: u32, irq_enable: u32, config: u32, static_config: u32, locks: u32,
    raw: u32, state: u32, result: u32, timeout: u32, date: u32,
    assist: [u8; 64], public: [u8; 64], sw_init: [u8; 32],
    slots: [Option<[u8; 32]>; 16], counter: u64, efuse_init_key: Option<[u8; 32]> }
impl Default for KeyManager {
    fn default() -> Self { Self { clock: 5, force_clock: 0, irq_enable: 0, config: 0, static_config: 0x1e0, locks: 0,
        raw: 0, state: 0, result: 0, timeout: u32::MAX, date: 38830480,
        assist: [0; 64], public: [0; 64], sw_init: [0; 32],
        slots: [None; 16], counter: 0, efuse_init_key: None } }
}
fn aes256_ecb(key: &[u8; 32], data: &[u8], decrypt: bool) -> Vec<u8> {
    data.as_chunks::<16>().0.iter().flat_map(|b| esp_periph::crypto::aes_block(key, b, decrypt)).collect()
}
fn recovery_blob(purpose: u8, key: &[u8; 32]) -> [u8; 64] {
    let mut plain = [0u8; 64]; plain[..32].copy_from_slice(key); plain[32] = purpose;
    let mut mask_in = b"esp32sim-km-recovery-placeholder-v1".to_vec(); mask_in.push(purpose);
    aes256_ecb(&esp_periph::crypto::sha256(&mask_in), &plain, false).try_into().unwrap()
}
fn recovery_open(purpose: u8, blob: &[u8; 64]) -> Option<[u8; 32]> {
    let mut mask_in = b"esp32sim-km-recovery-placeholder-v1".to_vec(); mask_in.push(purpose);
    let plain = aes256_ecb(&esp_periph::crypto::sha256(&mask_in), blob, true);
    if plain[32] == purpose && plain[33..].iter().all(|&b| b == 0) { plain[..32].try_into().ok() } else { None }
}
impl KeyManager {
    pub fn clock_read(&self) -> u32 { self.clock }
    pub fn clock_write(&mut self, value: u32) {
        if value & 2 != 0 { *self = Self::default(); }
        self.clock = value & 7;
    }
    fn enabled(&self) -> bool { self.clock == 5 }
    fn purpose(&self) -> u32 { (self.config >> 3) & 0xf }
    fn kgen_mode(&self) -> u32 { self.config & 7 }
    /// Bus-layer seam: eFuse KM_INIT_KEY block bytes as stored (espefuse does
    /// not reverse purpose 12 on S31 either, `esp32s31/fields.py` KM_INIT_KEY
    /// row); seeded from `Efuse::km_init_key` on KM accesses by `S31Bus`.
    pub fn set_efuse_init_key(&mut self, key: Option<[u8; 32]>) { self.efuse_init_key = key; }
    fn key_vld(&self) -> u32 {
        let has = |p: usize| self.slots[p].is_some();
        let mut v = 0;
        if has(1) { v |= 1; }
        if has(2) { v |= 2; }
        if has(5) || (has(3) && has(4)) { v |= 4; }
        if has(6) { v |= 8; }
        if has(7) { v |= 16; }
        if has(10) || (has(8) && has(9)) { v |= 32; }
        if has(11) && has(12) { v |= 64; }
        if has(13) { v |= 128; }
        if has(14) { v |= 256; }
        if has(15) { v |= 512; }
        v
    }
    /// Deployed flash key for the FE sync: purpose-5 slot or the 3||4 pair,
    /// STATIC FLASH_KEY_LEN (bit11) preferring the 256-bit form.
    pub fn flash_key_km(&self) -> Option<Vec<u8>> {
        let pair = match (self.slots[3], self.slots[4]) { (Some(a), Some(b)) => { let mut k = a.to_vec(); k.extend_from_slice(&b); Some(k) }, _ => None };
        if self.static_config & (1 << 11) != 0 && pair.is_some() { return pair; }
        if let Some(k) = self.slots[5] { return Some(k.to_vec()); }
        pair
    }
    /// STATIC USE_EFUSE_KEY bit1 (flash): 0 = KM-deployed key selected.
    pub fn km_owns_flash_key(&self) -> bool { self.static_config & 2 == 0 }
    fn modelled_key(&mut self, purpose: u8, ctx: &[u8]) -> [u8; 32] {
        let mut inp = b"esp32sim-km-random-v1".to_vec();
        inp.push(purpose); inp.extend_from_slice(&self.counter.to_le_bytes()); inp.extend_from_slice(ctx);
        self.counter += 1;
        esp_periph::crypto::sha256(&inp)
    }
    fn ephemeral_scalar(&mut self, purpose: u8, ctx: &[u8]) -> [u8; 32] {
        loop {
            let c = self.modelled_key(purpose, ctx);
            if c != [0; 32] && c.as_slice() < P256_N_BE.as_slice() { return c; }
        }
    }
    fn unwrap_k2(&self) -> Option<[u8; 32]> {
        let init: [u8; 32] = if self.static_config & (1 << 10) != 0 { self.sw_init } else { self.efuse_init_key? };
        let dec = aes256_ecb(&init, &self.assist, true);
        let (inner, wrap) = dec.split_at(32);
        aes256_ecb(wrap.try_into().ok()?, inner, true).try_into().ok()
    }
    fn gain_compute(&mut self) -> bool {
        let purpose = self.purpose();
        if purpose == 0 { return false; }
        let key: [u8; 32] = match self.kgen_mode() {
            0 => self.modelled_key(purpose as u8, &[]),
            1 => {
                let Some(k2) = self.unwrap_k2() else { return false };
                let dec = aes256_ecb(&k2, &self.public[..32], true);
                if purpose == 6 { dec.try_into().unwrap() } else { dec.iter().rev().copied().collect::<Vec<u8>>().try_into().unwrap() }
            }
            2 | 3 => {
                if !(2..=10).contains(&purpose) { return false; }
                let point = self.public;
                let (x_le, y_le) = point.split_at(32);
                let mut x_be = [0u8; 32]; x_be.copy_from_slice(x_le); x_be.reverse();
                let mut y_be = [0u8; 32]; y_be.copy_from_slice(y_le); y_be.reverse();
                let scalar: [u8; 32] = if self.kgen_mode() == 2 {
                    self.ephemeral_scalar(purpose as u8, &point)
                } else {
                    let Some(k2) = self.unwrap_k2() else { return false };
                    let mut s = k2; s.reverse(); s
                };
                let Some((sx, _)) = esp_periph::crypto::p256_scalar_mul_point_be(&scalar, &x_be, &y_be) else { return false };
                if self.kgen_mode() == 2 {
                    let Some((gx, gy)) = esp_periph::crypto::p256_scalar_mul_g_be(&scalar) else { return false };
                    self.assist[..32].copy_from_slice(&gx.iter().rev().copied().collect::<Vec<u8>>());
                    self.assist[32..].copy_from_slice(&gy.iter().rev().copied().collect::<Vec<u8>>());
                }
                sx
            }
            4 => {
                let Some(k) = recovery_open(purpose as u8, &self.assist) else { return false };
                k
            }
            _ => return false,
        };
        self.slots[purpose as usize] = Some(key);
        self.public = recovery_blob(purpose as u8, &key);
        true
    }
    fn start_op(&mut self) { if self.state == 0 { self.state = 1; self.raw |= 1; self.result = 0; } }
    fn continue_op(&mut self) {
        match self.state {
            1 => { self.result = u32::from(self.gain_compute()); self.state = 2; self.raw |= 2; }
            2 => { self.state = 0; self.raw |= 4; }
            _ => {}
        }
    }
    fn mem_word(mem: &[u8], idx: usize) -> u32 { u32::from_le_bytes(mem[idx..idx + 4].try_into().unwrap()) }
    pub fn read(&self, off: u32) -> Result<u32, Fault> {
        if off & 3 != 0 { return Err(Fault::Misaligned); }
        if !self.enabled() { return Err(Fault::Prohibited); }
        match off {
            4 => Ok(self.force_clock), 8 => Ok(self.raw), 0xc => Ok(self.raw & self.irq_enable), 0x10 => Ok(self.irq_enable),
            0x14 => Ok(0), 0x18 => Ok(self.static_config), 0x1c => Ok(self.locks), 0x20 => Ok(self.config),
            0x24 => Ok(0), 0x28 => Ok(self.state), 0x2c => Ok(self.result), 0x30 => Ok(self.key_vld()),
            0x34 => Ok(0), // HUK_VLD: no HUK device modelled on this bus yet
            0x38 => Ok(self.timeout), 0xfc => Ok(self.date),
            0x100..=0x13c => Ok(Self::mem_word(&self.assist, (off - 0x100) as usize)),
            0x140..=0x17c => Ok(Self::mem_word(&self.public, (off - 0x140) as usize)),
            0x180..=0x19c => Ok(Self::mem_word(&self.sw_init, (off - 0x180) as usize)),
            _ => Err(Fault::Unmapped),
        }
    }
    pub fn write(&mut self, off: u32, value: u32) -> Result<(), Fault> {
        if off & 3 != 0 { return Err(Fault::Misaligned); }
        if !self.enabled() { return Err(Fault::Prohibited); }
        match off {
            4 => self.force_clock = value & 3,
            8 | 0xc => {}, // RO raw/status
            0x10 => self.irq_enable = value & 7,
            0x14 => self.raw &= !(value & 7),
            0x18 => {
                let protected = self.locks & 31 | if self.locks & 32 != 0 { 0x3e0 } else { 0 }
                    | if self.locks & 64 != 0 { 0x400 } else { 0 }
                    | if self.locks & 128 != 0 { 0x800 } else { 0 }
                    | if self.locks & 256 != 0 { 0x1000 } else { 0 };
                self.static_config = (self.static_config & protected) | (value & 0x1fff & !protected);
            }
            0x1c => self.locks |= value & 0x1ff,
            0x20 => self.config = value & 0x7f,
            0x24 => {
                if value & 1 != 0 { self.start_op(); }
                if value & 2 != 0 { self.continue_op(); }
            }
            0x28 | 0x2c | 0x30 | 0x34 => {}, // RO state/result/vld
            0x38 => self.timeout = value,
            0xfc => self.date = value & 0x0fff_ffff,
            0x100..=0x13c => self.assist[(off - 0x100) as usize..(off - 0x100) as usize + 4].copy_from_slice(&value.to_le_bytes()),
            0x140..=0x17c => self.public[(off - 0x140) as usize..(off - 0x140) as usize + 4].copy_from_slice(&value.to_le_bytes()),
            0x180..=0x19c => self.sw_init[(off - 0x180) as usize..(off - 0x180) as usize + 4].copy_from_slice(&value.to_le_bytes()),
            _ => return Err(Fault::Unmapped),
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
    fn wr_mem(k: &mut KeyManager, off: u32, data: &[u8]) {
        for (i, w) in data.as_chunks::<4>().0.iter().enumerate() { k.write(off + 4 * i as u32, u32::from_le_bytes(*w)).unwrap(); }
    }
    fn rd_mem(k: &KeyManager, off: u32, len: usize) -> Vec<u8> {
        (0..len).map(|i| (k.read(off + 4 * (i as u32 / 4)).unwrap() >> (8 * (i as u32 % 4))) as u8).collect()
    }
    // S31-tree KATs (IDF v6.1 fff9895 esp_hal_security HAL test app,
    // key_manager_test_cases.h): AES deploy pair for XTS-AES-128 whose
    // deployed k1 equals the first half of k1_64, and the ECDH1 input set
    // (same init/k2_info; k1_G from test_data_ecdh0) whose deployed key is
    // BE x(k1*k2*G) = c27bf57f... (gen script, verified with Python
    // cryptography at authoring time).
    const INIT_KEY: &str = "ee8995da3c8a4383a94b255b047ef157b8e806458776ee1b4e2e55a71f25e194";
    const K2_INFO: &str = "8f963347e1a557e92a51a9be4884254e6f501c45dbb6faeb35d227913f6757d9cb55e42b1816e7ce6cf2587117762a8605e737457134caaf6007dff4d2ee3d4b";
    const K1_ENC: &str = "37cf5b9e08263631d7513c330d5d03ad486ebe82cea9c8d5981124cc83f8f953";
    const K1: &str = "35e46d5e695a2333f83091b9eb9617255987f7afcb9ad8c9ba7d9c2227478003";
    const ECDH1_K1_G: &str = "0ed7047e9e6a06a1bf8d9dc74566b89dc441a60e7afbac697f550a892facadb4152103b6565c634afbd1a87e2fe6b36ec82e6011ce43d6d35d530122ef21b517";
    const ECDH1_X_BE: &str = "c27bf57fa7972769e338ec630004e160a10f64eb714929b18cc1fac9388feecb";
    #[test]
    fn register_field_masks_misalignment_and_clock_gate() {
        let mut k = KeyManager::default();
        assert_eq!(k.read(4), Ok(0)); assert_eq!(k.read(0x10), Ok(0));
        assert_eq!(k.read(0x20), Ok(0)); assert_eq!(k.read(0x1c), Ok(0));
        k.write(4, u32::MAX).unwrap(); assert_eq!(k.read(4), Ok(3));
        k.write(0x10, u32::MAX).unwrap(); assert_eq!(k.read(0x10), Ok(7));
        k.write(0x20, u32::MAX).unwrap(); assert_eq!(k.read(0x20), Ok(0x7f));
        k.write(0x1c, u32::MAX).unwrap(); assert_eq!(k.read(0x1c), Ok(0x1ff));
        // Misaligned accesses fault before the clock gate is consulted.
        assert_eq!(k.read(1), Err(Fault::Misaligned));
        assert_eq!(k.write(2, 0), Err(Fault::Misaligned));
        assert_eq!(k.read(0), Err(Fault::Unmapped));
        assert_eq!(k.write(0, 0), Err(Fault::Unmapped));
        assert_eq!(k.read(0x34), Ok(0), "HUK_VLD exists on S31 and reads 0 (no HUK device)");
        assert_eq!(k.read(0x38), Ok(u32::MAX), "TIMEOUT_LIMIT reset (keymng_reg.h)");
        assert_eq!(k.read(0xfc), Ok(38830480), "DATE reset (keymng_reg.h)");
        // CMD with only high bits set is a no-op (guard is value & 3).
        k.write(0x24, 4).unwrap(); assert_eq!(k.read(0x24), Ok(0));
        // Clock gate: only clock==5 enables the block; bit1 in a clock
        // write resets to cold defaults and lands disabled at clock 7.
        k.clock_write(0);
        assert_eq!(k.read(0x20), Err(Fault::Prohibited));
        assert_eq!(k.write(0x20, 0), Err(Fault::Prohibited));
        k.clock_write(7);
        assert_eq!(k.clock_read(), 7);
        assert_eq!(k.read(0x20), Err(Fault::Prohibited));
        k.clock_write(5);
        assert_eq!(k.read(0x20), Ok(0)); assert_eq!(k.read(4), Ok(0));
        assert_eq!(k.read(0x1c), Ok(0)); assert_eq!(k.read(0x18), Ok(0x1e0));
        // High clock-write bits are dropped by the &7 mask, gate stays on.
        k.clock_write(0x1000_0005);
        assert_eq!(k.clock_read(), 5); assert_eq!(k.read(0x20), Ok(0));
    }
    #[test]
    fn static_config_lock_ranges_protect_cumulatively() {
        let mut k = KeyManager::default();
        k.write(0x18, 0x1fff).unwrap(); assert_eq!(k.read(0x18), Ok(0x1fff));
        // Lock bit5 protects bits [9:5] (0x3e0); other bits still clear.
        k.write(0x1c, 32).unwrap(); k.write(0x18, 0).unwrap();
        assert_eq!(k.read(0x18), Ok(0x3e0));
        k.write(0x18, 0x1fff).unwrap();
        k.write(0x1c, 64).unwrap(); k.write(0x18, 0).unwrap();
        assert_eq!(k.read(0x18), Ok(0x3e0 | 0x400));
        k.write(0x18, 0x1fff).unwrap();
        k.write(0x1c, 128).unwrap(); k.write(0x18, 0).unwrap();
        assert_eq!(k.read(0x18), Ok(0x3e0 | 0x400 | 0x800));
        k.write(0x18, 0x1fff).unwrap();
        k.write(0x1c, 256).unwrap(); k.write(0x18, 0).unwrap();
        assert_eq!(k.read(0x18), Ok(0x1fe0));
        // Locks are one-way: writing zero never clears them.
        k.write(0x1c, 0).unwrap(); assert_eq!(k.read(0x1c), Ok(32 | 64 | 128 | 256));
    }
    #[test]
    fn cold_policy_locks_and_reserved_purpose_do_not_create_keys() {
        let mut k = KeyManager::default(); assert_eq!(k.read(0x18), Ok(0x1e0));
        k.write(0x18, 0x1802).unwrap(); k.write(0x1c, 0x182).unwrap(); k.write(0x1c, 0).unwrap();
        k.write(0x18, 0x7fd).unwrap(); assert_eq!(k.read(0x18), Ok(0x1fff)); assert_eq!(k.read(0x1c), Ok(0x182));
        k.write(0x10, 7).unwrap();
        // START with purpose 0 (reserved): LOAD->GAIN runs but RESULT=0 and
        // no slot is deployed — no fabricated key material.
        k.write(0x24, 1).unwrap(); assert_eq!(k.read(0x28), Ok(1), "LOAD");
        k.write(0x24, 2).unwrap(); assert_eq!(k.read(0x28), Ok(2), "GAIN");
        assert_eq!(k.read(0x2c), Ok(0)); assert_eq!(k.read(0x30), Ok(0));
        k.write(0x24, 2).unwrap(); assert_eq!(k.read(0x28), Ok(0), "IDLE");
        assert_eq!(k.flash_key_km(), None);
        for off in [8, 0xc, 0x28, 0x2c, 0x30] { k.write(off, u32::MAX).unwrap(); }
        assert_eq!(k.read(0x28), Ok(0)); assert_eq!(k.read(0x30), Ok(0));
        for gate in [0, 1, 4, 7] { k.clock_write(gate); assert_eq!(k.read(0x28), Err(Fault::Prohibited)); }
        k.clock_write(5); assert_eq!(k.read(0x18), Ok(0x1e0)); assert_eq!(k.read(0x1c), Ok(0)); assert_eq!(k.read(0x10), Ok(0));
        assert_eq!(k.read(0x28), Ok(0)); assert_eq!(k.read(0x2c), Ok(0)); assert_eq!(k.read(0x30), Ok(0));
    }
    fn deploy_aes(k: &mut KeyManager, purpose: u32, k1_enc: &[u8]) -> Vec<u8> {
        k.write(0x20, 1 | purpose << 3).unwrap();
        let statik = k.read(0x18).unwrap();
        k.write(0x18, statik | (1 << 10)).unwrap(); // use_sw_init_key
        k.write(0x24, 1).unwrap(); assert_eq!(k.read(0x28), Ok(1));
        wr_mem(k, 0x180, &hx(INIT_KEY));
        wr_mem(k, 0x100, &hx(K2_INFO));
        wr_mem(k, 0x140, k1_enc);
        k.write(0x24, 2).unwrap(); assert_eq!(k.read(0x28), Ok(2));
        let blob = rd_mem(k, 0x140, 64);
        k.write(0x24, 2).unwrap(); assert_eq!(k.read(0x28), Ok(0));
        blob
    }
    #[test]
    fn aes_mode_deploy_matches_s31_tree_kat() {
        let mut k = KeyManager::default();
        let blob = deploy_aes(&mut k, 5, &hx(K1_ENC));
        assert_eq!(k.read(0x2c), Ok(1), "RESULT");
        assert_eq!(k.read(0x30).unwrap() & 4, 4, "KEY_VLD flash");
        assert_eq!(k.read(8), Ok(7), "PREP|PROC|POST raw");
        assert_ne!(blob, hx(K1_ENC));
        assert_eq!(k.flash_key_km().unwrap(), hx(K1), "deployed key is the KAT k1");
        k.write(0x14, 7).unwrap(); assert_eq!(k.read(8), Ok(0), "INT_CLR clears raw");
    }
    #[test]
    fn aes_mode_deploy_with_seeded_efuse_init_key() {
        let mut k = KeyManager::default();
        assert_eq!(k.read(0x18).unwrap() & (1 << 10), 0, "reset selects eFuse init key");
        k.set_efuse_init_key(Some(hx(INIT_KEY).try_into().unwrap()));
        k.write(0x20, 1 | 5 << 3).unwrap();
        k.write(0x24, 1).unwrap();
        wr_mem(&mut k, 0x100, &hx(K2_INFO));
        wr_mem(&mut k, 0x140, &hx(K1_ENC));
        k.write(0x24, 2).unwrap();
        assert_eq!(k.read(0x2c), Ok(1));
        assert_eq!(k.flash_key_km().unwrap(), hx(K1));
        // Without any init key source the same flow refuses.
        let mut k2 = KeyManager::default();
        k2.write(0x20, 1 | 5 << 3).unwrap();
        k2.write(0x24, 1).unwrap();
        wr_mem(&mut k2, 0x100, &hx(K2_INFO));
        wr_mem(&mut k2, 0x140, &hx(K1_ENC));
        k2.write(0x24, 2).unwrap();
        assert_eq!(k2.read(0x2c), Ok(0));
        assert_eq!(k2.flash_key_km(), None);
    }
    #[test]
    fn ecdh1_deploy_matches_s31_tree_kat() {
        let mut k = KeyManager::default();
        k.write(0x20, 3 | 5 << 3).unwrap(); // ECDH1, purpose flash_128
        let statik = k.read(0x18).unwrap();
        k.write(0x18, statik | (1 << 10)).unwrap();
        k.write(0x24, 1).unwrap(); assert_eq!(k.read(0x28), Ok(1));
        wr_mem(&mut k, 0x180, &hx(INIT_KEY));
        wr_mem(&mut k, 0x100, &hx(K2_INFO));       // assist = k2_info
        wr_mem(&mut k, 0x140, &hx(ECDH1_K1_G));    // public = k1_G
        k.write(0x24, 2).unwrap();
        assert_eq!(k.read(0x2c), Ok(1), "ECDH1 RESULT");
        assert_eq!(k.flash_key_km().unwrap(), hx(ECDH1_X_BE), "deployed key is BE x(k1*k2*G)");
        k.write(0x24, 2).unwrap();
    }
    #[test]
    fn recover_mode_redeploys_the_same_key() {
        // Round-trip through the placeholder recovery format (see module doc).
        let mut k = KeyManager::default();
        let blob = deploy_aes(&mut k, 5, &hx(K1_ENC));
        let mut k2 = KeyManager::default();
        k2.write(0x20, 4 | 5 << 3).unwrap();
        k2.write(0x24, 1).unwrap();
        wr_mem(&mut k2, 0x100, &blob);
        k2.write(0x24, 2).unwrap();
        assert_eq!(k2.read(0x2c), Ok(1));
        assert_eq!(k2.flash_key_km().unwrap(), hx(K1));
        k2.write(0x24, 2).unwrap();
        // EXPORT mode has no sourced derivation: refuses, deploys nothing.
        let mut k3 = KeyManager::default();
        k3.write(0x20, 5 | 5 << 3).unwrap();
        k3.write(0x24, 1).unwrap(); k3.write(0x24, 2).unwrap();
        assert_eq!(k3.read(0x2c), Ok(0));
        assert_eq!(k3.flash_key_km(), None);
    }
}
