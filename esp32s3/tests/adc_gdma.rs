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
    let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)];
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
    let want = [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)];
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
    assert_eq!(bus.read32(BUF).unwrap(), 0x800 | (1 << 13), "first frame word: ch1 stimulus");
    assert_eq!(bus.read32(BUF + 252).unwrap(), 0x800 | (1 << 13), "last frame word");
    // ISR re-owns the completed descriptor; the next frame EOFs on desc 2.
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    bus.periph.gdma.inp[0].int_raw &= !0b10; // ISR clears SUC_EOF after handling
    assert!(frame_eof(bus), "second frame EOFs");
    let c = &bus.periph.gdma.inp[0];
    assert_eq!(c.int_raw & 0b1011, 0b11, "still no descriptor fault on frame 2: ir={:#x}", c.int_raw);
    assert_eq!(c.eof_desc, DESC + 12);
    assert_eq!(bus.read32(BUF + 256).unwrap(), 0x800 | (1 << 13), "second frame word in desc 2 buffer");
}

/// Driver-faithful start (IDF v5.5.4 adc_continuous_start +
/// adc_hal_digi_init/config + gdma driver), programmed ONLY by MMIO
/// RMWs -- no direct GDMA field arming like the tests above:
/// SYSTEM APB_SARADC reset pulse (adc_ll.h esp32s3), FSM_WAIT, CLKM_CONF
/// div15/b1/a0 + sel=2 (APB default, clk_tree_defs.h:426), SAR_CLK_GATED=1,
/// EOF_NUM=64 (conv_frame 256 B / 4), pattern clear pulses (0xffffff tabs,
/// SAR1_PATT_P_CLEAR pulse), SAR1 len 0, item0 atten3/ch1 RMW, convert
/// mode WORK_MODE=0/SAR_SEL=0/DATA_SAR_SEL=1, meas limit off + 255,
/// TIMER_TARGET=125 (80 MHz APB / (16*2*20 kHz)), then the start order
/// TIMER_EN=0 -> GDMA IN stop -> TRANS=0 -> GDMA IN reset -> RESET_FSM
/// pulse -> descriptors -> GDMA LINK addr+START -> TRANS=1 -> TIMER_SEL=1
/// plus TIMER_EN=1. GDMA IN armed by MMIO: PERI_SEL=8 (gdma_channel.h:20),
/// CONF1 CHECK_OWNER bit12, INT_ENA SUC_EOF bit1 (gdma_reg.h:261).
/// Guest shape: 5x256 B circular ring, EOF_NUM=64 (FE probe shape).
#[test]
fn idf_driver_sequence_mmio_ring_eofs_on_s3() {
    const SYS: u32 = 0x600c_0000;
    fn rmw(bus: &mut SocBus, addr: u32, f: impl FnOnce(u32) -> u32) {
        let v = bus.read32(addr).unwrap();
        bus.write32(addr, f(v)).unwrap();
    }
    let mut m = esp32s3::machine([0; 6]);
    let bus = &mut m.bus;
    // GDMA IN ch0 config (adc_dma_init/indr init): rst pulse, peri sel 8,
    // owner check, SUC_EOF interrupt enable -- all by MMIO.
    bus.write32(GDMA, 1).unwrap(); // IN_CONF0.IN_RST
    bus.write32(GDMA, 0).unwrap();
    bus.write32(GDMA + 0x48, 8).unwrap(); // IN_PERI_SEL = ADC0 trigger
    rmw(bus, GDMA + 0x04, |v| v | (1 << 12)); // IN_CONF1.CHECK_OWNER
    rmw(bus, GDMA + 0x10, |v| v | (1 << 1)); // IN_INT_ENA.SUC_EOF
    // sar_periph_ctrl_adc_reset: SYSTEM PERIP_RST_EN0 (+0x20) bit28 pulse.
    rmw(bus, SYS + 0x20, |v| v | (1 << 28));
    rmw(bus, SYS + 0x20, |v| v & !(1 << 28));
    // adc_hal_digi_init: FSM_WAIT (+0xc), CTRL sar_clk_div [14:7]=1,
    // CTRL2 inv bits clear, DMA_CONF (+0x6c) EOF_NUM=64.
    bus.write32(ADC + 0x0c, (100 << 16) | (5 << 8) | 8).unwrap();
    rmw(bus, ADC, |v| (v & !(0xff << 7)) | (1 << 7));
    rmw(bus, ADC + 0x04, |v| v & !((1 << 9) | (1 << 10)));
    rmw(bus, ADC + 0x6c, |v| (v & !0xffff) | 64);
    // controller_config: SAR1_PATT_P_CLEAR (CTRL bit23) pulse, tabs=0xffffff,
    // SAR1 len 0 [18:15], SAR2 len 15 [22:19] (0-1 wraps), item0 RMW.
    rmw(bus, ADC, |v| v | (1 << 23));
    rmw(bus, ADC, |v| v & !(1 << 23));
    for off in [0x18, 0x1c, 0x20, 0x24, 0x28, 0x2c, 0x30, 0x34] {
        bus.write32(ADC + off, 0xff_ffff).unwrap();
    }
    rmw(bus, ADC, |v| (v & !((0xf << 15) | (0xf << 19))) | (0xf << 19));
    // item0: atten3 | ch1<<2 = 7 at [23:18] of SAR1_PATT_TAB1 (RMW).
    rmw(bus, ADC + 0x18, |v| (v & !(0x3f << 18)) | (7 << 18));
    // convert limit off (CTRL2 bit0=0), limit num 255 [8:1]; convert mode
    // WORK_MODE=0 SAR_SEL=0 DATA_SAR_SEL=1(CTRL bit25).
    rmw(bus, ADC + 0x04, |v| (v & !1) | (255 << 1));
    rmw(bus, ADC, |v| (v & !((3 << 3) | (1 << 5))) | (1 << 25));
    // sample freq: TIMER_TARGET=125 [23:12]; CLKM_CONF (+0x70) div15/b1/a0,
    // sel=2 [22:21] (APB), clk_en bit20; SAR_CLK_GATED=1 (CTRL bit6).
    rmw(bus, ADC + 0x04, |v| (v & !(0xfff << 12)) | (125 << 12));
    bus.write32(ADC + 0x70, 15 | (1 << 8) | (2 << 21) | (1 << 20)).unwrap();
    rmw(bus, ADC, |v| v | (1 << 6));
    // descriptors: 5 x 256 B circular, owner=1, suc_eof=0.
    for i in 0..5u32 {
        bus.write32(DESC + 12 * i, (1 << 31) | 256).unwrap();
        bus.write32(DESC + 12 * i + 4, BUF + 256 * i).unwrap();
        bus.write32(DESC + 12 * i + 8, DESC + 12 * ((i + 1) % 5)).unwrap();
    }
    assert!(esp_soc::SocBus::adc_set_raw(bus, 2, 0x800), "ADC1 CH1 = GPIO2 stimulus");
    // adc_continuous_start tail: trigger off, GDMA stop, TRANS off, GDMA
    // reset, RESET_FSM pulse, LINK addr+START, TRANS on, trigger on.
    rmw(bus, ADC + 0x04, |v| v & !(1 << 24)); // TIMER_EN=0
    rmw(bus, GDMA + 0x20, |v| v | (1 << 21)); // IN_LINK.STOP
    rmw(bus, ADC + 0x6c, |v| v & !(1 << 31)); // APB_ADC_TRANS=0
    bus.write32(GDMA, 1).unwrap();
    bus.write32(GDMA, 0).unwrap();
    rmw(bus, ADC + 0x6c, |v| v | (1 << 30)); // RESET_FSM=1
    rmw(bus, ADC + 0x6c, |v| v & !(1 << 30)); // RESET_FSM=0
    // gdma_start: set_desc_addr (LINK [19:0] RMW) then START bit22.
    let low = DESC & 0xf_ffff;
    rmw(bus, GDMA + 0x20, |v| (v & !0xf_ffff) | low);
    rmw(bus, GDMA + 0x20, |v| v | (1 << 22));
    rmw(bus, ADC + 0x6c, |v| v | (1 << 31)); // TRANS=1
    rmw(bus, ADC + 0x04, |v| v | (1 << 11) | (1 << 24)); // TIMER_SEL=1, TIMER_EN=1
    let mut eof = false;
    for _ in 0..400 {
        bus.tick(8192);
        bus.flush_ticks();
        if bus.read32(GDMA + 0x08).unwrap() & 0b10 != 0 { eof = true; break; }
    }
    let (gdma_raw, fifo_len) = (bus.periph.gdma.inp[0].int_raw, bus.periph.adc.digi_fifo_len());
    let adc_raw = bus.read32(ADC + 0x60).unwrap();
    assert!(eof, "IN_SUC_EOF after one 256B frame (gdma int_raw={gdma_raw:#x} fifo={fifo_len} adc_int={adc_raw:#x})");
    assert_eq!(bus.read32(BUF).unwrap(), 0x800 | (1 << 13), "frame word0: ch1 GPIO2 raw2048 type2");
    assert_eq!(bus.read32(BUF + 252).unwrap(), 0x800 | (1 << 13), "frame last word");
    // ISR cycle: clear IN_DONE|SUC_EOF (INT_CLR +0x14), re-own desc0, and
    // the next EOF_NUM frame must land in desc1 (BUF+256) with SUC_EOF set.
    bus.write32(GDMA + 0x14, 0b11).unwrap();
    let dw0 = bus.read32(DESC).unwrap();
    bus.write32(DESC, dw0 | (1 << 31)).unwrap();
    let mut eof2 = false;
    for _ in 0..400 {
        bus.tick(8192);
        bus.flush_ticks();
        if bus.read32(GDMA + 0x08).unwrap() & 0b10 != 0 { eof2 = true; break; }
    }
    assert!(eof2, "second frame EOFs after ISR re-own");
    assert_eq!(bus.periph.gdma.inp[0].eof_desc, DESC + 12, "second EOF on desc1");
    assert_eq!(bus.read32(BUF + 256).unwrap(), 0x800 | (1 << 13), "second frame word0 in desc1 buffer");
    // Interrupt delivery: route source 66 (ETS_DMA_IN_CH0, interrupts.h:85)
    // to CPU0 line 12 as esp_intr_alloc does (INTERRUPT block 0xc2 at
    // 0x600c2000, reg = src*4); the SUC_EOF ena+raw must present line 12.
    bus.write32(0x600c_2000 + 66 * 4, 12).unwrap();
    bus.periph.lines_dirty();
    assert_ne!(bus.periph.cpu_lines_both().0 & (1 << 12), 0, "GDMA IN SUC_EOF reaches CPU0 line12");
    // Machine level: present to core0 (intenable bit12 as the guest ISR
    // registration leaves it) and check the Xtensa pending register.
    m.cores[0].intenable |= 1 << 12;
    m.cores[0].ps = 0;
    m.sync_irq();
    assert_ne!(m.cores[0].check_interrupts_pending() & (1 << 12), 0, "core0 sees GDMA IN line12 pending");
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
