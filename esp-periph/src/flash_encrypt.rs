//! Flash encryption (manual XTS-AES path) for the post-classic chips, plus the eFuse
//! security fields that gate it.
//!
//! The classic ESP32 is a different algorithm in a different block (tweaked-ECB
//! `SpiEncrypt` at 0x3FF5B000, `esp32/src/periph.rs`) and is deliberately not
//! unified with this module: sharing one device across the two would change
//! classic behaviour for no guest-visible gain. What is shared here is the
//! post-classic shape the IDF HAL drives on S3/C3/C6/C5:
//! `spi_flash_encrypt_ll_*` (IDF v5.5.4 `components/hal/<chip>/include/hal/`
//! `spi_flash_encrypted_ll.h`) writes the plaintext window, the line size
//! (`size >> 5`), the physical address and TRIGGER, polls STATE, then writes
//! RELEASE so the SPI controller can send the result. Registers, per chip
//! (offsets are from the mounting block; see each chip's `periph.rs` for the
//! absolute base):
//! - S3: `DR_REG_EXT_MEM_ENC` 0x600CC000, AES_XTS_* at +0x00/+0x40..0x5c
//!   (`soc/esp32s3/include/soc/soc.h:27`, `soc/hwcrypto_reg.h:115-124`).
//! - C3: `DR_REG_XTS_AES_BASE` 0x600CC000, XTS_AES_* at +0x00/+0x40..0x5c
//!   (`soc/esp32c3/register/soc/reg_base.h:47`, `xts_aes_reg.h`).
//! - C6: inside SPI_MEM0 (`REG_SPI_MEM_BASE(0)` = 0x60002000), XTS_AES_* at
//!   +0x300/+0x340..0x35c (`soc/esp32c6/include/soc/soc.h:25`,
//!   `register/soc/xts_aes_reg.h:14,23,33,43,53,64,74,84,94`).
//! - C5: inside SPIMEM0 (0x60002000), SPI_MEM_XTS_* at +0x300/+0x340..0x35c
//!   (`soc/esp32c5/include/soc/soc.h:23`, `register/soc/spi_mem_c_reg.h:3627,
//!   3640,3654,3667,3681,3696,3710,3724,3738`).
//!
//! The transform is true AES-XTS with Espressif's sector addressing, i.e.
//! espsecure `_flash_encryption_operation_aes_xts`: the 128-byte sector
//! containing the address is byte-reversed as a whole, XTS-encrypted with
//! tweak `LE128(address & ~0x7f)`, and reversed back. A sub-sector manual
//! operation is therefore the corresponding slice of the sector transform
//! (verified against espsecure itself for 16/32/64-byte lines). That must be
//! what the hardware computes: the cache decrypt path un-does exactly the
//! sector form, so a manual write has to produce it.
//!
//! Named scope cuts (not silently absent):
//! - The SYSTEM/HP_SYSTEM `ENABLE_*_MANUAL_ENCRYPT` bits the LL sets are not
//!   decoded; the gate modelled here is the SPI_BOOT_CRYPT_CNT odd-parity
//!   field the bootloader itself tests (`efuse_hal_flash_encryption_enabled`,
//!   IDF `components/bootloader_support/src/flash_encrypt.c:91-105` in
//!   v5.5.4). A TRIGGER with even parity (or no key) is refused: state stays
//!   IDLE and the plaintext window is unchanged.
//! - The C5 Key-Manager-derived FE key (deployed by the `KEYMNG` block,
//!   init key from a purpose-`KM_INIT_KEY` block or SW_INIT_KEY mem) IS
//!   synced by the C5 crate's `pre_access`, ahead of the direct key when
//!   FORCE_USE_KEY_MANAGER_KEY or the KM use-efuse bit selects it; this
//!   crate's `sync_from_efuse` remains the direct-key-only helper for the
//!   chips without a KM sync (S3/C3/C6).
//! - The C5 XTS pseudo-round DPA option (`SPI_MEM_XTS_PSEUDO_ROUND_CONF`,
//!   `spi_mem_c_reg.h:3862`) is register storage only here.
//! - Encrypted *reads* through the cache/MMU are not this device (the classic
//!   module documents the same cut); this is the manual write path.

use crate::device::{Device, WriteEffect};
use crate::efuse::Efuse;

// ---------------------------------------------------------------- AES-XTS

fn mul_x(t: &mut [u8; 16]) {
    // Multiply by x in GF(2^128) with the XTS little-endian bit order
    // (tweak bytes are little-endian; carry runs byte 0 -> byte 15).
    let carry = t[15] >> 7;
    for i in (1..16).rev() {
        t[i] = (t[i] << 1) | (t[i - 1] >> 7);
    }
    t[0] <<= 1;
    if carry != 0 {
        t[0] ^= 0x87;
    }
}

/// One 16-byte XTS block at sector-relative flash-block index `block`
/// (0..8 within its 128-byte sector), in espsecure's reversed-sector terms:
/// reversed index `7 - block`, tweak multiplied by alpha^(7-block) times.
fn xts_block(key1: &[u8], key2: &[u8], tweak0: &[u8; 16], rev_index: usize, block: &[u8; 16], encrypt: bool) -> [u8; 16] {
    let mut t = *tweak0;
    for _ in 0..rev_index {
        mul_x(&mut t);
    }
    let mut rev = *block;
    rev.reverse();
    for (b, x) in rev.iter_mut().zip(t.iter()) {
        *b ^= x;
    }
    let mut out = crate::crypto::aes_block(key1, &rev, !encrypt);
    for (b, x) in out.iter_mut().zip(t.iter()) {
        *b ^= x;
    }
    out.reverse();
    let _ = key2;
    out
}

