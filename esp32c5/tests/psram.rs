//! C5 PSRAM (SPIRAM) backing: `SocBus::set_psram_size` fits the array and flips the SPI
//! engines' PSRAM presence, an MMU entry with bit 9 set (IDF v5.5.4
//! soc/esp32c5/include/soc/ext_mem_defs.h:49 `SOC_MMU_ACCESS_SPIRAM`, valid bit 10 at :50)
//! resolves into it for reads, writes and fetches, an SPI1 CS1 sync write executes
//! against it, and with nothing fitted the window behaves exactly as it did before
//! PSRAM existed here: flash entries work, PSRAM entries fault instead of aliasing flash.
use esp32c5::bus::{FLASH_LOW, MMU_PSRAM, MMU_VALID, SRAM_LOW};
use riscv_rv32::bus::{Bus, Fault};

const SPI0: u32 = 0x6000_2000;
const SPI1: u32 = 0x6000_3000;

/// Program MMU entry `idx` through SPI0's item index/content registers, as the ROM does.
fn map(m: &mut esp32c5::Machine, idx: u32, entry: u32) {
    m.bus.write32(SPI0 + 0x380, idx).unwrap();
    m.bus.write32(SPI0 + 0x37c, entry).unwrap();
}

#[test]
fn sized_psram_maps_writes_reads_and_executes_against_its_backing() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    assert!(m.bus.psram.is_empty() && !m.bus.periph.spi1.0.has_psram, "none fitted at power-on");

    m.bus.set_psram_size(2 << 20).unwrap();
    assert_eq!(m.bus.psram.len(), 2 << 20);
    assert!(m.bus.periph.spi0.0.has_psram && m.bus.periph.spi1.0.has_psram, "presence follows the array");

    // Entry 3 -> PSRAM physical page 1; the guest writes and reads the window.
    map(&mut m, 3, MMU_VALID | MMU_PSRAM | 1);
    let addr = FLASH_LOW + 3 * 0x1_0000 + 0x40;
    m.bus.write32(addr, 0xdead_beef).unwrap();
    assert_eq!(m.bus.read32(addr).unwrap(), 0xdead_beef);
    assert_eq!(&m.bus.psram[0x1_0040..0x1_0044], &0xdead_beefu32.to_le_bytes(), "the write landed in the backing");
    m.bus.write8(addr + 4, 0xa5).unwrap();
    assert_eq!(m.bus.psram[0x1_0044], 0xa5);
    assert_eq!(m.bus.fetch(addr).unwrap(), 0xdead_beefu32.to_le_bytes(), "execution reads the same array");

    // An SPI1 CS1 sync write (quad cmd 0x02, the shared engine's PSRAM write) lands too.
    let at = 0x2000u32;
    for (off, v) in [
        (0x34, 1),                        // MISC: CS0 disabled, CS1 (PSRAM) enabled
        (0x18, (1 << 31) | (1 << 27)),    // USER: command + MOSI phases
        (0x1c, 23 << 26),                 // USER1: 24-bit address
        (0x20, (7 << 28) | 0x02),         // USER2: quad sync write
        (0x04, at),                       // ADDR
        (0x24, 31),                       // MOSI_DLEN: 4 bytes
        (0x58, 0x1234_5678),              // W0
    ] {
        m.bus.write32(SPI1 + off, v).unwrap();
    }
    m.bus.write32(SPI1, 1 << 18).unwrap();
    assert_eq!(&m.bus.psram[at as usize..at as usize + 4], &0x1234_5678u32.to_le_bytes(), "CS1 write reached the backing");
}

