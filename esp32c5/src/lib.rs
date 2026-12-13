//! ESP32-C5: one RV32IMAC core modelled at 240 MHz (the IDF default point, see
//! `periph::CPU_HZ`), 384 KB of unified HP SRAM,
//! 16 KB of LP SRAM, a single 32 MB flash cache window shared by code and data, plus
//! the LP core: a second RV32IMAC hart in the LP SRAM at 16 MHz, pumped from the bus tick
//! (`bus::SocBus::pump_lp`), started and interrupted through the PMU like IDF's
//! `ulp_lp_core_run` drives it. This crate is cloned from `esp32c6`; `C5-DELTA.md` lists
//! every C6->C5 delta applied or deliberately deferred as unverified (notably the
//! 5 GHz Wi-Fi support).
//!
//! The digital peripherals are mostly the same IP as the C3's (UART, USB-Serial/JTAG, systimer,
//! timer groups, GPIO, SPI flash controller, SHA/AES/RSA), so their models come from
//! `esp-periph`. What is new is the system side: PCR (peripheral clocks and resets) and PMU
//! replace SYSTEM and RTC_CNTL, the always-on LP blocks (LP_CLKRST, LP_AON, LP_TIMER, LP_WDT)
//! hold what used to be in RTC_CNTL, a standard CLIC at 0x2080_0000 sits behind the interrupt
//! matrix (external line n is CLIC ID n+16), and the L1 cache has its own register block.
pub mod board;
pub mod bus;
pub mod net;
pub mod periph;
mod parlio;
pub mod radio;
pub mod sdio;
pub mod soc;
pub mod wifi;

pub use esp_soc::Stop;
pub use soc::{machine, Machine, C5};

mod ble;

mod ecc;
mod sleep;
