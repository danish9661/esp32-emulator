//! A Zigbee NWK-layer frame transiting the C6 802.15.4 radio, both ways over the bus.
//!
//! The radio is MAC-only, so this proves MAC transit of a well-formed NWK frame:
//! guest TX from SRAM through `CMD_TX_START` to `radio154_take`, and host injection
//! through `radio154_receive` to `EVENT_RX_DONE` with the bytes in the guest's RX
//! buffer. The NWK/APS/ZCL bytes below are payload to the radio: the Zigbee
//! application layer (APS, ZCL) is guest firmware, not modelled here.
use emu_core::Bus;
use esp32c6::radio::*;

const RADIO: u32 = 0x600a_3000;
const SRAM: u32 = 0x4080_0000;

/// MAC header (data, PAN compression, version-1, short dest + short source, no
/// ACK requested), then the Zigbee NWK header (data, protocol version 2, 16-bit
/// dest and source), an APS data header (unicast to endpoint 1, cluster
/// 0x0006 On/Off, HA profile 0x0104, from endpoint 1) and a placeholder ZCL
/// payload — the receiver's stack, not the radio, owns those meanings.
fn zigbee_nwk_frame() -> Vec<u8> {
    let mut f = vec![0x41, 0x98, 0x2a, 0xcd, 0xab, 0x02, 0x00, 0x07, 0x00];
    f.extend_from_slice(&[0x09, 0x48, 0x02, 0x00, 0x07, 0x00, 0x1e, 0x11]); // NWK header
    f.extend_from_slice(&[0x00, 0x01, 0x06, 0x00, 0x04, 0x01, 0x01, 0x07]); // APS header
    f.extend_from_slice(&[0x18, 0x01, 0x0a, 0x00, 0x10, 0x00, 0x20, 0x01]); // ZCL placeholder
    f
}

fn bus_rounds_until(bus: &mut esp32c6::bus::SocBus, done: impl Fn(&esp32c6::bus::SocBus) -> bool) {
    for _ in 0..20_000 {
        if done(bus) { return; }
        bus.tick(64);
    }
    panic!("condition not reached within 20000 rounds");
}

/// Channel 15 in the frequency register's encoding (`3 + 5 * (channel - 11)`),
/// as the `radio_thread` bus tests program it.
fn on_channel_15(bus: &mut esp32c6::bus::SocBus) {
    bus.write32(RADIO + 0x48, 3 + 5 * (15 - 11)).unwrap();
}

#[test]
fn zigbee_nwk_frame_leaves_the_guest_tx_buffer_on_channel_15() {
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    on_channel_15(&mut bus);
    let frame = zigbee_nwk_frame();
    // [length incl. FCS][MAC frame] in SRAM, as the driver lays a TX buffer out
    bus.write8(SRAM + 0x2000, (frame.len() + 2) as u8).unwrap();
    for (i, b) in frame.iter().enumerate() { bus.write8(SRAM + 0x2000 + 1 + i as u32, *b).unwrap(); }
    bus.write32(RADIO + 0xd0, SRAM + 0x2000).unwrap();   // DMA_TX_ADDR
    bus.write32(RADIO, CMD_TX_START).unwrap();           // the bus fetches and sends now
    assert_eq!(bus.radio154_take(), vec![(15, frame.clone())], "the NWK frame on channel 15, once");
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_TX_DONE != 0);
    assert!(bus.radio154_take().is_empty(), "nothing more on the air");
}

#[test]
fn zigbee_nwk_frame_arrives_in_the_guest_rx_buffer() {
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28).unwrap();
    bus.write32(RADIO + 0x08, 0x0002).unwrap();           // our short address: the frame's destination
    bus.write32(RADIO + 0x0c, 0xabcd).unwrap();           // our PAN
    bus.write32(RADIO + 0xe0, SRAM + 0x1_0000).unwrap();  // DMA_RX_ADDR
    on_channel_15(&mut bus);
    bus.write32(RADIO, CMD_RX_START).unwrap();

    let frame = zigbee_nwk_frame();
    assert!(bus.radio154_receive(&frame, -60, 200));
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_RX_DONE != 0);
    // [length incl. FCS][frame]...: NWK header and APS/ZCL payload byte-for-byte,
    // for the guest's Zigbee stack to read — the radio does not parse them
    assert_eq!(bus.read8(SRAM + 0x1_0000).unwrap(), (frame.len() + 2) as u8);
    for (i, b) in frame.iter().enumerate() {
        assert_eq!(bus.read8(SRAM + 0x1_0000 + 1 + i as u32).unwrap(), *b, "RX buffer byte {i}");
    }
}

/// PSDU byte 13 specifically (guest RX buffer offset 1 + 13): a sentinel
/// distinct from its neighbours, from the length byte, and from the RSSI/LQI
/// trailer, through the `radio154_receive` path the wasm host bridge uses
/// (`started_ago = Some(0)`, landed by the tick like a frame heard now).
/// `finish_rx` lays the buffer out as [length incl. FCS][PSDU][RSSI][LQI]
/// (radio.rs), so byte 13 must arrive byte-for-byte, not shifted or replaced.
#[test]
fn rx_psdu_byte_13_arrives_uncorrupted() {
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28).unwrap();
    bus.write32(RADIO + 0x08, 0x0002).unwrap();
    bus.write32(RADIO + 0x0c, 0xabcd).unwrap();
    bus.write32(RADIO + 0xe0, SRAM + 0x1_0000).unwrap(); // DMA_RX_ADDR
    on_channel_15(&mut bus);
    bus.write32(RADIO, CMD_RX_START).unwrap();

    let mut frame = zigbee_nwk_frame();
    frame[13] = 0x5a; // neighbours are 0x00 and 0x00; length+2 is 35, RSSI -60, LQI 200
    assert!(bus.radio154_receive(&frame, -60, 200));
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_RX_DONE != 0);
    assert_eq!(bus.read8(SRAM + 0x1_0000).unwrap(), (frame.len() + 2) as u8);
    assert_eq!(bus.read8(SRAM + 0x1_0000 + 1 + 13).unwrap(), 0x5a, "PSDU byte 13 in the guest RX buffer");
    for (i, b) in frame.iter().enumerate() {
        assert_eq!(bus.read8(SRAM + 0x1_0000 + 1 + i as u32).unwrap(), *b, "RX buffer byte {i}");
    }
    assert_eq!(bus.read8(SRAM + 0x1_0000 + 1 + frame.len() as u32).unwrap(), (-60i8) as u8, "RSSI trails the frame");
    assert_eq!(bus.read8(SRAM + 0x1_0000 + 2 + frame.len() as u32).unwrap(), 200, "LQI trails the RSSI");
}