#[test]
fn unfitted_psram_faults_psram_entries_and_leaves_flash_alone() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    m.bus.write_flash(0x1_0000, &0xcafe_babeu32.to_le_bytes()).unwrap();

    // A flash entry resolves exactly as before.
    map(&mut m, 4, MMU_VALID | 1);
    assert_eq!(m.bus.read32(FLASH_LOW + 4 * 0x1_0000).unwrap(), 0xcafe_babe);

    // The same page as a PSRAM entry, with nothing fitted: fault, never flash bytes.
    map(&mut m, 4, MMU_VALID | MMU_PSRAM | 1);
    let addr = FLASH_LOW + 4 * 0x1_0000;
    assert_eq!(m.bus.read32(addr), Err(Fault::Unmapped));
    assert_eq!(m.bus.last_fault, Some((addr, false)));
    assert_eq!(m.bus.write32(addr, 1), Err(Fault::Prohibited));
    assert_eq!(m.bus.last_fault, Some((addr, true)));

    // Sizing then unsizing restores the fault; an oversize request is refused whole.
    assert!(m.bus.set_psram_size((64 << 20) + 1).is_err(), "capped like the neighbouring cache sizing");
    assert!(m.bus.psram.is_empty() && !m.bus.periph.spi1.0.has_psram, "refused sizing fitted nothing");
    m.bus.set_psram_size(1 << 20).unwrap();
    assert_eq!(m.bus.read32(addr).unwrap(), 0, "fitted PSRAM reads back zeroed");
    m.bus.set_psram_size(0).unwrap();
    assert!(m.bus.psram.is_empty() && !m.bus.periph.spi1.0.has_psram, "0 unfits it");
    assert_eq!(m.bus.read32(addr), Err(Fault::Unmapped));

    map(&mut m, 4, MMU_VALID | 1);
    assert_eq!(m.bus.read32(addr).unwrap(), 0xcafe_babe, "flash neighbours unchanged throughout");
}

/// An SPI1 CS1 quad sync write of one word at `at` (the shared engine's PSRAM write).
fn cs1_write(m: &mut esp32c5::Machine, at: u32, v: u32) {
    for (off, val) in [
        (0x34, 1),                        // MISC: CS0 disabled, CS1 (PSRAM) enabled
        (0x18, (1 << 31) | (1 << 27)),    // USER: command + MOSI phases
        (0x1c, 23 << 26),                 // USER1: 24-bit address
        (0x20, (7 << 28) | 0x02),         // USER2: quad sync write
        (0x04, at),                       // ADDR
        (0x24, 31),                       // MOSI_DLEN: 4 bytes
        (0x58, v),                        // W0
    ] {
        m.bus.write32(SPI1 + off, val).unwrap();
    }
    m.bus.write32(SPI1, 1 << 18).unwrap();
}

#[test]
fn trait_set_psram_size_enables_the_window() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    // The generic `esp_soc::SocBus` entry point (default "this chip has no PSRAM"
    // elsewhere), not the inherent method the tests above call.
    esp_soc::SocBus::set_psram_size(&mut m.bus, 4 << 20).unwrap();
    assert_eq!(m.bus.psram.len(), 4 << 20);
    assert!(m.bus.periph.spi0.0.has_psram && m.bus.periph.spi1.0.has_psram, "presence follows the array");
    assert_eq!((m.bus.periph.spi0.0.psram_mr[2], m.bus.periph.spi1.0.psram_mr[2]), (0x89, 0x89), "MR2 density 001 for 32 Mbit on both engines");

    map(&mut m, 2, MMU_VALID | MMU_PSRAM);   // physical page 0
    let addr = FLASH_LOW + 2 * 0x1_0000 + 0x10;
    m.bus.write32(addr, 0x1234_abcd).unwrap();
    assert_eq!(m.bus.read32(addr).unwrap(), 0x1234_abcd, "the trait-sized window resolves");

    assert!(esp_soc::SocBus::set_psram_size(&mut m.bus, (64 << 20) + 1).is_err(), "the cap applies through the trait too");
    esp_soc::SocBus::set_psram_size(&mut m.bus, 0).unwrap();
    assert!(m.bus.psram.is_empty() && !m.bus.periph.spi0.0.has_psram && !m.bus.periph.spi1.0.has_psram, "0 unfits it through the trait");
    assert_eq!(m.bus.read32(addr), Err(Fault::Unmapped));
}

