use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

// ------------------------------------------------------------------ classic ESP32 eFuse coding schemes
//
// Pure helpers shared by the classic `ClassicEfuse` (esp32 crate) and the
// hardware-key derivations for flash encryption / Secure Boot V1.
// Sources: IDF v5.5.4 components/efuse/esp32/esp_efuse_utility.c
// (`esp_efuse_utility_apply_34_encoding`, `apply_repeat_encoding`) and
// components/efuse/esp32/esp_efuse_table.c (block lengths by scheme);
// espefuse (esptool) `efuse/esp32/fields.py` / `emulate_efuse_controller.py`
// for the host-side encode/decode and DEC_STATUS semantics. On the classic
// chip BLK0 always uses scheme NONE; BLK1..3 use the scheme in BLK0
// RDATA6 bits [1:0] CODING_SCHEME (IDF v5.5.4
// soc/esp32/register/soc/efuse_reg.h:292-298): 0 = NONE (256-bit logical),
// 1 = 3/4 (192-bit logical), 2 = REPEAT (128-bit logical), 3 = NONE recovery
// (treated as NONE, espefuse `read_raw_coding_scheme`).

/// Encode one 24-byte logical block: every 6 data bytes become 8 physical
/// bytes (6 data + XOR of the 6 + weighted popcount sum), as in
/// `esp_efuse_utility_apply_34_encoding` (IDF v5.5.4
/// components/efuse/esp32/esp_efuse_utility.c:176-205).
pub fn coding34_encode(logical: &[u8; 24]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for g in 0..4 {
        let src = &logical[g * 6..g * 6 + 6];
        let mut xor = 0u8;
        let mut mul = 0u8;
        for (i, b) in src.iter().enumerate() {
            xor ^= b;
            mul = mul.wrapping_add(((i + 1) as u8).wrapping_mul(b.count_ones() as u8));
        }
        out[g * 8..g * 8 + 6].copy_from_slice(src);
        out[g * 8 + 6] = xor;
        out[g * 8 + 7] = mul;
    }
    out
}

/// Decode a 32-byte physical 3/4 block to its 24 logical bytes. The second
/// result is false when any group's parity bytes do not match the data
/// (the hardware DEC_STATUS warning condition); the data bytes are still
/// returned, as the hardware presents them.
pub fn coding34_decode(physical: &[u8; 32]) -> ([u8; 24], bool) {
    let mut out = [0u8; 24];
    let mut ok = true;
    for g in 0..4 {
        let grp = &physical[g * 8..g * 8 + 8];
        let mut xor = 0u8;
        let mut mul = 0u8;
        for (i, b) in grp[..6].iter().enumerate() {
            xor ^= b;
            mul = mul.wrapping_add(((i + 1) as u8).wrapping_mul(b.count_ones() as u8));
        }
        if xor != grp[6] || mul != grp[7] {
            ok = false;
        }
        out[g * 6..g * 6 + 6].copy_from_slice(&grp[..6]);
    }
    (out, ok)
}

/// REPEAT scheme physical encoding: the 16 logical bytes twice
/// (`apply_repeat_encoding`, IDF v5.5.4 esp_efuse_utility.c:207-214).
pub fn coding_repeat_encode(logical: &[u8; 16]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(logical);
    out[16..].copy_from_slice(logical);
    out
}

/// Decode a REPEAT physical block; false when the two halves differ.
pub fn coding_repeat_decode(physical: &[u8; 32]) -> ([u8; 16], bool) {
    let mut out = [0u8; 16];
    out.copy_from_slice(&physical[..16]);
    (out, physical[..16] == physical[16..])
}

/// The AES key the classic flash-encryption / secure-boot hardware derives
/// from a stored key block. The hardware reads the key in reversed byte
/// order relative to eFuse storage (espefuse reverses `flash_encryption`
/// and `secure_boot_v1` keyfiles on burn, espefuse
/// `efuse/esp32/operations.py` burn_key), and a 192-bit (3/4) key is
/// extended to 256 bits as `key || key[8..16]` after un-reversing
/// (IDF flash-encryption docs "Flash Encryption Algorithm"; espsecure
/// `_load_hardware_key`). `storage` is the *decoded logical* block bytes:
/// 32 for scheme NONE, 24 for 3/4 (scheme value 1), 16 for REPEAT (2) —
/// REPEAT keys are not used by flash encryption, but extend the same way
/// (the first 16 logical bytes twice; documented model choice,
/// REPEAT+flash-encryption is not an IDF-supported combination).
pub fn hardware_key(storage: &[u8], coding_scheme: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    let n = storage.len().min(32);
    for i in 0..n {
        key[i] = storage[n - 1 - i];
    }
    match coding_scheme {
        1 if n == 24 => {
            let ext: [u8; 8] = key[8..16].try_into().unwrap();
            key[24..].copy_from_slice(&ext);
        }
        2 if n == 16 => {
            let ext: [u8; 16] = key[..16].try_into().unwrap();
            key[16..].copy_from_slice(&ext);
        }
        _ => {}
    }
    key
}

