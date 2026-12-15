//! The H21's single TWAI controller at its MMIO base (DR_REG_TWAI_BASE 0x6000C000,
//! IDF v5.5.4 soc/esp32h21/register/soc/reg_base.h:19; SOC_TWAI_CONTROLLER_NUM 1,
//! soc_caps.h:483 — block 0x6000D000 is the I2S here, not a second TWAI):
//! the HAL init/start sequence, a normal transmission, self-reception, and peer RX.
use emu_core::Bus;
use esp_periph::twai::CanFrame;

const TWAI0: u32 = 0x6000_c000;
const MODE_RM: u32 = 1;
const MODE_AFM: u32 = 1 << 3;

/// HAL sequence against a bus-mapped controller (register offsets are the shared
/// TWAI layout, esp-periph twai.rs): accept-all filter in reset, timing, exit reset.
fn started(bus: &mut esp32h21::bus::SocBus, base: u32) {
    bus.write32(base, MODE_RM).unwrap();
    for i in 0..4 {
        bus.write32(base + 0x40 + 4 * i, 0).unwrap(); // ACR (reset window)
        bus.write32(base + 0x50 + 4 * i, 0xff).unwrap(); // AMR: accept all
    }
    bus.write32(base, MODE_RM | MODE_AFM).unwrap();
    bus.write32(base + 0x34, 96).unwrap(); // EWL
    bus.write32(base + 0x38, 0).unwrap(); // REC
    bus.write32(base + 0x3c, 0).unwrap(); // TEC
    bus.write32(base + 0x18, 4).unwrap(); // BTR0
    bus.write32(base + 0x1c, 10 | (3 << 4)).unwrap(); // BTR1
    bus.write32(base + 0x10, 0xff).unwrap(); // IER
    bus.write32(base, MODE_AFM).unwrap(); // exit reset
}

/// Standard frame in the TX window: DLC byte, big-endian `id << 5`, then data.
fn load_std(bus: &mut esp32h21::bus::SocBus, base: u32, id: u32, data: &[u8], self_rx: bool) {
    let w = (((id & 0x7ff) << 5) as u16).to_be_bytes();
    let hdr = data.len() as u32 | u32::from(self_rx) << 4;
    bus.write32(base + 0x40, hdr).unwrap();
    bus.write32(base + 0x44, u32::from(w[0])).unwrap();
    bus.write32(base + 0x48, u32::from(w[1])).unwrap();
    for (i, b) in data.iter().enumerate() {
        bus.write32(base + 0x4c + 4 * i as u32, u32::from(*b)).unwrap();
    }
}

#[test]
fn twai0_tx_self_reception_and_peer_rx_through_h2_mmio() {
    let mut m = esp32h21::machine([0; 6], 4 << 20);
    let bus = &mut m.bus;
    started(bus, TWAI0);
    assert_eq!(bus.read32(TWAI0).unwrap(), MODE_AFM);
    // No second controller exists on the H21 (SOC_TWAI_CONTROLLER_NUM 1): the C6
    // clone's twai[1] stays unmounted, so nothing answers as TWAI at 0x6000D000.

    // Normal TX leaves on the bus, latches TI/TCS and asserts TWAI0 source 36.
    load_std(bus, TWAI0, 0x100, &[1, 2, 3], false);
    bus.write32(TWAI0 + 0x04, 1).unwrap(); // CMR.TR
    let s = esp32h21::periph::src::TWAI0;
    assert_ne!(bus.periph.source_status()[s / 32] & (1 << (s % 32)), 0);
    assert_eq!(bus.periph.twai[0].take_tx(), vec![CanFrame::new(0x100, false, &[1, 2, 3])]);
    assert!(bus.periph.twai[1].take_tx().is_empty());
    assert_ne!(bus.read32(TWAI0 + 0x08).unwrap() & (1 << 3), 0, "STATUS.TCS");
    assert_ne!(bus.read32(TWAI0 + 0x0c).unwrap() & (1 << 1), 0, "IR.TI");
    assert_eq!(bus.read32(TWAI0 + 0x0c).unwrap() & (1 << 1), 0, "reading IR clears TI");

    // Self-reception (SRR): heard by ourselves, never on the wire, bytes round-trip.
    load_std(bus, TWAI0, 0x7df, &[0x02, 0x01, 0x0c], true);
    bus.write32(TWAI0 + 0x04, 0x12).unwrap(); // CMR.SRR|AT
    assert!(bus.periph.twai[0].take_tx().is_empty());
    assert_eq!(bus.read32(TWAI0 + 0x74).unwrap(), 1, "RMC counts the looped frame");
    let got: Vec<u8> = (0..6).map(|i| bus.read32(TWAI0 + 0x40 + 4 * i).unwrap() as u8).collect();
    assert_eq!(got, [3, 0xfb, 0xe0, 0x02, 0x01, 0x0c], "std frame bytes round-trip");
    bus.write32(TWAI0 + 0x04, 1 << 2).unwrap(); // CMR.RRB
    assert_eq!(bus.read32(TWAI0 + 0x74).unwrap(), 0);

    // A peer frame is received running, dropped in reset mode.
    assert!(bus.periph.twai[0].receive(&CanFrame::new(0x100, false, &[9])));
    assert_eq!(bus.read32(TWAI0 + 0x74).unwrap(), 1);
    assert_ne!(bus.read32(TWAI0 + 0x0c).unwrap() & 1, 0, "IR.RI");
    bus.write32(TWAI0, MODE_RM | MODE_AFM).unwrap();
    assert!(!bus.periph.twai[0].receive(&CanFrame::new(0x100, false, &[9])), "reset mode is deaf");
}
