const GPIO: u32 = 0x6009_1000;
const CPU_HZ: u64 = 96_000_000;   // the H21's CPU clock (periph::CPU_HZ)
macro_rules! machine {
    () => {
        esp32h21::machine([0; 6], 4 << 20)
    };
}
include!("../../tests/gpio_feedback.rs");
