//! ESP32-C5 bring-up proof: the cloned C6 bus/machine construct, and the one
//! header-verified C5 memory-map delta (HP SRAM ends at 384 KiB, not the C6's
//! 512 KiB) holds at the bus level. Firmware boot-to-serial needs a C5 image;
//! see C5-DELTA.md ("Proof status").
use emu_core::Bus;
use esp32c5::bus::{SocBus, SRAM_HIGH, SRAM_LOW};

#[test]
fn c5_sram_window_ends_at_384kib() {
    // IDF v5.5.4 components/soc/esp32c5/include/soc/soc.h:158-161:
    // SOC_IRAM_LOW/SOC_DRAM_LOW 0x40800000, SOC_IRAM_HIGH/SOC_DRAM_HIGH 0x40860000.
    assert_eq!(SRAM_LOW, 0x4080_0000);
    assert_eq!(SRAM_HIGH - SRAM_LOW, 384 * 1024);
    let mut b = SocBus::new(4 << 20, [0; 6]);
    b.write32(SRAM_HIGH - 4, 0x1234_5678).unwrap();
    assert_eq!(b.read32(SRAM_HIGH - 4).unwrap(), 0x1234_5678);
    assert!(b.write32(SRAM_HIGH, 1).is_err(), "the first word past C5 SRAM faults");
}

#[test]
fn c5_machine_constructs() {
    let _m = esp32c5::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x61], 4 << 20);
}