/// AES-XTS encrypt/decrypt of `data` (a multiple of 16 bytes, at most one
/// 128-byte sector's worth of manual-operation lines in practice, but any
/// length is handled sector by sector) at flash `address` (16-byte aligned),
/// `key` 32 bytes (XTS-AES-128: K1||K2) or 64 bytes (XTS-AES-256). Other key
/// lengths are refused by leaving `data` unchanged; the device additionally
/// gates on key presence before calling this.
pub fn xts_aes_crypt(key: &[u8], address: u32, data: &mut [u8], encrypt: bool) {
    let (k1, k2) = match key.len() {
        32 => (&key[..16], &key[16..]),
        64 => (&key[..32], &key[32..]),
        _ => return,
    };
    if !data.len().is_multiple_of(16) || !address.is_multiple_of(16) {
        return;
    }
    let mut done = 0usize;
    while done < data.len() {
        let addr = address + done as u32;
        let sector = addr & !0x7f;
        let first_block = ((addr - sector) / 16) as usize;
        let in_sector = (8 - first_block) * 16;
        let n = in_sector.min(data.len() - done);
        let mut tweak0 = [0u8; 16];
        tweak0[..4].copy_from_slice(&sector.to_le_bytes());
        let t_enc = crate::crypto::aes_block(k2, &tweak0, false);
        for (i, chunk) in data[done..done + n].as_chunks_mut::<16>().0.iter_mut().enumerate() {
            *chunk = xts_block(k1, k2, &t_enc, 7 - (first_block + i), chunk, encrypt);
        }
        done += n;
    }
}

// ---------------------------------------------------------------- eFuse fields

/// Where the flash-encryption / secure-boot fields sit in the shared
/// `esp_periph::Efuse` register map (the S3-layout map every post-classic
/// crate mounts; offsets are device offsets, from the eFuse base).
#[derive(Clone, Copy)]
pub struct EfuseSecurityLayout {
    /// SPI_BOOT_CRYPT_CNT word offset (RD_REPEAT_DATA1 +0x34 on S3/C3/C6/C5,
    /// RD_REPEAT_DATA0 +0x30 on C61); 3 bits at `crypt_cnt_shift`, odd parity
    /// = enabled.
    pub crypt_cnt_off: u32,
    pub crypt_cnt_shift: u32,
    /// SECURE_BOOT_EN word offset (RD_REPEAT_DATA2, +0x38; C61:
    /// RD_REPEAT_DATA1, +0x34).
    pub secure_boot_en_off: u32,
    pub secure_boot_en_bit: u32,
    /// SECURE_BOOT_AGGRESSIVE_REVOKE (word, bit); offset `u32::MAX` where the
    /// field does not exist.
    pub secure_boot_aggressive_off: u32,
    pub secure_boot_aggressive_bit: u32,
    /// KEY_PURPOSE_n field width: 4 (S3/C3/C6/C61) or 5 (C5) bits.
    pub key_purpose_bits: u32,
    /// KEY_PURPOSE_0..5 (word offset, shift) per slot: the packings differ
    /// per chip (S3/C6 split DATA1/DATA2, C5 5-bit split, C61 all six packed
    /// in DATA1), so the positions are table-driven, not one formula.
    pub key_purpose_pos: [(u32, u32); 6],
    /// SECURE_BOOT_SHA384_EN (C5 RD_REPEAT_DATA3 +0x3c bit 31); offset
    /// `u32::MAX` where the field does not exist.
    pub secure_boot_sha384_off: u32,
    pub secure_boot_sha384_bit: u32,
}

/// S3/C3/C6: SPI_BOOT_CRYPT_CNT [20:18] in RD_REPEAT_DATA1
/// (`soc/esp32s3/register/soc/efuse_reg.h:391-398`; C3 `:328-335`, C6
/// `:336-343` — same field), SECURE_BOOT_EN bit 20 of RD_REPEAT_DATA2
/// (`efuse_reg.h:474-480`; C3 `:411-417`, C6 `:436-442`), KEY_PURPOSE_0 at
/// RD_REPEAT_DATA1 [27:24] (`efuse_reg.h` S3 KEY_PURPOSE_0 block, C6
/// `:368-371`), KEY_PURPOSE_2.. at RD_REPEAT_DATA2 [3:0]+4k (C6 `:386ff`).
pub const EFUSE_SEC_LAYOUT_4BIT: EfuseSecurityLayout = EfuseSecurityLayout {
    crypt_cnt_off: 0x34,
    crypt_cnt_shift: 18,
    secure_boot_en_off: 0x38,
    secure_boot_en_bit: 20,
    secure_boot_aggressive_off: 0x38,
    secure_boot_aggressive_bit: 21,
    key_purpose_bits: 4,
    key_purpose_pos: [(0x34, 24), (0x34, 28), (0x38, 0), (0x38, 4), (0x38, 8), (0x38, 12)],
    secure_boot_sha384_off: u32::MAX,
    secure_boot_sha384_bit: 0,
};