// ------------------------------------------------------------------ classic flash encryption (AES-256, tweaked key)
//
// IDF v5.5.4 components/hal/esp32/include/hal/spi_flash_encrypted_ll.h and
// the "Flash Encryption Algorithm" in the IDF programming guide; the exact
// tweak arithmetic is espsecure `_flash_encryption_operation_esp32` /
// `_flash_encryption_tweak_key` (esptool espsecure), ported here: each
// 32-byte flash block is encrypted with the 256-bit key XOR-tweaked by the
// block offset (FLASH_CRYPT_CONFIG selects which key bit ranges the tweak
// applies to), AES is used inverted (flash "encrypt" = AES decrypt) and
// each 16-byte block is byte-reversed in and out.

const MUL1: [u64; 4] = [0x0000040000800010, 0x0000020000400008, 0x0000040000800010, 0x0000200004000080];
const MUL2: [u64; 4] = [0x2000000000000001, 0x1000000000000000, 0x2000000000000000, 0x0000000000000000];
const MUL2_MASK: [u64; 4] = [0xe00000000000000f, 0xf000000000000007, 0xe00000000000000f, 0x000000000000007f];
const TWEAK_RANGE: [[u64; 4]; 4] = [
    [0x0000000000000000, 0x0000000000000000, 0xe000000000000000, 0xffffffffffffffff],
    [0x0000000000000000, 0xf000000000000000, 0x1fffffffffffffff, 0x0000000000000000],
    [0xe000000000000000, 0x0fffffffffffffff, 0x0000000000000000, 0x0000000000000000],
    [0x1fffffffffffffff, 0x0000000000000000, 0x0000000000000000, 0x0000000000000000],
];

fn mul256x32(limbs: &[u64; 4], m: u32) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let cur = limbs[i] as u128 * m as u128 + carry;
        out[i] = cur as u64;
        carry = cur >> 64;
    }
    out
}

/// The per-block tweaked key for flash offset `offset` (32-byte aligned),
/// ported from espsecure `_flash_encryption_tweak_key`:
/// `key ^= ((mul1 * addr) | ((mul2 * addr) & mul2_mask)) & tweak_range`
/// with `addr = offset >> 5`, all arithmetic mod 2^256 big-endian.
pub fn flash_tweaked_key(key: &[u8; 32], offset: u32, crypt_config: u32) -> [u8; 32] {
    let addr = offset >> 5;
    let p1 = mul256x32(&MUL1, addr);
    let p2 = mul256x32(&MUL2, addr);
    let mut range = [0u64; 4];
    for (bit, range_bits) in TWEAK_RANGE.iter().enumerate() {
        if crypt_config & (1 << bit) != 0 {
            for (r, t) in range.iter_mut().zip(range_bits.iter()) {
                *r |= *t;
            }
        }
    }
    let tweak: [u64; 4] = std::array::from_fn(|i| (p1[i] | (p2[i] & MUL2_MASK[i])) & range[i]);
    // key integer is big-endian; LE limb 0 is the last 8 bytes
    let mut out = [0u8; 32];
    for ((out_chunk, key_chunk), t) in out.as_chunks_mut::<8>().0.iter_mut().rev().zip(key.as_chunks::<8>().0.iter().rev()).zip(tweak.iter()) {
        let k = u64::from_be_bytes(*key_chunk) ^ t;
        out_chunk.copy_from_slice(&k.to_be_bytes());
    }
    out
}

fn flash_block32(key: &[u8; 32], offset: u32, crypt_config: u32, block: &[u8; 32], encrypt: bool) -> [u8; 32] {
    let bk = flash_tweaked_key(key, offset, crypt_config);
    let mut out = [0u8; 32];
    for half in 0..2 {
        let mut b = [0u8; 16];
        b.copy_from_slice(&block[half * 16..half * 16 + 16]);
        b.reverse();
        // AES inverted: flash encrypt = AES decrypt and vice versa.
        let r = crate::crypto::aes_block(&bk, &b, encrypt);
        let mut r = r;
        r.reverse();
        out[half * 16..half * 16 + 16].copy_from_slice(&r);
    }
    out
}

/// Encrypt one 32-byte flash block at `offset` (the bootloader's in-place
/// encryption, `esp_flash_encrypt_region` with write_encrypted).
pub fn flash_encrypt_block(key: &[u8; 32], offset: u32, crypt_config: u32, plain: &[u8; 32]) -> [u8; 32] {
    flash_block32(key, offset, crypt_config, plain, true)
}

/// Decrypt one 32-byte flash block at `offset` (the cache path).
pub fn flash_decrypt_block(key: &[u8; 32], offset: u32, crypt_config: u32, cipher: &[u8; 32]) -> [u8; 32] {
    flash_block32(key, offset, crypt_config, cipher, false)
}

