use emu_core::Bus;
use esp_soc::board::{BoardModel, SpiPins};
use std::sync::{Arc, Mutex};
#[derive(Default)]
struct State {
    routes: Vec<SpiPins>,
}
struct Board(Arc<Mutex<State>>);
impl BoardModel for Board {
    fn name(&self) -> &'static str {
        "spi-route-test"
    }
    fn uses_spi_pins(&self) -> bool {
        true
    }
    fn spi_transfer_pins(&mut self, _: u8, pins: SpiPins, tx: &[u8], n: usize) -> Vec<u8> {
        assert_eq!(tx, [0x5a]);
        self.0.lock().unwrap().routes.push(pins);
        // Matrix routes in the tests use CLK=GPIO4/MOSI=GPIO5/CS=GPIO1/MISO=GPIO0;
        // the native section uses the H21 IO_MUX pins CLK=GPIO2/MOSI=GPIO3/MISO=GPIO4/
        // CS=GPIO12 (spi_pins.h:20-26). Accept either complete route.
        let matrix = pins.cs & (1 << 1) != 0 && pins.sclk & (1 << 4) != 0 && pins.mosi & (1 << 5) != 0 && pins.miso == Some(0);
        let native = pins.cs & (1 << 12) != 0 && pins.sclk & (1 << 2) != 0 && pins.mosi & (1 << 3) != 0 && pins.miso == Some(4);
        let selected = matrix || native;
        vec![if selected { 0xa5 } else { 0xff }; n]
    }
}
fn spi(bus: &mut esp32h21::bus::SocBus) -> u8 {
    for (off, value) in [
        (0x10, 1 << 27 | 1 << 28),
        (0x1c, 7),
        (0x98, 0x5a),
        (0, 1 << 24),
    ] {
        bus.write32(0x6008_1000 + off, value).unwrap();
    }
    bus.read32(0x6008_1098).unwrap() as u8
}

#[test]
fn spi_native_matrix_and_software_chip_select_routes() {
    let mut m = esp32h21::machine([0; 6], 4 * 1024 * 1024);
    let state = Arc::new(Mutex::new(State::default()));
    m.bus.board = Box::new(Board(state.clone()));
    let bus = &mut m.bus;
    for (pin, sig) in [(4, 63), (5, 65), (1, 68)] {
        bus.write32(0x6009_0000 + 4 * pin, 1 << 12 | 1 << 9)
            .unwrap();
        bus.write32(0x6009_1ad4 + 4 * pin, sig).unwrap();
    }
    bus.write32(0x6009_0000, 1 << 12 | 1 << 9).unwrap();
    bus.write32(0x6009_13d4, 0x80).unwrap();   // SIGn_IN_SEL | pin 0 (MISO matrix route)
    bus.write32(0x6008_1020, 0x3e).unwrap();
    assert_eq!(spi(bus), 0xa5);
    assert_eq!(
        state.lock().unwrap().routes.last().copied().unwrap(),
        SpiPins {
            sclk: 1 << 4,
            mosi: 1 << 5,
            miso: Some(0),
            cs: 1 << 1,
        }
    );
    bus.write32(0x6008_1020, 0x3e | 1 << 7).unwrap(); // active-high CS
    assert_eq!(spi(bus), 0xff);
    bus.write32(0x6008_1020, 0x3e).unwrap();
    bus.write32(0x6009_0014, 0).unwrap(); // MOSI mux no longer selects SPI (GPIO5 pad)
    assert_eq!(spi(bus), 0xff);
    bus.write32(0x6009_0014, 1 << 12 | 1 << 9).unwrap();
    bus.write32(0x6009_13d4, 0xc0).unwrap();   // IN_SEL | IN_INV_SEL, pin 0 // inverted MISO is unsupported
    assert_eq!(spi(bus), 0xff);
    bus.write32(0x6009_13d4, 0x80).unwrap();   // SIGn_IN_SEL | pin 0 (MISO matrix route)
    bus.write32(0x6008_1020, 0x3f).unwrap();
    assert_eq!(spi(bus), 0xff);
    // Software CS: low only, with GPIO output enabled. H21 software signal is 256.
    bus.write32(0x6009_1ad8, 256).unwrap();
    bus.write32(0x6009_1038, 1 << 1).unwrap();
    assert_eq!(spi(bus), 0xa5);
    bus.write32(0x6009_1008, 1 << 1).unwrap();
    assert_eq!(spi(bus), 0xff);
    // Native IO_MUX, no matrix routes. H21 native SPI2: CLK2/MOSI3/MISO4/CS12 func 2.
    for pin in [2, 3, 4, 12] {
        bus.write32(0x6009_0000 + 4 * pin, 2 << 12 | 1 << 9)
            .unwrap();
    }
    bus.write32(0x6009_13d4, 0).unwrap();
    bus.write32(0x6008_1020, 0x3e).unwrap();
    assert_eq!(spi(bus), 0xa5);
    assert_eq!(state.lock().unwrap().routes.last().unwrap().miso, Some(4));   // H21 native MISO is GPIO4 (H2: GPIO0)
}

