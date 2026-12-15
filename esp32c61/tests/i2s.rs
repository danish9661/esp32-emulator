//! C61 I2S: TX capture modelled via GDMA OUT trigger 3 (see tests/i2s_tx.rs);
//! `(&[], 44100)` unconditionally, FEATURES.md chips spec), while the RX stimulus
//! entry exists for port 0 only. Tick time into the bus: still no TX frames.
use emu_core::Bus;
use esp_soc::SocBus as _;

#[test]
fn i2s_tx_capture_is_empty_by_design_and_rx_entry_exists() {
    let mut m = esp32c61::machine([0; 6], 4 << 20);
    m.bus.tick(160_000);
    let (pcm, rate) = m.bus.audio();
    assert!(pcm.is_empty(), "C61 audio() returns no TX frames by design");
    assert_eq!(rate, 44100);
    assert_eq!(m.bus.audio_frames(), 0);
    assert!(m.bus.i2s_input(0).is_some(), "RX stimulus port 0 exists");
    assert!(m.bus.i2s_input(1).is_none(), "there is no port 1");
}
