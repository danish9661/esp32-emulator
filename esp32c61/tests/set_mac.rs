//! `esp32sim_set_mac` (SocBus::set_mac) before boot: the factory MAC in BLK1 words 0x44/0x48 is
//! what firmware and the BLE/WiFi controllers read, so it must follow the host-set address; the
//! HW RNG, seeded from the MAC at construction, follows it too.
use esp_periph::Device as _;

#[test]
fn set_mac_rewrites_the_efuse_mac_words_and_reseeds_the_rng() {
    let mac = [0x3c, 0x84, 0x27, 0xb6, 0xa7, 0x1c];
    let mut m = esp32c61::machine([0xaa; 6], 4 << 20);
    let hi = m.bus.periph.efuse.read(0x48) & 0xffff_0000;
    esp_soc::SocBus::set_mac(&mut m.bus, mac);
    assert_eq!(m.bus.periph.efuse.read(0x44), u32::from_be_bytes([0x27, 0xb6, 0xa7, 0x1c]));
    assert_eq!(m.bus.periph.efuse.read(0x48), hi | (0x3c << 8) | 0x84);
    let mut fresh = esp32c61::periph::Peripherals::new(mac);
    assert_eq!(m.bus.periph.rng.read(0), fresh.rng.read(0), "RNG stream matches a node constructed with this MAC");
}
