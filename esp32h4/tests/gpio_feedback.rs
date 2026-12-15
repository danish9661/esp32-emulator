const GPIO: u32 = 0x6009_3000;
const CPU_HZ: u64 = 96_000_000; // H4 PLL point (clk_tree_defs.h:77); shim const for the shared test
macro_rules! machine {
    () => {
        esp32h4::machine([0; 6], 4 << 20)
    };
}
include!("../../tests/gpio_feedback.rs");
