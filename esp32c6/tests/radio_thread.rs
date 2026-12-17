//! Thread-critical 802.15.4 MAC behaviour at the device level: enhanced ACKs for
//! version-2 AR frames — the guest's own generated frame, fetched on
//! `ENHACK_GENERATE_DONE_NOTIFY`, winning over the synthesised fallback — the
//! frame-pending (source-match) table the fallback consults, energy-based CCA, and the
//! TX-security offload: the register block `ieee802154_transmit_security_config`
//! programs drives AES-CCM* at the bus's TX/enhack fetch (known answers from an
//! independent AES-CCM implementation), while a received secured frame is delivered
//! untouched for the guest's software decryption. The plain-ACK, filter and carrier-CCA
//! behaviour these must not disturb is pinned in `radio.rs`'s own tests and re-checked
//! here where the new paths touch it.

use esp32c6::radio::*;
use esp_periph::Device;

/// 160 MHz CPU: 160 cycles per microsecond, as `air_cycles` counts.
const TURNAROUND: u64 = 192 * 160;

/// PAN 0xabcd, short 0x0002, auto-ACK both ways plus auto-enhack, every event and every
/// abort reason enabled (the `configured()` helper of the in-crate tests).
fn configured() -> Ieee802154 {
    let mut r = Ieee802154::new();
    r.write(0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28);
    r.write(0x08, 0x0002);
    r.write(0x0c, 0xabcd);
    r.write(0x10, u32::from_le_bytes([0x02, 0x00, 0x00, 0xfe]));
    r.write(0x14, u32::from_le_bytes([0xff, 0x00, 0x00, 0x02]));
    r.write(0x60, 0x1fff);
    r.write(0x68, 0x7fff_ffff);
    r.write(0x78, 0x7fff_ffff);
    r.write(0xe0, 0x4081_0000);
    r
}
fn armed_rx() -> Ieee802154 {
    let mut r = configured();
    r.write(0x00, CMD_RX_START);
    r
}

/// A version-2 data frame with the AR bit, PAN compression, to short 0x0002 on PAN
/// 0xabcd from short `src`; with `ie`, the IE-present bit is set and a header-termination
/// IE sits where the header IEs end, before the payload.
fn v2_short(seq: u8, ie: bool, src: u16) -> Vec<u8> {
    let mut f = vec![0x61, if ie { 0xaa } else { 0xa8 }, seq, 0xcd, 0xab, 0x02, 0x00];
    f.extend_from_slice(&src.to_le_bytes());
    if ie {
        f.extend_from_slice(&HEADER_TERMINATION_2);
    }
    f.push(0xaa);
    f
}

/// The same, from an extended source address.
fn v2_ext(seq: u8, src: [u8; 8]) -> Vec<u8> {
    let mut f = vec![0x61, 0xe8, seq, 0xcd, 0xab, 0x02, 0x00];
    f.extend_from_slice(&src);
    f.push(0xaa);
    f
}

/// The frame `UNICAST_AR` of the in-crate tests: version 1, AR, to short 0x0002 from an
/// extended source.
const V1_UNICAST_AR: [u8; 17] =
    [0x61, 0xd8, 0x2d, 0xcd, 0xab, 0x02, 0x00, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0xaa, 0xbb];
const V1_SRC_EXT: [u8; 8] = [0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00];

/// Drive a received AR frame's acknowledgement onto the air and return its bytes.
fn ack_on_air(r: &mut Ieee802154) -> Vec<u8> {
    assert_eq!(r.state, RadioState::TxAck);
    r.tick(TURNAROUND - 1);
    assert!(!r.take_tx_started(), "nothing before the 192 us turnaround");
    r.tick(1);
    assert!(r.take_tx_started(), "the ACK starts 12 symbols after the frame ended");
    let ack = r.tx_frame.clone();
    r.tick(air_cycles(PHY_OVERHEAD_BYTES + ack.len() as u64 + 2));
    assert_eq!(r.events & EVENT_ACK_TX_DONE, EVENT_ACK_TX_DONE);
    assert_eq!(r.state, RadioState::Idle);
    ack
}

#[test]
fn radio_thread_v2_ar_frame_gets_an_enhanced_ack() {
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
    // FCF: type ACK, no pending, no IE; byte 1: frame version 2
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42]);
    assert_eq!(r.ack_tx_count, 1);
}

#[test]
fn radio_thread_plain_ack_pending_bit_comes_from_pending_cfg() {
    // IDF's RX_DONE ISR writes PENDING_CFG.pending for version 0/1 ACKs; the ACK goes
    // out after the 192 us turnaround, so the bit is read when the ACK starts.
    let mut r = armed_rx();
    assert!(r.receive(&V1_UNICAST_AR, -60, 200, None));
    assert_eq!(r.state, RadioState::TxAck);
    r.write(0x6c, 1); // guest ISR inside the turnaround
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x10, 0x2d], "frame-pending bit set");

    let mut r = armed_rx();
    assert!(r.receive(&V1_UNICAST_AR, -60, 200, None));
    r.write(0x6c, 7); // bit 0 set plus pending_timeout bits: only bit 0 is the pending bit
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x10, 0x2d]);

    let mut r = armed_rx();
    assert!(r.receive(&V1_UNICAST_AR, -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x10, 0x2d], "reset default stays clear");

    // Version 2 uses the table/guest enhack path, not PENDING_CFG.
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    r.write(0x6c, 1);
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42]);
}