// ------------------------------------------------------------------ classic Secure Boot V1 digest (host-side calculation)
//
// IDF programming guide "Secure Bootloader Digest Algorithm" and espsecure
// `digest_secure_bootloader`: prefix the image with the 128-byte IV, pad
// the image to a 128-byte boundary with 0xFF, per 16-byte block reverse /
// AES-256-ECB encrypt / reverse, byte-swap each 4-byte word of the
// ciphertext, SHA-512, byte-swap each word of the digest. The hardware
// engine in the DPORT (registers at DPORT+0x4000) computes the same value
// incrementally; `sbv1_abstract` is its one-shot form, used by the engine
// model chunk by chunk (the engine feeds the same permuted ciphertext into
// its SHA-512). `image` must already be padded to a multiple of 128 and
// exclude any appended SHA-256 hash segment, exactly as the ROM does.

/// Feed one 32-byte chunk through the SBv1 permutation into `sha`
/// (chunk = two AES blocks: reverse, ECB-encrypt, reverse, word-swap).
pub fn sbv1_feed(sha: &mut crate::sha::Sha512, key: &[u8; 32], chunk: &[u8; 32]) {
    for half in 0..2 {
        let mut b = [0u8; 16];
        b.copy_from_slice(&chunk[half * 16..half * 16 + 16]);
        b.reverse();
        let r = crate::crypto::aes_block(key, &b, false);
        let mut r = r;
        r.reverse();
        for w in r.as_chunks::<4>().0 {
            let mut x = *w;
            x.reverse();
            sha.update(&x);
        }
    }
}

/// One-shot SBv1 abstract (digest) for `iv || image_padded`, returned in
/// stored (word-swapped) order as it appears in the flash digest file and
/// in the engine's abstract registers.
pub fn sbv1_abstract(key: &[u8; 32], iv: &[u8; 128], image_padded: &[u8]) -> [u8; 64] {
    let mut sha = crate::sha::Sha512::new();
    let mut chunk = [0u8; 32];
    for part in [&iv[..], image_padded] {
        for c in part.chunks(32) {
            chunk[..c.len()].copy_from_slice(c);
            sbv1_feed(&mut sha, key, &chunk);
        }
    }
    let digest = sha.finish();
    let mut out = [0u8; 64];
    for (i, w) in digest.as_chunks::<4>().0.iter().enumerate() {
        let mut x = *w;
        x.reverse();
        out[i * 4..i * 4 + 4].copy_from_slice(&x);
    }
    out
}

// ------------------------------------------------------------------ Secure Boot V2 (RSA-3072, host-side calculation)
//
// espsecure `sign_secure_boot_v2` / `verify_signature_v2` (esptool,
// espsecure/__init__.py): the image is padded with 0xFF to a 4096-byte
// sector boundary, the signed digest is SHA-256 of that padded image,
// and the signature is RSA-PSS over the prehashed digest with MGF1-
// SHA-256 and a 32-byte salt (`padding.PSS(mgf=MGF1(SHA256),
// salt_length=32`, `utils.Prehashed(SHA256)`). The eFuse-burned public
// key digest is SHA-256 of the signature-block key fields packed as
// `<384sI384sI` (n little-endian, e, R^2 mod n little-endian with
// R = 2^3072, and -n^-1 mod 2^32), `_digest_sbv2_public_key`. The ROM
// verifies the same signature through the RSA accelerator on silicon;
// these helpers are the one-shot host-side form over the shared
// `crypto::bn_modexp` primitive (public exponent only). Byte inputs
// are conventional big-endian; the signature block stores n and the
// signature byte-reversed (little-endian) for the RSA peripheral.

fn be_to_limbs(bytes: &[u8]) -> Vec<u32> {
    let mut limbs = Vec::with_capacity(bytes.len().div_ceil(4));
    for chunk in bytes.rchunks(4) {
        let mut w = [0u8; 4];
        w[4 - chunk.len()..].copy_from_slice(chunk);
        limbs.push(u32::from_be_bytes(w));
    }
    while limbs.len() > 1 && *limbs.last().unwrap() == 0 { limbs.pop(); }
    limbs
}

fn limbs_to_be(limbs: &[u32], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for (i, &limb) in limbs.iter().enumerate() {
        let end = len - 4 * i;
        if end == 0 { break; }
        let start = end.saturating_sub(4);
        out[start..end].copy_from_slice(&limb.to_be_bytes()[4 - (end - start)..]);
        if end <= 4 { break; }
    }
    out
}

fn mgf1_sha256(seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut counter = 0u32;
    while out.len() < len {
        let mut data = Vec::with_capacity(seed.len() + 4);
        data.extend_from_slice(seed);
        data.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&crate::crypto::sha256(&data));
        counter = counter.wrapping_add(1);
    }
    out.truncate(len);
    out
}

/// SBV2 image digest: SHA-256 of the sector-padded image (the caller
/// pads with 0xFF to a 4096-byte boundary, as espsecure does before
/// signing; this is exactly the digest stored in the signature block).
pub fn sbv2_digest(image_sector_padded: &[u8]) -> [u8; 32] {
    crate::crypto::sha256(image_sector_padded)
}