#[test]
fn reboot_preserves_the_backing_and_rearms_the_spi_engines() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    esp_soc::SocBus::set_psram_size(&mut m.bus, 4 << 20).unwrap();
    map(&mut m, 3, MMU_VALID | MMU_PSRAM | 1);
    let addr = FLASH_LOW + 3 * 0x1_0000 + 0x40;
    m.bus.write32(addr, 0xdead_beef).unwrap();
    m.bus.write8(addr + 4, 0xa5).unwrap();
    cs1_write(&mut m, 0x3000, 0x0bad_f00d);

    m.reboot();

    // The array is board hardware: contents, presence and MR2 density all survive,
    // even though `Peripherals::new` forced `has_psram` false again (soc.rs reboot).
    assert_eq!(m.bus.psram.len(), 4 << 20);
    assert_eq!(&m.bus.psram[0x1_0040..0x1_0044], &0xdead_beefu32.to_le_bytes(), "window contents preserved");
    assert_eq!(m.bus.psram[0x1_0044], 0xa5);
    assert_eq!(&m.bus.psram[0x3000..0x3004], &0x0bad_f00du32.to_le_bytes(), "CS1 contents preserved");
    assert!(m.bus.periph.spi0.0.has_psram && m.bus.periph.spi1.0.has_psram, "presence re-armed");
    assert_eq!((m.bus.periph.spi0.0.psram_mr[2], m.bus.periph.spi1.0.psram_mr[2]), (0x89, 0x89), "MR2 density re-armed");
    assert_eq!(m.bus.read32(addr), Err(Fault::Unmapped), "the MMU itself is cleared by the reboot");

    // Remapping the same entry reads the preserved bytes back, and CS1 executes again.
    map(&mut m, 3, MMU_VALID | MMU_PSRAM | 1);
    assert_eq!(m.bus.read32(addr).unwrap(), 0xdead_beef);
    cs1_write(&mut m, 0x3004, 0xfeed_face);
    assert_eq!(&m.bus.psram[0x3004..0x3008], &0xfeed_faceu32.to_le_bytes(), "CS1 execution re-armed after reboot");
}

const AES: u32 = 0x6008_8000;
const GDMA: u32 = 0x6008_0000;
/// AES-128 of a zero block under a zero key (FIPS-197 known answer), as in tests/aes_dma.rs.
const CIPHER: [u8; 16] = [0x66, 0xe9, 0x4b, 0xd4, 0xef, 0x8a, 0x2c, 0x3b, 0x88, 0x4c, 0xfa, 0x59, 0xca, 0x34, 0x2b, 0x2e];

/// One AES block through GDMA channel 0 (trigger 6) with the descriptors in SRAM and
/// both buffers at the window addresses given — the register sequence of
/// tests/aes_dma.rs (IN_LINK 0x80, OUT_LINK 0xe0, AES DMA_ENABLE/TRIGGER/STATE).
fn aes_dma_window(m: &mut esp32c5::Machine, src: u32, dst: u32) {
    let (out_desc, in_desc) = (SRAM_LOW, SRAM_LOW + 0x20);
    for (addr, word) in [(out_desc, (1 << 31) | (1 << 30) | (16 << 12) | 16), (out_desc + 4, src), (out_desc + 8, 0),
        (in_desc, (1 << 31) | 16), (in_desc + 4, dst), (in_desc + 8, 0)] {
        m.bus.write32(addr, word).unwrap();
    }
    m.bus.write32(GDMA + 0x100, 6).unwrap();   // OUT_PERI_SEL: AES
    m.bus.write32(GDMA + 0xa0, 6).unwrap();    // IN_PERI_SEL: AES
    m.bus.write32(AES + 0x90, 1).unwrap();     // DMA_ENABLE
    m.bus.write32(AES + 0x98, 1).unwrap();     // BLOCK_NUM
    m.bus.write32(GDMA + 0x3ac, in_desc).unwrap();   // IN_LINK_ADDR_CH0 (AHB-GDMA v2 whole word)
    m.bus.write32(GDMA + 0x80, 1 << 2).unwrap();     // IN_LINK: START (v2 bit 2)
    m.bus.write32(GDMA + 0x3b8, out_desc).unwrap();  // OUT_LINK_ADDR_CH0
    m.bus.write32(GDMA + 0xe0, 1 << 1).unwrap();     // OUT_LINK: START (v2 bit 1)
    m.bus.write32(AES + 0x48, 1).unwrap();     // TRIGGER
    for _ in 0..4 {
        if m.bus.read32(AES + 0x4c).unwrap() == 2 { break; }
        m.bus.tick(64);
    }
    assert_eq!(m.bus.read32(AES + 0x4c).unwrap(), 2, "AES done");
}

