//! H4 RMT RX through the compact register map (block 0x06 at 0x6001_e000):
//! GPIO4 routed to RMT_SIG_IN0 (signal 64, IDF v5.5.4
//! soc/esp32h4/include/soc/gpio_sig_map.h:116) is sampled by the bus hook
//! into compact CH2; idle-high, a 3-tick low pulse and a high pulse that
//! idles out at threshold 10 pack one symbol and raise RX_END. Mirrors
//! esp32c6/tests/rmt_rx.rs on the H4 signal number, its bit-8 input-select
//! (gpio_reg.h:2818, ChipPins::C5.input_select 0x100), its IO_MUX pad-0 at
//! +0x0 (io_mux_reg.h:155) and the 240 MHz CPU (3 cycles per APB tick).
use emu_core::Bus;

#[test]
fn h4_rmt_rx_samples_gpio4_through_compact_map_and_raises_rx_end() {
    const RMT: u32 = 0x6001_e000;
    let mut m = esp32h4::machine([0; 6], 4 * 1024 * 1024);
    let b = &mut m.bus;
    // GPIO4 IO_MUX input enable (bit9) at pad offset 4*4 (mux_base 0 on the H4),
    // GPIO func_in_sel[64] = SIG_IN_SEL (bit 8) | pin 4 (GPIO block 0x6009_3000,
    // FUNC0_IN_SEL_CFG at +0x2d4 on the H4 — gpio_reg.h:2787; the C6's is +0x154).
    b.write32(0x6009_2000 + 4 * 4, 1 << 9).unwrap();
    b.write32(0x6009_3000 + 0x2d4 + 4 * 64, (1 << 8) | 4).unwrap();
    // Compact CH2: mem_size 1, idle_thres 10, div 1 (CONF0), MEM_OWNER=HW + RX_EN (CONF1).
    b.write32(RMT + 0x18, (1 << 23) | (10 << 8) | 1).unwrap();
    b.write32(RMT + 0x1c, (1 << 3) | 1).unwrap();
    b.write32(RMT + 0x40, 1 << 2).unwrap(); // INT_ENA RX_END ch2 (compact bit 2)
    assert!(b.periph.rmt.rmt.rx_active());
    // 3 CPU cycles per APB tick at 240 MHz / div 1 (APB 80 MHz; model parity).
    let feed = |b: &mut esp32h4::bus::SocBus, level: bool, ticks: u32| {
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
    let s = esp32h4::periph::src::RMT;
    assert_ne!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "RMT source asserts");
    b.write32(RMT + 0x44, 1 << 2).unwrap(); // INT_CLR
    assert_eq!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "INT_CLR drops the source");
}
