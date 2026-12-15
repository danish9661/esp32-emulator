//! Native replay of the IDF v5.5.4 ESP32-H2 ADC init sequences (one-shot HAL
//! convert poll + DIGI continuous start), bounded: every guest poll is a
//! bounded read loop here, mirroring `adc_oneshot_hal_convert`'s
//! `while (!adc_oneshot_ll_get_event(...))` (hal/adc_oneshot_hal.c:152) and
//! the continuous driver's frame wait. A poll that never completes fails
//! the test instead of hanging it.
//!
//! Register facts (IDF v5.5.4, esp32h2):
//! - PCR_SARADC_CONF at PCR+0x80: CLK_EN bit0 default 1, RST_EN bit1,
//!   REG_CLK_EN bit2 default 1, REG_RST_EN bit3 (pcr_reg.h:934-962).
//! - PCR_SARADC_CLKM_CONF at PCR+0x84: DIV_NUM default 4 [19:12],
//!   SEL default 0 [21:20], CLKM_EN bit22 default 1 (pcr_reg.h:967-1003).
//! - APB_SARADC at 0x6000E000 (reg_base.h:21): CTRL 0x00, CTRL2 0x04,
//!   PATT_TAB1 0x18, ONETIME_SAMPLE 0x20 (atten [24:23], channel [28:25],
//!   START bit29, SAR1_ONETIME_SAMPLE bit31; apb_saradc_reg.h:222-260),
//!   ADC1_DATA status 0x2c, INT_ENA 0x40 / INT_RAW 0x44 / INT_CLR 0x4c,
//!   DMA_CONF 0x50 (apb_saradc_reg.h, identical to the C6 file).
//! - adc_ll_reset_register: RST_EN 1->0 then REG_RST_EN 1->0
//!   (hal/esp32h2/include/hal/adc_ll.h:605-612); digi clock: div_num 19,
//!   div_b 1, div_a 0, sel=1 (PLL_F96M) (adc_ll.h:318-348, defaults :59-61).

use emu_core::Bus as _;

const PCR: u32 = 0x6009_6000;
const ADC: u32 = 0x6000_e000;

fn rmw(m: &mut esp32h2::bus::SocBus, addr: u32, f: impl FnOnce(u32) -> u32) {
    let v = m.read32(addr).unwrap();
    m.write32(addr, f(v)).unwrap();
}

#[test]
fn pcr_saradc_reset_defaults_match_header() {
    let mut m = esp32h2::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    // PCR_SARADC_CONF reset value: CLK_EN(1) | REG_CLK_EN(1<<2) (pcr_reg.h:935,949).
    assert_eq!(m.bus.read32(PCR + 0x80).unwrap() & 0xf, 0x5, "SARADC_CONF reset defaults CLK_EN|REG_CLK_EN");
    // PCR_SARADC_CLKM_CONF reset: DIV_NUM=4 [19:12] | CLKM_EN bit22 (pcr_reg.h:982,997).
    let clkm = m.bus.read32(PCR + 0x84).unwrap();
    assert_eq!((clkm >> 12) & 0xff, 4, "SARADC_CLKM_DIV_NUM reset default 4");
    assert_ne!(clkm & (1 << 22), 0, "SARADC_CLKM_EN reset default 1");
}

/// One-shot: `adc_oneshot_hal_convert` (hal/adc_oneshot_hal.c:140-155):
/// clear ADC1_DONE event, disable all units, enable unit1, start pulse,
/// poll INT_RAW bit31, read ADC1_DATA. Channel 1 (GPIO2 on H2,
/// adc_channel.h:8-19) fed 0x800 by the host seam.
#[test]
fn oneshot_init_sequence_completes_done_poll() {
    let mut m = esp32h2::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.bus.periph.adc.analog.set_raw(2, 0x800); // GPIO2 = ADC1 CH1
    // adc_apb_periph_claim + adc_ll_reset_register (PCR): clk on, reset pulses.
    rmw(&mut m.bus, PCR + 0x80, |v| v | 0x5);
    rmw(&mut m.bus, PCR + 0x80, |v| v | (1 << 1));
    rmw(&mut m.bus, PCR + 0x80, |v| v & !(1 << 1));
    rmw(&mut m.bus, PCR + 0x80, |v| v | (1 << 3));
    rmw(&mut m.bus, PCR + 0x80, |v| v & !(1 << 3));
    // adc_oneshot_hal_setup: digi clk sel PLL_F96M(1<<20) + clkm_en, div 19/1/0,
    // sar_clk_div=2 [14:7], power SW_ON (clk_gated bit6=1, xpd_force=3<<27).
    rmw(&mut m.bus, PCR + 0x84, |v| (v & !(3 << 20) & !(0xff << 12)) | (1 << 20) | (1 << 22) | (19 << 12) | (1 << 6));
    rmw(&mut m.bus, ADC, |v| (v & !(0xff << 7)) | (2 << 7) | (1 << 6) | (3 << 27));
    // set_atten(3)<<23 | set_channel(unit0<<3|ch1)<<25 (adc_ll.h:789-792).
    m.bus.write32(ADC + 0x20, (3 << 23) | (1 << 25)).unwrap();
    // convert: INT_CLR bit31, disable_all (bit31=0), enable unit1 (bit31=1),
    // start 0 -> bounded delay -> start 1 (adc_oneshot_hal.c:146-151).
    m.bus.write32(ADC + 0x4c, 1 << 31).unwrap();
    rmw(&mut m.bus, ADC + 0x20, |v| v & !(1 << 31) & !(1 << 29));
    rmw(&mut m.bus, ADC + 0x20, |v| v | (1 << 31));
    rmw(&mut m.bus, ADC + 0x20, |v| v & !(1 << 29));
    rmw(&mut m.bus, ADC + 0x20, |v| v | (1 << 29));
    // Poll INT_RAW ADC1_DONE (bit31), bounded at 1000 reads (guest spins unbounded).
    let mut done = false;
    for _ in 0..1000 {
        if m.bus.read32(ADC + 0x44).unwrap() & (1 << 31) != 0 { done = true; break; }
    }
    assert!(done, "one-shot DONE poll never completed (INT_RAW={:#x})", m.bus.read32(ADC + 0x44).unwrap());
    assert_eq!(m.bus.read32(ADC + 0x2c).unwrap() & 0xfff, 0x800, "ADC1_DATA holds the converted code");
}