#[test]
fn gdma_round_trips_through_the_psram_window() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    esp_soc::SocBus::set_psram_size(&mut m.bus, 4 << 20).unwrap();
    // Entry 5 -> PSRAM physical page 2 (plaintext, zeroed), entry 6 -> page 3 (ciphertext).
    map(&mut m, 5, MMU_VALID | MMU_PSRAM | 2);
    map(&mut m, 6, MMU_VALID | MMU_PSRAM | 3);
    let (src, dst) = (FLASH_LOW + 5 * 0x1_0000 + 0x40, FLASH_LOW + 6 * 0x1_0000 + 0x40);
    for i in 0..16u32 { m.bus.write8(dst + i, 0xa5).unwrap(); }   // junk the DMA must overwrite

    aes_dma_window(&mut m, src, dst);

    // OUT read the (zero) plaintext from the window, IN scattered the ciphertext back.
    let got: Vec<u8> = (0..16).map(|i| m.bus.read8(dst + i).unwrap()).collect();
    assert_eq!(got, CIPHER, "ciphertext via the window");
    assert_eq!(&m.bus.psram[0x3_0040..0x3_0050], &CIPHER, "and in the backing itself");
    assert_eq!(&m.bus.psram[0x2_0040..0x2_0050], &[0; 16], "the plaintext page is untouched");
    assert_eq!(m.bus.read32(SRAM_LOW + 0x20).unwrap(), (1 << 30) | (16 << 12) | 16, "IN descriptor written back in SRAM");
    let out = m.bus.periph.gdma.gdma.out[0];
    assert_eq!((out.int_raw & 0x1f, out.running), (0b1011, false), "OUT_DONE, OUT_EOF, OUT_TOTAL_EOF");
}

/// One SPI1 CS1 sync read of one word at `at` (the shared engine's PSRAM read).
fn cs1_read(m: &mut esp32c5::Machine, cmd: u32, at: u32, miso_bits: u32) -> u32 {
    for (off, val) in [
        (0x34, 1),                        // MISC: CS0 disabled, CS1 (PSRAM) enabled
        (0x18, (1 << 31) | (1 << 30) | (1 << 28)),   // USER: command + address + MISO phases
        (0x1c, 23 << 26),                 // USER1: 24-bit address
        (0x20, (7 << 28) | cmd),          // USER2: sync read command
        (0x04, at),                       // ADDR
        (0x28, miso_bits - 1),            // MISO_DLEN
    ] {
        m.bus.write32(SPI1 + off, val).unwrap();
    }
    m.bus.write32(SPI1, 1 << 18).unwrap();
    m.bus.read32(SPI1 + 0x58).unwrap()
}

/// The quad connected-check with nothing fitted (the browser case: the WASM C5
/// factory never sized PSRAM, so `has_psram` stayed false over an empty array):
/// CS1 writes must not AND-program flash page 0 and CS1 reads must not answer
/// with the flash JEDEC, or IDF's check passes spuriously, DEVICE_ID reads the
/// flash density code 0, the guest maps a phantom 2 MiB PSRAM and faults on
/// its first store (s_test_psram at the mapped base, MTVAL = vaddr base).
#[test]
fn unfitted_cs1_quad_check_fails_cleanly_without_touching_flash() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    assert!(m.bus.psram.is_empty() && !m.bus.periph.spi1.0.has_psram, "none fitted at power-on");
    cs1_write(&mut m, 0, 0x5a6b_7c8d);
    assert_eq!(&m.bus.flash[0..4], &[0xff; 4], "the CS1 write did not program flash physical page 0");
    assert_eq!(cs1_read(&mut m, 0x03, 0, 32), u32::MAX, "absent PSRAM reads 0xff, not the reference word");
    assert_eq!(cs1_read(&mut m, 0x9f, 0, 24) & 0xffffff, 0xffffff, "no flash JEDEC answer on CS1");
}

/// The quad init sequence against a fitted 8 MiB array, register-level as
/// `esp_psram_impl_ap_quad.c` drives it (IDF v5.5.4): DEVICE_ID 0x9F reports
/// MFID 0x0d / KGD 0x5d / density byte 0x42 (64 Mbit: `(0x42 >> 5) & 7 == 2`,
/// esp_quad_psram_defs_ap.h:47-61), the connected-check write/read round-trips
/// at address 0 and at the MSPI timing-tuning test address 0x100000
/// (mspi_timing_tuning_configs.h), and the mapped window round-trips a word
/// at an offset pattern in every 64 KiB page of the 8 MiB.
#[test]
fn quad_init_sequence_completes_and_window_round_trips_every_page() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    m.bus.set_psram_size(8 << 20).unwrap();
    assert_eq!(cs1_read(&mut m, 0x9f, 0, 24) & 0xffffff, 0x425d0d, "DEVICE_ID for 64 Mbit quad PSRAM");
    for at in [0u32, 0x10_0000] {
        cs1_write(&mut m, at, 0x5a6b_7c8d);
        assert_eq!(cs1_read(&mut m, 0x03, at, 32), 0x5a6b_7c8d, "connected-check round-trip at {at:#x}");
    }
    // Entries 5..133 -> PSRAM pages 0..128 (the firmware's mapping shape).
    for page in 0..128u32 {
        map(&mut m, 5 + page, MMU_VALID | MMU_PSRAM | page);
        let addr = FLASH_LOW + (5 + page) * 0x1_0000 + 0x40;
        let word = 0x5a6b_0000 | page;
        m.bus.write32(addr, word).unwrap();
        assert_eq!(m.bus.read32(addr).unwrap(), word, "window word in page {page}");
    }
    assert_eq!(&m.bus.psram[0x7f_0040..0x7f_0044], &(0x5a6b_007fu32).to_le_bytes(), "last page landed in the backing");
}