#[test]
fn radio_thread_enhanced_ack_pending_bit_comes_from_the_table() {
    // nothing pending anywhere: bit clear (the pre-existing default)
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42]);

    // the source is in the table: FCF frame-pending bit (bit 4) set
    let mut r = armed_rx();
    r.set_frame_pending(0x0007, true);
    assert!(r.has_frame_pending(0x0007));
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x20, 0x42]);

    // a *different* source in the table does not light this frame's bit
    let mut r = armed_rx();
    r.set_frame_pending(0x0009, true);
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42]);

    // clearing the entry (and the table reset) take the bit away again
    let mut r = armed_rx();
    r.set_frame_pending(0x0007, true);
    r.set_frame_pending(0x0007, false);
    assert!(!r.has_frame_pending(0x0007));
    r.set_frame_pending(0x0007, true);
    r.reset_frame_pending();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42]);

    // extended sources work the same way, by their on-air address
    let ext = [0x11; 8];
    let mut r = armed_rx();
    r.set_frame_pending_ext(ext, true);
    assert!(r.receive(&v2_ext(0x43, ext), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x20, 0x43]);
    let mut r = armed_rx();
    assert!(r.receive(&v2_ext(0x43, ext), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x43]);
}

#[test]
fn radio_thread_enhanced_ack_ie_present_mirrors_the_received_frame() {
    // received frame carries header IEs: IE-present bit (FCF bit 9, byte 1 bit 1) set in
    // the ACK, terminated by a header-termination IE so the frame parses
    let mut r = armed_rx();
    r.set_frame_pending(0x0007, true);
    assert!(r.receive(&v2_short(0x44, true, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x22, 0x44, 0x80, 0x3f]);
}

#[test]
fn radio_thread_guest_enhack_notify_frame_replaces_the_synthesised_ack() {
    let mut r = armed_rx();
    r.set_frame_pending(0x0007, true); // the synthesised ACK would be [0x12, 0x20, 0x42]
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    assert_eq!(r.state, RadioState::TxAck);
    assert_eq!(r.enhack_request, None, "nothing is fetched until the guest notifies");
    // the guest generator's frame: pending + IE-present, a termination IE and a marker
    // byte no synthesised ACK carries
    let guest = vec![0x12, 0x22, 0x42, 0x80, 0x3f, 0xde];
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request.take(), Some(0x4081_2000), "the notify owes the bus the frame at DMA_TX_ADDR");
    r.enhack_loaded(guest.clone()); // the bus fetch (`radio_enhack_fetch`) lands it here
    assert_eq!(ack_on_air(&mut r), guest, "the guest frame, not the synthesised ACK");
    assert_eq!(r.ack_tx_count, 1, "exactly one ACK on the air");
    assert_eq!(r.read(ENHACK_GENERATE_DONE_NOTIFY), 1, "the notify register still round-trips");
}

#[test]
fn radio_thread_enhack_notify_after_the_ack_started_sends_no_second_ack() {
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    r.tick(TURNAROUND); // the turnaround expires: the synthesised ACK is on the air
    assert!(r.take_tx_started());
    assert_eq!(r.tx_frame, vec![0x02, 0x20, 0x42]);
    // the guest notifies too late (its generator was slower than the turnaround)
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request, None, "the ACK already started: nothing to fetch");
    r.enhack_loaded(vec![0x12, 0x22, 0x42, 0xde]); // even a direct load changes nothing
    assert_eq!(r.tx_frame, vec![0x02, 0x20, 0x42], "the frame on air is untouched");
    r.tick(air_cycles(PHY_OVERHEAD_BYTES + 3 + 2));
    assert_eq!((r.events & EVENT_ACK_TX_DONE, r.ack_tx_count, r.state), (EVENT_ACK_TX_DONE, 1, RadioState::Idle));
}

#[test]
fn radio_thread_enhack_notify_outside_a_v2_txack_fetches_nothing() {
    // not in TxAck at all: listening, the write is only round-tripped
    let mut r = armed_rx();
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request, None);
    // a version-1 AR frame: the hardware ACK path, no guest generator window
    let mut r = armed_rx();
    assert!(r.receive(&V1_UNICAST_AR, -60, 200, None));
    assert_eq!(r.state, RadioState::TxAck);
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request, None, "v1 keeps the plain ACK path");
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x10, 0x2d]);
}

#[test]
fn radio_thread_empty_guest_enhack_fetch_keeps_the_synthesised_ack() {
    let mut r = armed_rx();
    r.set_frame_pending(0x0007, true);
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request.take(), Some(0x4081_2000));
    r.enhack_loaded(Vec::new()); // an unmapped guest buffer fetches nothing
    assert_eq!(ack_on_air(&mut r), vec![0x12, 0x20, 0x42], "the synthesised ACK stands");
}

