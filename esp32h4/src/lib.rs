//! ESP32-H4: **preview-target scaffold** (IDF v5.5.4 lists `esp32h4` under
//! `PREVIEW_TARGETS`, `tools/idf_py_actions/constants.py:55` — see
//! `H4-DELTA.md` for the full identity audit). Two RV32IMAFC HP cores modelled
//! at 96 MHz (the PLL point, 32 MHz XTAL ×3), 320 KB of unified HP SRAM, 16 KB
//! of LP SRAM, a single 32 MB flash cache window shared by code and data, and
//! a standard CLIC behind per-core interrupt matrices. Hart1 exists in the
//! machine held in reset (`CORES = 2`, `core_held` for i > 0): no ROM exists
//! upstream to release it, so hart1 bring-up is a Deferred row, not faked SMP.
//!
//! This crate is cloned from `esp32c5` (the H4 headers are C5-template
//! derived: CLIC, GDMA v2, the C5 GPIO matrix layout, 512-entry MMU);
//! `H4-DELTA.md` lists every C5->H4 delta applied or deliberately deferred.
//! Radios (Wi-Fi/BT/802.15.4/BLE), the SDIO slave, PSRAM and the LP core are
//! **not** modelled: their caps are commented out or absent in IDF v5.5.4
//! (presence is never claimed from commented lines), their register bases do
//! not exist in `reg_base.h`, and there is no mask-ROM ELF to boot against.
//! Host Wi-Fi/BLE/PSRAM attach therefore takes the `esp-soc` trait defaults
//! (an error naming the missing feature).
//!
//! The digital peripherals are mostly the same IP as the C5's (UART,
//! USB-Serial/JTAG, systimer, timer groups, GPIO, SPI flash controller,
//! SHA/AES), so their models come from `esp-periph`. What is new is the
//! system side: dual INTMTX blocks (only core 0's is mounted), PCR at
//! `0x6009_4000`, PMU/LP blocks in the `0x600B_xxxx` window, and the L1 cache
//! controller at `0x6000_8000`.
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
pub use soc::{machine, Machine, H4};

mod ble;

mod ecc;
mod sleep;