/// Verify an RSA-PSS-SHA256 signature (MGF1-SHA256, 32-byte salt, as
/// espsecure signs SBV2) over a prehashed SHA-256 `digest`. `n` and
/// `signature` are 384-byte big-endian RSA-3072 values. Any guest-
/// supplied pattern (zero/even modulus, signature >= n, malformed
/// padding) verifies as false, never a panic.
pub fn rsa_pss_sha256_verify(n_be: &[u8; 384], e: u64, digest: &[u8; 32], signature_be: &[u8; 384]) -> bool {
    if e == 0 { return false; }
    let n = be_to_limbs(n_be);
    if n.len() == 1 && n[0] <= 1 { return false; }
    let sig = be_to_limbs(signature_be);
    // bn_cmp is module-private to crypto; compare via trimmed lengths/words here.
    let sig_t: &[u32] = { let mut end = sig.len(); while end > 1 && sig[end - 1] == 0 { end -= 1; } &sig[..end] };
    let n_t: &[u32] = { let mut end = n.len(); while end > 1 && n[end - 1] == 0 { end -= 1; } &n[..end] };
    if sig_t.len() > n_t.len() || (sig_t.len() == n_t.len() && sig_t.iter().rev().cmp(n_t.iter().rev()) != std::cmp::Ordering::Less) {
        return false;
    }
    let mod_bits = (n_t.len() - 1) * 32 + (32 - n_t[n_t.len() - 1].leading_zeros() as usize);
    let em_len = (mod_bits - 1).div_ceil(8);
    const H_LEN: usize = 32;
    const SALT_LEN: usize = 32;
    if !(H_LEN + SALT_LEN + 2..=384).contains(&em_len) { return false; }
    let e_limbs = vec![e as u32, (e >> 32) as u32];
    let m = crate::crypto::bn_modexp(&sig, &e_limbs, &n);
    let em = limbs_to_be(&m, em_len);
    if em[em.len() - 1] != 0xbc { return false; }
    let db_len = em_len - H_LEN - 1;
    let (masked_db, h) = em.split_at(db_len);
    let h = &h[..H_LEN];
    // Leftmost 8*em_len-(mod_bits-1) bits of maskedDB must be zero.
    let excess = 8 * em_len - (mod_bits - 1);
    if excess > 0 && masked_db[0] >> (8 - excess) != 0 { return false; }
    let mask = mgf1_sha256(h, db_len);
    let mut db: Vec<u8> = masked_db.iter().zip(&mask).map(|(a, b)| a ^ b).collect();
    if excess > 0 { db[0] &= 0xff >> excess; }
    let ps_len = db_len - SALT_LEN - 1;
    if db[..ps_len].iter().any(|&b| b != 0) || db[ps_len] != 1 { return false; }
    let salt = &db[ps_len + 1..];
    let mut mprime_input = Vec::with_capacity(8 + 32 + SALT_LEN);
    mprime_input.extend_from_slice(&[0u8; 8]);
    mprime_input.extend_from_slice(digest);
    mprime_input.extend_from_slice(salt);
    crate::crypto::sha256(&mprime_input) == h
}

/// SBV2 RSA verify over `image_sector_padded`: digest is recomputed
/// with `sbv2_digest` and checked by `rsa_pss_sha256_verify`.
pub fn sbv2_verify_rsa(n_be: &[u8; 384], e: u64, image_sector_padded: &[u8], signature_be: &[u8; 384]) -> bool {
    let digest = sbv2_digest(image_sector_padded);
    rsa_pss_sha256_verify(n_be, e, &digest, signature_be)
}

/// SBV2 verify as espsecure's `verify_signature_v2` does it: the
/// digest stored in the signature block must equal SHA-256 of the
/// sector-padded image, and the PSS signature must verify over it.
pub fn sbv2_verify_rsa_with_block_digest(block_digest: &[u8; 32], n_be: &[u8; 384], e: u64, image_sector_padded: &[u8], signature_be: &[u8; 384]) -> bool {
    *block_digest == sbv2_digest(image_sector_padded) && sbv2_verify_rsa(n_be, e, image_sector_padded, signature_be)
}