/// C5: SPI_BOOT_CRYPT_CNT [18:16] (`soc/esp32c5/register/soc/efuse_reg.h:448-456`),
/// SECURE_BOOT_EN bit 25 of RD_REPEAT_DATA2 (`:556-564`; word at `:502`),
/// KEY_PURPOSE_0 [26:22] 5-bit (`:474ff` RD_REPEAT_DATA1), KEY_PURPOSE_2
/// [4:0] 5-bit in RD_REPEAT_DATA2 (`:512ff`), SECURE_BOOT_SHA384_EN bit 31 of
/// RD_REPEAT_DATA3 (`:732-735`, word at `:596`).
pub const EFUSE_SEC_LAYOUT_C5: EfuseSecurityLayout = EfuseSecurityLayout {
    crypt_cnt_off: 0x34,
    crypt_cnt_shift: 16,
    secure_boot_en_off: 0x38,
    secure_boot_en_bit: 25,
    secure_boot_aggressive_off: 0x38,
    secure_boot_aggressive_bit: 26,
    key_purpose_bits: 5,
    key_purpose_pos: [(0x34, 22), (0x34, 27), (0x38, 0), (0x38, 5), (0x38, 10), (0x38, 15)],
    secure_boot_sha384_off: 0x3c,
    secure_boot_sha384_bit: 31,
};

/// C61: SPI_BOOT_CRYPT_CNT [25:23] in RD_REPEAT_DATA0 (+0x30)
/// (`soc/esp32c61/register/soc/efuse_reg.h:275-282`; word at `:162`),
/// SECURE_BOOT_EN bit 26 of RD_REPEAT_DATA1 (+0x34) (`:368-374`; word at
/// `:318`), SECURE_BOOT_AGGRESSIVE_REVOKE bit 27 of the same word
/// (`:375-382`), KEY_PURPOSE_0..5 packed [3:0]+4k in RD_REPEAT_DATA1
/// (`:319-360`). No SECURE_BOOT_SHA384_EN field exists on the C61.
pub const EFUSE_SEC_LAYOUT_C61: EfuseSecurityLayout = EfuseSecurityLayout {
    crypt_cnt_off: 0x30,
    crypt_cnt_shift: 23,
    secure_boot_en_off: 0x34,
    secure_boot_en_bit: 26,
    secure_boot_aggressive_off: 0x34,
    secure_boot_aggressive_bit: 27,
    key_purpose_bits: 4,
    key_purpose_pos: [(0x34, 0), (0x34, 4), (0x34, 8), (0x34, 12), (0x34, 16), (0x34, 20)],
    secure_boot_sha384_off: u32::MAX,
    secure_boot_sha384_bit: 0,
};

/// KEY0..KEY5 read bases in the shared Efuse map (`S3_BLOCKS` in
/// `efuse.rs`: BLK4..BLK9). The per-chip seeders (`efuse_c3/c6/c5`) mount
/// this same map, so key sync follows it on all four chips.
pub const KEY_BLOCK_BASES: [u32; 6] = [0x9c, 0xbc, 0xdc, 0xfc, 0x11c, 0x13c];

/// PURPOSE value for a single-block XTS_AES_128_KEY, and the S3
/// XTS_AES_256_KEY_1/_2 pair (IDF `esp_efuse_chip.h` per chip: S3 `:66-68`,
/// C3/C6 `:66`, C5 `:67`).
pub const KEY_PURPOSE_XTS_AES_128: u32 = 4;
pub const KEY_PURPOSE_XTS_AES_256_1: u32 = 2;
pub const KEY_PURPOSE_XTS_AES_256_2: u32 = 3;

/// SPI_BOOT_CRYPT_CNT at the layout's crypt word (RD_REPEAT_DATA1 +0x34,
/// C61 RD_REPEAT_DATA0 +0x30), 3 bits.
pub fn efuse_flash_crypt_cnt(e: &Efuse, l: &EfuseSecurityLayout) -> u32 {
    (e.ram.read(l.crypt_cnt_off) >> l.crypt_cnt_shift) & 0x7
}

/// Flash encryption is enabled iff the CNT field has odd parity
/// (IDF flash-encryption docs + `efuse_reg.h` field comments above).
pub fn efuse_flash_encryption_enabled(e: &Efuse, l: &EfuseSecurityLayout) -> bool {
    efuse_flash_crypt_cnt(e, l).count_ones() % 2 == 1
}

/// SECURE_BOOT_EN (the SBV2/ECDSA enable on these chips; there is no V1
/// field — see the per-chip helpers' docs).
pub fn efuse_secure_boot_enabled(e: &Efuse, l: &EfuseSecurityLayout) -> bool {
    e.ram.read(l.secure_boot_en_off) & (1 << l.secure_boot_en_bit) != 0
}

/// SECURE_BOOT_AGGRESSIVE_REVOKE where the layout has it (S3/C3/C6 +0x38
/// bit 21, C5 +0x38 bit 26, C61 +0x34 bit 27).
pub fn efuse_secure_boot_aggressive_revoke_enabled(e: &Efuse, l: &EfuseSecurityLayout) -> bool {
    l.secure_boot_aggressive_off != u32::MAX && e.ram.read(l.secure_boot_aggressive_off) & (1 << l.secure_boot_aggressive_bit) != 0
}

/// SECURE_BOOT_SHA384_EN where the layout has it (C5 only).
pub fn efuse_secure_boot_sha384_enabled(e: &Efuse, l: &EfuseSecurityLayout) -> bool {
    l.secure_boot_sha384_off != u32::MAX && e.ram.read(l.secure_boot_sha384_off) & (1 << l.secure_boot_sha384_bit) != 0
}

