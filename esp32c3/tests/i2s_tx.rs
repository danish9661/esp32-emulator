//! C3 I2S0 TX capture through GDMA OUT trigger 3
//! (SOC_GDMA_TRIG_PERIPH_I2S0, IDF v5.5.4 soc/esp32c3/include/soc/
//! gdma_channel.h:13): the bus TX step walks the OUT descriptor chain at
//! the sample rate, captures the left channel into the I2s pcm sink, and
//! `SocBus::audio`/`audio_frames` hand it to the host (mirroring esp32c5).
//! 16-bit stereo (TX_CONF1 BITS_MOD at i2s_reg.h:422, TX_TDM_CTRL two slots
//! at :774, TX_START in TX_CONF at :343; I2S base 0x6002D000, reg_base.h:44),
//! default 44.1 kHz frame rate (no TX clock programmed).
use emu_core::Bus as _;
use esp32c3::bus::{SocBus, DRAM_LOW};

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
fn c3_i2s_tx_gdma_out_captures_left_channel_to_audio() {
    let mut b = SocBus::new(1024, [0; 6]);
    let (d0, d1, buf0, buf1) = (DRAM_LOW + 0x100, DRAM_LOW + 0x140, DRAM_LOW + 0x200, DRAM_LOW + 0x300);
    desc(&mut b, d0, buf0, d1, false);
    desc(&mut b, d1, buf1, 0, true);
    frames(&mut b, buf0, [1000, 2000, 3000, 4000]);
    frames(&mut b, buf1, [5000, 6000, 7000, 8000]);
    // GDMA OUT channel 0 bound to I2S0 (trigger 3), AUTO_WRBACK on.
    { let c = &mut b.periph.gdma.gdma.out[0]; c.peri_sel = 3; c.running = true; c.desc = d0; c.conf0 = 1 << 2; }
    // I2S: 16-bit samples, two TDM slots, then TX_START.
    b.write32(0x6002_d02c, 15 << 13).unwrap(); // TX_CONF1
    b.write32(0x6002_d054, (1 << 16) | 3).unwrap(); // TX_TDM_CTRL: 2 slots
    b.write32(0x6002_d024, 1 << 2).unwrap(); // TX_CONF TX_START
    assert!(b.periph.i2s0.tx_running());
    assert!(b.periph.i2s_tx && b.periph.work_pending, "the TX_CONF write refreshed the work flag");

    b.tick(20_000); // 5 frames at 44.1 kHz / 160 MHz
    let (pcm, rate) = <SocBus as esp_soc::SocBus>::audio(&b);
    assert_eq!(rate, 44100);
    assert_eq!(pcm, [1000, 2000, 3000, 4000, 5000], "left channel of the frames the DMA walked");
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 5);
    assert!(b.periph.gdma.gdma.out[0].running, "second descriptor still streaming");
    assert_ne!(b.periph.gdma.gdma.out[0].int_raw & 1, 0, "OUT_DONE for the completed descriptor");
    assert_eq!(b.read32(d0).unwrap() & (1 << 31), 0, "AUTO_WRBACK returned descriptor 0 to the CPU");
    assert_ne!(b.read32(d1).unwrap() & (1 << 31), 0, "descriptor 1 not yet written back");

    b.tick(15_000); // enough for the remaining 3 frames (4 due, 3 left in the chain)
    let (pcm, _) = <SocBus as esp_soc::SocBus>::audio(&b);
    assert_eq!(pcm, [1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000]);
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 8);
    let c = &b.periph.gdma.gdma.out[0];
    assert!(!c.running && c.desc == 0, "null link stops the channel");
    assert_ne!(c.int_raw & (1 << 1), 0, "OUT_EOF on the suc_eof descriptor");
    assert_ne!(c.int_raw & (1 << 3), 0, "OUT_TOTAL_EOF at the null link");
    assert_eq!(b.read32(d1).unwrap() & (1 << 31), 0, "AUTO_WRBACK returned descriptor 1");
}

#[test]
fn c3_i2s_tx_capture_survives_reboot() {
    let mut b = SocBus::new(1024, [0; 6]);
    let (d0, buf0) = (DRAM_LOW + 0x100, DRAM_LOW + 0x200);
    desc(&mut b, d0, buf0, 0, true);
    frames(&mut b, buf0, [1000, 2000, 3000, 4000]);
    { let c = &mut b.periph.gdma.gdma.out[0]; c.peri_sel = 3; c.running = true; c.desc = d0; }
    b.write32(0x6002_d02c, 15 << 13).unwrap();
    b.write32(0x6002_d054, (1 << 16) | 3).unwrap();
    b.write32(0x6002_d024, 1 << 2).unwrap();
    b.tick(8_000); // 2 frames at 44.1 kHz / 160 MHz
    assert_eq!(<SocBus as esp_soc::SocBus>::audio(&b).0, [1000, 2000]);
    <SocBus as esp_soc::SocBus>::reboot(&mut b, [0; 6]);
    assert_eq!(<SocBus as esp_soc::SocBus>::audio(&b).0, [1000, 2000], "host TX capture is carried across a chip reset");
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 2);
}

/// The same capture with the GDMA channel started the way guest firmware
/// starts it — MMIO writes only, no channel-field pokes: OUT_PERI_SEL_CH0
/// +0x100 = 3 (IDF v5.5.4 gdma_reg.h:1852), OUT_CONF0_CH0 +0xd0 AUTO_WRBACK
/// bit 2 (:1569, :1588), OUT_LINK_CH0 +0xe0 START bit 21 | desc[19:0]
/// (:1705, :1724); GDMA base 0x6003f000 (reg_base.h:16). Guards the
/// register-start path the field-poking tests above bypass.
#[test]
fn c3_i2s_tx_guest_mmio_start_captures_to_audio() {
    let mut b = SocBus::new(1024, [0; 6]);
    let (d0, d1, buf0, buf1) = (DRAM_LOW + 0x100, DRAM_LOW + 0x140, DRAM_LOW + 0x200, DRAM_LOW + 0x300);
    desc(&mut b, d0, buf0, d1, false);
    desc(&mut b, d1, buf1, 0, true);
    frames(&mut b, buf0, [1000, 2000, 3000, 4000]);
    frames(&mut b, buf1, [5000, 6000, 7000, 8000]);
    b.write32(0x6003_f100, 3).unwrap(); // OUT_PERI_SEL_CH0: I2S0 trigger 3
    b.write32(0x6003_f0d0, 1 << 2).unwrap(); // OUT_CONF0_CH0: AUTO_WRBACK
    b.write32(0x6003_f0e0, (1 << 21) | (d0 & 0xf_ffff)).unwrap(); // OUT_LINK_CH0: START
    assert!(b.periph.gdma.gdma.out[0].running, "the MMIO LINK START ran the channel");
    assert_eq!(b.periph.gdma.gdma.out[0].desc, d0);
    b.write32(0x6002_d02c, 15 << 13).unwrap(); // TX_CONF1
    b.write32(0x6002_d054, (1 << 16) | 3).unwrap(); // TX_TDM_CTRL: 2 slots
    b.write32(0x6002_d024, 1 << 2).unwrap(); // TX_CONF TX_START
    b.tick(20_000);
    let (pcm, rate) = <SocBus as esp_soc::SocBus>::audio(&b);
    assert_eq!(rate, 44100);
    assert_eq!(pcm, [1000, 2000, 3000, 4000, 5000], "guest-MMIO-started DMA walked to audio()");
    assert_eq!(<SocBus as esp_soc::SocBus>::audio_frames(&b), 5);
}
