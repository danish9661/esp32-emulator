//! ESP32-C5 native UART0 pins: TX = GPIO11, RX = GPIO12 at IO_MUX function 0
//! (IDF v5.5.4 soc/esp32c5/include/soc/uart_pins.h:15-16; FUNC_U0TXD_U0TXD /
//! FUNC_U0RXD_U0RXD = 0 in register/soc/io_mux_reg.h:209,213), matrix signals 6/9
//! (gpio_sig_map.h:16-17,22-23). The C6's native pins (16/17) must not route here.
use esp32c5::periph::Peripherals;

const IO_MUX: u32 = 0x6009_0000;

#[test]
fn c5_native_uart0_routes_gpio11_tx_gpio12_rx() {
    let mut p = Peripherals::new([0; 6]);
    // Pads default to function 0 in the model RAM; RX needs FUN_IE (bit 9) for input.
    p.write32(IO_MUX + 4 * 12, 1 << 9);
    let r = p.uart_route(0);
    assert!(r.transmits_on(11), "native TX GPIO11 (uart_pins.h:16)");
    assert!(!r.transmits_on(16), "the C6 native TX pin 16 does not route on the C5");
    assert_eq!(r.rx_pin, Some(12), "native RX GPIO12 (uart_pins.h:15)");
    // RX pad without FUN_IE: no native input.
    p.write32(IO_MUX + 4 * 12, 0);
    assert_eq!(p.uart_route(0).rx_pin, None);
    // UART1 has no native pins (-1 in uart_pins.h:20-21): nothing routes natively.
    let r1 = p.uart_route(1);
    assert_eq!(r1.tx_pins, 0);
    assert_eq!(r1.rx_pin, None);
}

#[test]
fn c5_uart_pins_entry_matches_the_header() {
    let pins = esp_soc::uart::UartPins::C5;
    let gpio = esp_periph::Gpio::with_layout(29, esp_periph::GpioLayout::C5);
    let mut mux = esp_periph::RegRam::new();
    mux.write(4 * 12, 1 << 9); // GPIO12 pad (mux_base 0 on the C5): FUN_IE, function 0
    let r = pins.route(0, &gpio, &mux, None);
    assert!(r.transmits_on(11));
    assert!(!r.transmits_on(16));
    assert_eq!(r.rx_pin, Some(12));
}