#[test]
fn radio_thread_stop_cancels_a_pending_guest_enhack() {
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    assert_eq!(r.enhack_request.take(), Some(0x4081_2000));
    r.enhack_loaded(vec![0x12, 0x22, 0x42, 0xde]);
    r.write(0x00, CMD_STOP);
    assert_eq!((r.state, r.enhack_request), (RadioState::Idle, None));
    r.tick(TURNAROUND + air_cycles(100));
    assert!(!r.take_tx_started(), "no ACK after STOP, guest or synthesised");
    assert_eq!(r.ack_tx_count, 0);
}

/// Tick the bus in the machine's 64-cycle rounds until `done` holds (bounded).
fn bus_rounds_until(bus: &mut esp32c6::bus::SocBus, done: impl Fn(&esp32c6::bus::SocBus) -> bool) {
    use emu_core::Bus;
    for _ in 0..20_000 {
        if done(bus) { return; }
        bus.tick(64);
    }
    panic!("condition not reached within 20000 rounds");
}

#[test]
fn radio_thread_bus_fetches_the_guest_enhack_and_queues_it_with_its_channel() {
    use emu_core::Bus;
    const RADIO: u32 = 0x600a_3000;
    const SRAM: u32 = 0x4080_0000;
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28).unwrap();
    bus.write32(RADIO + 0x08, 0x0002).unwrap();
    bus.write32(RADIO + 0x0c, 0xabcd).unwrap();
    bus.write32(RADIO + 0xe0, SRAM + 0x1_0000).unwrap();
    bus.write32(RADIO + 0x48, 3 + 5 * (15 - 11)).unwrap(); // channel 15
    // the guest's generated enhanced ACK in SRAM: [length incl. FCS][MAC frame]
    let guest = vec![0x12, 0x22, 0x42, 0xcd, 0xab, 0x07, 0x00, 0x80, 0x3f];
    bus.write8(SRAM + 0x2000, (guest.len() + 2) as u8).unwrap();
    for (i, b) in guest.iter().enumerate() { bus.write8(SRAM + 0x2000 + 1 + i as u32, *b).unwrap(); }
    bus.write32(RADIO, CMD_RX_START).unwrap();
    let frame = v2_short(0x42, false, 0x0007);
    assert!(bus.radio154_receive(&frame, -60, 200));
    bus_rounds_until(&mut bus, |b| b.periph.radio.state == RadioState::TxAck);
    assert!(bus.radio154_take().is_empty(), "the ACK is not on the air yet");
    // the guest ISR: DMA_TX_ADDR at its buffer, then the notify write — the bus fetches now
    bus.write32(RADIO + 0xd0, SRAM + 0x2000).unwrap();
    bus.write32(RADIO + ENHACK_GENERATE_DONE_NOTIFY, 1).unwrap();
    assert_eq!(bus.periph.radio.enhack_request, None, "fetched at the notify write");
    assert!(bus.radio154_take().is_empty(), "still not on the air: it starts at the turnaround");
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_ACK_TX_DONE != 0);
    assert_eq!(bus.radio154_take(), vec![(15, guest)], "the guest frame on channel 15, once");
    assert_eq!(bus.periph.radio.ack_tx_count, 1);
}

#[test]
fn radio_thread_bus_receive_ch_refuses_another_channel() {
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.periph.radio.write(0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28);
    bus.periph.radio.write(0x08, 0x0002);
    bus.periph.radio.write(0x0c, 0xabcd);
    bus.periph.radio.write(0x00, CMD_RX_START);
    assert_eq!(bus.periph.radio.channel(), 11);
    let frame = v2_short(0x42, false, 0x0007);
    assert!(!bus.radio154_receive_ch(&frame, -60, 200, 15), "another channel: undelivered");
    assert_eq!((bus.periph.radio.rx_dropped, bus.periph.radio.events), (0, 0), "not taken, not dropped on air");
    assert!(bus.radio154_receive_ch(&frame, -60, 200, 11), "its own channel: taken");
    // channel 0 is any channel
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.periph.radio.write(0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28);
    bus.periph.radio.write(0x08, 0x0002);
    bus.periph.radio.write(0x0c, 0xabcd);
    bus.periph.radio.write(0x00, CMD_RX_START);
    assert!(bus.radio154_receive_ch(&frame, -60, 200, 0));
}

#[test]
fn radio_thread_v1_ar_frame_keeps_the_plain_ack() {
    // even with the source in the pending table, a version-1 frame gets the exact plain
    // ACK it has always got: 3 bytes, version 1, pending bit 0
    let mut r = armed_rx();
    r.set_frame_pending_ext(V1_SRC_EXT, true);
    assert!(r.receive(&V1_UNICAST_AR, -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x10, 0x2d]);
}

