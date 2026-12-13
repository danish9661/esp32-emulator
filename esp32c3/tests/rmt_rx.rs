//! C3 RMT RX through the compact register map (block 0x16 at 0x60016000):
//! GPIO4 routed to RMT_SIG_IN0 (signal 51, gpio_sig_map.h:83) is sampled by
//! the bus hook into compact CH2; idle-high, a 3-tick low pulse and a high
//! pulse that idles out at threshold 10 pack one symbol and raise RX_END.
use emu_core::Bus;

#[test]
fn c3_rmt_rx_samples_gpio4_through_compact_map_and_raises_rx_end() {
    const RMT: u32 = 0x6001_6000;
    let mut m = esp32c3::machine([0; 6], 4 * 1024 * 1024);
    let b = &mut m.bus;
    // GPIO4 IO_MUX input enable (bit9), GPIO func_in_sel[51] = SIG_IN_SEL | pin 4
    // (C3 input_select is bit6 — esp_soc pins.rs C3 entry; GPIO block 0x60004000,
    // func_in_sel at +0x154+4*signal — shared Gpio map).
    b.write32(0x6000_9004 + 4 * 4, 1 << 9).unwrap();
    b.write32(0x6000_4000 + 0x154 + 4 * 51, (1 << 6) | 4).unwrap();
    // Compact CH2: mem_size 1, idle_thres 10, div 1 (CONF0), MEM_OWNER=HW + RX_EN (CONF1).
    b.write32(RMT + 0x18, (1 << 23) | (10 << 8) | 1).unwrap();
    b.write32(RMT + 0x1c, (1 << 3) | 1).unwrap();
    b.write32(RMT + 0x40, 1 << 2).unwrap(); // INT_ENA RX_END ch2 (compact bit 2)
    assert!(b.periph.rmt.rmt.rx_active());
    // 2 CPU cycles per APB tick at 160 MHz / div 1 (compact model test parity).
    let feed = |b: &mut esp32c3::bus::SocBus, level: bool, ticks: u32| {
        b.periph.gpio.set_input(4, level);
        b.tick(ticks * 2);
    };
    feed(b, true, 2);
    feed(b, false, 3);
    feed(b, true, 2);
    assert_eq!(b.read32(RMT + 0x38).unwrap() & (1 << 2), 0, "no RX_END before the idle threshold");
    feed(b, true, 8);
    assert_eq!(b.read32(RMT + 0x580).unwrap(), 3 | (10 << 16) | (1 << 31), "low 3, high 10 (idle timeout)");
    assert_eq!(b.read32(RMT + 0x38).unwrap() & (1 << 2), 1 << 2, "compact RX_END ch2");
    let s = esp32c3::periph::src::RMT;
    assert_ne!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "RMT source asserts");
    b.write32(RMT + 0x44, 1 << 2).unwrap(); // INT_CLR
    assert_eq!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "INT_CLR drops the source");
}
