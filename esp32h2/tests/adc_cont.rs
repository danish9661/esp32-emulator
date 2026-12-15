//! H2 ADC continuous (DIGI + GDMA trigger 8) frame delivery, MMIO-faithful:
//! programs the DIGI controller and the AHB-GDMA IN channel through their
//! registers exactly as the IDF driver does (`adc_hal_digi_dma_link`,
//! components/hal/adc_hal.c:193-226: every descriptor owner=1, suc_eof=0,
//! linked in a circle; `gdma_connect` trigger 8 =
//! SOC_GDMA_TRIG_PERIPH_ADC0, IDF v5.5.4 soc/esp32h2 gdma_channel.h:18),
//! drives the pads through the analog seam, ticks bounded, and asserts the
//! guest-visible completion: buffer words, IN_DONE|IN_SUC_EOF in
//! IN_INT_RAW_CH0, masked status, and IN_SUC_EOF_DES_CH0 (the register the
//! GDMA ISR passes to `adc_dma_in_suc_eof_callback` as
//! `rx_eof_desc_addr`, esp_adc/gdma/adc_dma.c:12-17 via
//! gdma_hal_get_eof_desc_addr). Two shapes: the C6 guest-ring shape
//! (EOF_NUM=4, 16-byte descriptors) and the Arduino/IDF default frame
//! shape (EOF_NUM=32, 128-byte descriptors, frame spanning several FIFO
//! drains). H2 ADC1 ch0/ch1 = GPIO1/GPIO2 (soc/esp32h2 adc_channel.h:8-19).
use emu_core::Bus as _;
use esp32h2::bus::{SocBus, SRAM_LOW};

const ADC: u32 = 0x6000_e000; // DR_REG_APB_SARADC_BASE (reg_base.h:21)
const DMA: u32 = 0x6008_0000; // DR_REG_GDMA_BASE (reg_base.h:29)

/// Program DIGI pattern ch0/ch1, EOF_NUM words/frame, timer conversions.
fn digi_start(bus: &mut SocBus, eof_num: u32) {
    bus.write32(ADC + 0x18, (3 << 18) | (6 << 12)).unwrap(); // atten3 ch0, atten2 ch1
    bus.write32(ADC, 1 << 15).unwrap(); // SAR_PATT_LEN=1 -> 2 items
    bus.write32(ADC + 0x50, (1 << 31) | eof_num).unwrap(); // TRANS | EOF_NUM
    bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | target 2 APB ticks
}

/// Build a circular GDMA IN ring of `n` descriptors of `size` bytes at
/// `desc`/`buf`, then arm channel 0 through its registers: CONF1
/// CHECK_OWNER, PERI_SEL=8, INT_ENA IN_DONE|IN_SUC_EOF, LINK START.
fn gdma_arm_ring(bus: &mut SocBus, desc: u32, buf: u32, n: u32, size: u32) {
    for i in 0..n {
        bus.write32(desc + 12 * i, (1 << 31) | size).unwrap(); // owner=1, suc_eof=0
        bus.write32(desc + 12 * i + 4, buf + size * i).unwrap();
        bus.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % n)).unwrap();
    }
    bus.write32(DMA + 0x74, 1 << 12).unwrap(); // IN_CONF1_CH0 CHECK_OWNER
    bus.write32(DMA + 0xa0, 8).unwrap(); // IN_PERI_SEL_CH0 = ADC0 trigger (gdma_channel.h:18)
    bus.write32(DMA + 0x08, 0b11).unwrap(); // IN_INT_ENA_CH0: IN_DONE|IN_SUC_EOF
    bus.write32(DMA + 0x80, (desc & 0xf_ffff) | (1 << 22)).unwrap(); // IN_LINK_CH0 START (gdma_reg.h:1510-1516)
}

fn want_words() -> [u32; 4] {
    // IDF v5.5.4 adc_types.h:228 (ESP32H2 branch): data:12, reserved12:1,
    // channel:4 at [16:13] -> ch1 packs at <<13. The guest parser
    // (adc_continuous_parse_data, adc_continuous.c:586+) reads channel from
    // [16:13]; packing at <<12 parses ch1 as channel 0 and guest loops
    // filtering on their configured channel drop every sample.
    [0x800, 0x400 | (1 << 13), 0x800, 0x400 | (1 << 13)]
}

/// Guest-parse view of a type2 word (adc_types.h H2 branch): raw data
/// [11:0], channel [16:13], valid iff channel < SOC_ADC_CHANNEL_NUM(1)=5.
fn guest_parse(w: u32) -> (u32, u32, bool) {
    let ch = (w >> 13) & 0xf;
    (w & 0xfff, ch, ch < 5)
}

