//! ESP32-C5 analog comparator zero-det filter + ETM routing: PAD_COMP_FILTER_0
//! (GPIO_EXT +0x5c) is ZERO_DET_FILTER_CNT, the masking period in IO MUX clock cycles
//! (gpio_ext_reg.h:145-153) — a pulse returning inside the period latches nothing, a
//! sustained level latches POS/NEG|ANY when the period expires (APB-domain ticks here).
//! Latched crosses fire ETM ZERO_DET_POS0=25 / NEG0=26 (soc_etm_source.h:33-34),
//! drained by `etm_dispatch`.
use esp32c5::periph::Peripherals;

const GPIO_EXT: u32 = 0x6009_1e00;
const GPIO: u32 = 0x6009_1000;
const ETM: u32 = 0x6001_3000;

fn powered(p: &mut Peripherals, filter: u32) {
    p.write32(GPIO_EXT + 0x58, 1 | (3 << 2)); // XPD_COMP_0, DREF 3
    p.write32(GPIO_EXT + 0x5c, filter);
    assert!(p.set_analog_comparator_input(false), "baseline low");
}

#[test]
fn zero_det_filter_rejects_sub_period_pulse_and_latches_sustained_edge() {
    let mut p = Peripherals::new([0; 6]);
    powered(&mut p, 10); // 10 APB ticks = 30 CPU cycles at the APB ÷3 ratio
    // Sub-period pulse: rise, 9 APB ticks pass, fall back — nothing latches.
    assert!(p.set_analog_comparator_input(true));
    p.tick(27);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0, "no latch inside the filter period");
    assert!(p.set_analog_comparator_input(false));
    p.tick(60);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0, "sub-filter pulse rejected");
    assert!(!p.ana_cmpr.level(), "confirmed level unchanged");
    // Sustained edge: latches exactly at the period expiry.
    assert!(p.set_analog_comparator_input(true));
    p.tick(27);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0, "9 of 10 ticks: still pending");
    p.tick(3);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b110, "POS|ANY latched at expiry");
    assert!(p.ana_cmpr.level());
    // Falling sustained edge latches NEG|ANY the same way.
    p.write32(GPIO_EXT + 0x1dc, 0b111);
    assert!(p.set_analog_comparator_input(false));
    p.tick(30);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b101, "NEG|ANY latched at expiry");
}

#[test]
fn comparator_crosses_fire_etm_zero_det_events() {
    let mut p = Peripherals::new([0; 6]);
    // ETM ch0: event ZERO_DET_POS0 (25) -> task GpioSet ch0 (id 1); pin 3 bound to ch0.
    // ETM ch1: event ZERO_DET_NEG0 (26) -> task GpioClear ch1 (id 10); pin 4 bound to ch1.
    p.write32(ETM + 0x18, 25);
    p.write32(ETM + 0x1c, 1);
    p.write32(ETM + 0x20, 26);
    p.write32(ETM + 0x24, 10);
    p.write32(ETM + 0x04, 0b11);
    p.write32(GPIO + 0xfa0, 1 << 24); // ETM_TASK_P3_CFG byte3: enable, channel 0
    p.write32(GPIO + 0xfa4, 1 | (1 << 1)); // ETM_TASK_P4_CFG byte0: enable, channel 1
    p.gpio.out |= 1 << 4; // pin 4 preset high for the clear task to drop
    powered(&mut p, 0);
    assert!(p.set_analog_comparator_input(true));
    assert_eq!(p.ana_cmpr.etm_fires, [1, 0], "POS0 counted at latch");
    p.etm_dispatch();
    assert_eq!(p.ana_cmpr.etm_fires, [0, 0], "counters drained by dispatch");
    assert_ne!(p.gpio.out & (1 << 3), 0, "GpioSet ch0 drove pin 3");
    assert!(p.set_analog_comparator_input(false));
    p.etm_dispatch();
    assert_eq!(p.gpio.out & (1 << 4), 0, "GpioClear ch1 dropped pin 4");
}