/// KEY_PURPOSE_n (n = 0..6) at the layout's table position for the slot
/// (S3/C6: KEY0/KEY1 in RD_REPEAT_DATA1 [27:24]/[31:28], KEY2..5 in
/// RD_REPEAT_DATA2; C5: 5-bit split; C61: all six packed in
/// RD_REPEAT_DATA1 — see each layout const). Slots past 5 read 0.
pub fn efuse_key_purpose(e: &Efuse, l: &EfuseSecurityLayout, idx: usize) -> u32 {
    let w = l.key_purpose_bits;
    let Some(&(word, shift)) = l.key_purpose_pos.get(idx) else { return 0 };
    (e.ram.read(word) >> shift) & ((1u32 << w) - 1)
}

/// ESP32-P4 hw_ver3 KEY_PURPOSE_n_H bit (word offset, bit) per slot 0..6:
/// slots 0..4 are the high word bits of RD_REPEAT_DATA3 (+0x3c, register at
/// `soc/esp32p4/register/hw_ver3/soc/efuse_reg.h:543-546` — _H0 bit 27
/// `:627-633`, _H1 bit 28 `:634-640`, _H2 bit 29 `:641-647`, _H3 bit 30
/// `:648-654`, _H4 bit 31 `:655-661`, each "Purpose of KeyN. The 5-th bit");
/// slot 5 spills to RD_REPEAT_DATA4 (+0x40, register `:663-666`) bit 4
/// (`:689-695`). The hw_ver1 header has no KEY_PURPOSE_n_H fields at all.
pub const EFUSE_KEY_PURPOSE_H_BITS: [(u32, u32); 6] = [(0x3c, 27), (0x3c, 28), (0x3c, 29), (0x3c, 30), (0x3c, 31), (0x40, 4)];

/// KEY_PURPOSE_n on a rev3-style 4-bit chip (ESP32-P4 hw_ver3): the low
/// 4-bit field `efuse_key_purpose` decodes (hw_ver3 `efuse_reg.h:409-455`,
/// identical shifts to hw_ver1 `:391-437`) OR'd with the slot's `_H` 5th
/// bit at value 16, i.e. the 5-bit combined purpose `low4 | (_H << 4)`
/// (IDF v5.5.4 `efuse/esp32p4/include/esp_efuse_chip.h:89-94`: purposes
/// 16/17/18 exist only `#if !CONFIG_ESP32P4_SELECTS_REV_LESS_V3`, with
/// `ESP_EFUSE_KEY_PURPOSE_MAX` 32 there vs 16 on rev < 3). Additive only:
/// `efuse_key_purpose` above is unchanged, and for a layout without the
/// 4BIT packing (C5's 5-bit fields, C61's DATA1-packed fields) this returns
/// the plain decode, since the `_H` extension is defined against that
/// packing. Indices past slot 5 read 0 (the S31 `key_purpose` precedent).
pub fn efuse_key_purpose_rev3(e: &Efuse, l: &EfuseSecurityLayout, idx: usize) -> u32 {
    if idx >= 6 {
        return 0;
    }
    let low = efuse_key_purpose(e, l, idx);
    if l.key_purpose_bits != 4 || l.key_purpose_pos[0] != (0x34, 24) {
        return low;
    }
    let (word, bit) = EFUSE_KEY_PURPOSE_H_BITS[idx];
    low | (((e.ram.read(word) >> bit) & 1) << 4)
}

fn key_block_bytes(e: &Efuse, idx: usize) -> [u8; 32] {
    let base = KEY_BLOCK_BASES[idx];
    let mut out = [0u8; 32];
    for (i, chunk) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        chunk.copy_from_slice(&e.ram.read(base + 4 * i as u32).to_le_bytes());
    }
    out
}

/// The hardware XTS key from eFuse key blocks, bypassing RD_DIS masking
/// (the flash-encryption hardware reads the key even when software reads are
/// protected — the classic `decoded_block` precedent). Storage is
/// byte-reversed relative to the keyfile (espefuse `"Reverse"` for these
/// purposes, e.g. `espefuse/efuse/esp32s3/fields.py:353-355`), so the
/// hardware key is the reversed storage. A purpose-4 block gives the
/// 32-byte XTS-AES-128 key; a purpose-2 + purpose-3 pair (S3 XTS-AES-256)
/// gives the 64-byte key. `None` when neither is burned.
pub fn efuse_xts_key(e: &Efuse, l: &EfuseSecurityLayout) -> Option<Vec<u8>> {
    let purposes: Vec<u32> = (0..6).map(|i| efuse_key_purpose(e, l, i)).collect();
    xts_key_from_purposes(e, &purposes)
}

/// `efuse_xts_key` over an already-decoded purpose vector (the shared
/// selection core; pure refactor of the selection above).
fn xts_key_from_purposes(e: &Efuse, purposes: &[u32]) -> Option<Vec<u8>> {
    if let Some(i) = purposes.iter().position(|&p| p == KEY_PURPOSE_XTS_AES_128) {
        let mut storage = key_block_bytes(e, i);
        storage.reverse();
        return Some(storage.to_vec());
    }
    let i1 = purposes.iter().position(|&p| p == KEY_PURPOSE_XTS_AES_256_1);
    let i2 = purposes.iter().position(|&p| p == KEY_PURPOSE_XTS_AES_256_2);
    if let (Some(a), Some(b)) = (i1, i2) {
        let mut k = Vec::with_capacity(64);
        let mut s1 = key_block_bytes(e, a);
        s1.reverse();
        k.extend_from_slice(&s1);
        let mut s2 = key_block_bytes(e, b);
        s2.reverse();
        k.extend_from_slice(&s2);
        return Some(k);
    }
    None
}

