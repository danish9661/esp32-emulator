//! ESP32-S31 ADC DIGI continuous (IDF v6.1 driver-faithful MMIO sequence)
//! and one-shot stimulus. Register offsets/bits from IDF v6.1
//! fff9895c82d744c7237be8847347bdd1b07c6643 headers (sparse-fetched for
//! this test): DR_REG_ADC_BASE 0x20815000 (reg_base.h:108), DR_REG_LP_AHB_PDMA_BASE
//! 0x20819000 (reg_base.h:112), adc_reg.h, lp_ahb_dma_reg.h, adc_ll.h
//! (esp_hal_ana_conv/esp32s31), adc_types.h (esp_hal_ana_conv/include/hal),
//! adc_continuous.c + gdma/adc_dma.c (esp_adc), adc_hal.c (esp_hal_ana_conv),
//! gdma_channel.h + ahb_dma_ll.h (esp_hal_dma/esp32s31).
use emu_core::Bus as _;
use esp32s31::soc::SocBus;

const ADC: u32 = 0x2081_5000;
const LP_DMA: u32 = 0x2081_9000;
const SRAM: u32 = 0x2f00_0000;
const DESC: u32 = SRAM + 0x1000;
const BUF: u32 = SRAM + 0x2000;

fn rmw(bus: &mut SocBus, addr: u32, f: impl FnOnce(u32) -> u32) {
    let v = bus.read32(addr).unwrap();
    bus.write32(addr, f(v)).unwrap();
}

