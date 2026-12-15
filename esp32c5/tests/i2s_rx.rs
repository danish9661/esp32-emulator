//! C5 I2S0 RX: host PCM fed through `SocBus::i2s_input` (the seam
//! `esp32sim_bridge_i2s_feed` pushes into) reaches guest memory through
//! GDMA IN trigger 3, programmed as the IDF driver programs it: the RX
//! clock lives in PCR (RX_CLKM_CONF at +0x80, RX_CLKM_DIV_CONF at +0x84;
//! IDF v5.5.4 soc/esp32c5/register/soc/pcr_reg.h:911,950 — SEL 2 is
//! PLL_F160M, hal/esp32c5/include/hal/i2s_ll.h:273-292), RX_CONF carries
//! BCK_DIV_NUM [26:21] and RX_MONO bit 6 (i2s_reg.h:186,290), RX_CONF1
//! carries BITS_MOD [18:14] and HALF_SAMPLE_BITS [26:19] (:486,496), and
//! the AHB-GDMA v2 IN channel takes its descriptor address from
//! IN_LINK_ADDR_CH0 (+0x3ac) with INLINK_START bit 2 (+0x80;
//! ahb_dma_reg.h:1616,3637). 160 MHz / (25 * 25 * 32) = 8 kHz stereo.
use emu_core::Bus as _;
use esp_soc::SocBus as _;
use esp32c5::bus::{SocBus, SRAM_LOW};

#[test]
fn c5_host_pcm_reaches_guest_dma_rx_buffer() {
    const I2S: u32 = 0x6000_c000;
    const DMA: u32 = 0x6008_0000;
    const PCR: u32 = 0x6009_6000;
    let mut b = SocBus::new(1024, [0; 6]);
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
    for w in 0..4 { b.write32(buf + 4 * w, 0xdead_beef).unwrap(); }
    let frames: [[i16; 2]; 4] = [[0x1234, -2345], [0x5678, 0x1111], [-30000, 30000], [-1, 1]];
    assert_eq!(b.i2s_input(0).unwrap().push(&frames), 4, "host frames accepted");
    b.write32(PCR + 0x80, (24 << 12) | (2 << 20) | (1 << 22)).unwrap(); // RX_CLKM_CONF: DIV_NUM 24, SEL PLL160M, EN
    b.write32(PCR + 0x84, 0).unwrap();                                  // RX_CLKM_DIV_CONF: integer divider only
    b.write32(I2S + 0x28, (15 << 14) | (15 << 19)).unwrap();            // RX_CONF1: 16-bit, half frame 16 bits
    b.write32(I2S + 0x50, (1 << 16) | 3).unwrap();                      // RX_TDM_CTRL: two slots
    b.write32(I2S + 0x64, 16).unwrap();                                 // RX_EOF_NUM: 4 frames
    b.write32(desc, (1 << 31) | (1 << 30) | (16 << 12) | 64).unwrap();
    b.write32(desc + 4, buf).unwrap();
    b.write32(desc + 8, 0).unwrap();
    b.write32(DMA + 0xa0, 3).unwrap();                                  // IN_PERI_SEL_CH0: I2S0 trigger 3
    b.write32(DMA + 0x3ac, desc).unwrap();                              // IN_LINK_ADDR_CH0 (v2 whole word)
    b.write32(DMA + 0x80, 1 << 2).unwrap();                             // IN_LINK_CH0 START (v2 bit 2)
    b.write32(I2S + 0x20, (24 << 21) | (1 << 2)).unwrap();              // RX_CONF: BCK_DIV_NUM 24, RX_START
    b.tick(4 * 240_000_000 / 8000);
    assert_eq!(b.read32(DMA).unwrap() & 3, 3, "GDMA-IN DONE + SUC_EOF");
    assert_eq!(b.read32(buf).unwrap(), 0xf6d7_1234, "frame 0 [0x1234, -2345]");
    assert_eq!(b.read32(buf + 4).unwrap(), 0x1111_5678, "frame 1 [0x5678, 0x1111]");
    assert_eq!(b.read32(buf + 8).unwrap(), 0x7530_8ad0, "frame 2 [-30000, 30000]");
    assert_eq!(b.read32(buf + 12).unwrap(), 0x0001_ffff, "frame 3 [-1, 1]");
}