/// `efuse_xts_key` with rev3 5-bit purposes (`efuse_key_purpose_rev3`):
/// a slot whose `_H` bit aliases its low nibble onto XTS purpose 2/3/4
/// (e.g. combined purpose 18 = ECDSA_KEY_P384_H, low4 = 2) is no longer
/// selected as that XTS key. Direct purposes 2/3/4 with `_H` clear decode
/// identically, so rev3 silicon with no `_H` bits burned selects the same
/// key as `efuse_xts_key`.
pub fn efuse_xts_key_rev3(e: &Efuse, l: &EfuseSecurityLayout) -> Option<Vec<u8>> {
    let purposes: Vec<u32> = (0..6).map(|i| efuse_key_purpose_rev3(e, l, i)).collect();
    xts_key_from_purposes(e, &purposes)
}

// ---------------------------------------------------------------- the device

/// Register offsets (from the mounting block) of the manual XTS-AES engine.
#[derive(Clone, Copy)]
pub struct XtsLayout {
    /// Plaintext window base; `block_max` bytes follow.
    pub plain_off: u32,
    /// LINESIZE register; DESTINATION/PHYSICAL/TRIGGER/RELEASE/DESTROY/STATE/DATE follow at +4..+0x18.
    pub ctrl_off: u32,
    /// SOC_FLASH_ENCRYPTED_XTS_AES_BLOCK_MAX: 64 (S3/C6/C5), 32 (C3).
    pub block_max: u32,
    /// LINESIZE field mask: 1 bit on C3, 2 bits elsewhere.
    pub linesize_mask: u32,
}

/// S3/C3 standalone block at 0x600CC000 (plain +0x00, control +0x40).
pub const XTS_LAYOUT_STANDALONE_64: XtsLayout = XtsLayout { plain_off: 0, ctrl_off: 0x40, block_max: 64, linesize_mask: 3 };
/// C3 standalone block; SOC_FLASH_ENCRYPTED_XTS_AES_BLOCK_MAX is 32
/// (`soc/esp32c3/include/soc/soc_caps.h:401`) and LINESIZE is 1 bit
/// (`xts_aes_reg.h` XTS_AES_LINESIZE [0]).
pub const XTS_LAYOUT_STANDALONE_C3: XtsLayout = XtsLayout { plain_off: 0, ctrl_off: 0x40, block_max: 32, linesize_mask: 1 };
/// C6/C5 inside SPI_MEM0: plain +0x300, control +0x340.
pub const XTS_LAYOUT_SPI_MEM: XtsLayout = XtsLayout { plain_off: 0x300, ctrl_off: 0x340, block_max: 64, linesize_mask: 3 };

const STATE_IDLE: u32 = 0;
const STATE_RELEASE: u32 = 2;
const STATE_USE: u32 = 3;

/// The manual flash-encryption engine guest software drives through
/// `spi_flash_encryption_hal_prepare` / the LL above. Synchronous: TRIGGER
/// computes immediately and lands in RELEASE (the LL's wait-idle polls for
/// STATE != 1, which this satisfies); RELEASE moves to USE, at which point
/// the modelled plaintext window holds the ciphertext (on silicon the
/// result is handed to the SPI controller instead — reading it back from
/// the window is the classic `SpiEncrypt` precedent and keeps the result
/// observable without a bus hook).
pub struct FlashEncrypt {
    layout: XtsLayout,
    key: Vec<u8>,
    enabled: bool,
    plain: [u8; 64],
    linesize: u32,
    destination: u32,
    address: u32,
    state: u32,
    date: u32,
}

impl Default for FlashEncrypt {
    fn default() -> Self {
        Self::new(XTS_LAYOUT_STANDALONE_64)
    }
}

impl FlashEncrypt {
    pub fn new(layout: XtsLayout) -> Self {
        FlashEncrypt { layout, key: Vec::new(), enabled: false, plain: [0; 64], linesize: 0, destination: 0, address: 0, state: STATE_IDLE, date: 0 }
    }

    /// Sync from eFuse (called by the chip's `pre_access`): the hardware key
    /// for the XTS purposes and the CNT-parity enable. Cheap and idempotent;
    /// called on accesses to this block only.
    pub fn sync_from_efuse(&mut self, e: &Efuse, l: &EfuseSecurityLayout) {
        self.enabled = efuse_flash_encryption_enabled(e, l);
        self.key = efuse_xts_key(e, l).unwrap_or_default();
    }

    /// Direct-drive seam for tests (`set_key` on the classic device).
    pub fn set_key(&mut self, key: Vec<u8>, enabled: bool) {
        self.key = key;
        self.enabled = enabled;
    }

    fn block_len(&self) -> usize {
        let v = self.linesize & self.layout.linesize_mask;
        (16usize << v).min(self.layout.block_max as usize)
    }