/// Driver-faithful continuous start for one pattern item, as in IDF v6.1
/// `adc_continuous_start` (esp_adc/adc_continuous.c:257-347) over
/// `adc_hal_digi_init`/`adc_hal_digi_controller_config` (esp_hal_ana_conv/
/// adc_hal.c:48,150) and the generic GDMA driver on the LP-AHB group
/// (esp_adc/gdma/adc_dma.c:37-51: `gdma_new_lp_ahb_channel`, connect to
/// `GDMA_MAKE_TRIGGER(GDMA_TRIG_PERIPH_ADC, 0)`, owner_check strategy;
/// SOC_GDMA_TRIG_PERIPH_ADC0 = 0 on SOC_GDMA_BUS_LP, gdma_channel.h:34,65;
/// ADC_LL_DMA_USE_LP_AHB_GDMA=1, adc_ll.h:37):
/// - alloc/config (new_handle): IN_PERI_SEL_CH0 (+0x138, lp_ahb_dma_reg.h:1335)
///   = 0, IN_CONF1_CH0 (+0x104, :1055) CHECK_OWNER bit12, IN_INT_ENA_CH0
///   (+0x8, :138) SUC_EOF bit1 (the rx_eof callback's event).
/// - `adc_hal_digi_init`: DMA_CONF (+0x74, adc_reg.h:652) EOF_NUM[15:0]
///   = `eof_words` (adc_ll_digi_dma_set_eof_num, adc_ll.h:406-411; the
///   driver passes conv_frame_size/SOC_ADC_DIGI_DATA_BYTES_PER_CONV,
///   adc_continuous.c:240).
/// - controller config: patt_p_clear bit22 pulses on both CTRLs
///   (adc_ll.h:357-366), pattern tab1 item0 = (channel<<2)<<18
///   (adc_ll.h:307-347), patt_len[17:14] = count-1 per unit (adc_ll.h:289;
///   the unused unit gets count 0 -> field 15, trigger OFF below), then
///   `adc_ll_digi_set_convert_mode(ONLY_ADCx)` (adc_ll.h:248-283): the
///   used unit trigger_mode[3:2]=SCAN(1), the other OFF(0), BOTH
///   continue_mode_en (bit25) = 0, patt_type(bit23)=0, clk_pos_sel(bit24)=1.
///   TIMER_TARGET[23:12] = 250 (adc_hal_digi_sample_freq_config at 20 MHz
///   RC_FAST default clock, 20 kHz: interval = 20M/(1*2*20k), adc_hal.c:124-137;
///   the LP_PERI_CLKRST divider/source writes of that helper have no model
///   in this emulator and are not replayed).
/// - start tail (`adc_continuous_start`): TIMER_EN(bit24 of CTRL2 +0x8)=0 ->
///   GDMA IN stop (IN_LINK_CH0 +0x110 bit1) -> DMA_CONF TRANS(bit31)=0 ->
///   GDMA IN reset (IN_CONF0_CH0 +0x100 rst bit0 pulse, ahb_dma_ll.h:182) ->
///   DMA_CONF EOF_NUM_CLR(bit16) pulse (adc_ll_digi_reset, adc_ll.h:433) ->
///   descriptors (`adc_hal_digi_dma_link`, adc_hal.c:202-236: owner=1,
///   suc_eof=0, size=frame, circular) -> IN_LINK_ADDR_CH0 (+0x114) +
///   IN_LINK START bit2 (ahb_dma_ll.h:228-242) -> TRANS=1 -> TIMER_EN=1.
///
/// Guest shape mirrors tools/s31-adc: 5x256 B circular ring
/// (INTERNAL_BUF_NUM=5, adc_continuous.c:58), EOF_NUM=64.
fn start_continuous(bus: &mut SocBus, unit: u32, ch: u32, eof_words: u32, desc: u32, buf: u32, ndesc: u32) {
    let frame_bytes = eof_words * 4;
    let (ctrl_used, ctrl_other, tab_used) = if unit == 0 { (0x00, 0x04, 0x1c) } else { (0x04, 0x00, 0x2c) };
    // gdma alloc/config at new_handle time.
    bus.write32(LP_DMA + 0x138, 0).unwrap(); // IN_PERI_SEL_CH0 = ADC0 trigger 0
    rmw(bus, LP_DMA + 0x104, |v| v | (1 << 12)); // IN_CONF1.CHECK_OWNER
    rmw(bus, LP_DMA + 0x08, |v| v | (1 << 1)); // IN_INT_ENA_CH0.SUC_EOF
    // adc_hal_digi_init: EOF_NUM.
    rmw(bus, ADC + 0x74, |v| (v & !0xffff) | eof_words);
    // controller_config: clear pattern pointers, program item0, lengths, mode.
    for ctrl in [0x00, 0x04] {
        rmw(bus, ADC + ctrl, |v| v | (1 << 22)); // sar_patt_p_clear pulse
        rmw(bus, ADC + ctrl, |v| v & !(1 << 22));
    }
    bus.write32(ADC + tab_used, ((ch & 0xf) << 2) << 18).unwrap();
    rmw(bus, ADC + ctrl_used, |v| v & !(0xf << 14)); // 1 item: patt_len field 0
    rmw(bus, ADC + ctrl_other, |v| (v & !(0xf << 14)) | (15 << 14)); // 0 items -> -1 wrap
    // set_convert_mode(ONLY_ADC_used): SCAN + clk_pos_sel, CONTINUE stays 0.
    rmw(bus, ADC + ctrl_used, |v| (v & !((3 << 2) | (1 << 23) | (1 << 25))) | (1 << 2) | (1 << 24));
    rmw(bus, ADC + ctrl_other, |v| (v & !((3 << 2) | (1 << 23) | (1 << 25))) | (1 << 24));
    rmw(bus, ADC + 0x08, |v| (v & !(0xfff << 12)) | (250 << 12)); // TIMER_TARGET
    // descriptors: circular ring, owner=1, suc_eof=0 (adc_hal_digi_dma_link).
    for i in 0..ndesc {
        bus.write32(desc + 12 * i, (1 << 31) | frame_bytes).unwrap();
        bus.write32(desc + 12 * i + 4, buf + frame_bytes * i).unwrap();
        bus.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % ndesc)).unwrap();
    }
    // start tail.
    rmw(bus, ADC + 0x08, |v| v & !(1 << 24)); // TIMER_EN=0
    rmw(bus, LP_DMA + 0x110, |v| v | (1 << 1)); // IN_LINK.STOP
    rmw(bus, ADC + 0x74, |v| v & !(1 << 31)); // TRANS=0
    bus.write32(LP_DMA + 0x100, 1).unwrap(); // IN_CONF0.IN_RST pulse
    bus.write32(LP_DMA + 0x100, 0).unwrap();
    rmw(bus, ADC + 0x74, |v| v | (1 << 16)); // DMA_EOF_NUM_CLR=1
    rmw(bus, ADC + 0x74, |v| v & !(1 << 16)); // DMA_EOF_NUM_CLR=0
    bus.write32(LP_DMA + 0x114, desc).unwrap(); // IN_LINK_ADDR_CH0
    rmw(bus, LP_DMA + 0x110, |v| (v & !(1 << 1)) | (1 << 2)); // IN_LINK.START
    rmw(bus, ADC + 0x74, |v| v | (1 << 31)); // TRANS=1
    rmw(bus, ADC + 0x08, |v| v | (1 << 24)); // TIMER_EN=1
}