/// Self-calibration conversion: `adc_hal_self_calibration`'s cal_setup
/// (hal/adc_hal_common.c:99-113) disables the external channel
/// (`adc_oneshot_ll_disable_channel`: field ((0<<3)|0xF)=0xF,
/// hal/esp32h2/include/hal/adc_ll.h:800-803), enables ADC1 (bit31), then
/// `read_cal_channel` (:115-129) clears ADC1_DONE, pulses START 0->1 and
/// polls INT_RAW bit31. This runs from the `adc_hw_calibration`
/// constructor (esp_adc/adc_common.c:62-83) before setup() whenever the
/// eFuse calib version reads invalid — the H2 guest stampede that stalled
/// at entry 0x4083c2d0 with pc in read_cal_channel's poll (native repro:
/// pc 0x42018cca = `lw a5,68(s1); and a5,s3,a5; beqz` on INT_RAW+0x44).
/// Bounded poll: pre-fix the DONE bit never asserts (channel 0xF decoded
/// as unit1/ch7, unmapped), post-fix it completes with raw 0 (internal GND).
#[test]
fn self_calibration_disabled_channel_conversion_completes_done_poll() {
    let mut m = esp32h2::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    // cal_setup: disable_all_unit (bits31/30=0), disable_channel field=0xF,
    // set_atten(0)<<23, enable ADC1 (bit31=1).
    m.bus.write32(ADC + 0x20, (0xF << 25) | (1 << 31)).unwrap();
    // read_cal_channel: INT_CLR ADC1_DONE, START=0, delay, START=1.
    m.bus.write32(ADC + 0x4c, 1 << 31).unwrap();
    rmw(&mut m.bus, ADC + 0x20, |v| v & !(1 << 29));
    rmw(&mut m.bus, ADC + 0x20, |v| v | (1 << 29));
    let mut done = false;
    for _ in 0..1000 {
        if m.bus.read32(ADC + 0x44).unwrap() & (1 << 31) != 0 { done = true; break; }
    }
    assert!(done, "self-cal DONE poll never completed (INT_RAW={:#x})", m.bus.read32(ADC + 0x44).unwrap());
    assert_eq!(m.bus.read32(ADC + 0x2c).unwrap() & 0xfff, 0, "internal-GND cal conversion reads raw 0");
}

/// Continuous (DIGI): pattern ch1/atten3, len 1, DMA_CONF TRANS|EOF_NUM=4,
/// CTRL2 TIMER_EN with TIMER_TARGET=2 APB ticks; then run the machine and
/// poll INT_RAW ADC1_DONE / data-status bounded (mirrors the driver's
/// conv-done wait; frames then drain through GDMA trigger 8).
#[test]
fn continuous_init_sequence_produces_done_and_data() {
    let mut m = esp32h2::machine([0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 4 << 20);
    m.bus.periph.adc.analog.set_raw(2, 0x800); // GPIO2 = ADC1 CH1
    rmw(&mut m.bus, PCR + 0x80, |v| v | 0x5);
    rmw(&mut m.bus, PCR + 0x84, |v| (v & !(3 << 20)) | (1 << 20) | (1 << 22) | (19 << 12) | (1 << 6));
    // Pattern item0 at [23:18]: atten3 | (ch1<<2) | (unit0<<5) = 7 (6-bit packing).
    m.bus.write32(ADC + 0x18, 7 << 18).unwrap();
    m.bus.write32(ADC, 0).unwrap(); // SAR_PATT_LEN=0 -> 1 item, WORK_MODE only-ADC1
    m.bus.write32(ADC + 0x50, (1 << 31) | 4).unwrap(); // APB_ADC_TRANS | EOF_NUM=4
    m.bus.write32(ADC + 0x04, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN | TARGET=2
    // Poll bounded: run the machine in slices so the APB clock ticks the DIGI unit.
    let mut done = false;
    for _ in 0..200 {
        let _ = m.run(4096);
        if m.bus.read32(ADC + 0x44).unwrap() & (1 << 31) != 0 { done = true; break; }
    }
    assert!(done, "continuous DONE poll never completed (INT_RAW={:#x} data={:#x})",
        m.bus.read32(ADC + 0x44).unwrap(), m.bus.read32(ADC + 0x2c).unwrap());
    assert_eq!(m.bus.read32(ADC + 0x2c).unwrap() & 0xfff, 0x800, "ADC1_DATA_STATUS raw");
    assert_eq!((m.bus.read32(ADC + 0x2c).unwrap() >> 13) & 0xf, 1, "type2 channel field [16:13]=1 (adc_types.h:236-238, H2 branch :228)");
}