#[test]
fn radio_thread_enhanced_ack_needs_an_auto_ack_bit() {
    // neither auto_ack_tx nor auto_enhack: the frame is delivered without any ACK
    let mut r = configured();
    r.write(0x04, (CONF_AUTO_ACK_RX | 1 << 28) & !CONF_AUTO_ACK_TX & !CONF_AUTO_ENHACK);
    r.write(0x00, CMD_RX_START);
    assert!(r.receive(&v2_short(0x45, false, 0x0007), -60, 200, None));
    assert_eq!((r.state, r.ack_tx_count), (RadioState::Idle, 0));
    // auto_enhack alone (the driver's version-2 gate) is enough
    let mut r = configured();
    let c = r.read(0x04);
    r.write(0x04, (c & !CONF_AUTO_ACK_TX) | CONF_AUTO_ENHACK);
    r.write(0x00, CMD_RX_START);
    assert!(r.receive(&v2_short(0x45, false, 0x0007), -60, 200, None));
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x45]);
}

#[test]
fn radio_thread_filter_and_promiscuous_behaviour_is_unchanged_for_v2() {
    // addressed elsewhere: filtered exactly as a version-1 frame is, and not acknowledged
    let mut other_short = v2_short(0x46, false, 0x0007);
    other_short[5] = 0x03;
    let mut r = armed_rx();
    assert!(!r.receive(&other_short, -60, 200, None));
    assert_eq!((r.rx_filtered, r.ack_tx_count), (1, 0));
    // promiscuous: taken, and acknowledged like any other AR frame
    let mut r = configured();
    let c = r.read(0x04);
    r.write(0x04, c | CONF_PROMISCUOUS);
    r.write(0x00, CMD_RX_START);
    let mut other_pan = v2_short(0x46, false, 0x0007);
    other_pan[3] = 0x34;
    other_pan[4] = 0x12;
    assert!(r.receive(&other_pan, -60, 200, None));
    assert_eq!(r.rx_filtered, 0);
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x46]);
}

#[test]
fn radio_thread_an_enhanced_ack_is_accepted_as_our_ack() {
    // we transmit a version-2 AR frame; the peer's enhanced ACK (with its termination IE)
    // is the ACK we wait for, not a received frame
    let mut r = configured();
    let frame = v2_short(0x47, false, 0x0002);
    r.write(0xd0, 0x4081_6150);
    r.write(0x00, CMD_TX_START);
    assert_eq!(r.tx_request.take(), Some(0x4081_6150));
    r.tx_loaded(frame.clone());
    assert!(r.take_tx_started());
    r.tick(64); // the round the load sat in
    r.tick(air_cycles(PHY_OVERHEAD_BYTES + frame.len() as u64 + 2));
    assert_eq!(r.state, RadioState::RxAck);
    assert!(r.receive(&[0x02, 0x22, 0x47, 0x80, 0x3f], -70, 180, None));
    assert_eq!(r.events & EVENT_ACK_RX_DONE, EVENT_ACK_RX_DONE);
    assert_eq!(r.events & EVENT_RX_DONE, 0, "an ACK is not a received frame");
    assert_eq!(r.ack_rx_count, 1);
}

fn cca_radio(mode: u32, threshold: i8, level: i8) -> Ieee802154 {
    let mut r = configured();
    r.set_channel_dbm(11, level);
    r.write(0x54, (mode << 14) | (threshold as u8 as u32));
    r
}

#[test]
fn radio_thread_energy_cca_aborts_above_and_passes_below_the_threshold() {
    // ED only, level over the threshold: CCA_TX_START refuses with TX_ABORT/CCA_BUSY and
    // the ED_CFG.cca_busy bit (bit 24) reads set; nothing was requested from the bus
    let mut r = cca_radio(CCA_MODE_ED, -75, -60);
    assert!(r.cca_busy());
    assert_eq!(r.read(0x54) >> 24 & 1, 1);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!(r.events & EVENT_TX_ABORT, EVENT_TX_ABORT);
    assert_eq!(r.read(0x84) >> 4 & 0x1f, TX_ABORT_BY_CCA_BUSY);
    assert_eq!((r.tx_request, r.state), (None, RadioState::Idle));

    // ED only, level under the threshold: it transmits
    let mut r = cca_radio(CCA_MODE_ED, -75, -90);
    assert!(!r.cca_busy());
    assert_eq!(r.read(0x54) >> 24 & 1, 0);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.tx_request, r.state), (Some(0), RadioState::Tx));

    // exactly at the threshold does not exceed it
    let mut r = cca_radio(CCA_MODE_ED, -75, -75);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!(r.state, RadioState::Tx);
}

