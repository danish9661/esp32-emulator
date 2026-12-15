//! S31 eFuse read controller using explicit decoded input; no guessed chip identity or programming.
//! ESP-IDF v6.1 fff9895c82d744c7237be8847347bdd1b07c6643:
//! soc/esp32s31/register/soc/efuse_reg.h and hal/esp32s31/include/hal/efuse_ll.h.
use emu_core::Fault;
pub const BASE: u32 = 0x2071_5000;
pub const SHADOW_WORDS: usize = 79; // RD_WR_DIS 0x2c through RD_SYS_PART2_DATA7 0x164.

/// Already-decoded read image, not a raw OTP/ECC dump. A caller must identify its provenance.
/// Error words and block0 valid-bit count are explicit inputs, not fabricated ECC success.
#[derive(Clone)]
pub struct ReadImage { pub words: [u32; SHADOW_WORDS], pub errors: [u32; 10], pub block0_valid_bits: u16 }
impl ReadImage {
    /// Synthetic development input only; it is never selected automatically for a product.
    pub fn blank_development() -> Self { Self { words: [0; SHADOW_WORDS], errors: [0; 10], block0_valid_bits: 0 } }
}
#[derive(Clone)]
pub struct Efuse {
    image: Option<ReadImage>, shadow: [u32; SHADOW_WORDS], errors: [u32; 10], pgm: [u32; 11],
    clk: u32, conf: u32, status: u32, cmd: u32, int_raw: u32, int_ena: u32, date: u32,
    dac: u32, rd_tim: u32, wr_tim1: u32, wr_tim2: u32, bypass: u32,
}
impl Default for Efuse {
    fn default() -> Self {
        // EFUSE_STATUS (+0x1d4) STATE[3:0]: 0 = reset, 1 = idle (efuse_reg.h
        // EFUSE_STATUS_REG/STATE; efuse_ll.h EFUSE_CONTROLLER_STATE_IDLE=1).
        // The controller loads the shadows at power-up (see set_read_image), so
        // even the blank default idles at 1; pmu_sleep_finish (pmu_sleep.c:396)
        // spins on this bit after every HP sleep wake.
        Self { image: None, shadow: [0; SHADOW_WORDS], errors: [0; 10], pgm: [0; 11], clk: 2, conf: 0, status: 1,
            cmd: 0, int_raw: 0, int_ena: 0, date: 38834580, dac: 24 | 255 << 9,
            rd_tim: 1 | 2 << 8 | 1 << 16 | 27 << 24, wr_tim1: 1 | 14746 << 8 | 1 << 24,
            wr_tim2: 480 | 240 << 16, bypass: 1 << 13 }
    }
}
impl Efuse {
    pub fn set_read_image(&mut self, image: ReadImage) -> Result<(), String> {
        if image.block0_valid_bits > 1023 { return Err("S31 eFuse block0 valid-bit count exceeds 10-bit field".into()); }
        // RD_DIS bit n protects block 4 + n (KEY0..KEY4 at 0xa8 + 0x20 * n, SYS_PART2 at 0x148): its
        // shadow reads zero on silicon, so a protected block's words must be zero in the image.
        for n in 0..6 {
            let first = (0xa8 + 0x20 * n - 0x2c) / 4;
            if image.words[1] >> n & 1 != 0 && image.words[first..first + 8].iter().any(|&w| w != 0) {
                return Err(format!("S31 eFuse block {} is read-protected but its image words are not zero", 4 + n));
            }
        }
        // The controller loads the shadows itself at power-up, before the ROM runs; a later READ
        // command reloads them from the same image.
        self.shadow = image.words; self.errors = image.errors; self.status = 1 | (image.block0_valid_bits as u32) << 10;
        self.image = Some(image); Ok(())
    }
    pub fn has_read_image(&self) -> bool { self.image.is_some() }
    pub fn irq(&self) -> bool { self.int_raw & self.int_ena != 0 }
    // v6.1 register field is one bit at19, although its prose lists the older four values.
    pub fn wdt_delay_selector(&self) -> u8 { ((self.shadow[2] >> 19) & 1) as u8 }
    fn rd_word(&self, off: u32) -> u32 { self.shadow[(off as usize - 0x2c) / 4] }
    /// SECURE_BOOT_EN: RD_REPEAT_DATA3 (+0x3c) bit 2 (IDF v6.1 fff9895c
    /// `soc/esp32s31/register/soc/efuse_reg.h:483,493-499`). This is the Secure
    /// Boot V2 enable (`soc_caps.h:463-464`: V2_RSA=1, V2_ECC=0); readback only,
    /// boot-path enforcement itself is guest-ROM territory.
    pub fn secure_boot_v2_enabled(&self) -> bool { self.rd_word(0x3c) & (1 << 2) != 0 }
    /// SECURE_BOOT_SHA384_EN: RD_REPEAT_DATA5 (+0x44) bit 11
    /// (`efuse_reg.h:662,698-704`) — the SHA-384 secure-boot variant flag.
    pub fn secure_boot_sha384_enabled(&self) -> bool { self.rd_word(0x44) & (1 << 11) != 0 }
    /// SPI_BOOT_CRYPT_CNT: RD_REPEAT_DATA1 (+0x34) [23:21]
    /// (`efuse_reg.h:286,362-369`); odd parity = flash encryption enabled.
    pub fn flash_crypt_cnt(&self) -> u32 { (self.rd_word(0x34) >> 21) & 7 }
    pub fn flash_encryption_enabled(&self) -> bool { self.flash_crypt_cnt().count_ones() % 2 == 1 }
    /// KEY_PURPOSE_n (n = 0..5; other indices read 0): RD_REPEAT_DATA2 (+0x38),
    /// five 5-bit fields at shifts 0/5/10/15/20 (`efuse_reg.h:405,406-440`) —
    /// the S31 packs all five purposes in this word, unlike S3/C3/C6/C5.
    pub fn key_purpose(&self, idx: usize) -> u32 {
        if idx >= 5 { return 0; }
        (self.rd_word(0x38) >> (5 * idx as u32)) & 31
    }
    fn key_block_bytes(&self, idx: usize) -> [u8; 32] {
        // RD_KEYn_DATA0 at 0xa8 + 0x20*n (`efuse_reg.h:1256,1352,1448,1544,1640`).
        let first = (0xa8 + 0x20 * idx as u32 - 0x2c) as usize / 4;
        let mut out = [0u8; 32];
        for (i, w) in self.shadow[first..first + 8].iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
    /// EFUSE_FORCE_USE_KEY_MANAGER_KEY flash subfield: RD_REPEAT_DATA1
    /// (+0x34) field [16:12], subfield bit1 = overall bit13 (`efuse_reg.h:320-327`
    /// in the RD_REPEAT_DATA1 group starting `:283`). When set, the flash key
    /// must come from the Key Manager (`Peripherals::sync_flash_enc_km`).
    pub fn force_use_km_flash_key(&self) -> bool { self.rd_word(0x34) & (1 << 13) != 0 }
    /// EFUSE_KM_XTS_KEY_LENGTH_256: RD_REPEAT_DATA1 bit18 (`efuse_reg.h:336-343`);
    /// 1 = the KM flash key is the 256-bit (XTS-AES-128-term) form. Readback
    /// only here — the sync layer takes the length from the deployed slots.
    pub fn km_xts_key_length_256(&self) -> bool { self.rd_word(0x34) & (1 << 18) != 0 }
    /// KM_INIT_KEY-purpose (12, `esp_efuse_chip.h:75`) block bytes as stored:
    /// espefuse does not reverse this purpose on S31 (`esp32s31/fields.py`
    /// KM_INIT_KEY row has no `Reverse`), so the KM init key is the storage
    /// image. Bypasses RD_DIS masking like `xts_flash_key` (the KM hardware
    /// reads the block regardless of software read protection).
    pub fn km_init_key(&self) -> Option<[u8; 32]> {
        (0..5).find(|&i| self.key_purpose(i) == 12).map(|i| self.key_block_bytes(i))
    }
    /// Hardware XTS key from the KEY blocks whose purpose is XTS_AES_128_KEY
    /// (4) or the XTS_AES_256_KEY_1/_2 pair (2, 3) — purpose values per IDF v6.1
    /// `components/efuse/esp32s31/include/esp_efuse_chip.h:65-67`, direct eFuse
    /// keys enabled by `soc_caps.h:443-444`. Storage is byte-reversed relative
    /// to the keyfile (espefuse `Reverse` for these purposes on S31), so the
    /// hardware key is the reversed storage, as in `esp_periph::efuse_xts_key`
    /// for the other chips (whose block bases/packing differ — see above).
    /// Direct purposes only: a KM_INIT_KEY block is the Key Manager's input
    /// (`km_init_key` above), never a direct FE key — the KM-deployed key is
    /// selected over this one by `Peripherals::sync_flash_enc_km` when
    /// `force_use_km_flash_key` or the KM STATIC use-efuse bit says so.
    pub fn xts_flash_key(&self) -> Option<Vec<u8>> {
        let purposes: Vec<u32> = (0..5).map(|i| self.key_purpose(i)).collect();
        if let Some(i) = purposes.iter().position(|&p| p == 4) {
            let mut storage = self.key_block_bytes(i); storage.reverse(); return Some(storage.to_vec());
        }
        if let (Some(a), Some(b)) = (purposes.iter().position(|&p| p == 2), purposes.iter().position(|&p| p == 3)) {
            let mut k = Vec::with_capacity(64);
            let mut s1 = self.key_block_bytes(a); s1.reverse(); k.extend_from_slice(&s1);
            let mut s2 = self.key_block_bytes(b); s2.reverse(); k.extend_from_slice(&s2); return Some(k);
        }
        None
    }
    /// There is no SBV1 enable field on the S31 (no V1 field in `efuse_reg.h`;
    /// only the V2 caps at `soc_caps.h:463-464`), so this is permanently false,
    /// as on S3/C3/C6/C5. SBV1 digest derivation stays library-level
    /// (`esp_periph::sbv1_abstract`).
    pub fn secure_boot_v1_enabled(&self) -> bool { false }
    pub fn read(&self, off: u32) -> Result<u32, Fault> {
        if off & 3 != 0 { return Err(Fault::Misaligned); }
        match off {
            0..=0x28 => Ok(self.pgm[off as usize / 4]),
            0x2c..=0x164 => Ok(self.shadow[(off as usize - 0x2c) / 4]),
            0x168..=0x18c => Ok(self.errors[(off as usize - 0x168) / 4]),
            0x190 => Ok(self.date), 0x1c8 => Ok(self.clk), 0x1cc => Ok(self.conf),
            0x1d4 => Ok(self.status), 0x1d8 => Ok(self.cmd), 0x1dc => Ok(self.int_raw),
            0x1e0 => Ok(self.int_raw & self.int_ena), 0x1e4 => Ok(self.int_ena), 0x1e8 => Ok(0),
            0x1ec => Ok(self.dac), 0x1f0 => Ok(self.rd_tim), 0x1f4 => Ok(self.wr_tim1),
            0x1f8 => Ok(self.wr_tim2), 0x1fc => Ok(self.bypass), _ => Err(Fault::Unmapped),
        }
    }
    fn command(&mut self, value: u32) -> Result<(), Fault> {
        if value & 2 != 0 { return Err(Fault::Prohibited); } // OTP programming/ECC/security not modeled.
        if value & 1 == 0 || self.conf != 0x5aa5 { self.cmd = value & 0x3c; return Ok(()); }
        if self.clk & 1 != 0 { return Err(Fault::Prohibited); } // SRAM forced down; no invented success.
        let image = self.image.as_ref().ok_or(Fault::Unmapped)?;
        // Functional zero-latency read, not a physical eFuse timing/state-machine claim.
        // The operation actually transfers the caller's decoded data/error image to RO shadows.
        self.shadow = image.words; self.errors = image.errors;
        self.status = 1 | (image.block0_valid_bits as u32) << 10;
        self.cmd = value & 0x3c; self.int_raw |= 1; Ok(())
    }
    pub fn write(&mut self, off: u32, value: u32) -> Result<(), Fault> {
        if off & 3 != 0 { return Err(Fault::Misaligned); }
        match off {
            0..=0x28 => self.pgm[off as usize / 4] = value,
            0x2c..=0x18c | 0x1d4 | 0x1dc | 0x1e0 => {}, // RO shadows/errors/status.
            0x190 => self.date = value & 0x0fff_ffff, 0x1c8 => self.clk = value & 0x10007,
            0x1cc => self.conf = value & 0xffff, 0x1d8 => return self.command(value),
            0x1e4 => self.int_ena = value & 3, 0x1e8 => self.int_raw &= !(value & 3),
            0x1ec => self.dac = value & 0x3ffff, 0x1f0 => self.rd_tim = value,
            0x1f4 => self.wr_tim1 = value, 0x1f8 => self.wr_tim2 = value,
            0x1fc => {
                if value & 0xfff != 0 { return Err(Fault::Prohibited); } // No raw-RS bypass input path.
                self.bypass = value & 0x1fe000; // UPDATE is WT; no programming operation is executed.
            }
            _ => return Err(Fault::Unmapped),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_loads_at_power_on_read_command_reloads_and_shadows_are_read_only() {
        let mut e = Efuse::default(); assert!(!e.has_read_image());
        e.write(0x1d8, 1).unwrap(); assert_eq!(e.read(0x1dc), Ok(0)); // Wrong opcode has no effect.
        e.write(0x1cc, 0x5aa5).unwrap(); assert_eq!(e.write(0x1d8, 1), Err(Fault::Unmapped));
        let mut image = ReadImage::blank_development(); image.words[2] = 0x12345678;
        image.errors[3] = 0x01020304; image.block0_valid_bits = 177; e.set_read_image(image).unwrap();
        // Power-on auto-read: the shadows show the image without any READ command.
        assert_eq!(e.read(0x34), Ok(0x12345678)); assert_eq!(e.read(0x1d4), Ok(1 | 177 << 10)); assert!(!e.irq());
        e.write(0x1e4, 1).unwrap(); e.write(0x1d8, 1).unwrap();
        assert_eq!(e.read(0x34), Ok(0x12345678)); assert_eq!(e.read(0x174), Ok(0x01020304));
        assert_eq!(e.read(0x1d4), Ok(1 | 177 << 10)); assert_eq!(e.read(0x1d8), Ok(0)); assert!(e.irq());
        e.write(0x34, 0).unwrap(); assert_eq!(e.read(0x34), Ok(0x12345678));
        e.write(0x1e8, 1).unwrap(); assert!(!e.irq());
    }
    #[test]
    fn power_down_programming_and_unknown_fields_do_not_report_success() {
        let mut e = Efuse::default(); e.set_read_image(ReadImage::blank_development()).unwrap();
        e.write(0x1cc, 0x5aa5).unwrap(); e.write(0x1c8, 1).unwrap();
        assert_eq!(e.write(0x1d8, 1), Err(Fault::Prohibited)); assert_eq!(e.read(0x1dc), Ok(0));
        e.write(0x1c8, 2).unwrap(); assert_eq!(e.write(0x1d8, 2), Err(Fault::Prohibited));
        assert_eq!(e.write(0x1fc, 1), Err(Fault::Prohibited)); assert_eq!(e.read(0x1d0), Err(Fault::Unmapped));
        assert_eq!(e.read(u32::MAX), Err(Fault::Misaligned)); assert_eq!(e.read(0x200), Err(Fault::Unmapped));
        assert_eq!(e.read(0x1f8), Ok(480 | 240 << 16));
    }
    #[test]
    fn wdt_selector_protected_images_and_field_masks() {
        let mut e = Efuse::default();
        let mut image = ReadImage::blank_development(); image.words[2] = 1 << 19;
        e.set_read_image(image).unwrap(); assert_eq!(e.wdt_delay_selector(), 1);
        let mut image = ReadImage::blank_development(); image.block0_valid_bits = 1024;
        assert!(e.set_read_image(image).is_err());
        let mut image = ReadImage::blank_development(); image.words[1] = 1; image.words[31] = 1;
        let err = e.set_read_image(image).unwrap_err(); assert!(err.contains("read-protected"), "{err}");
        e.write(0x00, 0xdead_beef).unwrap(); assert_eq!(e.read(0x00), Ok(0xdead_beef));
        e.write(0x1c8, u32::MAX).unwrap(); assert_eq!(e.read(0x1c8), Ok(0x10007));
        e.write(0x1cc, u32::MAX).unwrap(); assert_eq!(e.read(0x1cc), Ok(0xffff));
        e.write(0x1ec, u32::MAX).unwrap(); assert_eq!(e.read(0x1ec), Ok(0x3ffff));
        e.write(0x28, 7).unwrap(); assert_eq!(e.read(0x28), Ok(7));
    }
    #[test]
    fn secure_boot_readback_defaults_zero_and_follows_seeded_image() {
        let e = Efuse::default();
        assert!(!e.secure_boot_v2_enabled() && !e.secure_boot_sha384_enabled() && !e.secure_boot_v1_enabled());
        // Image-seeded (the S31 model has no guest burn path: programming is
        // Prohibited in `command`). words[] index = (reg_off - 0x2c)/4:
        // DATA3 0x3c -> 4 (SECURE_BOOT_EN bit2), DATA5 0x44 -> 6 (SHA384 bit11).
        let mut image = ReadImage::blank_development();
        image.words[4] = 1 << 2; image.words[6] = 1 << 11;
        let mut e = Efuse::default(); e.set_read_image(image).unwrap();
        assert!(e.secure_boot_v2_enabled() && e.secure_boot_sha384_enabled() && !e.secure_boot_v1_enabled());
        assert_eq!(e.read(0x3c), Ok(1 << 2)); assert_eq!(e.read(0x44), Ok(1 << 11));
        // A blank seeded image reads back zero again (no sticky state).
        let mut e2 = Efuse::default(); e2.set_read_image(ReadImage::blank_development()).unwrap();
        assert!(!e2.secure_boot_v2_enabled() && !e2.secure_boot_sha384_enabled());
    }
    #[test]
    fn flash_crypt_cnt_and_xts_key_decode_s31_packing() {
        let e = Efuse::default();
        assert!(!e.flash_encryption_enabled() && e.xts_flash_key().is_none() && e.key_purpose(0) == 0 && e.key_purpose(5) == 0);
        // DATA1 0x34 -> words[2]: CNT=001 at [23:21]; DATA2 0x38 -> words[3]:
        // KEY_PURPOSE_0=4 at [4:0]. KEY0 storage at words[31..39] (0xa8).
        let mut image = ReadImage::blank_development();
        image.words[2] = 1 << 21; image.words[3] = 4;
        let storage: Vec<u8> = (0..32u8).collect::<Vec<_>>().into_iter().rev().collect();
        for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
            image.words[31 + i] = u32::from_le_bytes(*w);
        }
        let mut e = Efuse::default(); e.set_read_image(image.clone()).unwrap();
        assert_eq!(e.flash_crypt_cnt(), 1); assert!(e.flash_encryption_enabled());
        assert_eq!(e.key_purpose(0), 4); assert_eq!(e.xts_flash_key().unwrap(), (0..32u8).collect::<Vec<_>>());
        // CNT=011 has even parity: disabled, key sync still decodes.
        image.words[2] = 0b11 << 21;
        let mut e = Efuse::default(); e.set_read_image(image).unwrap();
        assert!(!e.flash_encryption_enabled());
        // XTS_AES_256 pair: purposes 2/3 in KEY0/KEY1 (words[31..39], [39..47]).
        let mut image = ReadImage::blank_development();
        image.words[2] = 1 << 21; image.words[3] = 2 | 3 << 5;
        for block in 0..2 {
            let storage: Vec<u8> = (block as u8 * 32..block as u8 * 32 + 32).collect::<Vec<_>>().into_iter().rev().collect();
            for (i, w) in storage.as_chunks::<4>().0.iter().enumerate() {
                image.words[31 + block * 8 + i] = u32::from_le_bytes(*w);
            }
        }
        let mut e = Efuse::default(); e.set_read_image(image).unwrap();
        assert_eq!((e.key_purpose(0), e.key_purpose(1)), (2, 3));
        assert_eq!(e.xts_flash_key().unwrap(), (0..64u8).collect::<Vec<_>>());
    }
    #[test]
    fn km_init_key_purpose_is_not_a_direct_xts_key() {
        // A KM_INIT_KEY-purpose block (12) is the Key Manager's input, not a
        // direct FE key: xts_flash_key stays None (CNT odd, key bytes
        // present), while km_init_key returns the storage bytes as-is and
        // the FORCE_USE flash subfield decodes from RD_REPEAT_DATA1 bit13.
        let mut image = ReadImage::blank_development();
        image.words[2] = (1 << 21) | (1 << 13) | (1 << 18); image.words[3] = 12;
        for i in 0..8 { image.words[31 + i] = 0x0101_0101; }
        let mut e = Efuse::default(); e.set_read_image(image).unwrap();
        assert!(e.flash_encryption_enabled());
        assert_eq!(e.key_purpose(0), 12);
        assert_eq!(e.xts_flash_key(), None, "KM_INIT_KEY is never a direct FE key");
        assert_eq!(e.km_init_key(), Some([0x01; 32]), "init key is the un-reversed storage image");
        assert!(e.force_use_km_flash_key(), "FORCE_USE flash subfield at DATA1 bit13");
        assert!(e.km_xts_key_length_256(), "KM_XTS_KEY_LENGTH_256 at DATA1 bit18");
    }
}
