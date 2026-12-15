//! P4 I2S RX feed: the host-stimulus ports the wasm bridge's
//! `esp32sim_bridge_i2s_feed` dispatches through `SocBus::i2s_input`
//! (ports 0-2 on this chip, I2S0/I2S1/I2S2 at 0x500C6000/7000/8000,
//! register/hw_ver3/soc/reg_base.h:87-89) deliver stereo PCM into the
//! guest's AHB-GDMA IN DMA at the guest's RX clock, mirroring the S3
//! bridge test in wasm/src/host_bridge.rs on the P4's v2 layout
//! (RX_CONF1 BITS_MOD 18:14, RX_TDM_CTRL two slots, RX_START bit 2 at
//! i2s_reg.h:166-172). The RX clock is HP_SYS_CLKRST PERI_CLK_CTRL11-13
//! (I2S0_RX_CLK_EN bit 24 and SRC_SEL in CTRL11, DIV_N/X/Y in CTRL12,
//! DIV_Z/YN1 in CTRL13, hp_sys_clkrst_reg.h:1477-1535): XTAL through
//! the S31 divider is 16 kHz at BCK_DIV_NUM 8 and 32-bit frames.
use emu_core::Bus as _;
use esp32p4::bus::SocBus;

#[test]
fn p4_i2s_rx_feed_delivers_pcm_to_i2s0_guest_dma() {
    let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
    const I2S0: u32 = 0x500c_6000;
    const CLKRST: u32 = 0x500e_6000;
    let (desc_at, buf) = (0x4ff4_0000, 0x4ff4_0100);
    // The bridge's ports: 0, 1 and 2 exist on the P4, 3 does not.
    let frames: [[i16; 2]; 4] = [[0x1234, -2345], [0x5678, 0x1111], [-30000, 30000], [-1, 1]];
    assert!(<SocBus as esp_soc::SocBus>::i2s_input(&mut b, 0).is_some(), "RX stimulus port 0 exists");
    assert!(<SocBus as esp_soc::SocBus>::i2s_input(&mut b, 1).is_some(), "RX stimulus port 1 exists");
    assert!(<SocBus as esp_soc::SocBus>::i2s_input(&mut b, 2).is_some(), "RX stimulus port 2 exists");
    assert!(<SocBus as esp_soc::SocBus>::i2s_input(&mut b, 3).is_none(), "there is no port 3");
    assert_eq!(<SocBus as esp_soc::SocBus>::i2s_input(&mut b, 0).unwrap().push(&frames), 4, "frames accepted");
    // Guest configures I2S0 RX standard 16-bit stereo at 16 kHz, EOF after four frames.
    b.write32(CLKRST + 0x44, 1 << 24).unwrap(); // CTRL11: I2S0_RX_CLK_EN, XTAL
    b.write32(CLKRST + 0x48, 9 | (3 << 8) | (4 << 17)).unwrap(); // CTRL12: DIV_N 9, DIV_X 3, DIV_Y 4
    b.write32(CLKRST + 0x4c, 15 | (1 << 9)).unwrap(); // CTRL13: DIV_Z 15, YN1
    b.write32(I2S0 + 0x28, (15 << 14) | (15 << 19)).unwrap(); // RX_CONF1: 16-bit, half frame 16
    b.write32(I2S0 + 0x50, (1 << 16) | 3).unwrap(); // RX_TDM_CTRL: two slots
    b.write32(I2S0 + 0x64, 16).unwrap(); // RX_EOF_NUM: four stereo frames
    b.write32(desc_at, (1 << 31) | (16 << 12) | 16).unwrap();
    b.write32(desc_at + 4, buf).unwrap();
    b.write32(desc_at + 8, 0).unwrap();
    // AHB-GDMA IN channel 0 bound to I2S0 (trigger 3).
    { let c = &mut b.periph.ahb_dma.gdma.inp[0]; c.peri_sel = 3; c.running = true; c.desc = desc_at; }
    b.write32(I2S0 + 0x20, (7 << 21) | (1 << 2)).unwrap(); // RX_CONF: BCK_DIV_NUM 8, RX_START
    for _ in 0..4 { b.tick(22_500); } // 360 MHz / 16 kHz: one frame each
    assert_eq!(b.read32(buf).unwrap(), 0xf6d7_1234, "frame 0 [0x1234, -2345]");
    assert_eq!(b.read32(buf + 4).unwrap(), 0x1111_5678, "frame 1 [0x5678, 0x1111]");
    assert_eq!(b.read32(buf + 8).unwrap(), 0x7530_8ad0, "frame 2 [-30000, 30000]");
    assert_eq!(b.read32(buf + 12).unwrap(), 0x0001_ffff, "frame 3 [-1, 1]");
    assert_ne!(b.periph.ahb_dma.gdma.inp[0].int_raw & (1 << 1), 0, "IN_SUC_EOF at RX_EOF_NUM bytes");
}
