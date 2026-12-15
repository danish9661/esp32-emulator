//! S3 APB SARADC DIGI continuous mode into GDMA: the trigger-8 IN hook
//! (`bus::dma::adc_dma_step`, mirrored from the C3/C6 buses) drains the ADC's
//! packed type2 FIFO into DRAM descriptors after the device tick and on GDMA
//! block writes. APB_SARADC is block 0x40 at 0x60040000 (IDF v5.5.4
//! reg_base.h), GDMA trigger 8 (`esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0`).
use emu_core::Bus as _;
use esp32s3::bus::{SocBus, DRAM_LOW};

const ADC: u32 = 0x6004_0000;
const GDMA: u32 = 0x6003_f000;
const DESC: u32 = DRAM_LOW + 0x1000;
const BUF: u32 = DRAM_LOW + 0x2000;

/// S3 pattern: SAR1 items atten3/ch0 (GPIO1), atten2/ch1 (GPIO2); TIMER_TARGET=2
/// APB ticks; EOF_NUM=4. Words alternate 0x800, 0x400|(1<<13).
fn configure_adc(bus: &mut SocBus) {
    bus.periph.adc.analog.set_raw(1, 0x800);
    bus.periph.adc.analog.set_raw(2, 0x400);
    bus.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // SAR1_PATT_TAB1
    bus.write32(ADC, 1 << 15).unwrap(); // SAR1_PATT_LEN=1 -> 2 items; WORK_MODE/SAR_SEL=0 (ADC1 only)
    bus.write32(ADC + 0x6c, (1 << 31) | 4).unwrap(); // DMA_CONF at S3 0x6c: TRANS | EOF_NUM=4
    bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | TIMER_TARGET=2
}

fn descriptors(bus: &mut SocBus) {
    // two 8-byte descriptors: the second carries SUC_EOF and ends the chain
    bus.write32(DESC, (1 << 31) | 8).unwrap();
    bus.write32(DESC + 4, BUF).unwrap();
    bus.write32(DESC + 8, DESC + 12).unwrap();
    bus.write32(DESC + 12, (1 << 31) | (1 << 30) | 8).unwrap();
    bus.write32(DESC + 16, BUF + 8).unwrap();
    bus.write32(DESC + 20, 0).unwrap();
}

fn arm_in_ch0(bus: &mut SocBus) {
    let c = &mut bus.periph.gdma.inp[0];
    c.peri_sel = esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0;
    c.conf1 = 1 << 12; // CHECK_OWNER
    c.desc = DESC;
    c.running = true;
    // Direct arming bypasses `Gdma::write`; sync the drain gate's cache.
    bus.periph.gdma.refresh_adc_in_armed();
}

/// GDMA trigger 8: DIGI pattern conversions timed by TIMER_TARGET drain through
/// the ADC FIFO into the IN descriptor ring; a full SUC_EOF descriptor raises
/// IN_DONE|IN_SUC_EOF. An armed channel with an empty FIFO is a no-op (no
/// descriptor touched, channel keeps running).
#[test]
fn gdma_adc_trigger_drains_digi_words_in_order_and_eofs() {
    let mut idle = esp32s3::machine([0; 6]);
    descriptors(&mut idle.bus);
    arm_in_ch0(&mut idle.bus);
    idle.bus.tick(64);
    idle.bus.flush_ticks();
    assert_eq!(idle.bus.read32(BUF).unwrap(), 0, "no words, no stores");
    assert_eq!(idle.bus.periph.gdma.inp[0].int_raw, 0, "no completion, no error");
    assert!(idle.bus.periph.gdma.inp[0].running, "the armed channel survives an empty service");

    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    configure_adc(bus);
    descriptors(bus);
    arm_in_ch0(bus);
    bus.tick(24); // 8 APB ticks at CPU/3 -> 4 conversions
    bus.flush_ticks();
    assert_eq!(bus.periph.adc.digi_fifo_len(), 0, "the FIFO drained in the tick round");
    let want = [0x800, 0x400 | (1 << 12), 0x800, 0x400 | (1 << 12)];
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
    }
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE on both descriptors, IN_SUC_EOF on the last");
    assert_eq!(c.eof_desc, DESC + 12, "SUC_EOF reports the finishing descriptor");
    assert!(!c.running, "the chain ends at the null link");
    assert_eq!(bus.read32(DESC + 12).unwrap() >> 31, 0, "the EOF descriptor is handed back to the CPU");
    assert!(bus.periph.adc.digi_conv_done(), "EOF_NUM=4 reached");
    assert_ne!(bus.read32(ADC + 0x60).unwrap() & (1 << 31), 0, "ADC1_DONE raw at S3 INT_RAW +0x60");
}

