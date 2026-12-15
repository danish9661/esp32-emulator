//! ESP32-H21: one RV32IMAC core at 96 MHz, 320 KB of unified HP SRAM, 4 KB of LP SRAM, a
//! single 16 MB flash cache window shared by code and data, 26 GPIOs on the C5-generation
//! GPIO register map, and the H-series platform peripheral set (PCR + PMU, PLIC front-end,
//! L1 cache block). This crate is a clone of `esp32h2` with the H21-sourced deltas of
//! `H21-DELTA.md` applied; everything the H21 headers do not prove (notably the radio —
//! its caps are commented out in IDF v5.5.4) is kept from the H2 clone as a Deferred row
//! there and is **not** a claim about H21 silicon. There is no Wi-Fi MAC (no
//! `SOC_WIFI_SUPPORTED` in either caps file); the cloned SDIO-slave absence, LP-UART
//! absence and disabled LP-core pump are likewise Deferred rows, not proven absences.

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
pub use soc::{machine, Machine, H21};

mod ble;

mod ecc;
