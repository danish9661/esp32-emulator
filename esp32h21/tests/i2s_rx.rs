//! H21 I2S0 RX: host PCM fed through `SocBus::i2s_input` (the seam
//! `esp32sim_bridge_i2s_feed` pushes into) reaches guest memory through
//! GDMA IN trigger 3, programmed as the IDF driver programs it: the RX
//! clock lives in PCR (RX_CLKM_CONF at +0x78, RX_CLKM_DIV_CONF at +0x7c;
//! IDF v5.5.4 soc/esp32h21/register/soc/pcr_reg.h:864,897 — SEL 1 is
//! PLL_F96M per the commented caps soc/esp32h21/include/soc/soc_caps.h:271,
//! the H2 twin hal/esp32h2/include/hal/i2s_ll.h:247-256), RX_CONF carries
//! BCK_DIV_NUM [26:21] and RX_MONO bit 6 (i2s_reg.h:186,282), RX_CONF1
//! carries BITS_MOD [18:14] and HALF_SAMPLE_BITS [26:19] (:478,488), and
//! the AHB-GDMA (C6 layout) IN channel starts from IN_LINK_CH0 (+0x80,
//! START bit 22 with the low 20 descriptor-address bits).
//! 96 MHz / (15 * 25 * 32) = 8 kHz stereo.
use emu_core::Bus as _;
use esp_soc::SocBus as _;
use esp32h21::bus::{SocBus, SRAM_LOW};

#[test]
fn h21_host_pcm_reaches_guest_dma_rx_buffer() {
    const I2S: u32 = 0x6000_d000;
    const DMA: u32 = 0x6008_0000;
    const PCR: u32 = 0x6009_6000;
    let mut b = SocBus::new(1024, [0; 6]);
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
    for w in 0..4 { b.write32(buf + 4 * w, 0xdead_beef).unwrap(); }
    let frames: [[i16; 2]; 4] = [[0x1234, -2345], [0x5678, 0x1111], [-30000, 30000], [-1, 1]];
    assert_eq!(b.i2s_input(0).unwrap().push(&frames), 4, "host frames accepted");
    b.write32(PCR + 0x78, (14 << 12) | (1 << 20) | (1 << 22)).unwrap(); // RX_CLKM_CONF: DIV_NUM 14, SEL PLL96M, EN
    b.write32(PCR + 0x7c, 0).unwrap();                                  // RX_CLKM_DIV_CONF: integer divider only
    b.write32(I2S + 0x28, (15 << 14) | (15 << 19)).unwrap();            // RX_CONF1: 16-bit, half frame 16 bits
    b.write32(I2S + 0x50, (1 << 16) | 3).unwrap();                      // RX_TDM_CTRL: two slots
    b.write32(I2S + 0x64, 16).unwrap();                                 // RX_EOF_NUM: 4 frames
    b.write32(desc, (1 << 31) | (1 << 30) | (16 << 12) | 64).unwrap();
    b.write32(desc + 4, buf).unwrap();
    b.write32(desc + 8, 0).unwrap();
    b.write32(DMA + 0xa0, 3).unwrap();                                  // IN_PERI_SEL_CH0: I2S0 trigger 3
    b.write32(DMA + 0x80, (desc & 0xf_ffff) | (1 << 22)).unwrap();      // IN_LINK_CH0 START + low address bits
    b.write32(I2S + 0x20, (24 << 21) | (1 << 2)).unwrap();              // RX_CONF: BCK_DIV_NUM 24, RX_START
    b.tick(4 * 96_000_000 / 8000);
    assert_eq!(b.read32(DMA).unwrap() & 3, 3, "GDMA-IN DONE + SUC_EOF");
    assert_eq!(b.read32(buf).unwrap(), 0xf6d7_1234, "frame 0 [0x1234, -2345]");
    assert_eq!(b.read32(buf + 4).unwrap(), 0x1111_5678, "frame 1 [0x5678, 0x1111]");
    assert_eq!(b.read32(buf + 8).unwrap(), 0x7530_8ad0, "frame 2 [-30000, 30000]");
    assert_eq!(b.read32(buf + 12).unwrap(), 0x0001_ffff, "frame 3 [-1, 1]");
}
