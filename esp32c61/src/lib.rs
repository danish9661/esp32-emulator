//! ESP32-C61: cloned from the C6 crate (see `C61-DELTA.md` for the sourced delta table) — one
//! RV32IMAC core at 160 MHz, 320 KB of unified HP SRAM, a 32 MB flash cache window shared by
//! code and data behind a 512-entry MMU, and no LP core (the always-on LP register blocks are
//! modelled, but no LP hart is pumped).
//!
//! Many digital peripherals are the C3/C6 IP (UART ×3, USB-Serial/JTAG, systimer, timer
//! groups, GPIO, SPI flash controller, SHA/ECC), so their models come from `esp-periph`.
//! Absent on this silicon (no caps define, base macro, interrupt source or clock section in
//! IDF v5.5.4): AES/RSA/DS/HMAC, MCPWM, PCNT, RMT, TWAI, PARLIO, UHCI — those devices are
//! unmounted and their blocks fall to register RAM. The C61 is a CLIC chip
//! (`SOC_INT_CLIC_SUPPORTED` 1, `SOC_INT_PLIC_SUPPORTED` 0, soc_caps.h:132-133): the
//! interrupt front-end is the CLIC at 0x2080_0000 + CLINT_M IDs 3/7, ported from the
//! esp32c5 pattern (see `C61-DELTA.md`).
pub mod board;
pub mod bus;
pub mod net;
pub mod periph;
mod parlio;
pub mod radio;
pub mod sdio;
mod sleep;
pub mod soc;
pub mod wifi;

pub use esp_soc::Stop;
pub use soc::{machine, Machine, C61};

mod ble;

mod ecc;
mod ecdsa;