#[test]
fn gdma_out_to_an_unfitted_psram_window_faults_instead_of_aliasing_flash() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    m.bus.write_flash(0x2_0000, &[0x5a; 16]).unwrap();
    // A valid PSRAM entry with nothing fitted behind it: the OUT gather must fault
    // (OUT_DSCR_ERR), never read the flash bytes at the same physical offset.
    map(&mut m, 5, MMU_VALID | MMU_PSRAM | 2);
    aes_dma_window(&mut m, FLASH_LOW + 5 * 0x1_0000 + 0x40, SRAM_LOW + 0x200);
    let out = m.bus.periph.gdma.gdma.out[0];
    assert_eq!((out.int_raw & 0xc, out.running), (1 << 2, false), "OUT_DSCR_ERR, no OUT_TOTAL_EOF");
}

#[test]
fn gdma_descriptor_link_chains_in_psram_window() {
    let mut m = esp32c5::machine([0; 6], 4 << 20);
    esp_soc::SocBus::set_psram_size(&mut m.bus, 4 << 20).unwrap();
    map(&mut m, 5, MMU_VALID | MMU_PSRAM | 2);
    map(&mut m, 6, MMU_VALID | MMU_PSRAM | 3);
    let win = FLASH_LOW + 5 * 0x1_0000;
    let dst = FLASH_LOW + 6 * 0x1_0000 + 0x40;
    // Two chained OUT descriptors (16 bytes each) and two chained IN descriptors in PSRAM window.
    let (out0, out1) = (win + 0x100, win + 0x120);
    let (in0, in1) = (win + 0x200, win + 0x220);
    let (src0, src1) = (win + 0x40, win + 0x60);
    for (addr, word) in [
        (out0, (1 << 31) | (16 << 12) | 16), (out0 + 4, src0), (out0 + 8, out1),
        (out1, (1 << 31) | (1 << 30) | (16 << 12) | 16), (out1 + 4, src1), (out1 + 8, 0),
        (in0, (1 << 31) | 16), (in0 + 4, dst), (in0 + 8, in1),
        (in1, (1 << 31) | 16), (in1 + 4, dst + 16), (in1 + 8, 0),
    ] {
        m.bus.write32(addr, word).unwrap();
    }
    m.bus.write32(GDMA + 0x100, 6).unwrap();
    m.bus.write32(GDMA + 0xa0, 6).unwrap();
    m.bus.write32(AES + 0x90, 1).unwrap();
    m.bus.write32(AES + 0x98, 2).unwrap();
    m.bus.write32(GDMA + 0x3ac, in0).unwrap();
    m.bus.write32(GDMA + 0x80, 1 << 2).unwrap();
    m.bus.write32(GDMA + 0x3b8, out0).unwrap();
    m.bus.write32(GDMA + 0xe0, 1 << 1).unwrap();
    m.bus.write32(AES + 0x48, 1).unwrap();
    for _ in 0..8 {
        if m.bus.read32(AES + 0x4c).unwrap() == 2 { break; }
        m.bus.tick(64);
    }
    assert_eq!(m.bus.read32(AES + 0x4c).unwrap(), 2, "AES done");
    let got0: Vec<u8> = (0..16).map(|i| m.bus.read8(dst + i).unwrap()).collect();
    let got1: Vec<u8> = (0..16).map(|i| m.bus.read8(dst + 16 + i).unwrap()).collect();
    assert_eq!(got0, CIPHER, "first chained block");
    assert_eq!(got1, CIPHER, "second chained block");
    assert_eq!(m.bus.read32(in0).unwrap(), (16 << 12) | 16, "in0 written back in PSRAM");
    assert_eq!(m.bus.read32(in1).unwrap(), (1 << 30) | (16 << 12) | 16, "in1 EOF written back in PSRAM");
}
