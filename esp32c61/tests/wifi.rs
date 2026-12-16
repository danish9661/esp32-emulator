//! The C61 WiFi model as the closed library drives it: the handshakes it waits on, then frames
//! through the guest's descriptors on the bus — received into the RX ring, sent from a TX queue —
//! and the AES-through-GDMA path the WPA2 supplicant needs.
use esp32c61::wifi::{ModemBb, WifiMac, EVENT_RX, EVENT_TX_DONE};
use esp_periph::Device;
use esp_soc::wifi::{ApConfig, VirtualAp};
use riscv_rv32::bus::Bus;

const MAC: u32 = 0x600a_4000;
const STATION: [u8; 6] = [0xdc, 0x1e, 0xd5, 0x6e, 0x8c, 0xdc];
/// 1 ms of CPU time per tick, as many as it takes
fn run_ms(m: &mut esp32c61::Machine, ms: u32) { for _ in 0..ms { m.bus.tick(160_000); } }
fn machine_with_ap() -> esp32c61::Machine {
    let mut m = esp32c61::machine(STATION, 4 << 20);
    m.bus.periph.wifi_mac.link.attach(Some(VirtualAp::new(ApConfig::parse("").unwrap(), false)), None);
    m
}

/// The channel switch as the ROM's `freq_chan_en_sw` and the PHY library's
/// `ram_set_chan_freq_sw_start` perform it: index into +0xC0, pulse bit 14, poll +0xCC bit 8.
#[test]
fn channel_switch_is_done_at_the_start_pulse() {
    let mut bb = ModemBb::new();
    assert_eq!(Device::read(&mut bb, 0xcc) & (1 << 8), 0, "no switch was asked for yet");

    let index = 6u32;
    let v = Device::read(&mut bb, 0xc0) & 0xffff_c00f | (index << 7) & 0x3ff0;
    Device::write(&mut bb, 0xc0, v);
    assert_eq!(Device::read(&mut bb, 0xcc) & (1 << 8), 0, "the index alone starts nothing");
    Device::write(&mut bb, 0xc0, v | 1 << 14);
    assert_ne!(Device::read(&mut bb, 0xcc) & (1 << 8), 0, "done");
    Device::write(&mut bb, 0xc0, v);
    assert_ne!(Device::read(&mut bb, 0xcc) & (1 << 8), 0, "still done after the pulse ends");
    assert_eq!((bb.chan_index, bb.chan_switches), (6, 1));

    Device::write(&mut bb, 0xcc, 0xffff_feff);          // the done bit is the hardware's, not a latch of writes
    Device::write(&mut bb, 0xc0, v | 1 << 14);
    Device::write(&mut bb, 0xc0, v | 1 << 14);          // held high: one pulse, one switch
    assert_eq!(bb.chan_switches, 2);
    assert_eq!(Device::read(&mut bb, 0xc0), v | 1 << 14, "the rest of the block is plain register RAM");
}

/// `phy_freq_chan_en_sw`: frequency index into +0x1C bits 6:0, pulse bit 17 (the caller
/// clears it again), then `phy_set_chan_freq_sw_start` spins on +0x28 bit 8.
#[test]
fn freq_switch_is_done_at_the_start_pulse() {
    let mut bb = ModemBb::new();
    assert_eq!(Device::read(&mut bb, 0x28) & (1 << 8), 0, "no switch was asked for yet");

    Device::write(&mut bb, 0x1c, 0x10);
    assert_eq!(Device::read(&mut bb, 0x28) & (1 << 8), 0, "the index alone starts nothing");
    Device::write(&mut bb, 0x1c, 0x10 | 1 << 17);
    assert_ne!(Device::read(&mut bb, 0x28) & (1 << 8), 0, "done");
    Device::write(&mut bb, 0x1c, 0x10);
    assert_ne!(Device::read(&mut bb, 0x28) & (1 << 8), 0, "still done after the pulse ends");
    assert_eq!((bb.freq_index, bb.chan_switches), (0x10, 1));
    Device::write(&mut bb, 0x28, 0);
    Device::write(&mut bb, 0x1c, 0x20 | 1 << 17);
    assert_eq!(bb.freq_index, 0x20);
}

