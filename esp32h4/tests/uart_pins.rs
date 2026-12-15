//! ESP32-H4 native UART0 pins: TX = GPIO24, RX = GPIO23 at IO_MUX function 0
//! (IDF v5.5.4 soc/esp32h4/include/soc/uart_pins.h:15-16), matrix signals
//! U0TXD/U0RXD = 8 (gpio_sig_map.h:18-19). The C5's native pins (11/12) and
//! the C6's (16/17) must not route here. UART1 matrix signals are 11
//! (gpio_sig_map.h:24-25) with no native pins (uart_pins.h:20-21, both -1).
use esp32h4::periph::Peripherals;

const IO_MUX: u32 = 0x6009_2000;

#[test]
fn h4_native_uart0_routes_gpio24_tx_gpio23_rx() {
    let mut p = Peripherals::new([0; 6]);
    // Pads default to function 0 in the model RAM; RX needs FUN_IE (bit 9) for input.
    p.write32(IO_MUX + 4 * 23, 1 << 9);
    let r = p.uart_route(0);
    assert!(r.transmits_on(24), "native TX GPIO24 (uart_pins.h:16)");
    assert!(!r.transmits_on(11) && !r.transmits_on(16), "C5/C6 native TX pins do not route on the H4");
    assert_eq!(r.rx_pin, Some(23), "native RX GPIO23 (uart_pins.h:15)");
    // RX pad without FUN_IE: no native input.
    p.write32(IO_MUX + 4 * 23, 0);
    assert_eq!(p.uart_route(0).rx_pin, None);
    // UART1 has no native pins (-1 in uart_pins.h:20-21): nothing routes natively.
    let r1 = p.uart_route(1);
    assert_eq!(r1.tx_pins, 0);
    assert_eq!(r1.rx_pin, None);
}

#[test]
fn h4_uart_pins_entry_matches_the_header() {
    let pins = esp_soc::uart::UartPins::H4;
    let gpio = esp_periph::Gpio::with_layout(40, esp_periph::GpioLayout::H4);
    let mut mux = esp_periph::RegRam::new();
    mux.write(4 * 23, 1 << 9); // GPIO23 pad (mux_base 0 on the H4): FUN_IE, function 0
    let r = pins.route(0, &gpio, &mux, None);
    assert!(r.transmits_on(24));
    assert!(!r.transmits_on(11) && !r.transmits_on(16));
    assert_eq!(r.rx_pin, Some(23));
}