/// The SBV2 public-key digest burned into eFuse (SECURE_BOOT_DIGESTx):
/// SHA-256 of `<384sI384sI` (n LE, e as u32 LE, R^2 mod n LE with
/// R = 2^3072, -n^-1 mod 2^32 as u32 LE), per espsecure
/// `_digest_sbv2_public_key`. `None` when `e` does not fit the u32
/// field or `n` is zero/even (no modular inverse exists).
pub fn sbv2_rsa_public_key_digest(n_be: &[u8; 384], e: u64) -> Option<[u8; 32]> {
    let e32 = u32::try_from(e).ok()?;
    let n = be_to_limbs(n_be);
    if n.len() == 1 && n[0] <= 1 { return None; }
    if n[0] & 1 == 0 { return None; }
    // R^2 mod n, R = 2^3072: bn_modexp squares by exponent bits, 13 steps.
    let rinv = crate::crypto::bn_modexp(&[2], &[6144], &n);
    let mut inv = 1u32;
    for _ in 0..5 { inv = inv.wrapping_mul(2u32.wrapping_sub(n[0].wrapping_mul(inv))); }
    let mprime = 0u32.wrapping_sub(inv);
    let mut packed = Vec::with_capacity(384 + 4 + 384 + 4);
    packed.extend(n_be.iter().rev());
    packed.extend_from_slice(&e32.to_le_bytes());
    packed.extend(limbs_to_be(&rinv, 384).iter().rev());
    packed.extend_from_slice(&mprime.to_le_bytes());
    Some(crate::crypto::sha256(&packed))
}

// ------------------------------------------------------------------ shared (S3/C3/C6) eFuse controller, S3 register layout
//
// IDF v5.5.4 soc/esp32s3/register/soc/efuse_reg.h: PGM_DATA0..7 at 0x00
// (shared programming window), PGM_CHECK_VALUE0..2 at 0x20, RD_WR_DIS at
// 0x2c, RD_REPEAT_DATA0..4 at 0x30, RD_* block data from 0x44, CONF at
// 0x1cc, STATUS 0x1d0, CMD 0x1d4 (PGM_CMD bit 1, BLK_NUM bits [5:2],
// READ_CMD bit 0). Block read ranges and block WR_DIS bits (in RD_WR_DIS)
// from IDF v5.5.4 components/efuse/esp32s3/esp_efuse_utility.c:22-34 and
// the espefuse esp32s3 block table. RS coding for key blocks is *not*
// validated: PGM_CHECK_VALUE words are stored but the RS syndrome is not
// computed (documented scope cut); burns OR the data words as the driver
// presents them, like the 3/4 driver-side encoding on the classic chip.
//
// The C3/C6 mount this same model with their MAC/revision fields at the
// same offsets (existing behaviour); their block counts above BLOCK3
// differ, so block-level WP/RP past BLOCK3 follows the S3 table there.
const S3_BLOCKS: [(u32, usize, u32); 11] = [
    // (rd base offset, words, wr_dis bit in RD_WR_DIS; u32::MAX = none)
    (0x2c, 6, u32::MAX),   // BLK0: RD_WR_DIS + REPEAT_DATA0..4
    (0x44, 6, 20),         // BLK1 MAC_SPI_SYS
    (0x5c, 8, 21),         // BLK2 SYS_PART1
    (0x7c, 8, 22),         // BLK3 USR_DATA
    (0x9c, 8, 23),         // BLK4 KEY0
    (0xbc, 8, 24),         // BLK5 KEY1
    (0xdc, 8, 25),         // BLK6 KEY2
    (0xfc, 8, 26),         // BLK7 KEY3
    (0x11c, 8, 27),        // BLK8 KEY4
    (0x13c, 8, 28),        // BLK9 KEY5
    (0x15c, 8, 29),        // BLK10 SYS_PART2
];
/// RD_DIS bits in RD_REPEAT_DATA0 [6:0] protect BLK4..BLK10 read-out.
const S3_RD_DIS_BIT0: u32 = 0x30;