#[test]
fn spi_additional_selects_mirrors_and_disabled_routes() {
    let mut m = esp32h21::machine([0; 6], 4 << 20);
    let state = Arc::new(Mutex::new(State::default()));
    m.bus.board = Box::new(Board(state.clone()));
    let b = &mut m.bus;
    for (cs, signal) in [68, 101, 102, 103, 104, 105].into_iter().enumerate() {
        let pin = 16 + cs as u32;
        b.write32(0x6009_0000 + 4 * pin, 1 << 12).unwrap();
        b.write32(0x6009_1ad4 + 4 * pin, signal).unwrap();
        b.write32(0x6008_1020, 0x3f & !(1 << cs)).unwrap();
        spi(b);
        assert_eq!(state.lock().unwrap().routes.last().unwrap().cs, 1 << pin);
        b.write32(0x6008_1020, (0x3f & !(1 << cs)) | (1 << (cs + 7)))
            .unwrap();
        spi(b);
        assert_eq!(state.lock().unwrap().routes.last().unwrap().cs, 0);
        b.write32(0x6009_0000 + 4 * pin, 2 << 12).unwrap();
        b.write32(0x6008_1020, 0x3f & !(1 << cs)).unwrap();
        spi(b);
        if cs == 0 {
            // Native CS0 is GPIO12 func2 on the H21 (spi_pins.h:26); pin 16 func2 is nothing.
            b.write32(0x6009_0030, 2 << 12).unwrap();   // GPIO12 pad at +0x30, native func2
            spi(b);
            assert_eq!(state.lock().unwrap().routes.last().unwrap().cs, 1 << 12);
            b.write32(0x6009_0030, 0).unwrap();
        } else {
            assert_eq!(state.lock().unwrap().routes.last().unwrap().cs, 0, "no native CS{cs} pin on the H21");
        }
        b.write32(0x6009_0000 + 4 * pin, 0).unwrap();
    }
    for pin in [6, 8] {
        b.write32(0x6009_0000 + 4 * pin, 1 << 12).unwrap();
        b.write32(0x6009_1ad4 + 4 * pin, 63).unwrap();
    }
    spi(b);
    assert_eq!(
        state.lock().unwrap().routes.last().unwrap().sclk,
        1 << 6 | 1 << 8
    );
    // H21 bits: INV=9, OE_INV=11, OE_SEL=10; sequence ends on OE_SEL (admitted once enabled below).
    for invalid in [63 | 1 << 9, 63 | 1 << 11, 63 | 1 << 10] {
        b.write32(0x6009_1af4, invalid).unwrap();   // FUNC8_OUT_SEL at GPIO+0xad4+32
        spi(b);
        assert_eq!(state.lock().unwrap().routes.last().unwrap().sclk, 1 << 6);
    }
    b.write32(0x6009_1038, 1 << 8).unwrap();   // ENABLE_W1TS +0x38
    spi(b);
    assert_eq!(
        state.lock().unwrap().routes.last().unwrap().sclk,
        1 << 6 | 1 << 8
    );
    for invalid in [0x80 | 31, 0x80 | 63, 0xc0 | 2] {
        b.write32(0x6009_13d4, invalid).unwrap();
        spi(b);
        assert_eq!(state.lock().unwrap().routes.last().unwrap().miso, None);
    }
}

#[test]
fn spi_legacy_callback_remains_compatible() {
    struct Legacy;
    impl BoardModel for Legacy {
        fn name(&self) -> &'static str {
            "legacy-spi"
        }
        fn spi_transfer(&mut self, host: u8, tx: &[u8], n: usize) -> Vec<u8> {
            assert_eq!((host, tx), (2, &[0x5a][..]));
            vec![0x33; n]
        }
    }
    let mut m = esp32h21::machine([0; 6], 4 << 20);
    m.bus.board = Box::new(Legacy);
    assert_eq!(spi(&mut m.bus), 0x33);
}

#[test]
fn gpio_matrix_reset_uses_h21_selector_width() {
    let mut m = esp32h21::machine([0; 6], 4 << 20);
    // H21 reset fill is the 256 software signal (9-bit OUT_SEL, gpio_reg.h:4173);
    // FUNCn_OUT_SEL at GPIO+0xad4, modelled for pins 0..26 (H21 has 26 pins, gpio_reg.h).
    for pin in 0..26 {
        let addr = 0x6009_1ad4 + pin * 4;
        assert_eq!(m.bus.read32(addr).unwrap(), 256);
        m.bus.write32(addr, 0x180).unwrap();
    }
    esp_soc::SocBus::reboot(&mut m.bus, [0; 6]);
    for pin in 0..26 {
        assert_eq!(m.bus.read32(0x6009_1ad4 + pin * 4).unwrap(), 256);
    }
}