/// `hal_init`: set +0xDDC bit 1, wait for bit 0.
#[test]
fn mac_core_reports_ready_to_hal_init() {
    let mut mac = WifiMac::new();
    let v = Device::read(&mut mac, 0xddc) | 2;
    Device::write(&mut mac, 0xddc, v);
    assert_eq!(Device::read(&mut mac, 0xddc) & 3, 3, "the request bit is kept, ready reads set");
}

/// `phy_iq_est_enable_new` (C61 libphy, IDF v5.5.4): configure +0x450, set bit 0
/// (enable), delay, set bit 1 (start), then poll +0x47C bit 16 (done) — checked
/// first each iteration — and +0x8D0 bits 21:20 (nonzero). `phy_iq_est_disable`
/// clears bits 1:0 at +0x450. (The C6 `ram_iq_est_enable` pair at +0x474/+0x4A0
/// has no user in the C61 libphy.)
#[test]
fn iq_estimate_new_is_done_while_started() {
    let mut bb = ModemBb::new();
    assert_eq!(Device::read(&mut bb, 0x47c) & (1 << 16), 0, "no estimate was started yet");
    assert_eq!(Device::read(&mut bb, 0x8d0) >> 20 & 3, 0, "no estimate running yet");

    Device::write(&mut bb, 0x8d0, 0x1234);                // stored bits survive the status field

    let cfg = 0x0010_0001u32;                             // sample-count field <<2, plus enable bit 0
    Device::write(&mut bb, 0x450, cfg);
    assert_eq!(Device::read(&mut bb, 0x47c) & (1 << 16), 0, "enabled, not started");
    assert_eq!(Device::read(&mut bb, 0x8d0) >> 20 & 3, 0, "enabled, not started");

    Device::write(&mut bb, 0x450, cfg | 1 << 1);          // start
    assert_ne!(Device::read(&mut bb, 0x47c) & (1 << 16), 0, "done follows the start bit");
    assert_ne!(Device::read(&mut bb, 0x8d0) >> 20 & 3, 0, "running field is nonzero while started");
    assert_eq!(Device::read(&mut bb, 0x8d0) & 0xffcf_ffff, 0x1234, "the rest of +0x8D0 reads as written");

    Device::write(&mut bb, 0x450, cfg & !3);              // phy_iq_est_disable: clear bits 1:0
    assert_eq!(Device::read(&mut bb, 0x47c) & (1 << 16), 0, "the next estimate waits for its own start");
    assert_eq!(Device::read(&mut bb, 0x8d0) >> 20 & 3, 0, "running field drops with the start bit");

    Device::write(&mut bb, 0x47c, 1 << 16);
    assert_eq!(Device::read(&mut bb, 0x47c) & (1 << 16), 0, "software cannot set done");
}

