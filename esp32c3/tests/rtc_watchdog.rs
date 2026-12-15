use esp32c3::periph::Peripherals;
use esp_periph::RST_RTCWDT_SYS;

#[test]
fn c3_mmio_arms_the_rtc_watchdog_at_c3_addresses() {
    // S3/C3 RTC WDT counts at slow_clk/2 (no prescale field in WDTCONFIG0;
    // the ROM wdt_hal_config_stage stores stage-0 timeouts halved), so a
    // HOLD of 10 fires after 20 slow ticks, not 10 (esp-periph rtc_cntl.rs).
    let mut peripherals = Peripherals::new([0; 6]);
    peripherals.write32(0x6000_80a8, 0x50d8_3aa1);
    peripherals.write32(0x6000_8094, 10);
    peripherals.write32(0x6000_8090, (1 << 31) | (3 << 28));
    peripherals.tick(10_000); // Nine slow ticks -> wdt_count 4.
    assert!(!peripherals.rtc.sw_reset);
    peripherals.tick(12_000); // 22_000 cycles total -> 20 slow ticks -> count 10: fires.
    assert!(peripherals.rtc.sw_reset);
    assert_eq!(peripherals.rtc.reset_cause, RST_RTCWDT_SYS);
}