#[test]
fn radio_thread_cca_modes_combine_carrier_and_energy_as_configured() {
    // a frame is coming in (carrier) in every case below; only the energy differs
    let incoming = |r: &mut Ieee802154| {
        r.write(0x00, CMD_RX_START);
        assert!(r.receive(&v2_short(0x48, false, 0x0007), -60, 200, Some(0)));
        assert_eq!(r.state, RadioState::RxFrame);
    };
    // carrier-or-ED: carrier alone is busy, and the receive goes on
    let mut r = cca_radio(CCA_MODE_CARRIER_OR_ED, -75, -90);
    incoming(&mut r);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.read(0x84) >> 4 & 0x1f, r.tx_request, r.state), (TX_ABORT_BY_CCA_BUSY, None, RadioState::RxFrame));
    // carrier-and-ED: carrier alone is not busy; the transmit goes ahead (the in-flight
    // receive is abandoned, as a non-CCA TX_START abandons it)
    let mut r = cca_radio(CCA_MODE_CARRIER_AND_ED, -75, -90);
    incoming(&mut r);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.tx_request, r.state), (Some(0), RadioState::Tx));
    // carrier-and-ED with energy over the threshold too: busy
    let mut r = cca_radio(CCA_MODE_CARRIER_AND_ED, -75, -60);
    incoming(&mut r);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.read(0x84) >> 4 & 0x1f, r.tx_request, r.state), (TX_ABORT_BY_CCA_BUSY, None, RadioState::RxFrame));
    // ED-only ignores the carrier: a quiet-energy channel transmits through the frame
    let mut r = cca_radio(CCA_MODE_ED, -75, -90);
    incoming(&mut r);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!(r.state, RadioState::Tx);
}

#[test]
fn radio_thread_cca_default_is_carrier_only_as_before() {
    // ED_CFG untouched (reset carrier mode): loud synthetic energy alone never refuses a
    // CCA transmit, and a frame coming in still does
    let mut r = configured();
    r.set_channel_dbm(11, -40);
    r.write(0x00, CMD_RX_START);
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.tx_request, r.state), (Some(0), RadioState::Tx));
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x49, false, 0x0007), -60, 200, Some(0)));
    r.write(0x00, CMD_CCA_TX_START);
    assert_eq!((r.read(0x84) >> 4 & 0x1f, r.state), (TX_ABORT_BY_CCA_BUSY, RadioState::RxFrame));
}

#[test]
fn radio_thread_security_registers_round_trip() {
    // the block the IDF 5.5 driver programs for hardware TX security
    // (`ieee802154_transmit_security_config`): control with tx_security_en + offset,
    // the nonce address and the 16-byte key, all read back as written
    let mut r = Ieee802154::new();
    let ctrl = 1 | (0x55 << 8);
    r.write(SECURITY_CTRL, ctrl);
    r.write(SECURITY_ADDR0, 0x1122_3344);
    r.write(SECURITY_ADDR1, 0x5566_7788);
    for (i, key) in [0x99aa_bbccu32, 0xddee_ff00, 0x0123_4567, 0x89ab_cdef].iter().enumerate() {
        r.write(SECURITY_KEY0 + 4 * i as u32, *key);
    }
    assert_eq!(r.read(SECURITY_CTRL), ctrl);
    assert_eq!(r.read(SECURITY_ADDR0), 0x1122_3344);
    assert_eq!(r.read(SECURITY_ADDR1), 0x5566_7788);
    for (i, key) in [0x99aa_bbccu32, 0xddee_ff00, 0x0123_4567, 0x89ab_cdef].iter().enumerate() {
        assert_eq!(r.read(SECURITY_KEY0 + 4 * i as u32), *key, "key word {i}");
    }
    // the schedule state reads 0: nothing in IDF 5.5.4's driver or OT port reads it,
    // so its hardware transitions are not modelled (writes are ignored, as reads show)
    r.write(TX_SEC_SCHEDULE_STATE, 0xffff);
    assert_eq!(r.read(TX_SEC_SCHEDULE_STATE), 0);
    // and PENDING_CFG (0x6c), whose `pending` bit the driver writes for plain ACKs
    r.write(0x6c, 1);
    assert_eq!(r.read(0x6c), 1);
    r.write(0x6c, 0);
    assert_eq!(r.read(0x6c), 0);
}

// ---------------------------------------------------------- TX security at the bus fetch
//
// Known answers from Python `cryptography`'s AESCCM (independent implementation):
// key 00112233…eeff; nonce address 0807060504030201 (sender `ExtAddress` order)
// ++ frame counter big-endian ++ level; MHR as associated data. The registers
// below pack the driver byte array (on-air order 0102…08, LSB-first per word)
// from which the hardware nonce address is the reverse — see `program_security_mmio`.
// A version-1 level-6 (ENC-MIC-64)
// data frame, key-id mode 1, counter 0x01020304, payload "HelloThread!" — the same
// vectors as `radio.rs`'s device tests, here end-to-end through SRAM and MMIO.

fn from_hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

const SEC_PLAIN_HEX: &str = "69dc2dcdabaabbccddeeff001101020304050607080e0403020101";
const SEC_CIPHER_HEX: &str = "69dc2dcdabaabbccddeeff001101020304050607080e0403020101239d22515a79c2a108004de9231045b98cfac0c1";
const SEC_KEY_WORDS: [u32; 4] = [0x3322_1100, 0x7766_5544, 0xbbaa_9988, 0xffee_ddcc];

