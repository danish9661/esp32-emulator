//! P4 RMT RX through the full register map (block 0x500a2 at 0x500A2000): GPIO4 routed
//! to RMT_SIG_PAD_IN0 (signal 246, IDF v5.5.4 soc/esp32p4/include/soc/gpio_sig_map.h:461)
//! is sampled by the bus hook into RX channel 4; idle-high, a 3-tick low pulse and a high
//! pulse that idles out at threshold 10 pack one symbol and raise RX_END on source 43.
//! Mirrors esp32c5/tests/rmt_rx.rs on the P4 signal number, its FUNC246_IN_SEL_CFG at
//! GPIO+0x530 (register/hw_ver1/soc/gpio_reg.h:9491; pin [5:0], IN_INV_SEL bit 6,
//! SIG_IN_SEL bit 7) and the 360 MHz CPU at 4 cycles per RMT tick (80 MHz base, div 1).
use emu_core::Bus;

#[test]
fn p4_rmt_rx_samples_gpio4_and_raises_rx_end() {
    const RMT: u32 = 0x500A_2000;
    const GPIO: u32 = 0x500E_0000;
    const IO_MUX: u32 = 0x500E_1000;
    let mut m = esp32p4::machine([0; 6], 4 * 1024 * 1024);
    let b = &mut m.bus;
    // GPIO4 IO_MUX input enable (FUN_IE bit 9) at pad offset 4+4*4, GPIO func_in_sel[246]
    // = SIG_IN_SEL (bit 7) | pin 4 (GPIO block 0x500E0000, FUNC246_IN_SEL_CFG at +0x530).
    b.write32(IO_MUX + 4 + 4 * 4, 1 << 9).unwrap();
    b.write32(GPIO + 0x530, (1 << 7) | 4).unwrap();
    // RX CH4: mem_size 1 at [27:24], idle_thres 10 at [22:8], div 1 at [7:0] (CONF0
    // +0x30, rmt_reg.h:592-615); MEM_OWNER=HW + RX_EN (CONF1 +0x34, :636-665).
    b.write32(RMT + 0x30, (1 << 24) | (10 << 8) | 1).unwrap();
    b.write32(RMT + 0x34, (1 << 3) | 1).unwrap();
    b.write32(RMT + 0x78, 1 << 16).unwrap(); // INT_ENA RX_END ch4 (bit 16, rmt_reg.h:1551)
    assert!(b.periph.rmt.rmt.rx_active());
    // 4 CPU cycles per RMT tick at div 1 (360 MHz CPU / 80 MHz model base).
    let feed = |b: &mut esp32p4::bus::SocBus, level: bool, ticks: u32| {
        b.periph.gpio.g.set_input(4, level);
        b.tick(ticks * 4);
    };
    feed(b, true, 2);
    feed(b, false, 3);
    feed(b, true, 2);
    assert_eq!(b.read32(RMT + 0x70).unwrap() & (1 << 16), 0, "no RX_END before the idle threshold");
    feed(b, true, 8);
    // RX symbols live at memory word 192 (RX_MEM_BASE): window offset 0x800 + 192*4.
    assert_eq!(b.read32(RMT + 0xb00).unwrap(), 3 | (10 << 16) | (1 << 31), "low 3, high 10 (idle timeout)");
    assert_eq!(b.read32(RMT + 0x70).unwrap() & (1 << 16), 1 << 16, "RX_END ch4 raw");
    let s = esp32p4::periph::src::RMT;
    assert_ne!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "RMT source asserts");
    b.write32(RMT + 0x7c, 1 << 16).unwrap(); // INT_CLR
    assert_eq!(b.periph.source_status()[s / 32] & (1 << (s % 32)), 0, "INT_CLR drops the source");
}