fn tick_until_suc_eof(bus: &mut SocBus) -> bool {
    for _ in 0..400 {
        bus.tick(8192);
        if bus.read32(LP_DMA).unwrap() & 0b10 != 0 { return true; } // IN_INT_RAW_CH0 +0x0
    }
    false
}

/// TYPE2 word parse per the S31 branch (adc_types.h:245-269): data[16:0],
/// channel[20:17], unit bit21; the driver forces TYPE2 on this chip
/// (adc_continuous.c:494, parse :635-638).
fn parse_type2(word: u32) -> (u32, u32, u32) {
    (word & 0x1_ffff, (word >> 17) & 0xf, (word >> 21) & 1)
}

#[test]
fn idf_driver_sequence_mmio_ring_eofs_on_s31() {
    let mut bus = SocBus::new(1 << 20, [0; 6]);
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 42, 1234), "ADC1 CH0 = GPIO42 stimulus");
    start_continuous(&mut bus, 0, 0, 64, DESC, BUF, 5);
    let eof = tick_until_suc_eof(&mut bus);
    let (raw, fifo) = (bus.inner.lp_dma.gdma.inp[0].int_raw, bus.inner.adc.digi_fifo_len());
    assert!(eof, "IN_SUC_EOF after one 256B frame (gdma int_raw={raw:#x} fifo={fifo})");
    assert_eq!(bus.inner.lp_dma.gdma.inp[0].eof_desc, DESC, "first EOF closes desc0");
    for i in 0..64u32 {
        let w = bus.read32(BUF + 4 * i).unwrap();
        assert_eq!(parse_type2(w), (1234, 0, 0), "frame word {i} parses unit1 ch0 raw1234 (word={w:#x})");
    }
    // ISR cycle: clear IN_DONE|SUC_EOF (INT_CLR_CH0 +0xc), re-own desc0 (the
    // driver's get_reading_result hand-back), next frame lands in desc1.
    bus.write32(LP_DMA + 0x0c, 0b11).unwrap();
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    let eof2 = tick_until_suc_eof(&mut bus);
    let (raw, fifo) = (bus.inner.lp_dma.gdma.inp[0].int_raw, bus.inner.adc.digi_fifo_len());
    assert!(eof2, "second frame EOFs after ISR re-own (gdma int_raw={raw:#x} fifo={fifo})");
    assert_eq!(bus.inner.lp_dma.gdma.inp[0].eof_desc, DESC + 12, "second EOF on desc1");
    assert_eq!(parse_type2(bus.read32(BUF + 256).unwrap()), (1234, 0, 0), "second frame word0");
    assert_eq!(parse_type2(bus.read32(BUF + 256 + 252).unwrap()), (1234, 0, 0), "second frame last word");
}

