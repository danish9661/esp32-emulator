//! ESP32-H2: one RV32IMAC core at 96 MHz, 320 KB of unified HP SRAM, 4 KB of LP SRAM, a
//! single 16 MB flash cache window shared by code and data, and the BLE + IEEE 802.15.4
//! combo radio that is this chip's reason to exist. There is no Wi-Fi, no SDIO slave, no
//! LP UART and no LP core on the H2 (see `H2-DELTA.md`); the always-on LP blocks that do
//! exist (LP_CLKRST, LP_AON, LP_TIMER, LP_WDT) hold what used to be in RTC_CNTL.
//!
//! The digital peripherals are mostly the same IP as the C6's (UART, USB-Serial/JTAG,
//! systimer, timer groups, GPIO, SPI flash controller, SHA/AES/RSA), so their models come
//! from `esp-periph`, with the H2 bases, interrupt numbering and clock point applied in
//! `periph.rs`. PCR (peripheral clocks and resets) and PMU replace SYSTEM and RTC_CNTL,
//! a PLIC front-end sits on the interrupt matrix, and the L1 cache has its own register
//! block.
pub mod board;
pub mod bus;
pub mod net;
pub mod periph;
mod parlio;
pub mod radio;
mod sleep;
pub mod soc;
pub mod wifi;

pub use esp_soc::Stop;
pub use soc::{machine, Machine, H2};

mod ble;

mod ecc;
