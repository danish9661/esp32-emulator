//! P4 I2S0 TX capture through the AHB-GDMA OUT trigger 3
//! (SOC_GDMA_TRIG_PERIPH_I2S0, IDF v5.5.4 soc/esp32p4/include/soc/
//! gdma_channel.h:13): the bus TX step walks the OUT descriptor chain at
//! the sample rate, captures the left channel into the audio sink, and
//! `SocBus::audio`/`audio_frames` hand it to the host (mirroring
//! esp32c5/tests/i2s_tx.rs on the P4's I2S0 at 0x500C6000,
//! register/hw_ver3/soc/reg_base.h:87-89, with the v2 field layout:
//! TX_CONF1 BITS_MOD 18:14 and TX_TDM_CTRL two slots, TX_START in
//! TX_CONF, i2s_reg.h:310-316). STATE.TX_IDLE (i2s_reg.h:1173-1185)
//! resets to 1 (idle) and reads 0 once TX_START runs. The frame rate
//! comes from HP_SYS_CLKRST PERI_CLK_CTRL13/14 (I2S0_TX_CLK_EN bit 10,
//! DIV_N/X in CTRL13, DIV_Y/Z/YN1 in CTRL14, hp_sys_clkrst_reg.h:
//! 1536-1589): XTAL through the S31 test's divider is 16 kHz.
use emu_core::Bus as _;
use esp32p4::bus::SocBus;

fn desc(b: &mut SocBus, at: u32, buf: u32, next: u32, eof: bool) {
    let dw0 = (1u32 << 31) | (u32::from(eof) << 30) | (16 << 12) | 16;
    b.write32(at, dw0).unwrap();
    b.write32(at + 4, buf).unwrap();
    b.write32(at + 8, next).unwrap();
}
fn frames(b: &mut SocBus, at: u32, left: [i16; 4]) {
    for (i, l) in left.iter().enumerate() {
        b.write32(at + 4 * i as u32, u32::from_le_bytes([l.to_le_bytes(), (-*l).to_le_bytes()].concat().try_into().unwrap())).unwrap();
    }
}

#[test]
fn p4_i2s0_tx_gdma_out_captures_left_channel_to_audio() {
    let mut b = SocBus::new(0x1000, [0; 6], (3, 1));
    const I2S0: u32 = 0x500c_6000;
    const CLKRST: u32 = 0x500e_6000;
    let (d0, d1, buf0, buf1) = (0x4ff4_0000, 0x4ff4_0010, 0x4ff4_0100, 0x4ff4_0200);
    desc(&mut b, d0, buf0, d1, false);
    desc(&mut b, d1, buf1, 0, true);
    frames(&mut b, buf0, [1000, 2000, 3000, 4000]);
    frames(&mut b, buf1, [5000, 6000, 7000, 8000]);
    // AHB-GDMA OUT channel 0 bound to I2S0 (trigger 3), AUTO_WRBACK on.
    { let c = &mut b.periph.ahb_dma.gdma.out[0]; c.peri_sel = 3; c.running = true; c.desc = d0; c.conf0 = 1 << 2; }
    assert_eq!(b.read32(I2S0 + 0x6c).unwrap() & 1, 1, "STATE.TX_IDLE resets to idle");
    // I2S0: 16-bit samples, two TDM slots, XTAL clock at 16 kHz, then TX_START.
    b.write32(I2S0 + 0x2c, (15 << 14) | (15 << 19)).unwrap(); // TX_CONF1
    b.write32(I2S0 + 0x54, (1 << 16) | 3).unwrap(); // TX_TDM_CTRL: 2 slots
    b.write32(CLKRST + 0x4c, (1 << 10) | (9 << 13) | (3 << 21)).unwrap(); // CTRL13: I2S0 TX EN, DIV_N 9, DIV_X 3
    b.write32(CLKRST + 0x50, 4 | (15 << 9) | (1 << 18)).unwrap(); // CTRL14: DIV_Y 4, DIV_Z 15, YN1
    b.write32(I2S0 + 0x24, (7 << 21) | (1 << 2)).unwrap(); // TX_CONF: BCK_DIV_NUM 8, TX_START
    assert_eq!(b.read32(I2S0 + 0x6c).unwrap() & 1, 0, "TX_IDLE low once TX_START runs");

    b.tick(22_500); // one frame at 16 kHz / 360 MHz
    let (pcm, rate) = <SocBus as esp_soc::SocBus>::audio(&b);
    assert_eq!(rate, 16000, "I2S0 TX clock from HP_SYS_CLKRST CTRL13/14");
    assert_eq!(pcm, [1000], "left channel of the frame the DMA walked");
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 1);

    b.tick(22_500 * 7); // the remaining seven frames of the chain
    let (pcm, _) = <SocBus as esp_soc::SocBus>::audio(&b);
    assert_eq!(pcm, [1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000]);
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 8);
    b.tick(22_500); // the next service opportunity closes the spent descriptor
    let c = &b.periph.ahb_dma.gdma.out[0];
    assert!(!c.running && c.desc == 0, "null link stops the channel");
    assert_ne!(c.int_raw & (1 << 1), 0, "OUT_EOF on the suc_eof descriptor");
    assert_ne!(c.int_raw & (1 << 3), 0, "OUT_TOTAL_EOF at the null link");
    assert_eq!(b.read32(d1).unwrap() & (1 << 31), 0, "AUTO_WRBACK returned descriptor 1");
}
