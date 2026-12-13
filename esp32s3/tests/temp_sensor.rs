//! S3 temperature sensor: TSENS-ready is decoded in the shared RTC model
//! (`esp-periph/src/rtc_cntl.rs`: SENS_SAR_TSENS_CTRL at RTC_CNTL +0x850 returns
//! TSENS_READY bit 8 plus a fixed room-temperature raw 0x80). There is no host
//! temperature seam on S3 (named gap: the raw value is the stub, not a settable
//! input — adding one belongs to the rtc_cntl owner). This cell pins only the
//! readback contract reachable without rtc_cntl changes.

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