#[test]
fn h2_adc_cont_guest_ring_eofs_on_eof_num_via_mmio() {
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
    let mut bus = SocBus::new(1024, [0; 6]);
    bus.periph.adc.analog.set_raw(1, 0x800); // GPIO1 = ADC1 ch0
    bus.periph.adc.analog.set_raw(2, 0x400); // GPIO2 = ADC1 ch1
    digi_start(&mut bus, 4);
    gdma_arm_ring(&mut bus, desc, buf, 3, 16);
    // Bounded: 8 APB ticks/slice (tick(24) at /3) = 4 conversions = 1 frame.
    for _ in 0..16 {
        bus.tick(24);
        if bus.read32(DMA).unwrap() & 2 != 0 { break; }
    }
    let raw = bus.read32(DMA).unwrap(); // IN_INT_RAW_CH0
    assert_eq!(raw & 0b11, 0b11, "IN_DONE|IN_SUC_EOF at EOF_NUM=4 (raw={raw:#x} fifo={} armed={})",
        bus.periph.adc.digi_fifo_len(), bus.periph.gdma.gdma.adc_in_armed());
    assert_eq!(bus.read32(DMA + 0x04).unwrap() & 2, 2, "IN_INT_ST_CH0 masked SUC_EOF");
    assert_eq!(bus.read32(DMA + 0x88).unwrap(), desc, "IN_SUC_EOF_DES_CH0 is the frame descriptor");
    for (i, w) in want_words().iter().enumerate() {
        assert_eq!(bus.read32(buf + 4 * i as u32).unwrap(), *w, "frame word {i}");
    }
    // Guest parse: samples must carry their pattern channel (0,1,0,1) or
    // adc_continuous_parse_data marks them channel 0 and the sketch's
    // channel filter drops the frame.
    for (i, w) in want_words().iter().enumerate() {
        let got = bus.read32(buf + 4 * i as u32).unwrap();
        assert_eq!(guest_parse(got), (w & 0xfff, (i % 2) as u32, true), "guest-parsed sample {i}");
    }
    // ISR: clear interrupts, re-own the completed descriptor, next frame EOFs on desc+12.
    bus.write32(DMA + 0x0c, 0b11).unwrap();
    let dw0 = bus.read32(desc).unwrap();
    bus.write32(desc, dw0 | (1 << 31)).unwrap();
    for _ in 0..16 {
        bus.tick(24);
        if bus.read32(DMA).unwrap() & 2 != 0 { break; }
    }
    assert_eq!(bus.read32(DMA + 0x88).unwrap(), desc + 12, "second frame EOF descriptor");
    for (i, w) in want_words().iter().enumerate() {
        assert_eq!(bus.read32(buf + 16 + 4 * i as u32).unwrap(), *w, "second frame word {i}");
    }
}

/// Arduino/IDF default frame: conv_frame_size 128 bytes -> EOF_NUM=32
/// words in one 128-byte descriptor; the frame completes only across
/// several 16-word FIFO drains.
#[test]
fn h2_adc_cont_128b_frame_eofs_across_fifo_drains() {
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x400);
    let mut bus = SocBus::new(1024, [0; 6]);
    bus.periph.adc.analog.set_raw(1, 0x800);
    bus.periph.adc.analog.set_raw(2, 0x400);
    digi_start(&mut bus, 32);
    gdma_arm_ring(&mut bus, desc, buf, 3, 128);
    let mut done = false;
    for _ in 0..64 {
        bus.tick(24);
        if bus.read32(DMA).unwrap() & 2 != 0 { done = true; break; }
    }
    assert!(done, "128B frame never EOF'd (raw={:#x} fifo={} armed={} eof_des={:#x})",
        bus.read32(DMA).unwrap(), bus.periph.adc.digi_fifo_len(),
        bus.periph.gdma.gdma.adc_in_armed(), bus.read32(DMA + 0x88).unwrap());
    assert_eq!(bus.read32(DMA + 0x88).unwrap(), desc, "frame EOF descriptor");
    for i in 0..32u32 {
        assert_eq!(bus.read32(buf + 4 * i).unwrap(), want_words()[(i % 4) as usize], "frame word {i}");
    }
}

const PCR: u32 = 0x6009_6000; // PCR block 0x96 (reg_base.h)
fn rmw(m: &mut SocBus, addr: u32, f: impl FnOnce(u32) -> u32) {
    let v = m.read32(addr).unwrap();
    m.write32(addr, f(v)).unwrap();
}