/// Guest-shaped ring (IDF `adc_hal_digi_dma_link`): descriptors carry
/// suc_eof=0 and owner=1 in a circle; frame EOF comes from DMA_CONF.EOF_NUM.
/// The previous streaming scatter only EOF'd on suc_eof-bit descriptors, so
/// IN_SUC_EOF never rose for a real guest and every continuous read timed
/// out (sweep-2 ACDIAG 263 on pin f09555bf). EOF_NUM=4 here (configure_adc),
/// so each 16-byte descriptor is one frame.
#[test]
fn guest_shaped_ring_eofs_on_eof_num_without_suc_eof_bits() {
    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    configure_adc(bus);
    for i in 0..3u32 {
        bus.write32(DESC + 12 * i, (1 << 31) | 16).unwrap(); // owner, size 16, suc_eof=0
        bus.write32(DESC + 12 * i + 4, BUF + 16 * i).unwrap();
        bus.write32(DESC + 12 * i + 8, DESC + 12 * ((i + 1) % 3)).unwrap();
    }
    arm_in_ch0(bus);
    bus.tick(24);
    bus.flush_ticks();
    let want = [0x800, 0x400 | (1 << 12), 0x800, 0x400 | (1 << 12)];
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 4 * i as u32).unwrap(), *w, "frame word {i}");
    }
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF at the EOF_NUM frame boundary");
    assert_eq!(c.eof_desc, DESC, "EOF descriptor is the frame's descriptor");
    assert!(c.running, "circular ring keeps running");
    // ISR re-owns the completed descriptor; the next frame lands in desc 2.
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    bus.tick(24);
    bus.flush_ticks();
    assert_eq!(bus.periph.gdma.inp[0].eof_desc, DESC + 12, "second frame EOFs on the second descriptor");
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 16 + 4 * i as u32).unwrap(), *w, "second frame word {i}");
    }
}

/// S3 analog split-brain (FE-seams lane guest dump, pin f09555bf): the host
/// bridge stimulus (`SocBus::adc_set_raw`, what `esp32sim_bridge_adc_set`
/// drives) landed only in `periph.rtc.analog` (the SENS one-shot store),
/// while the DIGI path converts from `periph.adc.analog` -- so a bridged
/// potentiometer read raw=0 forever in continuous mode (guest DS1=0x2000
/// observed in their dump) even with EOF signalling fixed. The setters must
/// feed both stores, and the observation must follow the converting store.
#[test]
fn bridge_adc_set_raw_reaches_digi_fifo_on_s3() {
    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    // Same DIGI programming as configure_adc, but NO direct adc.analog sets:
    bus.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap();
    bus.write32(ADC, 1 << 15).unwrap();
    bus.write32(ADC + 0x6c, (1 << 31) | 4).unwrap();
    bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap();
    descriptors(bus);
    arm_in_ch0(bus);
    // Host stimulus exactly as the bridge drives it.
    assert!(esp_soc::SocBus::adc_set_raw(bus, 1, 0x800), "ADC1 ch0 = GPIO1");
    assert!(esp_soc::SocBus::adc_set_raw(bus, 2, 0x400), "ADC1 ch1 = GPIO2");
    bus.tick(24);
    bus.flush_ticks();
    let want = [0x800, 0x400 | (1 << 12), 0x800, 0x400 | (1 << 12)];
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 4 * i as u32).unwrap(), *w, "DIGI word {i} carries the bridged stimulus");
    }
    let obs = esp_soc::SocBus::adc_observation(bus, 2).expect("GPIO2 is an ADC1 pin");
    assert!(obs.generation > 0 && obs.raw == 0x400, "observation follows the DIGI conversions: {obs:?}");
}