/// Program `SECURITY_ADDR0/1`, `SECURITY_KEY0..3` and `SECURITY_CTRL` (offset +
/// enable) over MMIO, as `ieee802154_transmit_security_config` does. The address
/// words are the LL packing of the on-air-order array 0102030405060708
/// (`set_security_addr` puts byte 0 in ADDR0's LSB), the order OT's ESP port
/// programs from the multipan registers; the nonce address the engine builds
/// from them is its reverse, 0807060504030201 (see `apply_tx_security`).
fn program_security_mmio(bus: &mut esp32c6::bus::SocBus, offset: u32) {
    use emu_core::Bus;
    const RADIO: u32 = 0x600a_3000;
    bus.write32(RADIO + SECURITY_ADDR0, 0x0403_0201).unwrap();
    bus.write32(RADIO + SECURITY_ADDR1, 0x0807_0605).unwrap();
    for (i, w) in SEC_KEY_WORDS.iter().enumerate() {
        bus.write32(RADIO + SECURITY_KEY0 + 4 * i as u32, *w).unwrap();
    }
    bus.write32(RADIO + SECURITY_CTRL, 1 | (offset << 8)).unwrap();
}

fn put_frame_sram(bus: &mut esp32c6::bus::SocBus, at: u32, mac: &[u8]) {
    use emu_core::Bus;
    bus.write8(at, (mac.len() + 2) as u8).unwrap();
    for (i, b) in mac.iter().enumerate() { bus.write8(at + 1 + i as u32, *b).unwrap(); }
}

#[test]
fn radio_thread_bus_tx_security_encrypts_the_frame_on_the_air_only() {
    use emu_core::Bus;
    const RADIO: u32 = 0x600a_3000;
    const SRAM: u32 = 0x4080_0000;
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x48, 3 + 5 * (15 - 11)).unwrap(); // channel 15
    let mut plain = from_hex(SEC_PLAIN_HEX);
    plain.extend_from_slice(b"HelloThread!");
    plain.resize(plain.len() + 8, 0);                     // reserved MIC-64 space
    put_frame_sram(&mut bus, SRAM + 0x2000, &plain);
    program_security_mmio(&mut bus, 27);
    bus.write32(RADIO + 0xd0, SRAM + 0x2000).unwrap();
    bus.write32(RADIO, CMD_TX_START).unwrap();            // the fetch encrypts now
    assert_eq!(bus.radio154_take(), vec![(15, from_hex(SEC_CIPHER_HEX))], "ciphertext + MIC on channel 15");
    // the guest's DMA buffer is untouched: silicon encrypts a copy on the way out
    for (i, b) in plain.iter().enumerate() {
        assert_eq!(bus.read8(SRAM + 0x2000 + 1 + i as u32).unwrap(), *b, "SRAM byte {i}");
    }
    // `ieee802154_sec_clear` at TX_DONE: the enable drops, the rest stays programmed
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_TX_DONE != 0);
    assert_eq!(bus.read32(RADIO + SECURITY_CTRL).unwrap(), 27 << 8);
}

#[test]
fn radio_thread_bus_rx_secured_frame_is_delivered_encrypted() {
    use emu_core::Bus;
    const RADIO: u32 = 0x600a_3000;
    const SRAM: u32 = 0x4080_0000;
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x04, CONF_PROMISCUOUS).unwrap();
    bus.write32(RADIO + 0xe0, SRAM + 0x1_0000).unwrap();
    bus.write32(RADIO, CMD_RX_START).unwrap();
    let secured = from_hex(SEC_CIPHER_HEX);
    assert!(bus.radio154_receive(&secured, -60, 200));
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_RX_DONE != 0);
    // [length incl. FCS][frame][RSSI][LQI] — ciphertext and MIC byte-for-byte: the
    // guest's software (OpenThread core) is what decrypts, not this MAC
    assert_eq!(bus.read8(SRAM + 0x1_0000).unwrap(), (secured.len() + 2) as u8);
    for (i, b) in secured.iter().enumerate() {
        assert_eq!(bus.read8(SRAM + 0x1_0000 + 1 + i as u32).unwrap(), *b, "RX buffer byte {i}");
    }
}

