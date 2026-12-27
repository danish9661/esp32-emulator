//! C6 LP-peripheral register cells, as modelled (`esp32c6/src/periph.rs`):
//! LP_UART (`LpUart`, TX-only instant-drain), LP_WDT (inside `LpSys` register RAM),
//! and LP_I2C, which has no device mounted in the `device_set!` table — its
//! registers are dead (named gap below) and reads return the unmounted-block
//! value. Bases/offsets: IDF v5.5.4 soc/esp32c6/register/soc/reg_base.h:66-68
//! (LP_UART 0x600B1400, LP_I2C 0x600B1800, LP_WDT 0x600B1C00), lp_uart_reg.h
//! (FIFO +0x00, INT_RAW +0x04, INT_ENA +0x0c, INT_CLR +0x10, STATUS +0x1c),
//! lp_i2c_reg.h (SCL_LOW_PERIOD +0x00, CTR +0x04, INT_RAW +0x20),
//! lp_wdt_reg.h (CONFIG0 +0x00, INT_RAW +0x24, INT_ENA +0x2c, DATE +0x3fc).
use emu_core::Bus as _;
use esp32c6::bus::SocBus;

const LP_UART: u32 = 0x600B_1400;
const LP_I2C: u32 = 0x600B_1800;
const LP_WDT: u32 = 0x600B_1C00;

#[test]
fn lp_uart_reset_fifo_int_and_status() {
    let mut b = SocBus::new(1024, [0; 6]);
    // Reset: RX FIFO empty (reads 0), TXFIFO_EMPTY set, STATUS idle/empty.
    assert_eq!(b.read32(LP_UART).unwrap(), 0, "RX FIFO empty: no host input routed here");
    assert_eq!(b.read32(LP_UART + 0x04).unwrap(), 1 << 1, "INT_RAW: TXFIFO_EMPTY only");
    assert_eq!(b.read32(LP_UART + 0x1c).unwrap(), 0xe000_c000, "STATUS: txfifo_cnt 0, idle levels");
    // Enable TX_DONE (bit 14), write one byte: it drains straight to tx_out.
    b.write32(LP_UART + 0x0c, 1 << 14).unwrap();
    b.write32(LP_UART, b'A' as u32).unwrap();
    assert_eq!(b.periph.lp_uart.tx_out, [b'A']);
    let raw = b.read32(LP_UART + 0x04).unwrap();
    assert_eq!(raw, (1 << 14) | (1 << 1), "TX_DONE latched, FIFO still empty (instant drain)");
    assert_eq!(b.read32(LP_UART + 0x08).unwrap(), 1 << 14, "INT_ST = raw & ena");
    assert_eq!(b.read32(LP_UART + 0x1c).unwrap(), 0xe000_c000, "STATUS still reports empty");
    b.write32(LP_UART + 0x10, 1 << 14).unwrap(); // INT_CLR
    assert_eq!(b.read32(LP_UART + 0x04).unwrap(), 1 << 1);
    assert_eq!(b.read32(LP_UART + 0x08).unwrap(), 0);
    b.write32(LP_UART, b'B' as u32).unwrap();
    assert_eq!(b.periph.lp_uart.tx_out, [b'A', b'B']);
}

#[test]
fn lp_wdt_config_storage_and_date() {
    let mut b = SocBus::new(1024, [0; 6]);
    const KEY: u32 = 0x50d8_3aa1;
    // Write-protected until WPROTECT (+0x18) holds KEY.
    assert_eq!(b.read32(LP_WDT).unwrap(), 0, "CONFIG0 reset value");
    b.write32(LP_WDT, 0x8000_0001).unwrap();
    assert_eq!(b.read32(LP_WDT).unwrap(), 0, "locked CONFIG0 ignores writes");
    b.write32(LP_WDT + 0x18, KEY).unwrap();
    b.write32(LP_WDT + 0x04, 10).unwrap(); // STG0_HOLD
    b.write32(LP_WDT + 0x08, 5).unwrap();  // STG1_HOLD
    // Stage 0 = interrupt (1), stage 1 = reset SYS (3), WDT_EN (bit 31).
    b.write32(LP_WDT, (1 << 31) | (1 << 28) | (3 << 25)).unwrap();
    b.write32(LP_WDT + 0x2c, 1 << 31).unwrap(); // INT_ENA
    b.write32(LP_WDT + 0x24, 0xff).unwrap();    // INT_RAW is hardware-set only
    assert_eq!(b.read32(LP_WDT + 0x24).unwrap(), 0);
    assert_eq!(b.read32(LP_WDT + 0x3fc).unwrap(), 0x2207_0400, "LP_WDT DATE");
    // Feed before stage 0 expires restarts countdown.
    esp_periph::Device::tick(&mut b.periph.lpsys, 9);
    assert_eq!(b.read32(LP_WDT + 0x24).unwrap(), 0);
    b.write32(LP_WDT + 0x14, 1 << 31).unwrap(); // FEED
    esp_periph::Device::tick(&mut b.periph.lpsys, 9);
    assert_eq!(b.read32(LP_WDT + 0x24).unwrap(), 0, "feed restarted stage 0");
    // Stage 0 expires -> INT_RAW bit 31 and INT_ST set; INT_CLR clears it.
    esp_periph::Device::tick(&mut b.periph.lpsys, 1);
    assert_eq!(b.read32(LP_WDT + 0x24).unwrap(), 1 << 31);
    assert_eq!(b.read32(LP_WDT + 0x28).unwrap(), 1 << 31);
    b.write32(LP_WDT + 0x30, 1 << 31).unwrap(); // INT_CLR
    assert_eq!(b.read32(LP_WDT + 0x24).unwrap(), 0);
    // Stage 1 expires unfed -> requests RST_RTCWDT_SYS.
    assert!(!b.periph.lpsys.sw_reset);
    esp_periph::Device::tick(&mut b.periph.lpsys, 5);
    assert!(b.periph.lpsys.sw_reset);
    assert_eq!(b.periph.lpsys.reset_cause, esp_periph::RST_RTCWDT_SYS);
}

#[test]
fn lp_i2c_mounted_controller_semantics() {
    let mut b = SocBus::new(1024, [0; 6]);
    // LP_I2C is mounted on block 0xb1 @ 0x800..=0xbff (0x600B_1800) using the shared I2c controller.
    b.write32(LP_I2C + 0x00, 0x123).unwrap();
    assert_eq!(b.read32(LP_I2C + 0x00).unwrap(), 0x123, "SCL_LOW_PERIOD round-trip");
    // INT_RAW (+0x20) is driven by controller state, not plain storage.
    b.write32(LP_I2C + 0x20, 0xffff_ffff).unwrap();
    assert_eq!(b.read32(LP_I2C + 0x20).unwrap(), 0, "INT_RAW is hardware-set only");
    // CTR.TRANS_START (bit 5) self-clears.
    b.write32(LP_I2C + 0x04, (1 << 4) | (1 << 5)).unwrap();
    assert_eq!(b.read32(LP_I2C + 0x04).unwrap() & (1 << 5), 0, "TRANS_START self-clears");
}
