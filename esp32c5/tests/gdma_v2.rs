//! ESP32-C5 GDMA is AHB-GDMA version 2 (`SOC_AHB_GDMA_VERSION 2`, IDF v5.5.4
//! soc/esp32c5/include/soc/soc_caps.h:193): LINK carries only control bits (IN START bit 2,
//! OUT START bit 1; ahb_dma_reg.h:1637-1645,1974-1982) and the descriptor address is a whole
//! word in LINK_ADDR (+0x3ac/+0x3b8; :3637-3697), programmed by
//! `ahb_dma_ll_rx_set_desc_addr`/`ahb_dma_ll_tx_set_desc_addr` (hal/esp32c5 ahb_dma_ll.h:287,556).
//! The C6 offsets around them are unchanged.
use esp32c5::periph::Peripherals;

const GDMA: u32 = 0x6008_0000;

#[test]
fn c5_gdma_v2_link_addr_starts_channels_at_the_whole_word() {
    let mut p = Peripherals::new([0; 6]);
    // IN channel 0: LINK_ADDR then START.
    p.write32(GDMA + 0x3ac, 0x4081_2340);
    assert_eq!(p.read32(GDMA + 0x3ac), 0x4081_2340, "IN_LINK_ADDR_CH0 readback");
    assert_eq!(p.read32(GDMA + 0x80), (1 << 4) | 1, "IN_LINK reset: PARK + AUTO_RET");
    p.write32(GDMA + 0x80, (1 << 2) | 1); // START, AUTO_RET kept (the LL writes the bitfield by RMW)
    assert!(p.gdma.gdma.inp[0].running);
    assert_eq!(p.gdma.gdma.inp[0].desc, 0x4081_2340);
    assert_eq!(p.read32(GDMA + 0x80), 1, "running: PARK clear, AUTO_RET kept");
    p.write32(GDMA + 0x80, 1 << 1); // STOP
    assert!(!p.gdma.gdma.inp[0].running);
    // OUT channel 2: RESTART bit 2 also starts, at its LINK_ADDR.
    p.write32(GDMA + 0x3c0, 0x4080_4000);
    p.write32(GDMA + 0x70 + 2 * 0xc0 + 0x70, 1 << 2);
    assert_eq!((p.gdma.gdma.out[2].running, p.gdma.gdma.out[2].desc), (true, 0x4080_4000));
}

#[test]
fn c5_gdma_v2_differing_fields_store_and_read_at_v2_positions() {
    let mut p = Peripherals::new([0; 6]);
    // DATA_BURST_MODE_SEL: IN_CONF0 [7:6], OUT_CONF0 [9:8] (ahb_dma_reg.h:1501,1856).
    p.write32(GDMA + 0x70, 2 << 6);
    p.write32(GDMA + 0xd0, 3 << 8);
    assert_eq!((p.read32(GDMA + 0x70) >> 6) & 3, 2);
    assert_eq!((p.read32(GDMA + 0xd0) >> 8) & 3, 3);
    // FIFO CNT is [14:8] on C5 (was [7:2] on C6); the modelled count is 0 at either shift.
    assert_eq!((p.read32(GDMA + 0x78) >> 8) & 0x7f, 0, "INFIFO_CNT_CH0");
    assert_eq!((p.read32(GDMA + 0xd8) >> 8) & 0x7f, 0, "OUTFIFO_CNT_CH0");
    // New v2 registers: sourced reset defaults, then plain R/W storage.
    assert_eq!(p.read32(GDMA + 0x404), 0x7fff, "MODULE_CLK_EN reset (five =7 fields)");
    assert_eq!(p.read32(GDMA + 0x3c8), 0xffff_ffff, "INTR_MEM_END_ADDR reset");
    for (off, v) in [(0x2dc, 9u32), (0x2e0, 1), (0x354, 5), (0x3c4, 0x4080_0000), (0x3dc, 0x77), (0x400, 1)] {
        p.write32(GDMA + off, v);
        assert_eq!(p.read32(GDMA + off), v, "+{off:#x}");
    }
    // The v2 AHBINF_RESP_ERR interrupt bits (IN bit 7, OUT bit 6) store in INT_ENA; with no
    // bus fault driven here INT_ST stays 0 (the OUT fault path asserts bit 6 — see
    // gdma_leftovers.rs).
    p.write32(GDMA + 0x08, 1 << 7); // IN_INT_ENA_CH0
    p.write32(GDMA + 0x38, 1 << 6); // OUT_INT_ENA_CH0
    assert_eq!(p.read32(GDMA + 0x08) & 0x80, 0x80);
    assert_eq!(p.read32(GDMA + 0x38) & 0x40, 0x40);
    assert_eq!(p.read32(GDMA + 0x04) & 0x80, 0, "IN_INT_ST_CH0: resp-err never asserted");
    assert_eq!(p.read32(GDMA + 0x34) & 0x40, 0, "OUT_INT_ST_CH0: resp-err never asserted");
}