pub struct Efuse {
    pub ram: RegRam,
    cmd: u32,
    /// Ram offset of this chip's CMD register (PGM_CMD): 0x1d4 on the S3
    /// layout (STATUS at 0x1d0), 0x1d8 on C5 (STATUS at 0x1d4, efuse_reg.h:
    /// EFUSE_STATUS_REG +0x1d4, EFUSE_CMD_REG +0x1d8). The mounts map guest
    /// offsets onto this ram, so the busy-once CMD intercept must follow
    /// the layout or it shadows STATUS on C5 (pmu_sleep_finish spins on
    /// STATUS.STATE==IDLE there).
    pub cmd_off: u32,
}
impl Efuse {
    pub fn new(mac: [u8; 6]) -> Self {
        let mut e = Efuse { ram: RegRam::new(), cmd: 0, cmd_off: 0x1d4 };
        e.ram.write(0x44, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        e.ram.write(0x48, ((mac[0] as u32) << 8 | mac[1] as u32) | (2 << 18));   // wafer_version_minor_lo = 2 (rev v0.2)
        e.ram.write(0x6c, 1);                                                    // blk_version_major = 1
        e.ram.write(0x1cc, 0x8c);
        e.ram.write(0x1d0, 0);
        e
    }
    /// RD_DIS-masked read: blocks 4..10 read as zero when their
    /// RD_REPEAT_DATA0 bit is set (espefuse emulate controller read
    /// protection). Host-side `ram.read` bypasses this, as the raw dump
    /// load path requires.
    pub fn read(&self, off: u32) -> u32 {
        if off == self.cmd_off {
            return self.cmd; // host peek; Device::read takes it (busy-once)
        }
        let rd_dis = self.ram.read(S3_RD_DIS_BIT0) & 0x7f;
        if rd_dis != 0 {
            for (blk, &(base, words, _)) in S3_BLOCKS.iter().enumerate().skip(4) {
                if rd_dis & (1 << (blk - 4)) != 0 && (base..base + 4 * words as u32).contains(&off) {
                    return 0;
                }
            }
        }
        self.ram.read(off)
    }
    /// Burn the PGM_DATA window into block `blk` (OR, eFuse bits only go
    /// 0->1), unless the block's WR_DIS bit is set.
    fn burn(&mut self, blk: usize) {
        let Some(&(base, words, wr_bit)) = S3_BLOCKS.get(blk) else { return };
        if wr_bit != u32::MAX && self.ram.read(0x2c) & (1 << wr_bit) != 0 {
            return;
        }
        for i in 0..words {
            let v = self.ram.read(4 * i as u32);
            let off = base + 4 * i as u32;
            self.ram.write(off, self.ram.read(off) | v);
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            x if x == self.cmd_off => {
                self.cmd = v;
                // CMD: PGM_CMD burns synchronously; READ_CMD clears the
                // programming window (espefuse emulate controller).
                if v & 2 != 0 {
                    self.burn(((v >> 2) & 0xf) as usize);
                }
                if v & 1 != 0 {
                    for i in 0..8 {
                        self.ram.write(4 * i, 0);
                    }
                }
            }
            _ => self.ram.write(off, v),
        }
    }
}

impl Device for Efuse {
    fn read(&mut self, off: u32) -> u32 {
        if off == self.cmd_off {
            return std::mem::take(&mut self.cmd);
        }
        Efuse::read(self, off)
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Efuse::write(self, off, v); WriteEffect::NONE }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    fn hex32(s: &str) -> [u8; 32] {
        let v = hex(s);
        assert_eq!(v.len(), 32);
        v.try_into().unwrap()
    }

    #[test]
    fn coding34_roundtrips_and_detects_parity_damage() {
        let logical: [u8; 24] = std::array::from_fn(|i| (i * 11 + 5) as u8);
        let physical = coding34_encode(&logical);
        assert_eq!(coding34_decode(&physical), (logical, true));
        let mut damaged = physical;
        damaged[7] ^= 1;
        assert!(!coding34_decode(&damaged).1);
        let mut damaged = physical;
        damaged[0] ^= 0x80;
        let (data, ok) = coding34_decode(&damaged);
        assert!(!ok && data[0] != logical[0]);
    }

    #[test]
    fn coding34_matches_idf_utility_encoding_for_a_known_block() {
        // IDF v5.5.4 esp_efuse_utility_apply_34_encoding on 24 bytes
        // 0x00..0x17: XOR and weighted-popcount bytes per 6-byte group.
        let logical: [u8; 24] = std::array::from_fn(|i| i as u8);
        let physical = coding34_encode(&logical);
        let expected: [u8; 8] = [0, 1, 2, 3, 4, 5, 1, 30];
        assert_eq!(physical[..8], expected);
    }

    #[test]
    fn repeat_roundtrips_and_detects_mismatch() {
        let logical: [u8; 16] = std::array::from_fn(|i| (255 - i) as u8);
        let physical = coding_repeat_encode(&logical);
        assert_eq!(coding_repeat_decode(&physical), (logical, true));
        let mut damaged = physical;
        damaged[20] ^= 1;
        assert!(!coding_repeat_decode(&damaged).1);
    }

    #[test]
    fn hardware_key_reverses_and_extends_192_bit_keys() {
        let storage: Vec<u8> = (0..32).collect();
        let key = hardware_key(&storage, 0);
        let expected: [u8; 32] = std::array::from_fn(|i| (31 - i) as u8);
        assert_eq!(key, expected);
        let storage24: Vec<u8> = (0..24).collect();
        let key = hardware_key(&storage24, 1);
        // un-reversed 24 bytes (23..0), then bytes [8..16] of that (15..8)
        let mut expected = [0u8; 32];
        for (i, slot) in expected.iter_mut().take(24).enumerate() {
            *slot = (23 - i) as u8;
        }
        expected[24..].copy_from_slice(&[15, 14, 13, 12, 11, 10, 9, 8]);
        assert_eq!(key, expected);
    }