/// A beacon from the access point lands in the ring the way the C61's `wDev_ProcessRxSucData`
/// reads it: 14-bit size and length fields, the 64-byte control header with the frame's length
/// at byte 56 (`get_sublen_offset` = 56 with no channel-estimate dump; not the C6's 92-byte
/// header), the frame and its FCS, the receive event, and the last-descriptor address split
/// over +0x08C and +0xC70.
#[test]
fn a_beacon_fills_the_next_rx_descriptor() {
    let mut m = machine_with_ap();
    let (d0, d1, b0, b1) = (0x4081_0000u32, 0x4081_000c, 0x4081_1000, 0x4081_2000);
    let armed = 1 << 31 | 1700 << 14 | 1700;                       // 0x81A906A4, as the library arms it
    for (d, b, next) in [(d0, b0, d1), (d1, b1, d0)] {
        m.bus.write32(d, armed).unwrap(); m.bus.write32(d + 4, b).unwrap(); m.bus.write32(d + 8, next).unwrap();
    }
    m.bus.write32(MAC + 0x084, d0).unwrap();                        // hal_mac_rx_set_base
    run_ms(&mut m, 99);
    assert_eq!(m.bus.read32(MAC + 0xc48).unwrap(), 0, "the first beacon is due at 100 ms");
    run_ms(&mut m, 2);

    let dw0 = m.bus.read32(d0).unwrap();
    let total = (dw0 >> 14) & 0x3fff;
    assert_eq!(dw0 & 0x3fff, 1700, "the size field is untouched");
    assert_eq!(dw0 >> 30, 3, "has_data, and the owner bit stays");
    let sig_len = m.bus.read32(b0 + 56).unwrap() & 0x3fff;
    assert_eq!(total, 64 + sig_len, "header + frame + FCS");
    assert_eq!(m.bus.read8(b0 + 60).unwrap(), 0, "receive state: good");
    assert_eq!(m.bus.read32(b0).unwrap() >> 28 & 3, 1, "a group frame matches filter 0 only");
    assert_eq!(m.bus.read16(b0 + 64).unwrap(), 0x0080, "frame control: a beacon");
    let frame: Vec<u8> = (0..sig_len - 4).map(|i| m.bus.read8(b0 + 64 + i).unwrap()).collect();
    assert!(frame.windows(8).any(|w| w == b"esp32sim"), "with the SSID in it");
    assert_eq!(m.bus.read32(b0 + 64 + sig_len - 4).unwrap(), esp_soc::wifi::fcs(&frame), "the FCS follows");

    assert_eq!(m.bus.read32(MAC + 0xc48).unwrap(), EVENT_RX);
    assert_eq!(Device::irq_sources(&m.bus.periph.wifi_mac), 1, "the MAC's interrupt source is up");
    let last = m.bus.read32(MAC + 0xc70).unwrap() & 0xfff0_0000 | m.bus.read32(MAC + 0x08c).unwrap() & 0xf_ffff;
    assert_eq!(last, d0, "hal_mac_rx_get_last_dscr");
    assert_eq!(m.bus.read32(MAC + 0x088).unwrap(), d1 & 0xf_ffff, "the hardware moved on to the next descriptor");
    m.bus.write32(MAC + 0xc4c, EVENT_RX).unwrap();
    assert_eq!(Device::irq_sources(&m.bus.periph.wifi_mac), 0, "cleared by hal_mac_interrupt_clr_event");

    // the library has not recycled d0: the ring is not overrun, the next beacon goes to d1
    run_ms(&mut m, 110);
    assert_eq!(m.bus.read32(d1).unwrap() >> 30, 3);
    run_ms(&mut m, 110);
    assert_eq!(m.bus.periph.wifi_mac.link.rx_frames(), 2, "both descriptors are full; nothing is overwritten");
    assert!(m.bus.periph.wifi_mac.link.rx_dropped() > 0);
}

/// The C61 guest library's own RX consumption, replayed from its disassembly
/// (IDF v5.5.4 `components/esp_wifi/lib/esp32c61/libpp.a`, `wdev.o`):
/// `wDev_ProcessRxSucData` calls `get_sublen_offset(buf, &sublen)` (+0x52), then reads the
/// signal word at `buf+offset` (length bits 13:0, receive state at +4) and the frame at
/// `buf+offset+8`. `get_sublen_offset` returns 56 unless a channel-estimate dump is present:
/// byte 43 negative (`lb`, +0x0) takes the dump path, and MAC+0x98 bit 11 (0x800, +0x54..0x62)
/// enables the bytes 37..39 dump-length path (+0x64..). The hardware header produced here has
/// no dump (those bytes are zero), so a guest-shaped read must land on offset 56, the length
/// at byte 56, the state at byte 60 and the frame at byte 64.
fn guest_rx_frame(m: &mut esp32c61::Machine, buf: u32) -> (usize, u32, u32, Vec<u8>) {
    let b43 = m.bus.read8(buf + 43).unwrap() as i8;
    assert!(b43 >= 0, "byte43={b43:#x}: guest takes the dump path; the hardware header must not set it");
    let mut off = 56usize;
    if m.bus.read32(MAC + 0x98).unwrap() & 0x800 != 0 {
        let (b37, b38, b39) = (m.bus.read8(buf + 37).unwrap(), m.bus.read8(buf + 38).unwrap(), m.bus.read8(buf + 39).unwrap());
        let dump = ((u32::from(b39 & 3)) << 8) | u32::from(b38);
        if b37 & 0xf0 != 0 {
            if b39 & 4 != 0 { off += ((dump + 3) & 2044) as usize; }
        } else if dump != 0 || b39 & 4 != 0 {
            off += ((dump + 3) & 2044) as usize;
        }
    }
    let sig = m.bus.read32(buf + off as u32).unwrap();
    let len = sig & 0x3fff;
    let state = m.bus.read8(buf + off as u32 + 4).unwrap();
    let frame = if len > 4 { (0..len - 4).map(|i| m.bus.read8(buf + off as u32 + 8 + i).unwrap()).collect() } else { Vec::new() };
    (off, len, u32::from(state), frame)
}

