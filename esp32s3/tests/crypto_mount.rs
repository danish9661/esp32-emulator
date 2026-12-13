//! AES and RSA mounted on the S3 peripheral set (blocks 0x3a/0x3c, bases 0x6003_a000 /
//! 0x6003_c000 in `periph.rs`): a register-triggered AES-128 ECB block and an RSA
//! multiply, driven through the S3 MMIO decode. The DMA paths have their own known-answer
//! tests in `bus::dma_tests`; RSA had no S3-level coverage at all.
use esp32s3::periph::Peripherals;

const AES: u32 = 0x6003_a000;
const RSA: u32 = 0x6003_c000;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn aes_register_trigger_encrypts_one_block_through_the_s3_decode() {
    let mut p = Peripherals::new([0; 6]);
    for (i, w) in hex("2b7e151628aed2a6abf7158809cf4f3c").as_chunks::<4>().0.iter().enumerate() {
        p.write32(AES + 4 * i as u32, u32::from_le_bytes(*w));
    }
    for (i, w) in hex("6bc1bee22e409f96e93d7e117393172aae2d8a57").as_chunks::<4>().0.iter().enumerate() {
        p.write32(AES + 0x20 + 4 * i as u32, u32::from_le_bytes(*w));
    }
    p.write32(AES + 0x40, 0); // AES-128, encrypt
    p.write32(AES + 0x48, 1); // TRIGGER
    let out: Vec<u8> = (0..16).map(|i| (p.read32(AES + 0x30 + 4 * (i / 4)) >> (8 * (i % 4))) as u8).collect();
    // NIST SP 800-38A F.1.1 first ECB-AES128 block.
    assert_eq!(out, hex("3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf")[..16]);
    assert_eq!(p.aes.blocks, 1);
}

#[test]
fn rsa_multiply_through_the_s3_decode() {
    let mut p = Peripherals::new([0; 6]);
    p.write32(RSA + 0x600, 3); // X block
    p.write32(RSA + 0x204, 7); // Y, left-extended into the Z block's upper half (LENGTH 1)
    p.write32(RSA + 0x804, 1); // LENGTH
    p.write32(RSA + 0x814, 1); // Z = X * Y
    assert_eq!(p.read32(RSA + 0x200), 21);
    assert_eq!(p.read32(RSA + 0x818), 1, "the block reads idle once the operation is done");
    assert_eq!(p.rsa.int_raw, 1, "completion latched");
    assert_eq!(p.rsa.ops, 1);
}
