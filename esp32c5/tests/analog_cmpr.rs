//! ESP32-C5 analog comparator: unit 0 lives in GPIO_EXT (`0x6009_1E00`, `reg_base.h:64`),
//! not at its own base — PAD_COMP_CONFIG_0 +0x58 / PAD_COMP_FILTER_0 +0x5c
//! (`gpio_ext_reg.h:105-153`), interrupt block +0x1d0..0x1dc (:1349-1453), source
//! ETS_GPIO_EXT_SOURCE = 32 (`interrupts.h:50`). The compared level arrives through the
//! host seam `Peripherals::set_analog_comparator_input` (the `set_touch_input` shape):
//! a low->high cross latches POS|ANY raw bits, high->low latches NEG|ANY.
use esp32c5::periph::{src, Peripherals};

const GPIO_EXT: u32 = 0x6009_1e00;
const GPIO: u32 = 0x6009_1000;

#[test]
fn analog_comparator_config_filter_and_int_block_semantics() {
    let mut p = Peripherals::new([0; 6]);
    // Reset readbacks: config/filter 0, INT_ENA header-defaults to all three bits.
    assert_eq!(p.read32(GPIO_EXT + 0x58), 0);
    assert_eq!(p.read32(GPIO_EXT + 0x5c), 0);
    assert_eq!(p.read32(GPIO_EXT + 0x1d8), 7);
    assert_eq!(p.read32(GPIO_EXT + 0x1d4), 0);
    // Config masks to XPD|MODE|DREF[4:2]; the filter counter is a full word.
    p.write32(GPIO_EXT + 0x58, 0xffff_ffff);
    assert_eq!(p.read32(GPIO_EXT + 0x58), 0x1f);
    p.write32(GPIO_EXT + 0x5c, 0x1234_5678);
    assert_eq!(p.read32(GPIO_EXT + 0x5c), 0x1234_5678);
    // The GPIO ETM task registers between the carved ranges still belong to GPIO.
    p.write32(GPIO + 0xfa0, 1);
    assert_eq!(p.read32(GPIO + 0xfa0), 1, "ETM_TASK_P0_CFG not swallowed by the comparator carve");
}

#[test]
fn analog_comparator_host_seam_latches_cross_bits_only_when_enabled() {
    let mut p = Peripherals::new([0; 6]);
    // Disabled (XPD=0 at reset): the seam refuses and a toggle latches nothing.
    assert!(!p.set_analog_comparator_input(true));
    assert!(!p.set_analog_comparator_input(false));
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0, "INT_RAW");
    // Power on (XPD bit 0, DREF level 3). Baseline is low after the calls above.
    p.write32(GPIO_EXT + 0x58, 1 | (3 << 2));
    assert!(p.set_analog_comparator_input(true), "rising cross accepted while powered");
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b110, "POS|ANY latched");
    assert_eq!(p.read32(GPIO_EXT + 0x1d4), 0b110, "INT_ST follows INT_ENA (default all)");
    assert_eq!(p.source_status()[src::GPIO_EXT / 32] & (1 << (src::GPIO_EXT % 32)), 1 << (src::GPIO_EXT % 32), "source 32 published");
    // Masking INT_ENA hides the status/line but keeps raw; INT_CLR clears named bits.
    p.write32(GPIO_EXT + 0x1d8, 0b001);
    assert_eq!(p.read32(GPIO_EXT + 0x1d4), 0);
    assert_eq!(p.source_status()[1] & 1, 0);
    p.write32(GPIO_EXT + 0x1dc, 0b010);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b100, "POS cleared, ANY remains");
    // Falling cross latches NEG|ANY; a same-level call latches nothing new.
    assert!(p.set_analog_comparator_input(true));
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b100);
    assert!(p.set_analog_comparator_input(false));
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0b101);
    p.write32(GPIO_EXT + 0x1dc, 0b111);
    assert_eq!(p.read32(GPIO_EXT + 0x1d0), 0);
    assert!(!p.ana_cmpr.level());
}