/// A guest-generated *secured* enhanced ACK (OpenThread's generator programs TX
/// security for it): fetched plaintext on the notify, encrypted on the way out in
/// `TX_ENH_ACK`. Counter 7, empty payload, MIC-64 (AESCCM known answer).
#[test]
fn radio_thread_bus_guest_secured_enhack_goes_out_encrypted() {
    use emu_core::Bus;
    const RADIO: u32 = 0x600a_3000;
    const SRAM: u32 = 0x4080_0000;
    let mut bus = esp32c6::bus::SocBus::new(4 << 20, [0; 6]);
    bus.write32(RADIO + 0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | CONF_AUTO_ENHACK | 1 << 28).unwrap();
    bus.write32(RADIO + 0x08, 0x0002).unwrap();
    bus.write32(RADIO + 0x0c, 0xabcd).unwrap();
    bus.write32(RADIO + 0xe0, SRAM + 0x1_0000).unwrap();
    bus.write32(RADIO + 0x48, 3 + 5 * (15 - 11)).unwrap();
    let mut enhack = from_hex("4a2e42aabbccddeeff00110e0700000002");
    enhack.resize(enhack.len() + 8, 0);
    put_frame_sram(&mut bus, SRAM + 0x2000, &enhack);
    bus.write32(RADIO, CMD_RX_START).unwrap();
    assert!(bus.radio154_receive(&v2_short(0x42, false, 0x0007), -60, 200));
    bus_rounds_until(&mut bus, |b| b.periph.radio.state == RadioState::TxAck);
    program_security_mmio(&mut bus, 17);
    bus.write32(RADIO + 0xd0, SRAM + 0x2000).unwrap();
    bus.write32(RADIO + ENHACK_GENERATE_DONE_NOTIFY, 1).unwrap();
    assert!(bus.radio154_take().is_empty(), "still not on the air: it starts at the turnaround");
    bus_rounds_until(&mut bus, |b| b.periph.radio.events & EVENT_ACK_TX_DONE != 0);
    assert_eq!(bus.radio154_take(), vec![(15, from_hex("4a2e42aabbccddeeff00110e070000000230a90c891d24ed56"))]);
    assert_eq!(bus.read32(RADIO + SECURITY_CTRL).unwrap() & 1, 0, "cleared at ACK_TX_DONE");
}

// ------------------------------------------- secured synthesised fallback ACK
//
// A secured version-2 request gets no *unsecured* synthesised ACK: the fallback goes
// out secured only when TX security is still programmed at the turnaround for a frame
// of the synthesised shape (level 5 / key-id mode 1 / nonzero key id copied from the
// request, `GenerateEnhAck` + `enh_ack_set_security_addr_and_key`), and otherwise
// nothing at all — IDF's generator-failure path. The counter is the model's tracked
// last observed secured-TX counter + 1 (OT's is guest SRAM); the seeded TX below
// (counter 0x01020304, the `SEC_PLAIN_HEX` frame) makes the synthesised counter
// 0x01020305, and both KATs are Python-`cryptography` AESCCM over the header as
// associated data with an empty payload (MIC-32 is all there is), key/nonce address
// as in the TX vectors above.

/// A version-2 secured AR data frame to short 0x0002 on PAN 0xabcd from short
/// 0x0007: auxiliary header (level, key-id mode, counter 0x11223344, key id),
/// optional header-termination IE, one payload byte and dummy MIC space.
fn v2_secured(seq: u8, level: u8, key_id_mode: u8, key_id: u8, ie: bool) -> Vec<u8> {
    let mut f = vec![0x69, 0xa8 | ((ie as u8) << 1), seq, 0xcd, 0xab, 0x02, 0x00, 0x07, 0x00];
    f.push(level | (key_id_mode << 3));
    f.extend_from_slice(&0x1122_3344u32.to_le_bytes());
    if key_id_mode == 1 { f.push(key_id); }
    if ie { f.extend_from_slice(&HEADER_TERMINATION_2); }
    f.push(0xaa);
    f.resize(f.len() + if level == 6 { 8 } else { 4 }, 0);
    f
}

/// Program the security block on the device directly, as
/// `ieee802154_transmit_security_config` does (words of `program_security_mmio`).
fn program_security_dev(r: &mut Ieee802154, offset: u32) {
    r.write(SECURITY_ADDR0, 0x0403_0201);
    r.write(SECURITY_ADDR1, 0x0807_0605);
    for (i, w) in SEC_KEY_WORDS.iter().enumerate() {
        r.write(SECURITY_KEY0 + 4 * i as u32, *w);
    }
    r.write(SECURITY_CTRL, 1 | (offset << 8));
}

/// Seed the tracked frame counter with one secured TX (counter 0x01020304): the
/// frame goes out encrypted, TX_DONE clears the enable, STOP ends the ACK wait.
fn seed_sec_counter(r: &mut Ieee802154) {
    program_security_dev(r, 27);
    let mut plain = from_hex(SEC_PLAIN_HEX);
    plain.extend_from_slice(b"HelloThread!");
    plain.resize(plain.len() + 8, 0);
    let len = plain.len() as u64;
    r.write(0xd0, 0x4081_6150);
    r.write(0x00, CMD_TX_START);
    r.tx_request.take();
    r.tx_loaded(plain);
    assert!(r.take_tx_started());
    r.tick(64);
    r.tick(air_cycles(PHY_OVERHEAD_BYTES + len + 2));
    assert_eq!(r.events & EVENT_TX_DONE, EVENT_TX_DONE);
    assert_eq!(r.read(SECURITY_CTRL) & 1, 0, "enable cleared at TX_DONE");
    r.write(0x00, CMD_STOP);
    assert_eq!(r.state, RadioState::Idle);
    r.write(0x00, CMD_RX_START);
}

