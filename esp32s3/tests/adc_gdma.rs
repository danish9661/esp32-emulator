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
    let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)];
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
    let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)];
    for (i, w) in want.iter().enumerate() {
        assert_eq!(bus.read32(BUF + 4 * i as u32).unwrap(), *w, "word {i} in conversion order");
    }
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF");
    assert_eq!(c.eof_desc, DESC + 12);
    assert!(!c.running, "the chain ends at the null link");
}
