//! The C5 modem BB channel switch stores the band and centre frequency of the channel it
//! selects, next to the index: a 5 GHz switch (the C5 advertises one, IDF v5.5.4
//! soc/esp32c5/include/soc/soc_caps.h:703 `SOC_WIFI_SUPPORT_5G`) reads back as the 5 GHz band
//! at 5000+5*ch MHz, a 2.4 GHz one as its band at 2407+5*ch MHz (standard 802.11 channel
//! numbering, `esp_soc::wifi::channel_freq_mhz`).
use esp32c5::wifi::ModemBb;
use esp_periph::Device;
use esp_soc::wifi::WifiBand;

/// The switch as the ROM's `freq_chan_en_sw` performs it: index into +0xC0 bits 13:7, pulse
/// bit 14 (see `wifi.rs` tests for the full handshake).
fn switch(bb: &mut ModemBb, index: u32) {
    // Clear bits 14:4 (start pulse and the index field) before writing the new index:
    // a start bit left set from the last switch is a held-high level, not a new pulse.
    let v = Device::read(bb, 0xc0) & 0xffff_800f | (index << 7) & 0x3ff0;
    Device::write(bb, 0xc0, v);
    Device::write(bb, 0xc0, v | 1 << 14);
}

#[test]
fn channel_switch_stores_band_and_frequency() {
    let mut bb = ModemBb::new();
    assert_eq!((bb.chan_band, bb.chan_freq_mhz), (WifiBand::Ghz24, 0), "no switch yet");

    switch(&mut bb, 6);
    assert_eq!(bb.chan_index, 6);
    assert_eq!((bb.chan_band, bb.chan_freq_mhz), (WifiBand::Ghz24, 2437), "2.4 GHz channel 6");

    switch(&mut bb, 36);
    assert_eq!(bb.chan_index, 36);
    assert_eq!((bb.chan_band, bb.chan_freq_mhz), (WifiBand::Ghz5, 5180), "5 GHz channel 36");

    // An index in neither band stores the default band and no frequency, never a panic:
    // the guest's value is clamped by the `try_from`/`unwrap_or` derivation, not trusted.
    switch(&mut bb, 15);
    assert_eq!(bb.chan_index, 15);
    assert_eq!((bb.chan_band, bb.chan_freq_mhz), (WifiBand::Ghz24, 0), "channel 15 is in neither band");
    assert_eq!(bb.chan_switches, 3);
}