#[test]
fn radio_thread_secured_v2_ar_gets_a_secured_synthesised_ack_when_programmed() {
    let mut r = armed_rx();
    seed_sec_counter(&mut r);
    assert!(r.receive(&v2_secured(0x42, 5, 1, 2, false), -60, 200, None));
    assert_eq!(r.state, RadioState::TxAck);
    // the guest's RX_DONE programming, inside the turnaround window: offset 9 is
    // this synthesised frame's payload offset (3 header + 6 auxiliary header)
    program_security_dev(&mut r, 9);
    assert_eq!(ack_on_air(&mut r), from_hex("0a20420d0503020102dfb73e0c"),
        "secured synth ACK: counter 0x01020305, key id 2 copied, MIC-32 verifies under the programmed key");
    assert_eq!(r.read(SECURITY_CTRL) & 1, 0, "enable cleared at ACK_TX_DONE");

    // pending bit + IE-present mirror into the secured form too (offset 11 with HT2)
    let mut r = armed_rx();
    seed_sec_counter(&mut r);
    r.set_frame_pending(0x0007, true);
    assert!(r.receive(&v2_secured(0x42, 5, 1, 2, true), -60, 200, None));
    program_security_dev(&mut r, 11);
    assert_eq!(ack_on_air(&mut r), from_hex("1a22420d0503020102803f2e7e2198"));
}

#[test]
fn radio_thread_unsecured_v2_ar_keeps_the_plain_synthesised_ack_even_when_programmed() {
    let mut r = armed_rx();
    assert!(r.receive(&v2_short(0x42, false, 0x0007), -60, 200, None));
    program_security_dev(&mut r, 9);   // programmed, but the request was not secured
    assert_eq!(ack_on_air(&mut r), vec![0x02, 0x20, 0x42], "plain synth ACK, unchanged");
}

#[test]
fn radio_thread_secured_v2_ar_without_programmed_security_gets_no_synthesised_ack() {
    // nothing programmed: no ACK on the air, no ACK_TX_DONE, the frame still handed up
    let mut r = armed_rx();
    assert!(r.receive(&v2_secured(0x42, 5, 1, 2, false), -60, 200, None));
    assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
    r.tick(TURNAROUND + air_cycles(100));
    assert!(!r.take_tx_started(), "withheld, not sent unsecured");
    assert_eq!((r.state, r.ack_tx_count), (RadioState::Idle, 0));
    assert_eq!(r.events & EVENT_ACK_TX_DONE, 0);

    // a request a real generator would refuse also withholds, even programmed:
    // level 6 (GenerateEnhAck requires ENC-MIC-32 for the ACK), key-id mode 0 and
    // key id 0 (enh_ack_set_security_addr_and_key requires mode 1, key id != 0)
    for (level, mode, key_id, offset) in [(6u8, 1u8, 2u8, 9u32), (5, 0, 0, 9), (5, 1, 0, 9), (5, 1, 2, 17)] {
        let mut r = armed_rx();
        seed_sec_counter(&mut r);
        assert!(r.receive(&v2_secured(0x42, level, mode, key_id, false), -60, 200, None));
        program_security_dev(&mut r, offset);   // the last case: offset disagrees with the synth frame
        r.tick(TURNAROUND + air_cycles(100));
        assert!(!r.take_tx_started(), "level {level} mode {mode} key id {key_id} offset {offset}: withheld");
        assert_eq!((r.state, r.ack_tx_count), (RadioState::Idle, 0));
        assert_eq!(r.read(SECURITY_CTRL) & 1, 0, "enable cleared with the teardown");
    }
}

#[test]
fn radio_thread_guest_enhack_still_wins_over_the_secured_synthesised_ack() {
    // secured guest ACK (the existing KAT frame, level 6 counter 7 at offset 17):
    // the guest frame goes out, not a synthesised one at counter last+1
    let mut r = armed_rx();
    seed_sec_counter(&mut r);
    assert!(r.receive(&v2_secured(0x42, 5, 1, 2, false), -60, 200, None));
    program_security_dev(&mut r, 17);
    let mut enhack = from_hex("4a2e42aabbccddeeff00110e0700000002");
    enhack.resize(enhack.len() + 8, 0);
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    r.enhack_request.take();
    r.enhack_loaded(enhack);
    assert_eq!(ack_on_air(&mut r), from_hex("4a2e42aabbccddeeff00110e070000000230a90c891d24ed56"));

    // and an *unsecured* guest ACK wins over withholding too: the guest's frame is
    // the ACK, secured or not, exactly as programmed (here: no security at all)
    let mut r = armed_rx();
    assert!(r.receive(&v2_secured(0x42, 5, 1, 2, false), -60, 200, None));
    let guest = vec![0x12, 0x22, 0x42, 0x80, 0x3f, 0xde];
    r.write(0xd0, 0x4081_2000);
    r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
    r.enhack_request.take();
    r.enhack_loaded(guest.clone());
    assert_eq!(ack_on_air(&mut r), guest);
}