    #[test]
    fn flash_encryption_matches_espsecure_vectors() {
        // espsecure `_flash_encryption_operation_esp32`, key = 0x00..0x1f,
        // plaintext = 0x00..0x3f, FLASH_CRYPT_CONFIG 0xF / 0x0.
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        let ct1000 = hex32("a354ea55e9d9d83cd027e80a6b03a53cfc3886d3f8090e2da27c51dbc4a61351");
        assert_eq!(flash_encrypt_block(&key, 0x1000, 0xf, &plain), ct1000);
        assert_eq!(flash_decrypt_block(&key, 0x1000, 0xf, &ct1000), plain);
        let ct_conf0 = hex32("12a1ca1afd2e84819588f76945e0f107108c61e2db61a4ab5b13f5356eebfe15");
        assert_eq!(flash_encrypt_block(&key, 0x10000, 0, &plain), ct_conf0);
        assert_eq!(flash_encrypt_block(&key, 0x20, 0xf, &plain),
            hex32("e051a0fee672a2f97e8276cf2d7f12767f456c609d2318772b1fbe962976a128"));
        // second 32-byte half at 0x1020
        let plain2: [u8; 32] = std::array::from_fn(|i| (32 + i) as u8);
        let ct2 = flash_encrypt_block(&key, 0x1020, 0xf, &plain2);
        assert_eq!(flash_decrypt_block(&key, 0x1020, 0xf, &ct2), plain2);
    }

    #[test]
    fn flash_encryption_192_bit_key_matches_espsecure_vector() {
        // espsecure with a 24-byte keyfile (extended key||key[8..16]),
        // plaintext 0x00..0x3f at 0x1000, conf 0xF.
        let key24: [u8; 24] = std::array::from_fn(|i| i as u8);
        let mut key = [0u8; 32];
        key[..24].copy_from_slice(&key24);
        key[24..].copy_from_slice(&key24[8..16]);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(flash_encrypt_block(&key, 0x1000, 0xf, &plain),
            hex32("9e9843fb003d20814e40efb5a89cf8964beb4fae81c7852c3190c14a066c430a"));
    }

    #[test]
    fn secure_boot_v1_abstract_matches_espsecure_algorithm() {
        // espsecure digest_secure_bootloader computation for key
        // 0x00..0x1f, IV = 0xa5*128, image = (i*7+3) for 200 bytes padded
        // with 0xff to 256 bytes.
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let iv = [0xa5u8; 128];
        let mut image = vec![0xffu8; 256];
        for (i, b) in image.iter_mut().take(200).enumerate() {
            *b = (i * 7 + 3) as u8;
        }
        let digest = sbv1_abstract(&key, &iv, &image);
        assert_eq!(digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "f6c9306d6431a96084db86e1de1338fb6e264d530e2927b68d81f639868203936fa36f80302aa7366f1af394bce9421410f61ffce84156de0182ff6503a9b723");
    }