/// Driver-faithful start (IDF v5.5.4 adc_continuous_start +
/// adc_hal_digi_init/config, esp32h2 offsets): PCR SARADC_CONF +0x80
/// clk/reset pulses (pcr_reg.h:934-962; hal adc_ll.h:605-612), CLKM_CONF
/// +0x84 sel PLL_F96M div19/b1/a0 (adc_ll.h:318-348), FSM_WAIT +0x0c,
/// pattern tabs cleared 0xff_ffff then item0 RMW, EOF_NUM=32, start tail:
/// TIMER_EN=0, GDMA LINK STOP, TRANS=0, GDMA IN_RST pulse
/// (gdma_ll.h:203-207), RESET_FSM pulse (adc_ll.h:546-550), descriptors,
/// LINK START, TRANS=1 (adc_ll_digi_dma_connect), TIMER_EN=1.
#[test]
fn h2_adc_cont_driver_faithful_sequence_eofs() {
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x400);
    let mut bus = SocBus::new(1024, [0; 6]);
    bus.periph.adc.analog.set_raw(1, 0x800); // GPIO1 = ADC1 ch0
    bus.periph.adc.analog.set_raw(2, 0x400); // GPIO2 = ADC1 ch1
    // gdma channel config (gdma_new_ahb_channel + connect + strategy).
    bus.write32(DMA + 0xa0, 8).unwrap();
    rmw(&mut bus, DMA + 0x74, |v| v | (1 << 12)); // CHECK_OWNER (owner_check=true)
    rmw(&mut bus, DMA + 0x08, |v| v | (1 << 1)); // IN_SUC_EOF enable (on_recv_eof)
    // PCR SARADC reset pulses.
    rmw(&mut bus, PCR + 0x80, |v| v | 0x5 | (1 << 1) | (1 << 3));
    rmw(&mut bus, PCR + 0x80, |v| v & !((1 << 1) | (1 << 3)));
    // CLKM: sel=1 PLL_F96M [21:20], en bit22, div_num 19 [19:12], div_b 1 bit6.
    bus.write32(PCR + 0x84, (19 << 12) | (1 << 6) | (1 << 20) | (1 << 22)).unwrap();
    // adc_hal_digi_init: FSM_WAIT=0; sample-freq config sets TIMER_TARGET.
    bus.write32(ADC + 0x0c, 0).unwrap();
    rmw(&mut bus, ADC + 0x50, |v| (v & !0xffff) | 32); // EOF_NUM=32
    bus.write32(ADC + 0x18, 0xff_ffff).unwrap(); // pattern table clear
    bus.write32(ADC + 0x1c, 0xff_ffff).unwrap();
    rmw(&mut bus, ADC, |v| (v & !(7 << 15)) | (1 << 15)); // SAR_PATT_LEN=1 -> 2 items
    rmw(&mut bus, ADC + 0x18, |v| (v & !(0x3f << 18)) | (3 << 18)); // item0 atten3 ch0
    rmw(&mut bus, ADC + 0x18, |v| (v & !(0x3f << 12)) | (6 << 12)); // item1 atten2 ch1
    rmw(&mut bus, ADC + 0x04, |v| (v & !(0xfff << 12)) | (2 << 12)); // TIMER_TARGET=2
    // descriptors: 3 x 128 B circular, owner=1, suc_eof=0.
    for i in 0..3u32 {
        bus.write32(desc + 12 * i, (1 << 31) | 128).unwrap();
        bus.write32(desc + 12 * i + 4, buf + 128 * i).unwrap();
        bus.write32(desc + 12 * i + 8, desc + 12 * ((i + 1) % 3)).unwrap();
    }
    // start tail.
    rmw(&mut bus, ADC + 0x04, |v| v & !(1 << 24)); // TIMER_EN=0
    rmw(&mut bus, DMA + 0x80, |v| v | (1 << 21)); // INLINK_STOP (gdma_ll_rx_stop)
    rmw(&mut bus, ADC + 0x50, |v| v & !(1 << 31)); // TRANS=0 (digi_connect false)
    bus.write32(DMA + 0x70, 1).unwrap(); // IN_RST pulse
    bus.write32(DMA + 0x70, 0).unwrap();
    rmw(&mut bus, DMA + 0x80, |v| v & !(1 << 21));
    rmw(&mut bus, ADC + 0x50, |v| v | (1 << 30)); // RESET_FSM=1
    rmw(&mut bus, ADC + 0x50, |v| v & !(1 << 30)); // RESET_FSM=0
    bus.write32(DMA + 0x80, (desc & 0xf_ffff) | (1 << 22)).unwrap(); // LINK START
    rmw(&mut bus, ADC + 0x50, |v| v | (1 << 31)); // TRANS=1
    rmw(&mut bus, ADC + 0x04, |v| v | (1 << 24)); // TIMER_EN=1
    let mut done = false;
    for _ in 0..400 {
        bus.tick(24);
        if bus.read32(DMA).unwrap() & 2 != 0 { done = true; break; }
    }
    assert!(done, "driver-faithful frame never EOF'd (raw={:#x} fifo={} armed={} running={} peri_sel={})",
        bus.read32(DMA).unwrap(), bus.periph.adc.digi_fifo_len(),
        bus.periph.gdma.gdma.adc_in_armed(), bus.periph.gdma.gdma.inp[0].running,
        bus.periph.gdma.gdma.inp[0].peri_sel);
    assert_eq!(bus.read32(DMA + 0x88).unwrap(), desc, "frame EOF descriptor");
    for i in 0..32u32 {
        assert_eq!(bus.read32(buf + 4 * i).unwrap(), want_words()[(i % 4) as usize], "frame word {i}");
    }
}

