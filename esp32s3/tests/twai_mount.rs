//! The TWAI controller (S3 block 0x2b, `DR_REG_TWAI_BASE` 0x6002_b000) mounted on the S3
//! peripheral set: a register-level TX request leaves on the bus, and the error counters
//! drive the bus-off status. The shared `esp_periph::twai` tests drive the device directly;
//! this proves the S3 decode (`periph.rs` "TWAI" entry, `SRC_TWAI`) reaches it.
use esp_periph::twai::CanFrame;
use esp32s3::periph::Peripherals;

const TWAI: u32 = 0x6002_b000;
const MODE_RM: u32 = 1 << 0;
const MODE_AFM: u32 = 1 << 3;
const IR_TI: u32 = 1 << 1;
const SR_TBS: u32 = 1 << 2;
const SR_TCS: u32 = 1 << 3;
const SR_ES: u32 = 1 << 6;
const SR_BS: u32 = 1 << 7;

#[test]
fn twai_tx_request_and_bus_off_error_state_through_the_s3_decode() {
    let mut p = Peripherals::new([0; 6]);
    p.write32(TWAI, MODE_RM | MODE_AFM);
    // Accept-all filter, written through the window while in reset (ACR 0, AMR 0xff).
    for i in 0..4 {
        p.write32(TWAI + 0x40 + 4 * i, 0);
        p.write32(TWAI + 0x50 + 4 * i, 0xff);
    }
    p.write32(TWAI + 0x34, 96); // EWL
    p.write32(TWAI + 0x10, 0xff); // IER
    p.write32(TWAI, MODE_AFM); // exit reset

    // TX window, standard frame: DLC 3, id 0x100 left-aligned big-endian, data 1, 2, 3.
    for (i, b) in [3u8, 0x20, 0x00, 1, 2, 3].iter().enumerate() {
        p.write32(TWAI + 0x40 + 4 * i as u32, u32::from(*b));
    }
    p.write32(TWAI + 0x04, 1); // CMR.TR
    assert_eq!(p.twai.take_tx(), vec![CanFrame::new(0x100, false, &[1, 2, 3])]);
    let st = p.read32(TWAI + 0x08);
    assert_ne!(st & SR_TBS, 0, "transmit buffer empty after the request");
    assert_ne!(st & SR_TCS, 0, "transmission complete");
    assert_ne!(p.read32(TWAI + 0x0c) & IR_TI, 0, "TI latched");

    // Error state: TEC 255 in reset reads back as bus-off (BS) + error status (ES).
    p.write32(TWAI, MODE_RM | MODE_AFM);
    p.write32(TWAI + 0x3c, 255);
    let st = p.read32(TWAI + 0x08);
    assert_ne!(st & SR_BS, 0, "TEC 255 is bus-off");
    assert_ne!(st & SR_ES, 0, "TEC past EWL is error-active status");
    assert_eq!(p.read32(TWAI + 0x3c), 255);
}
