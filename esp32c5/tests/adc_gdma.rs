//! C5 ADC: DIGI continuous (driver-faithful MMIO sequence) and one-shot
//! channel->pad mapping. Register offsets/bits from IDF v5.5.4:
//! APB_SARADC at 0x6000e000 (reg_base.h:27), AHB-GDMA at 0x60080000
//! (reg_base.h:46), PCR at 0x60096000 (reg_base.h:68).
use emu_core::Bus as _;
use esp32c5::bus::{SocBus, SRAM_LOW};

const ADC: u32 = 0x6000_e000;
const GDMA: u32 = 0x6008_0000;
const PCR: u32 = 0x6009_6000;
const DESC: u32 = SRAM_LOW + 0x1000;
const BUF: u32 = SRAM_LOW + 0x2000;

fn rmw(bus: &mut SocBus, addr: u32, f: impl FnOnce(u32) -> u32) {
    let v = bus.read32(addr).unwrap();
    bus.write32(addr, f(v)).unwrap();
}

/// Driver-faithful start (IDF v5.5.4 adc_continuous_start +
/// adc_hal_digi_init/config + AHB-GDMA v2 driver), MMIO only:
/// PCR SARADC reset pulses (saradc_rst_en bit1 / reg_rst_en bit3 of
/// SARADC_CONF +0x88, pcr_reg.h:986-1014), FSM_WAIT (+0xc), PCR SAR_CLK_DIV
/// (+0x148) sar1 div, CTRL2 inv clear, DMA_CONF (+0x50) EOF_NUM=64, pattern
/// tabs 0xffffff (adc_ll_digi_clear_pattern_table esp32c5 adc_ll.h:237),
/// PATT_LEN [17:15]=0, item0 atten3/ch1/unit0 RMW, meas limit off + 255,
/// TIMER_TARGET=125 (PLL_F80M default clk: 80M/(16*2*20k), clk_tree_defs.h:476),
/// PCR SARADC_CLKM_CONF (+0x8c) div15/b1/a0 sel=2 [21:20] en bit22,
/// SAR_CLK_GATED=1. Start tail: TIMER_EN=0 -> GDMA IN stop (LINK bit1) ->
/// TRANS=0 -> GDMA IN reset (CONF0 0x70 bit0 pulse) -> RESET_FSM pulse ->
/// descriptors -> LINK_ADDR (0x3ac) + LINK START bit2 -> TRANS=1 ->
/// TIMER_EN=1. GDMA IN by MMIO: PERI_SEL ch0 at +0xa0 = 8
/// (gdma_channel.h:16), CONF1 (+0x74) CHECK_OWNER bit12, INT_ENA (+0x8)
/// SUC_EOF bit1 (ahb_dma_reg.h:149).
/// Guest shape: 5x256 B circular ring, EOF_NUM=64, ADC1 CH1 = GPIO2.
#[test]
fn idf_driver_sequence_mmio_ring_eofs_on_c5() {
    let mut bus = SocBus::new(1024, [0; 6]);
    // GDMA IN ch0 config.
    bus.write32(GDMA + 0x70, 1).unwrap(); // IN_CONF0.IN_RST pulse
    bus.write32(GDMA + 0x70, 0).unwrap();
    bus.write32(GDMA + 0xa0, 8).unwrap(); // IN_PERI_SEL_CH0 = ADC0
    rmw(&mut bus, GDMA + 0x74, |v| v | (1 << 12)); // IN_CONF1.CHECK_OWNER
    rmw(&mut bus, GDMA + 0x08, |v| v | (1 << 1)); // IN_INT_ENA_CH0.SUC_EOF
    // sar_periph_ctrl_adc_reset: PCR SARADC_CONF (+0x88) rst/reg_rst pulses.
    rmw(&mut bus, PCR + 0x88, |v| v | (1 << 1) | (1 << 3));
    rmw(&mut bus, PCR + 0x88, |v| v & !((1 << 1) | (1 << 3)));
    // adc_hal_digi_init.
    bus.write32(ADC + 0x0c, 0).unwrap(); // FSM_WAIT
    bus.write32(PCR + 0x148, 1).unwrap(); // SAR_CLK_DIV sar1_clk_div_num=1
    rmw(&mut bus, ADC + 0x04, |v| v & !((1 << 9) | (1 << 10))); // inv clear
    rmw(&mut bus, ADC + 0x50, |v| (v & !0xffff) | 64); // DMA_CONF EOF_NUM=64
    // controller_config (single controller): tabs clear, len, item0.
    bus.write32(ADC + 0x18, 0xff_ffff).unwrap();
    bus.write32(ADC + 0x1c, 0xff_ffff).unwrap();
    rmw(&mut bus, ADC, |v| v & !(7 << 15)); // SAR_PATT_LEN=0 -> 1 item
    rmw(&mut bus, ADC + 0x18, |v| (v & !(0x3f << 18)) | (7 << 18)); // atten3 ch1 unit0
    rmw(&mut bus, ADC + 0x04, |v| (v & !1) | (255 << 1)); // limit off, num 255
    // sample freq + clock select.
    rmw(&mut bus, ADC + 0x04, |v| (v & !(0xfff << 12)) | (125 << 12));
    bus.write32(PCR + 0x8c, 15 << 12 | (1 << 6) | (2 << 20) | (1 << 22)).unwrap();
    rmw(&mut bus, ADC, |v| v | (1 << 6)); // SAR_CLK_GATED=1
    // descriptors: 5 x 256 B circular, owner=1, suc_eof=0.
    for i in 0..5u32 {
        bus.write32(DESC + 12 * i, (1 << 31) | 256).unwrap();
        bus.write32(DESC + 12 * i + 4, BUF + 256 * i).unwrap();
        bus.write32(DESC + 12 * i + 8, DESC + 12 * ((i + 1) % 5)).unwrap();
    }
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 2, 0x800), "ADC1 CH1 = GPIO2 stimulus");
    // start tail.
    rmw(&mut bus, ADC + 0x04, |v| v & !(1 << 24)); // TIMER_EN=0
    rmw(&mut bus, GDMA + 0x80, |v| v | (1 << 1)); // IN_LINK.STOP
    rmw(&mut bus, ADC + 0x50, |v| v & !(1 << 31)); // TRANS=0
    bus.write32(GDMA + 0x70, 1).unwrap(); // IN reset pulse
    bus.write32(GDMA + 0x70, 0).unwrap();
    rmw(&mut bus, ADC + 0x50, |v| v | (1 << 30)); // RESET_FSM=1
    rmw(&mut bus, ADC + 0x50, |v| v & !(1 << 30)); // RESET_FSM=0
    bus.write32(GDMA + 0x3ac, DESC).unwrap(); // IN_LINK_ADDR_CH0
    rmw(&mut bus, GDMA + 0x80, |v| v | (1 << 2)); // IN_LINK.START (AUTO_RET kept)
    rmw(&mut bus, ADC + 0x50, |v| v | (1 << 31)); // TRANS=1
    rmw(&mut bus, ADC + 0x04, |v| v | (1 << 24)); // TIMER_EN=1
    let mut eof = false;
    for _ in 0..400 {
        bus.tick(8192);
        if bus.read32(GDMA).unwrap() & 0b10 != 0 { eof = true; break; } // IN_INT_RAW_CH0 at +0x0
    }
    let (gdma_raw, fifo_len) = (bus.periph.gdma.gdma.inp[0].int_raw, bus.periph.adc.digi_fifo_len());
    assert!(eof, "IN_SUC_EOF after one 256B frame (gdma int_raw={gdma_raw:#x} fifo={fifo_len})");
    // Interrupt delivery: route source 71 (ETS_DMA_IN_CH0_INTR_SOURCE,
    // interrupts.h:90) to CLIC ID 25 (ext line 9 + 16) via INTMTX
    // (0x60001000 + src*4) as esp_intr_alloc does; refresh must publish
    // source 71 in the status baseline.
    bus.write32(0x6000_1000 + 71 * 4, 25).unwrap();
    bus.periph.refresh_lines();
    assert_ne!(bus.periph.intmtx.status[2] & (1 << (71 % 32)), 0, "GDMA IN SUC_EOF published to CLIC route");
    // ISR cycle: clear IN_DONE|SUC_EOF (INT_CLR_CH0 +0xc), re-own desc0,
    // next EOF_NUM frame lands in desc1 (BUF+256) with SUC_EOF set.
    bus.write32(GDMA + 0x0c, 0b11).unwrap();
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    let mut eof2 = false;
    for _ in 0..400 {
        bus.tick(8192);
        if bus.read32(GDMA).unwrap() & 0b10 != 0 { eof2 = true; break; }
    }
    assert!(eof2, "second frame EOFs after ISR re-own");
    assert_eq!(bus.periph.gdma.gdma.inp[0].eof_desc, DESC + 12, "second EOF on desc1");
    assert_eq!(bus.read32(BUF).unwrap(), 0x800 | (1 << 13), "frame word0: ch1 GPIO2 raw2048 type2");
    assert_eq!(bus.read32(BUF + 252).unwrap(), 0x800 | (1 << 13), "frame last word");
}

/// One-shot DIGI-controller path (Arduino analogRead on C5): ONETIME_SAMPLE
/// (+0x20) channel field [28:25]=1 (ADC1 CH1), atten [24:23]=3, START bit29,
/// SAR1 enable bit31 (apb_saradc_reg.h:225-245). Silicon CH1 = GPIO2
/// (adc_channel.h:12-13), so the conversion must carry pad2's stimulus,
/// not pad1's.
#[test]
fn oneshot_ch1_samples_gpio2_on_c5() {
    let mut bus = SocBus::new(1024, [0; 6]);
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 1, 0x111));
    assert!(esp_soc::SocBus::adc_set_raw(&mut bus, 2, 0x800));
    bus.write32(ADC + 0x20, (1 << 25) | (3 << 23) | (1 << 31)).unwrap();
    bus.write32(ADC + 0x20, (1 << 25) | (3 << 23) | (1 << 31) | (1 << 29)).unwrap();
    assert_eq!(bus.read32(ADC + 0x2c).unwrap() & 0xfff, 0x800, "ADC1 CH1 = GPIO2 raw2048");
    assert_ne!(bus.read32(ADC + 0x44).unwrap() & (1 << 31), 0, "ADC1_DONE raw");
}
