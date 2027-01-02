//! The peripheral IP that Espressif reuses across chips (UART, USB-Serial/JTAG, systimer, timer
//! groups, GPIO, LEDC, MCPWM, RTC_CNTL, SAR ADC, efuse, SYSTEM, SPI_MEM, GDMA, SHA/AES/RSA, I2S,
//! RMT, GP-SPI, I2C, SDMMC, USB-OTG, the RISC-V chips' RNG), one file each, plus the plumbing
//! that mounts them: the `Device` trait every model implements and the `DeviceSet` table a chip
//! fills in once — dispatch, interrupt sources, clock ticks and timer deadlines all come from
//! that one table.
pub mod device;
pub mod mmio;
pub mod regram;
pub mod crypto;
pub mod i2c;
pub mod uart;
pub mod usb_serial_jtag;
pub mod systimer;
pub mod timg;
pub mod gpio;
pub mod ledc;
pub mod mcpwm;
pub mod pcnt;
pub mod rtc_cntl;
pub mod analog;
pub mod sar_adc;
pub mod efuse;
pub mod flash_encrypt;
pub mod system;
pub mod spi_mem;
pub mod sha;
pub mod aes;
pub mod rsa;
pub mod gdma;
pub mod dma2d;
pub mod ppa;
pub mod i2s;
pub mod rmt;
pub mod rmt_compact;
pub mod gpspi;
pub mod spi_nand;
pub mod jpeg;
pub mod rng;
pub mod etm;
pub mod intmtx;
pub mod clic;
pub mod sdmmc;
pub mod sdio;
pub mod usb_otg;
pub mod twai;
pub mod twaifd;

pub use device::{whole_chunks_before, Device, WriteEffect};
pub use mmio::{DeviceSet, Dispatch, Misc, NO_SOURCE};
pub use regram::RegRam;
pub use uart::{Uart, UartLayout};
pub use usb_serial_jtag::UsbSerialJtag;
pub use systimer::Systimer;
pub use timg::{Timer, TimerGroup};
pub use gpio::{Gpio, GpioLayout};
pub use analog::{AdcObservation, AnalogInputs, AnalogSource};
pub use ledc::{Ledc, LedcLayout};
pub use mcpwm::Mcpwm;
pub use pcnt::{Pcnt, PcntLayout};
pub use rtc_cntl::{reset_cause_name, RtcCntl, RST_DEEPSLEEP, RST_POWERON, RST_RTCWDT_CPU, RST_RTCWDT_RTC, RST_RTCWDT_SYS, RST_SW_CPU, RST_SW_SYS};
pub use efuse::{coding34_decode, coding34_encode, coding_repeat_decode, coding_repeat_encode, flash_decrypt_block, flash_encrypt_block, flash_tweaked_key, hardware_key, rsa_pss_sha256_verify, sbv1_abstract, sbv1_feed, sbv2_digest, sbv2_rsa_public_key_digest, sbv2_verify_rsa, sbv2_verify_rsa_with_block_digest, Efuse};
pub use flash_encrypt::{efuse_flash_crypt_cnt, efuse_flash_encryption_enabled, efuse_key_purpose, efuse_secure_boot_aggressive_revoke_enabled, efuse_secure_boot_enabled, efuse_secure_boot_sha384_enabled, efuse_xts_key, xts_aes_crypt, EfuseSecurityLayout, FlashEncrypt, XtsLayout, EFUSE_SEC_LAYOUT_4BIT, EFUSE_SEC_LAYOUT_C5, EFUSE_SEC_LAYOUT_C61, KEY_BLOCK_BASES, KEY_PURPOSE_XTS_AES_128, KEY_PURPOSE_XTS_AES_256_1, KEY_PURPOSE_XTS_AES_256_2, XTS_LAYOUT_SPI_MEM, XTS_LAYOUT_STANDALONE_64, XTS_LAYOUT_STANDALONE_C3};
pub use system::SystemRegs;
pub use spi_mem::{flash_jedec, opi_psram_density, DirtyMem, SpiMem};
pub use sha::{Sha, Sha512};
pub use aes::Aes;
pub use rsa::Rsa;
pub use gdma::{read_desc, DmaDesc, Gdma, GdmaInCh, GdmaOutCh, DMA_ADDR_BASE, GDMA_CHANNELS, GDMA_CH_STRIDE};
pub use i2s::I2s;
pub use rmt::{Rmt, RmtTxCh, RMT_MEM_WORDS};
pub use gpspi::{GpSpi, GpSpiTransfer};
pub use twai::{CanFrame, Twai};
pub use twaifd::TwaiFd;
pub use rng::Rng;
pub use etm::{Etm, EtmEvent, EtmLayout, EtmTask};
pub use sdio::{DmaMem, SdioSlave};

/// Clocks the shared IP is specified against; the CPU clock differs per chip and is a parameter.
pub const APB_HZ: u64 = 80_000_000;
pub const XTAL_HZ: u64 = 40_000_000;
pub const SYSTIMER_HZ: u64 = 16_000_000;
pub const RTC_SLOW_HZ: u64 = 150_000;
#[doc(hidden)] pub use mmio::{__divider, __ClockDomain, __ClockTree, __Dividers};

mod clocked_queue;
pub mod regi2c;
pub use regi2c::Regi2c;
