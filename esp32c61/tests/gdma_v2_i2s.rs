//! C61 GDMA v2 register sequence, as the IDF driver programs it
//! (`SOC_AHB_GDMA_VERSION 2`, IDF v5.5.4 soc/esp32c61/include/soc/soc_caps.h:151;
//! ahb_dma_ll.h writes the whole descriptor word to OUT_LINK_ADDR and only the
//! low control bits to OUT_LINK: STOP 0 / START 1 / RESTART 2, ahb_dma_reg.h
//! OUTLINK_*_CH0). Programmed purely over MMIO on the SocBus — the hermetic
//! i2s_tx/i2s_rx tests poke channel structs and cannot see a layout fault.
use emu_core::Bus as _;
use esp32c61::bus::{SocBus, SRAM_LOW};

const GDMA: u32 = 0x6008_0000;
const OUT_CONF0: u32 = GDMA + 0xd0;
const OUT_PERI_SEL: u32 = GDMA + 0x100;
const OUT_LINK: u32 = GDMA + 0xe0;
const OUT_LINK_ADDR: u32 = GDMA + 0x3b8;
const IN_PERI_SEL: u32 = GDMA + 0xa0;
const IN_LINK: u32 = GDMA + 0x80;
const IN_LINK_ADDR: u32 = GDMA + 0x3ac;

fn desc(b: &mut SocBus, at: u32, buf: u32, next: u32, eof: bool) {
    let dw0 = (1u32 << 31) | (u32::from(eof) << 30) | (16 << 12) | 16;
    b.write32(at, dw0).unwrap();
    b.write32(at + 4, buf).unwrap();
    b.write32(at + 8, next).unwrap();
}

#[test]
fn c61_gdma_v2_mmio_sequence_starts_out_channel_for_i2s() {
    let mut b = SocBus::new(1024, [0; 6]);
    let (d0, d1, buf0, buf1) = (SRAM_LOW + 0x100, SRAM_LOW + 0x140, SRAM_LOW + 0x200, SRAM_LOW + 0x300);
    desc(&mut b, d0, buf0, d1, false);
    desc(&mut b, d1, buf1, 0, true);
    for (buf, vals) in [(buf0, [1000i16, 2000, 3000, 4000]), (buf1, [5000, 6000, 7000, 8000])] {
        for (i, l) in vals.iter().enumerate() {
            b.write32(buf + 4 * i as u32, u32::from_le_bytes([l.to_le_bytes(), (-*l).to_le_bytes()].concat().try_into().unwrap())).unwrap();
        }
    }
    // IDF sequence: descriptor word to OUT_LINK_ADDR, trigger 3 (I2S0 TX,
    // gdma_channel.h:13) to OUT_PERI_SEL, AUTO_WRBACK to OUT_CONF0, then
    // OUT_LINK START (bit 1).
    b.write32(OUT_LINK_ADDR, d0).unwrap();
    b.write32(OUT_PERI_SEL, 3).unwrap();
    b.write32(OUT_CONF0, 1 << 2).unwrap();
    b.write32(OUT_LINK, 1 << 1).unwrap();
    let c = &b.periph.gdma.gdma.out[0];
    assert!(c.running, "v2 OUT_LINK START must run the channel");
    assert_eq!(c.peri_sel, 3, "OUT_PERI_SEL must latch the I2S trigger");
    assert_eq!(c.desc, d0, "OUT_LINK_ADDR must become the channel descriptor");

    // The bus TX step now gathers the chain: start I2S TX and capture frames.
    b.write32(0x6000_c02c, 15 << 14).unwrap(); // TX_CONF1 BITS_MOD
    b.write32(0x6000_c054, (1 << 16) | 3).unwrap(); // TX_TDM_CTRL: 2 slots
    b.write32(0x6000_c024, 1 << 2).unwrap(); // TX_CONF TX_START
    b.tick(20_000);
    assert_eq!(<SocBus as esp_soc::SocBus>::audio(&b).0, [1000, 2000, 3000, 4000, 5000],
        "MMIO-started channel must gather descriptors and stream frames");

    // RX side, same v2 sequence: IN_LINK_ADDR + IN_PERI_SEL=3 + IN_LINK START
    // (bit 2; bit 0 AUTO_RET as the LL's read-modify-write keeps it).
    b.write32(IN_LINK_ADDR, d0).unwrap();
    b.write32(IN_PERI_SEL, 3).unwrap();
    b.write32(IN_LINK, (1 << 2) | 1).unwrap();
    let c = &b.periph.gdma.gdma.inp[0];
    assert!(c.running, "v2 IN_LINK START must run the channel");
    assert_eq!(c.peri_sel, 3);
    assert_eq!(c.desc, d0);
}
