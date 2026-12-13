//! GP-SPI slave mode on the S3 mount: the shared `esp_periph::GpSpi` slave seam
//! (esp-periph/src/gpspi.rs) reached through the S3 `Peripherals` MMIO decode —
//! SPI2 at 0x6002_4000 / SPI3 at 0x6002_5000 (IDF v5.5.4
//! soc/esp32s3/register/soc/reg_base.h:38-39), SLAVE_MODE at +0xe0 bit 26
//! (spi_reg.h:1615,1632), W0 at +0x98, INT_ENA/RAW at +0x34/+0x3c, SLAVE1 at +0xe4.
//! The C3/C6 mounts hold the same shared `GpSpi` type, so the model-level seam and
//! these offsets apply there unchanged (esp32c3/src/periph.rs, esp32c6/src/periph.rs).
use esp32s3::periph::Peripherals;

const SPI2: u32 = 0x6002_4000;
const SPI3: u32 = 0x6002_5000;
const CMD_USR: u32 = 1 << 24;
const SLAVE_MODE: u32 = 1 << 26;
const INT_SLAVE: u32 = (1 << 12) | (1 << 11) | (1 << 10); // TRANS_DONE|SLV_WR_BUF_DONE|SLV_RD_BUF_DONE

#[test]
fn spi2_slave_frame_round_trips_through_the_s3_mmio_decode() {
    let mut p = Peripherals::new([0; 6]);
    assert_eq!(p.spi2.slave_host_transfer(&[1, 2]), None, "not a slave yet");
    p.write32(SPI2 + 0x98, 0x4433_2211); // W0 preset
    p.write32(SPI2 + 0xe0, SLAVE_MODE);
    p.write32(SPI2 + 0x34, INT_SLAVE);
    assert_eq!(p.spi2.slave_host_transfer(&[0xa5]), None, "guest has not armed USR");
    p.write32(SPI2, CMD_USR); // guest arm (spi_slave_hal_user_start)
    assert!(p.spi2.slave_armed());
    assert!(!p.spi2.has_pending_transfer(), "slave USR starts no master transfer");
    let miso = p.spi2.slave_host_transfer(&[0xa5, 0x5a, 0x3c, 0x99]).unwrap();
    assert_eq!(miso, [0x11, 0x22, 0x33, 0x44], "preset clocks out as MISO");
    assert_eq!(p.read32(SPI2 + 0x98), 0x993c_5aa5, "MOSI lands in W0");
    assert_eq!(p.read32(SPI2 + 0x3c) & INT_SLAVE, INT_SLAVE, "INT_RAW slave bits latched");
    assert_eq!(p.read32(SPI2 + 0xe4) & 0x3_ffff, 32, "SLAVE1 data bitlen");
    assert_eq!(p.spi2.transfers, 1);
    let raw = p.read32(SPI2 + 0x3c);
    p.write32(SPI2 + 0x38, raw); // INT_CLR
    assert_eq!(p.read32(SPI2 + 0x3c), 0);
}

#[test]
fn spi3_slave_uses_the_same_seam_at_its_own_base() {
    let mut p = Peripherals::new([0; 6]);
    p.write32(SPI3 + 0x98, u32::from_le_bytes([0xde, 0xad, 0xbe, 0xef]));
    p.write32(SPI3 + 0xe0, SLAVE_MODE);
    p.write32(SPI3, CMD_USR);
    let miso = p.spi3.slave_host_transfer(&[1, 2, 3]).unwrap();
    assert_eq!(miso, [0xde, 0xad, 0xbe]);
    assert_eq!(p.read32(SPI3 + 0x98) & 0x00ff_ffff, 0x0003_0201, "MOSI landed in SPI3 W0");
    assert_eq!(p.spi2.transfers, 0, "SPI2 untouched");
}