/// Guest-shaped beacon consumption (see `guest_rx_frame`): the frame the ROM library's
/// reader extracts from the ring is the access point's beacon, descriptor total included.
#[test]
fn guest_reader_extracts_the_beacon_at_its_sublen_offset() {
    let mut m = machine_with_ap();
    let (d0, d1, b0, b1) = (0x4081_0000u32, 0x4081_000c, 0x4081_1000, 0x4081_2000);
    let armed = 1 << 31 | 1700 << 14 | 1700;
    for (d, b, next) in [(d0, b0, d1), (d1, b1, d0)] {
        m.bus.write32(d, armed).unwrap(); m.bus.write32(d + 4, b).unwrap(); m.bus.write32(d + 8, next).unwrap();
    }
    m.bus.write32(MAC + 0x084, d0).unwrap();
    run_ms(&mut m, 101);

    let (off, sig_len, state, frame) = guest_rx_frame(&mut m, b0);
    assert!(sig_len > 4, "guest sig_len at byte {off} (buf+56 per get_sublen_offset) is {sig_len:#x}: the ROM reader sees an empty frame and discards it (SCAN n=0)");
    assert_eq!(state, 0, "receive state at byte {} reads good", off + 4);
    assert_eq!(frame.windows(2).next().unwrap(), &[0x80, 0x00], "frame control: a beacon");
    assert!(frame.windows(8).any(|w| w == b"esp32sim"), "with the SSID in it");
    assert_eq!(m.bus.read32(b0 + off as u32 + 8 + sig_len - 4).unwrap(), esp_soc::wifi::fcs(&frame), "the FCS follows where the guest looks for it");
    let dw0 = m.bus.read32(d0).unwrap();
    assert_eq!((dw0 >> 14) & 0x3fff, off as u32 + 8 + sig_len, "descriptor length covers header + frame + FCS as the guest walks it");
    assert_eq!(dw0 >> 30, 3, "has_data, and the owner bit stays");
}

/// Guest-shaped ESP-NOW consumption: a peer frame injected through the same entry the wasm
/// bridge uses (`receive_espnow_frame`, esp32sim_wasm `esp32sim_bridge_wifi_rx_*` /
/// `esp32sim_espnow_receive`) reaches the guest reader above intact.
#[test]
fn guest_reader_extracts_an_injected_espnow_frame() {
    let mut m = machine_with_ap();
    let (d0, d1, b0, b1) = (0x4081_0000u32, 0x4081_000c, 0x4081_1000, 0x4081_2000);
    let armed = 1 << 31 | 1700 << 14 | 1700;
    for (d, b, next) in [(d0, b0, d1), (d1, b1, d0)] {
        m.bus.write32(d, armed).unwrap(); m.bus.write32(d + 4, b).unwrap(); m.bus.write32(d + 8, next).unwrap();
    }
    m.bus.write32(MAC + 0x084, d0).unwrap();

    let mut frame = vec![0xd0, 0x00, 0x00, 0x00];
    frame.extend_from_slice(&[2, 3, 4, 5, 6, 8]);
    frame.extend_from_slice(&STATION);
    frame.extend_from_slice(&[2, 3, 4, 5, 6, 7]);
    frame.extend_from_slice(&[0x10, 0x00, 0x7f, 0x18, 0xfe, 0x34, 0x01]);
    frame.extend_from_slice(b"C61ESPNOW");
    esp_soc::SocBus::receive_espnow_frame(&mut m.bus, &frame).unwrap();
    run_ms(&mut m, 5);

    let (off, sig_len, state, got) = guest_rx_frame(&mut m, b0);
    assert!(sig_len > 4, "guest sig_len at byte {off} (buf+56 per get_sublen_offset) is {sig_len:#x}: the ROM reader sees an empty frame and discards it (ESPNOW_RX never fires)");
    assert_eq!(state, 0, "receive state at byte {} reads good", off + 4);
    assert_eq!(got, frame, "the injected ESP-NOW frame, whole, where the guest reads it");
}