/// Full guest shape from the FE-seams lane dump (their deleted temp diag
/// with a suc_eof ring read ir=0x3; the shipped guest ring is suc_eof=0):
/// 5 descriptors × 256 B in a circle, EOF_NUM=64 words/frame, CHECK_OWNER
/// on. Pre-fix the ring closed DONE-only, wrapped onto handed-back
/// descriptors and faulted (ir=9 DONE|DSCR_ERR) with IN_SUC_EOF never
/// raised; EOF_NUM framing must EOF each frame on its own descriptor with
/// no descriptor error, as the descriptors are re-owned by the ISR.
#[test]
fn guest_ring_5x256_eofs_each_frame_without_owner_fault() {
    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    // One pattern item: atten3 ch1 (GPIO2); stimulus via the bridge setter.
    bus.write32(ADC + 0x18, ((1 << 2) | 2) << 18).unwrap(); // item0: atten2 ch1 (GPIO2)
    bus.write32(ADC, 0).unwrap(); // SAR1_PATT_LEN=0 -> 1 item; WORK_MODE/SAR_SEL=0
    bus.write32(ADC + 0x6c, (1 << 31) | 64).unwrap(); // TRANS | EOF_NUM=64 (256 B frame)
    bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | TIMER_TARGET=2
    assert!(esp_soc::SocBus::adc_set_raw(bus, 2, 0x800));
    for i in 0..5u32 {
        bus.write32(DESC + 12 * i, (1 << 31) | 256).unwrap(); // owner, size 256, suc_eof=0
        bus.write32(DESC + 12 * i + 4, BUF + 256 * i).unwrap();
        bus.write32(DESC + 12 * i + 8, DESC + 12 * ((i + 1) % 5)).unwrap();
    }
    arm_in_ch0(bus);
    let frame_eof = |bus: &mut SocBus| -> bool {
        for _ in 0..200 {
            bus.tick(64);
            bus.flush_ticks();
            if bus.periph.gdma.inp[0].int_raw & 0b10 != 0 { return true; }
        }
        false
    };
    assert!(frame_eof(bus), "first 256 B frame EOFs on EOF_NUM=64");
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b1011, 0b11, "DONE|SUC_EOF, no DSCR_ERR/EMPTY fault: ir={:#x}", c.int_raw);
    assert_eq!(c.eof_desc, DESC);
    assert_eq!(bus.read32(BUF).unwrap(), 0x800 | (1 << 12), "first frame word: ch1 stimulus");
    assert_eq!(bus.read32(BUF + 252).unwrap(), 0x800 | (1 << 12), "last frame word");
    // ISR re-owns the completed descriptor; the next frame EOFs on desc 2.
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    bus.periph.gdma.inp[0].int_raw &= !0b10; // ISR clears SUC_EOF after handling
    assert!(frame_eof(bus), "second frame EOFs");
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b1011, 0b11, "still no descriptor fault on frame 2: ir={:#x}", c.int_raw);
    assert_eq!(c.eof_desc, DESC + 12);
    assert_eq!(bus.read32(BUF + 256).unwrap(), 0x800 | (1 << 12), "second frame word in desc 2 buffer");
}

/// The second C3 call moment: conversions queued before any trigger-8 channel
/// runs stay in the FIFO, and the GDMA-block write that arms the inlink (here
/// IN_LINK START) drains them in that write.
#[test]
fn gdma_block_write_drains_words_queued_before_the_arm() {
    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    configure_adc(bus);
    descriptors(bus);
    bus.tick(24);
    bus.flush_ticks();
    assert_eq!(bus.periph.adc.digi_fifo_len(), 4, "queued: no trigger-8 channel ran");
    assert_eq!(bus.read32(BUF).unwrap(), 0, "nothing stored yet");

    bus.write32(GDMA + 0x04, 1 << 12).unwrap(); // IN_CONF1 CHECK_OWNER
    bus.write32(GDMA + 0x48, esp_periph::gdma::GDMA_TRIG_PERIPH_ADC0).unwrap(); // IN_PERI_SEL
    bus.write32(GDMA + 0x20, ((DESC - 0x3fc0_0000) & 0xf_ffff) | (1 << 23)).unwrap(); // IN_LINK START
    assert_eq!(bus.periph.adc.digi_fifo_len(), 0, "drained by the GDMA write");
    let want = [0x800, 0x400 | (1 << 12), 0x800, 0x400 | (1 << 12)];
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
    }
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF");
    assert_eq!(c.eof_desc, DESC + 12);
    assert!(!c.running, "the chain ends at the null link");
}