    /// (address, ciphertext words) once RELEASE has made the result usable.
    pub fn prepared(&self) -> Option<(u32, Vec<u8>)> {
        if self.state == STATE_USE {
            Some((self.address, self.plain[..self.block_len()].to_vec()))
        } else {
            None
        }
    }
}

impl Device for FlashEncrypt {
    fn read(&mut self, off: u32) -> u32 {
        let l = self.layout;
        if (l.plain_off..l.plain_off + l.block_max).contains(&off) && off.is_multiple_of(4) {
            let i = (off - l.plain_off) as usize;
            return u32::from_le_bytes(self.plain[i..i + 4].try_into().unwrap());
        }
        match off {
            o if o == l.ctrl_off => self.linesize & l.linesize_mask,
            o if o == l.ctrl_off + 0x04 => self.destination,
            o if o == l.ctrl_off + 0x08 => self.address,
            o if o == l.ctrl_off + 0x18 => self.state,
            o if o == l.ctrl_off + 0x1c => self.date,
            _ => 0,
        }
    }

    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        let l = self.layout;
        if (l.plain_off..l.plain_off + l.block_max).contains(&off) && off.is_multiple_of(4) {
            let i = (off - l.plain_off) as usize;
            self.plain[i..i + 4].copy_from_slice(&v.to_le_bytes());
            return WriteEffect::NONE;
        }
        match off {
            o if o == l.ctrl_off => self.linesize = v,
            o if o == l.ctrl_off + 0x04 => self.destination = v & 1,
            o if o == l.ctrl_off + 0x08 => self.address = v,
            o if o == l.ctrl_off + 0x0c && v & 1 != 0 => {
                // Refused (even CNT parity, absent/odd-length key, or an
                // unaligned physical address): no state change, window kept.
                if self.enabled && matches!(self.key.len(), 32 | 64) && self.address.is_multiple_of(16) {
                    let n = self.block_len();
                    xts_aes_crypt(&self.key, self.address, &mut self.plain[..n], true);
                    self.state = STATE_RELEASE;
                }
            }
            o if o == l.ctrl_off + 0x10 && v & 1 != 0 => {
                if self.state == STATE_RELEASE {
                    self.state = STATE_USE;
                }
            }
            o if o == l.ctrl_off + 0x14 && v & 1 != 0 => {
                self.state = STATE_IDLE;
                self.plain = [0; 64];
            }
            o if o == l.ctrl_off + 0x1c => self.date = v,
            _ => {}
        }
        WriteEffect::NONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex32(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    // Pinned vectors: espsecure `_flash_encryption_operation_aes_xts`
    // (esptool's installed espsecure, authoring-time run, independent of
    // this Rust model), keyfile = hardware key bytes 0x00..0x1f (256-bit)
    // resp. 0x00..0x3f (512-bit), plaintext = its offset bytes.
    #[test]
    fn xts_matches_espsecure_aes_xts_vectors() {
        let key: Vec<u8> = (0..32).collect();
        let plain: Vec<u8> = (0..32).collect();
        let mut buf = plain.clone();
        xts_aes_crypt(&key, 0x1000, &mut buf, true);
        assert_eq!(buf, hex32("2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3"));
        xts_aes_crypt(&key, 0x1000, &mut buf, false);
        assert_eq!(buf, plain, "decrypt(encrypt(x)) == x");
        // second line of the same sector is the corresponding sector slice
        let plain2: Vec<u8> = (32..64).collect();
        let mut buf2 = plain2.clone();
        xts_aes_crypt(&key, 0x1020, &mut buf2, true);
        assert_eq!(buf2, hex32("1243b4916aeee963800bab27b8b3fb065a1cbcfb511d2d74a4f53ea8ae7c3949"));
        // 16-byte line at 0x1010 (espsecure slice of the 128-byte sector)
        let mut buf3: Vec<u8> = (16..48).collect();
        xts_aes_crypt(&key, 0x1010, &mut buf3, true);
        assert_eq!(buf3, hex32("54da1a9b073f34201ae66a6aba34a2f31243b4916aeee963800bab27b8b3fb06"));
        // XTS-AES-256 (64-byte key, S3)
        let key64: Vec<u8> = (0..64).collect();
        let mut buf4 = plain.clone();
        xts_aes_crypt(&key64, 0x1000, &mut buf4, true);
        assert_eq!(buf4, hex32("26c007f32a0ab24bdcdd69efac15924b876a1ef30864c76c630579bf4d777d22"));
        xts_aes_crypt(&key64, 0x1000, &mut buf4, false);
        assert_eq!(buf4, plain);
    }

    #[test]
    fn efuse_security_fields_decode_per_layout() {
        // 4-bit layout (S3): CNT bits [20:18] of +0x34, SB_EN bit20 of +0x38,
        // KEY_PURPOSE_0 [27:24] of +0x34.
        let mut e = Efuse::new([0; 6]);
        assert!(!efuse_flash_encryption_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT));
        assert!(!efuse_secure_boot_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT));
        e.ram.write(0x34, (1 << 18) | (4 << 24)); // CNT=001 (odd -> enabled), KEY0 purpose = XTS_AES_128
        assert_eq!(efuse_flash_crypt_cnt(&e, &EFUSE_SEC_LAYOUT_4BIT), 1);
        assert!(efuse_flash_encryption_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT));
        assert_eq!(efuse_key_purpose(&e, &EFUSE_SEC_LAYOUT_4BIT, 0), 4);
        e.ram.write(0x34, (0b11 << 18) | (4 << 24)); // CNT=011 (even -> disabled)
        assert!(!efuse_flash_encryption_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT));
        e.ram.write(0x38, 1 << 20);
        assert!(efuse_secure_boot_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT));
        // key block storage reverses to the hardware key (keyfile 0x00..0x1f)
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            e.ram.write(KEY_BLOCK_BASES[0] + 4 * i as u32, u32::from_le_bytes(*w));
        }
        let key = efuse_xts_key(&e, &EFUSE_SEC_LAYOUT_4BIT).unwrap();
        assert_eq!(key, (0..32u8).collect::<Vec<_>>());
        // C5 layout: CNT shift 16, SB_EN bit25, 5-bit KEY_PURPOSE_0 at [26:22]
        let mut c5 = Efuse::new([0; 6]);
        c5.ram.write(0x34, (1 << 16) | (4 << 22));
        assert!(efuse_flash_encryption_enabled(&c5, &EFUSE_SEC_LAYOUT_C5));
        assert_eq!(efuse_key_purpose(&c5, &EFUSE_SEC_LAYOUT_C5, 0), 4);
        c5.ram.write(0x38, 1 << 25);
        assert!(efuse_secure_boot_enabled(&c5, &EFUSE_SEC_LAYOUT_C5));
        assert!(!efuse_secure_boot_sha384_enabled(&c5, &EFUSE_SEC_LAYOUT_C5));
        c5.ram.write(0x3c, 1 << 31);
        assert!(efuse_secure_boot_sha384_enabled(&c5, &EFUSE_SEC_LAYOUT_C5));
        assert!(!efuse_secure_boot_sha384_enabled(&e, &EFUSE_SEC_LAYOUT_4BIT), "no such field on S3");
        // C61 layout: CNT [25:23] of RD_REPEAT_DATA0 (+0x30), SB_EN bit26 and
        // AGGRESSIVE bit27 of RD_REPEAT_DATA1 (+0x34), KP0..5 packed [3:0]+4k
        // in +0x34 (efuse_reg.h:275-282,319-360,368-382). The cloned 4BIT
        // positions must not decode here.
        let mut c61 = Efuse::new([0; 6]);
        c61.ram.write(0x34, (1 << 24) | (1 << 18)); // C6-clone KP0/CNT positions
        c61.ram.write(0x38, 1 << 20); // C6-clone SB_EN position
        assert!(!efuse_flash_encryption_enabled(&c61, &EFUSE_SEC_LAYOUT_C61), "clone CNT [20:18]@+0x34 is not C61 CNT");
        assert!(!efuse_secure_boot_enabled(&c61, &EFUSE_SEC_LAYOUT_C61), "clone SB bit20@+0x38 is not C61 SB");
        assert_eq!(efuse_key_purpose(&c61, &EFUSE_SEC_LAYOUT_C61, 0), 0, "KP0 is [3:0] on C61, not [27:24]");
        c61.ram.write(0x30, 1 << 23); // CNT=001 (odd -> enabled)
        c61.ram.write(0x34, (1 << 26) | (1 << 27) | 4 | (9 << 20)); // SB_EN|AGGRESSIVE|KP0=4|KP5=9
        assert_eq!(efuse_flash_crypt_cnt(&c61, &EFUSE_SEC_LAYOUT_C61), 1);
        assert!(efuse_flash_encryption_enabled(&c61, &EFUSE_SEC_LAYOUT_C61));
        assert!(efuse_secure_boot_enabled(&c61, &EFUSE_SEC_LAYOUT_C61));
        assert!(efuse_secure_boot_aggressive_revoke_enabled(&c61, &EFUSE_SEC_LAYOUT_C61));
        assert_eq!(efuse_key_purpose(&c61, &EFUSE_SEC_LAYOUT_C61, 0), 4);
        assert_eq!(efuse_key_purpose(&c61, &EFUSE_SEC_LAYOUT_C61, 5), 9);
        assert!(!efuse_secure_boot_sha384_enabled(&c61, &EFUSE_SEC_LAYOUT_C61), "no SHA384 field on C61");
        // Aggressive on the pre-existing layouts (same helper, other words).
        let mut s3 = Efuse::new([0; 6]);
        s3.ram.write(0x38, 1 << 21);
        assert!(efuse_secure_boot_aggressive_revoke_enabled(&s3, &EFUSE_SEC_LAYOUT_4BIT));
        let mut c5b = Efuse::new([0; 6]);
        c5b.ram.write(0x38, 1 << 26);
        assert!(efuse_secure_boot_aggressive_revoke_enabled(&c5b, &EFUSE_SEC_LAYOUT_C5));
    }

    #[test]
    fn efuse_key_purpose_rev3_h_extension_decodes_5bit() {
        // P4 hw_ver3 image: low4 fields as EFUSE_SEC_LAYOUT_4BIT decodes,
        // _H bits in RD_REPEAT_DATA3 (+0x3c bits 27..31, slots 0..4) and
        // RD_REPEAT_DATA4 (+0x40 bit 4, slot 5) — efuse_reg.h hw_ver3
        // :627-661,689-695. Combined purposes: 18,3,22,16,31,21.
        let mut e = Efuse::new([0; 6]);
        e.ram.write(0x34, (2 << 24) | (3 << 28)); // KP0 low=2, KP1 low=3
        e.ram.write(0x38, 6 | (15 << 8) | (5 << 12)); // KP2=6, KP3=0, KP4=15, KP5=5
        e.ram.write(0x3c, (1 << 27) | (1 << 29) | (1 << 30) | (1 << 31)); // _H0,_H2,_H3,_H4
        e.ram.write(0x40, 1 << 4); // _H5
        let rev3: Vec<u32> = (0..6).map(|i| efuse_key_purpose_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT, i)).collect();
        assert_eq!(rev3, [18, 3, 22, 16, 31, 21], "5-bit combined purposes");
        // The legacy 4-bit decode is byte-identical (ignores the _H words).
        let legacy: Vec<u32> = (0..6).map(|i| efuse_key_purpose(&e, &EFUSE_SEC_LAYOUT_4BIT, i)).collect();
        assert_eq!(legacy, [2, 3, 6, 0, 15, 5]);
        assert_eq!(efuse_key_purpose_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT, 6), 0, "past slot 5 reads 0");
        // Non-4-bit layout: _H guard leaves the packed decode untouched.
        let mut c5 = Efuse::new([0; 6]);
        c5.ram.write(0x34, 4 << 22);
        c5.ram.write(0x3c, 1 << 27);
        assert_eq!(efuse_key_purpose_rev3(&c5, &EFUSE_SEC_LAYOUT_C5, 0), 4);
        // XTS selection: KEY0 combined 18 must not alias to XTS-256_1 (2);
        // with KEY1=3 alone the rev3 decode finds no key, the legacy
        // decode pairs KEY0+KEY1 (the pre-fix aliasing, pinned here).
        let burn = |e: &mut Efuse, idx: usize, keyfile: &[u8; 32]| {
            let storage: Vec<u8> = keyfile.iter().rev().copied().collect();
            for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
                e.ram.write(KEY_BLOCK_BASES[idx] + 4 * i as u32, u32::from_le_bytes(*w));
            }
        };
        let mut k0 = [0u8; 32];
        let mut k1 = [0u8; 32];
        let mut k2 = [0u8; 32];
        for i in 0..32 {
            k0[i] = i as u8;
            k1[i] = 32 + i as u8;
            k2[i] = 64 + i as u8;
        }
        burn(&mut e, 0, &k0);
        burn(&mut e, 1, &k1);
        assert_eq!(efuse_xts_key_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT), None, "purpose 18 + 3: no XTS pair");
        let mut pair: Vec<u8> = k0.to_vec();
        pair.extend_from_slice(&k1);
        assert_eq!(efuse_xts_key(&e, &EFUSE_SEC_LAYOUT_4BIT), Some(pair), "legacy aliasing pinned");
        // Clearing _H0 restores the pair under the rev3 decode too.
        e.ram.write(0x3c, (1 << 29) | (1 << 30) | (1 << 31));
        let mut pair: Vec<u8> = k0.to_vec();
        pair.extend_from_slice(&k1);
        assert_eq!(efuse_xts_key_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT), Some(pair.clone()));
        // A genuine purpose-4 slot (KEY2, _H2 set above -> combined 20)
        // must not alias either; clear _H2 and it selects KEY2 storage.
        e.ram.write(0x38, 4 | (15 << 8) | (5 << 12)); // KP2 low=4
        burn(&mut e, 2, &k2);
        assert_eq!(efuse_xts_key_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT), Some(pair.clone()), "combined 20 is not XTS-128");
        e.ram.write(0x3c, 1 << 30 | 1 << 31);
        assert_eq!(efuse_xts_key_rev3(&e, &EFUSE_SEC_LAYOUT_4BIT), Some(k2.to_vec()), "purpose 4 selects KEY2");
    }

    #[test]
    fn device_trigger_refuses_even_cnt_parity() {
        let mut d = FlashEncrypt::new(XTS_LAYOUT_STANDALONE_64);
        d.set_key((0..32).collect(), false); // even CNT parity
        Device::write(&mut d, 0x40, 1); // LINESIZE = 32 bytes
        Device::write(&mut d, 0x48, 0x1000);
        for (i, w) in (0..32u8).collect::<Vec<_>>().as_chunks::<4>().0.iter().enumerate() {
            Device::write(&mut d, 4 * i as u32, u32::from_le_bytes(*w));
        }
        Device::write(&mut d, 0x4c, 1); // TRIGGER
        assert_eq!(Device::read(&mut d, 0x58), 0, "refused: STATE stays IDLE");
        assert_eq!(Device::read(&mut d, 0), u32::from_le_bytes([0, 1, 2, 3]), "plaintext kept");
        d.set_key((0..32).collect(), true); // odd CNT parity
        Device::write(&mut d, 0x4c, 1);
        assert_eq!(Device::read(&mut d, 0x58), 2, "RELEASE");
        Device::write(&mut d, 0x50, 1);
        assert_eq!(Device::read(&mut d, 0x58), 3, "USE after RELEASE");
        let mut got = [0u8; 32];
        for (i, slot) in got.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            slot.copy_from_slice(&Device::read(&mut d, 4 * i as u32).to_le_bytes());
        }
        assert_eq!(got.to_vec(), hex32("2755cc2435194803de92960f67cda56154da1a9b073f34201ae66a6aba34a2f3"));
        Device::write(&mut d, 0x54, 1); // DESTROY
        assert_eq!(Device::read(&mut d, 0x58), 0);
        assert_eq!(Device::read(&mut d, 0), 0, "destroyed result is zeroed");
    }
}
