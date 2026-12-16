use emu_core::Bus;

#[test]
fn ecc_mmio_routes_cached_interrupts_without_clock_work() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    let asserted = |bus: &esp32c61::bus::SocBus| bus.periph.source_status()[2] & (1 << (64 - 64));
    assert_eq!(bus.read32(ECC + 0x1c).unwrap(), 1 << 31);
    bus.write32(ECC + 0x1c, 0x25).unwrap(); // KEY_LENGTH | WORK_MODE=2 | START (C61 layout); invalid zero point, but verification completes.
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
    bus.write32(ECC + 0x1c, 0x25).unwrap(); // KEY_LENGTH | WORK_MODE=2 | START (C61 layout)
    bus.write32(ECC + 0x14, 0).unwrap();
    assert_eq!(asserted(&bus), 0);
    bus.write32(ECC + 0x14, 1).unwrap();
    assert_ne!(asserted(&bus), 0);
    bus.write32(ECC + 0x1c, 2).unwrap();
    assert_eq!(asserted(&bus), 0);
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 0);
}

// C61 CONF layout (IDF v5.5.4 soc/esp32c61/register/soc/ecc_mult_reg.h):
// START[0] :66-75, RESET[1] :76-84, KEY_LENGTH[2] :85-93, MOD_BASE[3] :94-102,
// WORK_MODE[7:4] :103-121, SECURITY_MODE[8] :122-130,
// VERIFICATION_RESULT[29] :131-138. The engine previously decoded the C6
// layout (WORK_MODE[7:5], verification bit 8), so the IDF driver's
// mode-2/3 writes never asserted INT_RAW (evidence E1).
const G256X: [u32; 8] = [0xd898c296, 0xf4a13945, 0x2deb33a0, 0x77037d81, 0x63a440f2, 0xf8bce6e5, 0xe12c4247, 0x6b17d1f2];
const G256Y: [u32; 8] = [0x37bf51f5, 0xcbb64068, 0x6b315ece, 0x2bce3357, 0x7c0f9e16, 0x8ee7eb4a, 0xfe1a7f9b, 0x4fe342e2];
const TWO_GX: [u32; 8] = [0x47669978, 0xa60b48fc, 0x77f21b35, 0xc08969e2, 0x04b51ac3, 0x8a523803, 0x8d034f7e, 0x7cf27b18];

fn write_words(bus: &mut esp32c61::bus::SocBus, addr: u32, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        bus.write32(addr + i as u32 * 4, *w).unwrap();
    }
}
fn read_words(bus: &mut esp32c61::bus::SocBus, addr: u32, n: usize) -> Vec<u32> {
    (0..n).map(|i| bus.read32(addr + i as u32 * 4).unwrap()).collect()
}

#[test]
fn c61_ecc_mult_hal_rmw_mode3_completes_and_verifies() {
    // Mirrors esp_ecc_point_multiply (esp_ecc.c): write_mul_param sets
    // KEY_LENGTH, set_mode(VERIFY_THEN_POINT_MUL), constant-time on,
    // start_calc — all read-modify-write on CONF.
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    write_words(&mut bus, ECC + 0x100, &[2]);
    write_words(&mut bus, ECC + 0x120, &G256X);
    write_words(&mut bus, ECC + 0x140, &G256Y);
    let rmw = |bus: &mut esp32c61::bus::SocBus, f: &dyn Fn(u32) -> u32| {
        let v = bus.read32(ECC + 0x1c).unwrap();
        bus.write32(ECC + 0x1c, f(v)).unwrap();
    };
    rmw(&mut bus, &|v| v | 4); // KEY_LENGTH = P-256
    rmw(&mut bus, &|v| (v & !(0xfu32 << 4)) | (3 << 4)); // WORK_MODE = verify+mul
    rmw(&mut bus, &|v| v | (1 << 8)); // SECURITY_MODE (constant-time)
    bus.write32(ECC + 0x18, 1).unwrap(); // INT_CLR
    rmw(&mut bus, &|v| v | 1); // START
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 1, "INT_RAW calc-done must assert");
    let conf = bus.read32(ECC + 0x1c).unwrap();
    assert_ne!(conf & (1 << 29), 0, "VERIFICATION_RESULT bit29");
    assert_eq!(conf & (1 << 8), 1 << 8, "SECURITY_MODE stored");
    assert_eq!(conf & 1, 0, "START self-cleared");
    assert_eq!((conf >> 4) & 0xf, 3, "WORK_MODE stored");
    assert_eq!(read_words(&mut bus, ECC + 0x120, 8), TWO_GX);
}

#[test]
fn c61_ecc_mult_verify_only_mode2_reports_bit29() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    write_words(&mut bus, ECC + 0x120, &G256X);
    write_words(&mut bus, ECC + 0x140, &G256Y);
    bus.write32(ECC + 0x1c, 4 | (2 << 4) | 1).unwrap(); // KEY_LENGTH, VERIFY, START
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 1);
    assert_ne!(bus.read32(ECC + 0x1c).unwrap() & (1 << 29), 0);
    assert_eq!(read_words(&mut bus, ECC + 0x120, 8), G256X, "verify-only preserves PX");
    bus.write32(ECC + 0xc, 1).unwrap(); // WTC clear (guest may also use INT_CLR)
    let bad_y0 = bus.read32(ECC + 0x140).unwrap() ^ 1;
    bus.write32(ECC + 0x140, bad_y0).unwrap();
    bus.write32(ECC + 0x1c, 4 | (2 << 4) | 1).unwrap();
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 1, "failed verify still completes");
    assert_eq!(bus.read32(ECC + 0x1c).unwrap() & (1 << 29), 0);
}

#[test]
fn c61_ecc_mult_bare_mode0_still_exact() {
    // The fixture's bare stage: direct CONF write, mode 0 (layout-invariant).
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    write_words(&mut bus, ECC + 0x100, &[2]);
    write_words(&mut bus, ECC + 0x120, &G256X);
    write_words(&mut bus, ECC + 0x140, &G256Y);
    bus.write32(ECC + 0x1c, (1 << 2) | 1).unwrap();
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 1);
    assert_eq!(read_words(&mut bus, ECC + 0x120, 8), TWO_GX);
    assert_eq!(bus.read32(ECC + 0x1c).unwrap(), 4, "START cleared, KEY_LENGTH kept");
}

#[test]
fn c61_ecc_mult_reserved_mode1_does_not_complete() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    write_words(&mut bus, ECC + 0x120, &G256X);
    write_words(&mut bus, ECC + 0x140, &G256Y);
    bus.write32(ECC + 0x1c, 4 | (1 << 4) | 1).unwrap(); // WORK_MODE=1 reserved
    assert_eq!(bus.read32(ECC + 0xc).unwrap(), 0);
}

#[test]
fn pcr_ecc_reset_pulse_clears_the_accelerator() {
    let mut bus = esp32c61::bus::SocBus::new(4 << 20, [0; 6]);
    const ECC: u32 = 0x6008_b000;
    const PCR_ECC_CONF: u32 = 0x6009_60ac;
    let asserted = |bus: &esp32c61::bus::SocBus| bus.periph.source_status()[2] & (1 << (64 - 64));
    bus.write32(ECC + 0x100, 7).unwrap();
    bus.write32(ECC + 0x14, 1).unwrap();
    bus.write32(ECC + 0x1c, 0x25).unwrap(); // KEY_LENGTH | WORK_MODE=2 | START (C61 layout)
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