/// A probe request leaves queue 0: the packet is an 8-byte header (the frame's length in its
/// first word) and the frame; the queue completes, and the access point answers.
#[test]
fn a_probe_request_leaves_its_tx_queue_and_is_answered() {
    let mut m = machine_with_ap();
    let mut frame = vec![0x40, 0x00, 0x00, 0x00];                  // probe request
    frame.extend_from_slice(&[0xff; 6]); frame.extend_from_slice(&STATION); frame.extend_from_slice(&[0xff; 6]);
    frame.extend_from_slice(&[0x10, 0x00, 0x00, 0x00]);            // sequence; wildcard SSID
    let (desc, pkt) = (0x4081_0000u32, 0x4081_0100u32);
    m.bus.write32(pkt, frame.len() as u32).unwrap(); m.bus.write32(pkt + 4, 0).unwrap();
    for (i, b) in frame.iter().enumerate() { m.bus.write8(pkt + 8 + i as u32, *b).unwrap(); }
    m.bus.write32(desc, 3 << 30 | (frame.len() as u32 + 8) << 14 | 0x58).unwrap();
    m.bus.write32(desc + 4, pkt).unwrap();

    m.bus.write32(MAC + 0xd6c, desc & 0xf_ffff | 3 << 30).unwrap(); // hal_mac_txq_enable(0)
    run_ms(&mut m, 1);
    assert_eq!(m.bus.read32(MAC + 0xc48).unwrap(), EVENT_TX_DONE);
    assert_eq!(m.bus.read32(MAC + 0xcb8).unwrap(), 1, "queue 0 completed");
    assert_eq!(m.bus.read32(MAC + 0xd6c).unwrap() >> 30, 0, "the start bits are the hardware's to clear");
    m.bus.write32(MAC + 0xcb4, 1).unwrap();
    assert_eq!(m.bus.read32(MAC + 0xcb8).unwrap(), 0);
    assert_eq!(m.bus.periph.wifi_mac.link.ap().unwrap().stats.1, 1, "one probe response");

    // +0xCB8 and +0xC8C are 16-byte steps below queue 0 too, but past queue 10: not queues
    m.bus.write32(MAC + 0xc8c, 0xc000_0000).unwrap();
    run_ms(&mut m, 1);
    assert_eq!(m.bus.periph.wifi_mac.link.tx_frames(), 1);
}

// (aes_runs_through_gdma removed: no AES on the C61 — see ../C61-DELTA.md.)

#[test]
fn txdc_and_calibration_status_follow_start_without_a_clock() {
    let mut bb = ModemBb::new();
    assert_eq!(bb.clock(), None);
    for (start, status, done) in [(0x418, 0x418, 1 << 22), (0x808, 0x80c, 7 << 14)] {
        for _ in 0..2 {
            bb.write(start, 0);
            assert_eq!(bb.read(status) & done, 0);
            bb.write(status, done);
            assert_eq!(bb.read(status) & done, 0, "software cannot set DONE");
            bb.write(start, 1);
            assert_eq!(bb.read(status) & done, done);
            if status != start { assert_eq!(bb.read(status) & !done, 0, "ideal zero comparator output"); }
        }
    }
}

#[test]
fn txdc_comparator_outputs_ignore_software_writes() {
    let mut bb = ModemBb::new();
    bb.write(0x418, u32::MAX);
    assert_eq!(bb.read(0x418), 0x007f_ffff);
    bb.write(0x80c, u32::MAX);
    assert_eq!(bb.read(0x80c), !(7 << 14), "the tone field is the hardware's; the rest of +0x80C reads as written");
}