    #[test]
    fn secure_boot_v2_rsa_pss_matches_python_cryptography_vector() {
        // Provenance (authoring-time, independent of this model): a
        // 4096-byte image (0xff-filled, first 200 bytes (i*7+3) as u8)
        // was hashed with Python hashlib SHA-256 and signed with
        // Python `cryptography` (OpenSSL) RSA-3072, PSS(MGF1-SHA256,
        // salt_length=32) over Prehashed(SHA256) digest, exactly the
        // espsecure SBV2 signing call. The public-key digest was
        // cross-checked against espsecure's own
        // `_digest_sbv2_public_key` / `_get_sbv2_rsa_primitives`
        // (rinv = 2^6144 mod n, m' = -n^-1 mod 2^32) at authoring time;
        // the constants below are pinned from that run, not from Rust.
        let n: [u8; 384] = hex(concat!(
            "adbd15e99e366d8704ae63508961a883cf62b6cb7e5c31e6128ae90d62487921",
            "4f543f9419954bee39fd39012d01f76e75a4f55566b912946192e9ee92885f34",
            "285417b26693b0b43cd1aa1274d0bafc272a40403c8bd142469c6f777506d82a",
            "f3bf56eafdfbad0b2740b15aab3b7795bc8b6f91d87b396573c3744af978ff82",
            "69f33113fc176b2e7c93208e260f73c5ce1f499ad4b29ad75f14ff4638dbaad7",
            "4c377e0c6b23c6630cc08fe750e5c2a8df8c35db0b0dbb6a056fb17f46bd8ab1",
            "2dc4cf1116e14821430213644b5d15dccd5d052aa609e51b420b82d4e53e39f9",
            "996b92cf5e96130eec03a887b04e3120457786a3b75a17a5f2831671d6275780",
            "77e9d565f6c8bca9046c1f1c7a9e1f97b1702fa0792771bdfc30b47d166d707b",
            "4848702371b3ed219f738559a7f3cdba3d7b7f22a4ed0728fa226b79299e84c2",
            "40d209922209a44dd87fe2f76ab5215596c4b23d0b84059ef48b7b2bfde78659",
            "e94fdf6f1abd47c067d784cdf914f20d5e90cf9fccbf588179b8c3e7a9ce9779",
        )).try_into().unwrap();
        let sig: [u8; 384] = hex(concat!(
            "1c1d6d369424bf98acda4bfab456c8e12bc11456c7a64ea91c3bfbd72ed01931",
            "837a5d218b32fd23bae7da0b50d3170b15d8cb0d9b3ebb9fba35827eab2baf17",
            "58da93132e1964373cace9d628646d34ddcacaa37245f36ea9be028411157f37",
            "fba433cdc22214731f25d989425a408f0f812ae9208aafdd7349371ebda3cec7",
            "f65a4aef31e0ca8a95d625c18d8e629f96d3dd113099e185b6e5ccd6cebb581c",
            "938d75eb69b73b2be76bb2e09f1e6e7594d64144ea804fae2d6f0aa504ba7447",
            "3d28397735a7131bab5b19e6d1564a55dda2be9d4ea64051bc473ec2e236a9a2",
            "860f1e9f96a526121ec2e51147ac86e388e60b8fd9df0a38ee684f0d95545faa",
            "585adb004ba5f3e1f4908b2f988df9187d70ce5da8a69195ac45e1cfebbe3ec6",
            "44f3b14a76c7a9a5b59cbc25cbd75389563be8dc4e07ca509d54c29e99406111",
            "18d1c680a19b1b665236a7ecbfd0588a8397bef616228c6045c7f5eca449f387",
            "8636aa10be2c8bcd78103c723f582cc178617fe3d67c1548b7929e46c35e6d1f",
        )).try_into().unwrap();
        let mut image = vec![0xffu8; 4096];
        for (i, b) in image.iter_mut().take(200).enumerate() { *b = (i * 7 + 3) as u8; }
        let digest = hex32("ee50382c9972f7f0337e49dd71eb6efd96f11adaa9d1ad2743b6b2ad90fb389a");
        assert_eq!(sbv2_digest(&image), digest);
        assert_eq!(sbv2_rsa_public_key_digest(&n, 65537),
            Some(hex32("a5ec67eca6a6854e611b586145759fac0b2335269d3df087ef93a30e1c5b0e29")));
        assert!(rsa_pss_sha256_verify(&n, 65537, &digest, &sig));
        assert!(sbv2_verify_rsa(&n, 65537, &image, &sig));
        assert!(sbv2_verify_rsa_with_block_digest(&digest, &n, 65537, &image, &sig));
        // Tampering and degenerate guest patterns fail closed, no panic.
        let mut bad_sig = sig; bad_sig[100] ^= 1;
        assert!(!rsa_pss_sha256_verify(&n, 65537, &digest, &bad_sig));
        let mut bad_digest = digest; bad_digest[0] ^= 1;
        assert!(!rsa_pss_sha256_verify(&n, 65537, &bad_digest, &sig));
        assert!(!sbv2_verify_rsa_with_block_digest(&bad_digest, &n, 65537, &image, &sig));
        let mut bad_image = image.clone(); bad_image[10] ^= 1;
        assert!(!sbv2_verify_rsa(&n, 65537, &bad_image, &sig));
        assert!(!rsa_pss_sha256_verify(&[0; 384], 65537, &digest, &sig));
        assert!(!rsa_pss_sha256_verify(&n, 0, &digest, &sig));
        assert!(!rsa_pss_sha256_verify(&n, 65537, &digest, &[0xff; 384]));
        assert!(!rsa_pss_sha256_verify(&[0xff; 384], 65537, &digest, &[0; 384]));
        assert_eq!(sbv2_rsa_public_key_digest(&[0; 384], 65537), None);
        assert_eq!(sbv2_rsa_public_key_digest(&n, 1 << 32), None);
        let mut even_n = n; even_n[383] &= !1;
        assert_eq!(sbv2_rsa_public_key_digest(&even_n, 65537), None);
    }

    #[test]
    fn shared_efuse_burns_via_pgm_window_and_honours_write_protection() {
        let mut e = Efuse::new([0; 6]);
        // burn BLOCK3 (USR_DATA at 0x7c) word0 = 0xdeadbeef via PGM_DATA0
        e.write(0x00, 0xdead_beef);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef);
        assert_eq!(e.ram.read(0x7c), 0xdead_beef);
        // second burn ORs more bits
        e.write(0x00, 0x0000_0001);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef | 1);
        // set WR_DIS bit22 for BLOCK3: further burns are refused
        e.ram.write(0x2c, 1 << 22);
        e.write(0x00, 0x1111_1111);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef | 1);
        // CMD reads back the last write once (busy), then 0; READ_CMD
        // clears the PGM window
        assert_eq!(Device::read(&mut e, 0x1d4), (3 << 2) | 2);
        assert_eq!(Device::read(&mut e, 0x1d4), 0);
        e.write(0x1d4, 1);
        assert_eq!(e.ram.read(0x00), 0);
    }

    #[test]
    fn shared_efuse_read_protection_zeroes_key_block_reads() {
        let mut e = Efuse::new([0; 6]);
        e.ram.write(0x9c, 0x1234_5678); // BLOCK4 KEY0 word0
        assert_eq!(e.read(0x9c), 0x1234_5678);
        e.ram.write(0x30, 1); // RD_DIS bit0 -> BLOCK4
        assert_eq!(e.read(0x9c), 0);
        assert_eq!(e.ram.read(0x9c), 0x1234_5678, "raw dump view is unmasked");
    }
}
