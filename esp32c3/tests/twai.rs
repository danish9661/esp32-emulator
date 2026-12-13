//! C3 TWAI at its MMIO base (DR_REG_TWAI_BASE 0x6002B000, IDF v5.5.4
//! soc/esp32c3/register/soc/reg_base.h:43): the HAL init/start sequence, a normal
//! transmission onto the bus, self-reception loopback byte round-trip, and peer RX.
use emu_core::Bus;
use esp_periph::twai::CanFrame;

const TWAI: u32 = 0x6002_b000;
const MODE_RM: u32 = 1;
const MODE_AFM: u32 = 1 << 3;

/// HAL sequence against the bus-mapped controller (register offsets are the shared
/// TWAI layout, esp-periph twai.rs): accept-all filter in reset, timing, exit reset.
fn started(bus: &mut esp32c3::bus::SocBus) {
    bus.write32(TWAI, MODE_RM).unwrap();
    for i in 0..4 {
        bus.write32(TWAI + 0x40 + 4 * i, 0).unwrap(); // ACR (reset window)
        bus.write32(TWAI + 0x50 + 4 * i, 0xff).unwrap(); // AMR: accept all
    }
    bus.write32(TWAI, MODE_RM | MODE_AFM).unwrap();
    bus.write32(TWAI + 0x34, 96).unwrap(); // EWL
    bus.write32(TWAI + 0x38, 0).unwrap(); // REC
    bus.write32(TWAI + 0x3c, 0).unwrap(); // TEC
    bus.write32(TWAI + 0x18, 4).unwrap(); // BTR0
    bus.write32(TWAI + 0x1c, 10 | (3 << 4)).unwrap(); // BTR1
    bus.write32(TWAI + 0x10, 0xff).unwrap(); // IER
    bus.write32(TWAI, MODE_AFM).unwrap(); // exit reset
}

/// Standard frame in the TX window: DLC byte, big-endian `id << 5`, then data.
fn load_std(bus: &mut esp32c3::bus::SocBus, id: u32, data: &[u8], self_rx: bool) {
    let w = (((id & 0x7ff) << 5) as u16).to_be_bytes();
    let hdr = data.len() as u32 | u32::from(self_rx) << 4;
    bus.write32(TWAI + 0x40, hdr).unwrap();
    bus.write32(TWAI + 0x44, u32::from(w[0])).unwrap();
    bus.write32(TWAI + 0x48, u32::from(w[1])).unwrap();
    for (i, b) in data.iter().enumerate() {
        bus.write32(TWAI + 0x4c + 4 * i as u32, u32::from(*b)).unwrap();
    }
}

#[test]
fn twai_tx_self_reception_and_peer_rx_through_c3_mmio() {
    let mut m = esp32c3::machine([0; 6], 4 << 20);
    let bus = &mut m.bus;
    started(bus);
    assert_eq!(bus.read32(TWAI).unwrap(), MODE_AFM);

    // Normal TX leaves on the bus, latches TI/TCS and asserts the TWAI source (25).
    load_std(bus, 0x100, &[1, 2, 3], false);
    bus.write32(TWAI + 0x04, 1).unwrap(); // CMR.TR
    assert_eq!(bus.periph.source_status()[0] & (1 << esp32c3::periph::src::TWAI), 1 << esp32c3::periph::src::TWAI);
    assert_eq!(bus.periph.twai.take_tx(), vec![CanFrame::new(0x100, false, &[1, 2, 3])]);
    assert_ne!(bus.read32(TWAI + 0x08).unwrap() & (1 << 3), 0, "STATUS.TCS");
    assert_ne!(bus.read32(TWAI + 0x0c).unwrap() & (1 << 1), 0, "IR.TI");
    assert_eq!(bus.read32(TWAI + 0x0c).unwrap() & (1 << 1), 0, "reading IR clears TI");

    // Self-reception (SRR): heard by ourselves, never on the wire, bytes round-trip.
    load_std(bus, 0x7df, &[0x02, 0x01, 0x0c], true);
    bus.write32(TWAI + 0x04, 0x12).unwrap(); // CMR.SRR|AT
    assert!(bus.periph.twai.take_tx().is_empty());
    assert_eq!(bus.read32(TWAI + 0x74).unwrap(), 1, "RMC counts the looped frame");
    let got: Vec<u8> = (0..6).map(|i| bus.read32(TWAI + 0x40 + 4 * i).unwrap() as u8).collect();
    assert_eq!(got, [3, 0xfb, 0xe0, 0x02, 0x01, 0x0c], "std frame bytes round-trip");
    bus.write32(TWAI + 0x04, 1 << 2).unwrap(); // CMR.RRB
    assert_eq!(bus.read32(TWAI + 0x74).unwrap(), 0);

    // A peer frame is received running, dropped in reset mode.
    assert!(bus.periph.twai.receive(&CanFrame::new(0x100, false, &[9])));
    assert_eq!(bus.read32(TWAI + 0x74).unwrap(), 1);
    assert_ne!(bus.read32(TWAI + 0x0c).unwrap() & 1, 0, "IR.RI");
    bus.write32(TWAI, MODE_RM | MODE_AFM).unwrap();
    assert!(!bus.periph.twai.receive(&CanFrame::new(0x100, false, &[9])), "reset mode is deaf");
}
