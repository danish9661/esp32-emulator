//! C61 PSRAM (SPIRAM) backing: `SocBus::set_psram_size` fits the array and flips the SPI
//! engines' PSRAM presence, an MMU entry with bit 9 set (IDF v5.5.4
//! soc/esp32c61/include/soc/ext_mem_defs.h:49 `SOC_MMU_ACCESS_SPIRAM`, valid bit 10 at :50)
//! resolves into it for reads, writes and fetches, an SPI1 CS1 sync write executes
//! against it, and with nothing fitted the window behaves exactly as it did before
//! PSRAM existed here: flash entries work, PSRAM entries fault instead of aliasing flash.
//! The C61's PSRAM mode is quad only (components/esp_psram/esp32c61/Kconfig.spiram: the
//! SPIRAM_MODE choice has just QUAD, default 40M), the same shared device init as the C5
//! (device/esp_psram_impl_ap_quad.c), against caps SOC_SPIRAM_SUPPORTED (soc_caps.h:68),
//! SOC_PSRAM_DMA_CAPABLE (:340) and SOC_AHB_GDMA_SUPPORT_PSRAM (:156).
use esp32c61::bus::{FLASH_LOW, MMU_PSRAM, MMU_VALID};
use riscv_rv32::bus::{Bus, Fault};

const SPI0: u32 = 0x6000_2000;
const SPI1: u32 = 0x6000_3000;

/// Program MMU entry `idx` through SPI0's item index/content registers, as the ROM does
/// (spi_mem_c_reg.h:3750-3774 item regs at +0x37c/+0x380).
fn map(m: &mut esp32c61::Machine, idx: u32, entry: u32) {
    m.bus.write32(SPI0 + 0x380, idx).unwrap();
    m.bus.write32(SPI0 + 0x37c, entry).unwrap();
}

#[test]
fn sized_psram_maps_writes_reads_and_executes_against_its_backing() {
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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

    // The C61 delta vs the C5: the MMU page size is guest-selectable through
    // SPI_MMU_PAGE_SIZE [4:3] of POWER_CTRL (spi_mem_c_reg.h:3227-3259;
    // hal/esp32c61/include/hal/mmu_ll.h:74-81 returns 64/32/16/8 KB by that field, where
    // the C5 always returns 64 KB). With code 1 (32 KB pages) the same physical page
    // resolves through 32 KB window slots.
    m.bus.write32(SPI0 + 0x384, 1 << 3).unwrap();
    map(&mut m, 4, MMU_VALID | MMU_PSRAM | 2);
    let addr32 = FLASH_LOW + 4 * 0x8000 + 0x40;
    m.bus.write32(addr32, 0x0bad_f00d).unwrap();
    assert_eq!(m.bus.read32(addr32).unwrap(), 0x0bad_f00d, "32 KB-page window resolves");
    assert_eq!(&m.bus.psram[0x1_0040..0x1_0044], &0x0bad_f00du32.to_le_bytes(), "32 KB slot landed at physical page 2");
    m.bus.write32(SPI0 + 0x384, 0).unwrap();
}

#[test]
fn unfitted_psram_faults_psram_entries_and_leaves_flash_alone() {
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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
fn cs1_write(m: &mut esp32c61::Machine, at: u32, v: u32) {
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

/// One SPI1 CS1 sync read of one word at `at` (the shared engine's PSRAM read).
fn cs1_read(m: &mut esp32c61::Machine, cmd: u32, at: u32, miso_bits: u32) -> u32 {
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

#[test]
fn trait_set_psram_size_enables_the_window() {
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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

/// The quad connected-check with nothing fitted (the browser/CLI case before this model:
/// `has_psram` stayed false over an empty array): CS1 writes must not AND-program flash
/// page 0 and CS1 reads must not answer with the flash JEDEC, or IDF's check passes
/// spuriously, DEVICE_ID reads the flash density code 0, the guest maps a phantom 2 MiB
/// PSRAM and faults on its first store (s_test_psram at the mapped base).
#[test]
fn unfitted_cs1_quad_check_fails_cleanly_without_touching_flash() {
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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
    let mut m = esp32c61::machine([0; 6], 4 << 20);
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