/// Same MMIO programming as the guest-ring test, but time advances through
/// the Machine run loop (core executing ROM code) instead of raw bus
/// ticks, as in the guest/browser path.
#[test]
fn h2_adc_cont_eofs_under_machine_run() {
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
    let mut m = esp32h2::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.bus.periph.adc.analog.set_raw(1, 0x800);
    m.bus.periph.adc.analog.set_raw(2, 0x400);
    digi_start(&mut m.bus, 4);
    gdma_arm_ring(&mut m.bus, desc, buf, 3, 16);
    let mut done = false;
    for _ in 0..200 {
        let _ = m.run(4096);
        if m.bus.read32(DMA).unwrap() & 2 != 0 { done = true; break; }
    }
    assert!(done, "machine-run frame never EOF'd (raw={:#x} fifo={} armed={})",
        m.bus.read32(DMA).unwrap(), m.bus.periph.adc.digi_fifo_len(),
        m.bus.periph.gdma.gdma.adc_in_armed());
    for (i, w) in want_words().iter().enumerate() {
        assert_eq!(m.bus.read32(buf + 4 * i as u32).unwrap(), *w, "frame word {i}");
    }
}

/// Interrupt delivery: after SUC_EOF raw+ena, routing source 53
/// (ETS_DMA_IN_CH0_INTR_SOURCE, interrupts.h:75) to CPU line 9 through
/// INTMTX (0x60001000 + 53*4, as esp_intr_alloc_intrstatus_offset does)
/// must publish the source in INTMTX status and pend the CLIC/PLIC line
/// when INTPRI enables it (block 0xc5 at 0x600C5000, intpri_read order).
#[test]
fn h2_adc_cont_eof_pends_cpu_line_through_intmtx() {
    let (desc, buf) = (SRAM_LOW + 0x100, SRAM_LOW + 0x200);
    let mut bus = SocBus::new(1024, [0; 6]);
    bus.periph.adc.analog.set_raw(1, 0x800);
    bus.periph.adc.analog.set_raw(2, 0x400);
    digi_start(&mut bus, 4);
    gdma_arm_ring(&mut bus, desc, buf, 3, 16);
    for _ in 0..16 {
        bus.tick(24);
        if bus.read32(DMA).unwrap() & 2 != 0 { break; }
    }
    assert_eq!(bus.read32(DMA).unwrap() & 2, 2, "SUC_EOF raw set before routing");
    bus.write32(0x6001_0000 + 53 * 4, 9).unwrap(); // INTMTX map src53 -> line 9 (DR_REG_INTMTX_BASE 0x60010000, reg_base.h:23; map at +0xd4, interrupt_matrix_reg.h:653)
    bus.write32(0x600C_5000 + 0x0c + 4 * 9, 3).unwrap(); // INTPRI pri[9] >= thresh
    bus.write32(0x600C_5000, 1 << 9).unwrap(); // INTPRI enable line 9
    bus.periph.refresh_lines();
    assert_ne!(bus.periph.intmtx.status[1] & (1 << (53 % 32)), 0,
        "INTMTX status publishes DMA_IN_CH0 (status={:?} map53={})",
        bus.periph.intmtx.status, bus.periph.intmtx.map[53]);
    assert_eq!(bus.periph.intc.lines.pending(), Some(9),
        "CPU line 9 pending (level={:#x} edge={:#x} enable={:#x} pri9={} thresh={} int_type={:#x} map53={})",
        bus.periph.intc.lines.level, bus.periph.intc.lines.edge_pending,
        bus.periph.intc.lines.enable, bus.periph.intc.lines.pri[9],
        bus.periph.intc.lines.thresh, bus.periph.intc.lines.int_type, bus.periph.intmtx.map[53]);
}

