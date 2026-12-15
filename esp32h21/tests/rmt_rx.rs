//! H21 RMT RX through the compact register map (block 0x07 at 0x60007000):
//! GPIO4 routed to RMT_SIG_IN0 (signal 71, gpio_sig_map.h:131) is sampled by
//! the bus hook into compact CH2; idle-high, a 3-tick low pulse and a high
//! pulse that idles out at threshold 10 pack one symbol and raise RX_END.
use emu_core::Bus;

#[test]
fn h21_rmt_rx_samples_gpio4_through_compact_map_and_raises_rx_end() {
    const RMT: u32 = 0x6000_7000;   // DR_REG_RMT_BASE (reg_base.h:14) on the H21
    let mut m = esp32h21::machine([0; 6], 4 * 1024 * 1024);
    let b = &mut m.bus;
    // GPIO4 IO_MUX input enable (bit9), GPIO func_in_sel[71] = FUN_IE | pin 4
    // (GPIO block 0x60091000, func_in_sel at +0x154+4*signal — shared Gpio map).
    b.write32(0x6009_0000 + 4 * 4, 1 << 9).unwrap();   // H21 pad4 at +0x10
    b.write32(0x6009_1000 + 0x2d4 + 4 * 71, (1 << 7) | 4).unwrap();   // H21 FUNC71_IN_SEL at GPIO+0x2d4+284
    // Compact CH2: mem_size 1, idle_thres 10, div 1 (CONF0), MEM_OWNER=HW + RX_EN (CONF1).
    b.write32(RMT + 0x18, (1 << 23) | (10 << 8) | 1).unwrap();
    b.write32(RMT + 0x1c, (1 << 3) | 1).unwrap();
    b.write32(RMT + 0x40, 1 << 2).unwrap(); // INT_ENA RX_END ch2 (compact bit 2)
    assert!(b.periph.rmt.rmt.rx_active());
    // 3 CPU cycles per APB tick at 96 MHz CPU / 32 MHz APB, div 1.
    let feed = |b: &mut esp32h21::bus::SocBus, level: bool, ticks: u32| {
        b.periph.gpio.set_input(4, level);
        b.tick(ticks * 3);
    };
    feed(b, true, 2);
    feed(b, false, 3);
    feed(b, true, 2);
    assert_eq!(b.read32(RMT + 0x38).unwrap() & (1 << 2), 0, "no RX_END before the idle threshold");
    feed(b, true, 8);
    assert_eq!(b.read32(RMT + 0x580).unwrap(), 3 | (10 << 16) | (1 << 31), "low 3, high 10 (idle timeout)");
    assert_eq!(b.read32(RMT + 0x38).unwrap() & (1 << 2), 1 << 2, "compact RX_END ch2");
    let s = esp32h21::periph::src::RMT;
    assert_ne!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "RMT source asserts");
    b.write32(RMT + 0x44, 1 << 2).unwrap(); // INT_CLR
    assert_eq!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "INT_CLR drops the source");
}