#[test]
fn idf_driver_sequence_adc2_words_carry_unit_bit_on_s31() {
    let mut bus = SocBus::new(1 << 20, [0; 6]);
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 51, 0x555), "ADC2 CH1 = GPIO51 stimulus");
    start_continuous(&mut bus, 1, 1, 8, DESC, BUF, 2);
    let eof = tick_until_suc_eof(&mut bus);
    let (raw, fifo) = (bus.inner.lp_dma.gdma.inp[0].int_raw, bus.inner.adc.digi_fifo_len());
    assert!(eof, "ADC2 frame EOFs (gdma int_raw={raw:#x} fifo={fifo})");
    for i in 0..8u32 {
        let w = bus.read32(BUF + 4 * i).unwrap();
        assert_eq!(parse_type2(w), (0x555, 1, 1), "word {i} parses unit2 ch1 raw0x555 (word={w:#x})");
    }
}

/// Fixture shape (tools/s31-adc): one-shot unit first, then continuous on
/// the same bus. The one-shot phase leaves HAL RMWs having written
/// TRIGGER_START; with WT-bit readback (0 on silicon) those later RMWs
/// must not queue stale pattern words ahead of the timed frame.
#[test]
fn oneshot_then_continuous_same_bus_frame_is_clean_on_s31() {
    let mut bus = SocBus::new(1 << 20, [0; 6]);
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 42, 1234), "ADC1 CH0 = GPIO42 stimulus");
    // One-shot HAL program + START (as in oneshot_hal_sequence_...).
    bus.write32(ADC + 0x1c, 0).unwrap();
    rmw(&mut bus, ADC, |v| v | (1 << 23) | (2 << 2));
    rmw(&mut bus, ADC, |v| v | (1 << 22));
    rmw(&mut bus, ADC, |v| (v & !(1 << 22)) | (1 << 1));
    assert_eq!(bus.read32(ADC + 0x40).unwrap() & 0x1_ffff, 1234, "one-shot readback");
    // Continuous start on the same bus (the fixture's second half).
    start_continuous(&mut bus, 0, 0, 64, DESC, BUF, 5);
    let eof = tick_until_suc_eof(&mut bus);
    let (raw, fifo) = (bus.inner.lp_dma.gdma.inp[0].int_raw, bus.inner.adc.digi_fifo_len());
    assert!(eof, "IN_SUC_EOF after one-shot+continuous (gdma int_raw={raw:#x} fifo={fifo})");
    for i in 0..64u32 {
        let w = bus.read32(BUF + 4 * i).unwrap();
        assert_eq!(parse_type2(w), (1234, 0, 0), "frame word {i} clean (word={w:#x})");
    }
}

/// One-shot HAL sequence (adc_oneshot_ll_program_pattern/start,
/// adc_ll.h:543-599): patt_type=1, patt_len=0, tab1=(ch<<2)<<18,
/// patt_p_clear pulse, trigger_mode=SW(2), TRIGGER_START bit1; result in
/// SAR1_DATA_STATUS (+0x40) [21:17]=channel,[16:0]=data with INT_RAW
/// SAR1_DONE (bit31).
#[test]
fn oneshot_hal_sequence_reads_back_stimulus_on_s31() {
    let mut bus = SocBus::new(1 << 20, [0; 6]);
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 42, 1234), "ADC1 CH0 = GPIO42 stimulus");
    bus.write32(ADC + 0x1c, 0).unwrap(); // item0 ch0 atten0
    rmw(&mut bus, ADC, |v| v | (1 << 23) | (2 << 2)); // patt_type, patt_len stays 0, SW
    rmw(&mut bus, ADC, |v| v | (1 << 22)); // patt_p_clear pulse (model: reset pointer/FIFO)
    rmw(&mut bus, ADC, |v| (v & !(1 << 22)) | (1 << 1)); // START
    assert_eq!(bus.read32(ADC).unwrap() & ((1 << 1) | (1 << 22)), 0, "TRIGGER_START/PATT_P_CLEAR are WT: read back 0");
    let status = bus.read32(ADC + 0x40).unwrap();
    assert_eq!(status & 0x1_ffff, 1234, "SAR1_DATA_STATUS data");
    assert_eq!((status >> 17) & 0x1f, 0, "SAR1_DATA_STATUS channel field ch0");
    assert_ne!(bus.read32(ADC + 0x68).unwrap() & (1 << 31), 0, "SAR1_DONE raw");
}
