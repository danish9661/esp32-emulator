//! S3 temperature sensor: TSENS-ready is decoded in the shared RTC model
//! (`esp-periph/src/rtc_cntl.rs`: SENS_SAR_TSENS_CTRL at RTC_CNTL +0x850 returns
//! TSENS_READY bit 8 plus the TSENS_OUT raw8). Unset, the raw is the fixed
//! 0x80 room-temperature stub; the host seam (`SocBus::temp_set`, what
//! `esp32sim_bridge_temp_set` dispatches to) stores a temperature in the same
//! model and the raw follows the classic/S31 inferred transfer
//! (128 + 2*(T-25), clamped 0..=255; 37.5 C -> 153).

const TSENS_CTRL: u32 = 0x6000_8000 + 0x850; // DR_REG_RTC_CNTL_BASE + SENS block +0x50

#[test]
fn s3_tsens_ready_and_raw_readback() {
    let mut m = esp32s3::machine([0; 6]);
    let b = &mut m.bus.periph;
    let v = b.read32(TSENS_CTRL);
    assert_ne!(v & (1 << 8), 0, "TSENS_READY set at reset");
    assert_eq!(v & 0x1ff, 0x180, "ready bit plus fixed raw 0x80 (room-temperature stub)");
    // Control bits above the result field are plain storage.
    b.write32(TSENS_CTRL, (6 << 16) | (1 << 24));
    let v = b.read32(TSENS_CTRL);
    assert_eq!(v & !0x1ff, (6 << 16) | (1 << 24));
    assert_eq!(v & 0x1ff, 0x180);
}

#[test]
fn s3_tsens_host_seam_drives_raw() {
    let mut m = esp32s3::machine([0; 6]);
    assert!(esp_soc::SocBus::temp_set(&mut m.bus, 37_500), "S3 accepts the host temperature seam");
    let v = m.bus.periph.read32(TSENS_CTRL);
    assert_eq!(v & 0x1ff, (1 << 8) | 153, "37.5 C -> TSENS_READY + raw8 153");
    assert!(esp_soc::SocBus::temp_set(&mut m.bus, 75_000));
    let v = m.bus.periph.read32(TSENS_CTRL);
    assert_eq!(v & 0xff, 228, "75 C -> raw8 228 (128 + 2*(75-25))");
    // Finite input clamps in the model: -40 C is the floor, raw saturates at 0.
    assert!(esp_soc::SocBus::temp_set(&mut m.bus, -100_000));
    let v = m.bus.periph.read32(TSENS_CTRL);
    assert_eq!(v & 0xff, 0, "-100 C clamps to -40 C -> raw8 0");
}
