//! ESP32-H4 bring-up proof: the cloned C5 bus/machine construct, and the
//! header-verified H4 memory-map delta (HP SRAM is 320 KB at
//! `0x4081_0000..0x4086_0000`, not the C5's 384 KB from `0x4080_0000`) holds
//! at the bus level. Firmware boot-to-serial needs a genuine H4 mask ROM,
//! which does not exist upstream yet; see H4-DELTA.md ("Boot proof").
use emu_core::Bus;
use esp32h4::bus::{SocBus, SRAM_HIGH, SRAM_LOW};

#[test]
fn h4_sram_window_is_320kib_at_40810000() {
    // IDF v5.5.4 components/soc/esp32h4/include/soc/soc.h:151-154:
    // SOC_IRAM_LOW/SOC_DRAM_LOW 0x40810000, SOC_IRAM_HIGH/SOC_DRAM_HIGH 0x40860000.
    assert_eq!(SRAM_LOW, 0x4081_0000);
    assert_eq!(SRAM_HIGH - SRAM_LOW, 320 * 1024);
    let mut b = SocBus::new(4 << 20, [0; 6]);
    b.write32(SRAM_HIGH - 4, 0x1234_5678).unwrap();
    assert_eq!(b.read32(SRAM_HIGH - 4).unwrap(), 0x1234_5678);
    assert!(b.write32(SRAM_HIGH, 1).is_err(), "the first word past H4 SRAM faults");
    assert!(b.read32(SRAM_LOW - 4).is_err(), "the word below H4 SRAM faults (C5 base differs)");
}

#[test]
fn h4_machine_constructs() {
    let m = esp32h4::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x61], 4 << 20);
    assert_eq!(m.cores.len(), 2, "dual-core Soc (SOC_CPU_CORES_NUM 2, soc_caps.h:148)");
}
