use emu_core::Bus;

#[test]
fn ecc_mmio_routes_cached_interrupts_without_clock_work() {
    let mut bus = esp32h21::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    let asserted = |bus: &esp32h21::bus::SocBus| bus.periph.source_status()[1] & (1 << (63 - 32)); // ECC is source 63 on the H21 (interrupts.h:85)
    assert_eq!(bus.read32(ECC + 0x1c).unwrap(), 1 << 31);
    bus.write32(ECC + 0x1c, 0x45).unwrap(); // Invalid zero point, but verification completes.
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 1);
    assert_eq!(bus.read32(ECC + 0x10).unwrap(), 0);
    assert_eq!(asserted(&bus), 0);
    bus.write32(ECC + 0x14, 1).unwrap();
    assert_ne!(asserted(&bus), 0);
    assert_eq!(bus.read32(ECC + 0x10).unwrap(), 1);
    assert!(bus.periph.misc.active_optional.is_empty());
    bus.write32(ECC + 0x18, 0).unwrap();
    assert_ne!(asserted(&bus), 0);
    bus.write32(ECC + 0xc, 1).unwrap();
    assert_eq!(asserted(&bus), 0);
    bus.write32(ECC + 0x1c, 0x45).unwrap();
    bus.write32(ECC + 0x14, 0).unwrap();
    assert_eq!(asserted(&bus), 0);
    bus.write32(ECC + 0x14, 1).unwrap();
    assert_ne!(asserted(&bus), 0);
    bus.write32(ECC + 0x1c, 2).unwrap();
    assert_eq!(asserted(&bus), 0);
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 0);
}

#[test]
fn pcr_ecc_reset_pulse_clears_the_accelerator() {
    let mut bus = esp32h21::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    const PCR_ECC_CONF: u32 = 0x6009_60d4;   // PCR ECC_CONF at +0xd4 on the H21 (pcr_reg.h)
    let asserted = |bus: &esp32h21::bus::SocBus| bus.periph.source_status()[1] & (1 << (63 - 32)); // ECC is source 63 on the H21 (interrupts.h:85)
    bus.write32(ECC + 0x100, 7).unwrap();
    bus.write32(ECC + 0x14, 1).unwrap();
    bus.write32(ECC + 0x1c, 0x45).unwrap();
    assert_ne!(asserted(&bus), 0);
    // ecc_ll_enable_bus_clock writes CLK_EN alone: no reset.
    bus.write32(PCR_ECC_CONF, 1).unwrap();
    assert_ne!(asserted(&bus), 0);
    // ecc_ll_reset_register: RST_EN 1 then 0.
    bus.write32(PCR_ECC_CONF, 3).unwrap();
    bus.write32(PCR_ECC_CONF, 1).unwrap();
    assert_eq!(asserted(&bus), 0);
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 0);
    assert_eq!(bus.read32(ECC + 0x14).unwrap(), 0);
    assert_eq!(bus.read32(ECC + 0x100).unwrap(), 0);
    assert_eq!(bus.read32(ECC + 0x1c).unwrap(), 1 << 31);
}
