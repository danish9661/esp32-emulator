//! H4 GPIO matrix at its silicon offsets: FUNCn_IN_SEL_CFG at +0x2d4 and FUNCn_OUT_SEL_CFG
//! at +0xad4 (gpio_reg.h:2787,6141), IO_MUX pads from +0x0 (io_mux_reg.h:155), the 256
//! software-signal reset fill, and routing through `ChipPins::C5`.
use esp_soc::pins::ChipPins;

const GPIO: u32 = 0x6009_3000;
const IO_MUX: u32 = 0x6009_2000;

#[test]
fn h4_matrix_registers_live_at_c5_offsets() {
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    let b = &mut m.bus;
    assert_eq!(b.periph.gpio.layout, esp_periph::GpioLayout::C5);
    assert_eq!(b.periph.gpio.func_out_sel[5], 256, "reset fill is the software signal (gpio_reg.h:6142)");
    // FUNC5_OUT_SEL_CFG at +0xad4 + 5*4 (gpio_reg.h:6141); signal 64 is RMT_SIG_OUT0 (gpio_sig_map.h:117).
    b.periph.write32(GPIO + 0xad4 + 4 * 5, 64);
    assert_eq!(b.periph.read32(GPIO + 0xad4 + 4 * 5), 64);
    assert_eq!(b.periph.gpio.func_out_sel[5], 64);
    // FUNC64_IN_SEL_CFG at +0x2d4 + 64*4 (gpio_reg.h:2787): SIG_IN_SEL bit 8 + pin 5 (:2818).
    b.periph.write32(GPIO + 0x2d4 + 4 * 64, 0x100 | 5);
    assert_eq!(b.periph.read32(GPIO + 0x2d4 + 4 * 64), 0x100 | 5);
    assert_eq!(b.periph.gpio.func_in_sel[64], 0x100 | 5);
    // The C6 offsets are reserved space on this layout: writes there do not drive the matrix.
    b.periph.write32(GPIO + 0x554 + 4 * 5, 7);
    assert_eq!(b.periph.gpio.func_out_sel[5], 64);
    assert_eq!(b.periph.read32(GPIO + 0x554 + 4 * 5), 7, "parked in register RAM");
}

#[test]
fn h4_routing_uses_the_zero_based_io_mux_pads() {
    let mut m = esp32h4::machine([0; 6], 4 << 20);
    let b = &mut m.bus;
    // GPIO5's pad word is at IO_MUX +0x14 on the H4 (pads from +0x0, io_mux_reg.h:155):
    // function 1 (GPIO, MCU_SEL bits 14:12) + FUN_IE (bit 9).
    b.periph.write32(IO_MUX + 4 * 5, 1 << 12 | 1 << 9);
    // RMT output signal 64 routed to pin 5 through the H4 matrix offset.
    b.periph.write32(GPIO + 0xad4 + 4 * 5, 64);
    let routes = ChipPins::C5.routes(&b.periph.gpio, &b.periph.io_mux);
    assert!(routes.matrix_output(5, 64), "pin 5 pad at +0x14 carries signal 64");
    assert_eq!(routes.output_pins(64).collect::<Vec<_>>(), vec![5]);
    // The cloned +4-based pad would be pin 6's word: routing there does not reach pin 5.
    b.periph.write32(IO_MUX + 4 * 5, 0);
    b.periph.write32(IO_MUX + 4 + 4 * 5, 1 << 12 | 1 << 9);
    let routes = ChipPins::C5.routes(&b.periph.gpio, &b.periph.io_mux);
    assert!(!routes.matrix_output(5, 64), "the +4 word is pin 6 on the H4, not pin 5");
    // Software (latch) drive via signal 256 on pin 5, pad restored.
    b.periph.write32(IO_MUX + 4 * 5, 1 << 12);
    b.periph.write32(GPIO + 0xad4 + 4 * 5, 256);
    b.periph.gpio.enable |= 1 << 5;
    b.periph.gpio.out |= 1 << 5;
    let routes = ChipPins::C5.routes(&b.periph.gpio, &b.periph.io_mux);
    assert_eq!(routes.software_output(5), Some(true));
    // RMT input signal 64 from pin 5 (SIG_IN_SEL bit 8, gpio_reg.h:2818).
    b.periph.write32(IO_MUX + 4 * 5, 1 << 12 | 1 << 9);
    b.periph.write32(GPIO + 0x2d4 + 4 * 64, 0x100 | 5);
    let routes = ChipPins::C5.routes(&b.periph.gpio, &b.periph.io_mux);
    assert_eq!(routes.input_pin(64), Some(5));
    assert_eq!(routes.matrix_input(64), Some(5));
}
