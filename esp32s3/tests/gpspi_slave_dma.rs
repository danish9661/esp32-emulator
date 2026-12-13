//! GP-SPI slave DMA streaming on the S3: the shared `esp_periph::GpSpi` slave-DMA
//! buffers (esp-periph/src/gpspi.rs) driven by the S3 bus pump
//! (`bus::dma::gpspi_slave_dma_one`, mirroring classic `spi_slave_dma_step`) through
//! real GDMA OUT/IN descriptor chains on trigger 0 (SPI2). Registers per IDF v5.5.4
//! soc/esp32s3/register/soc/spi_reg.h: DMA_CONF 0x30 (DMA_TX_ENA 28:767-772,
//! DMA_RX_ENA 27:773-778), MS_DLEN 0x1c:408-417, SLV_RD_DMA_DONE bit 8 /
//! SLV_WR_DMA_DONE bit 9 (:1160-1173), SLAVE 0xe0 bit 26 (:1615,1632), SLAVE1 0xe4
//! SLV_DATA_BITLEN [17:0] (:1693-1711). No CMD_DEFINE on this chip, so USR arm +
//! DMA enables + started GDMA links are the whole gate.
use emu_core::Bus as _;
use esp32s3::bus::{SocBus, DRAM_LOW};

const SPI2: u32 = 0x6002_4000;
const GDMA: u32 = 0x6003_f000;
const TX_DESC: u32 = DRAM_LOW + 0x1000;
const TX_BUF: u32 = DRAM_LOW + 0x1100;
const RX_DESC: u32 = DRAM_LOW + 0x1200;
const RX_BUF: u32 = DRAM_LOW + 0x1300;
const SLAVE_DMA_BITS: u32 = (1 << 12) | (1 << 9) | (1 << 8); // TRANS_DONE|SLV_WR_DMA_DONE|SLV_RD_DMA_DONE

fn preset(i: usize) -> u8 { (i as u8) ^ 0x5a }
fn mosi(i: usize) -> u8 { (i as u8).wrapping_mul(7).wrapping_add(1) }

/// One 256-byte OUT descriptor (EOF, owner DMA, AUTO_WRBACK on the channel) and one
/// 256-byte IN descriptor, both linked into GDMA channel 0 on trigger 0 (SPI2),
/// exactly the starts IDF's slave-DMA prepare performs.
fn arm_dma_chains(bus: &mut SocBus) {
    for i in 0..256 { bus.write8(TX_BUF + i as u32, preset(i)).unwrap(); }
    bus.write32(TX_DESC, 256 | (256 << 12) | (1 << 30) | (1 << 31)).unwrap();
    bus.write32(TX_DESC + 4, TX_BUF).unwrap();
    bus.write32(TX_DESC + 8, 0).unwrap();
    bus.write32(RX_DESC, 256 | (1 << 31)).unwrap();
    bus.write32(RX_DESC + 4, RX_BUF).unwrap();
    bus.write32(RX_DESC + 8, 0).unwrap();
    bus.write32(GDMA + 0x48, 0).unwrap(); // IN PERI_SEL: SPI2 (trigger 0)
    bus.write32(GDMA + 0x20, (1 << 22) | (RX_DESC & 0xf_ffff)).unwrap(); // IN_LINK START
    bus.write32(GDMA + 0x60, 1 << 2).unwrap(); // OUT_CONF0: AUTO_WRBACK
    bus.write32(GDMA + 0xa8, 0).unwrap(); // OUT PERI_SEL: SPI2 (trigger 0)
    bus.write32(GDMA + 0x80, (1 << 21) | (TX_DESC & 0xf_ffff)).unwrap(); // OUT_LINK START
}

#[test]
fn slave_dma_frame_streams_256_bytes_through_gdma_descriptors() {
    let mut bus = SocBus::new(1024, 1024, [0; 6]);
    arm_dma_chains(&mut bus);
    bus.write32(SPI2 + 0x30, (1 << 28) | (1 << 27)).unwrap(); // DMA_CONF: TX|RX ENA
    bus.write32(SPI2 + 0x1c, 256 * 8 - 1).unwrap(); // MS_DLEN
    bus.write32(SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE
    bus.write32(SPI2 + 0x34, SLAVE_DMA_BITS).unwrap();
    bus.write32(SPI2, 1 << 24).unwrap(); // USR arm: the bus stages the OUT preset now
    assert!(!bus.periph.spi2.slave_dma_prepare_needed(), "preset staged at USR arm");
    assert!(!bus.periph.gdma.out[0].running && bus.periph.gdma.out[0].desc == 0, "OUT chain consumed by the gather");
    assert_eq!(bus.read32(TX_DESC).unwrap() >> 31, 0, "OUT descriptor handed back (AUTO_WRBACK)");
    assert_ne!(bus.read32(TX_DESC).unwrap() & (1 << 30), 0, "OUT SUC_EOF kept");

    let frame: Vec<u8> = (0..256).map(mosi).collect();
    let miso = bus.periph.spi2.slave_host_transfer(&frame).unwrap();
    assert_eq!(miso, (0..256).map(preset).collect::<Vec<_>>(), "preset MISO verbatim, past the PIO window");
    assert_eq!(bus.periph.spi2.int_raw & SLAVE_DMA_BITS, SLAVE_DMA_BITS, "TRANS_DONE|WR_DMA|RD_DMA");
    assert_eq!(bus.periph.spi2.int_raw & ((1 << 11) | (1 << 10)), 0, "no *_BUF_DONE bits in DMA mode");
    assert_eq!(bus.read32(SPI2 + 0xe4).unwrap() & 0x3_ffff, 256 * 8, "SLAVE1 bitlen uncapped");

    bus.tick(64); // the pump scatters the staged MOSI through the IN chain
    let got: Vec<u8> = (0..256).map(|i| bus.read8(RX_BUF + i as u32).unwrap()).collect();
    assert_eq!(got, frame, "MOSI streamed into the guest DMA buffer");
    let rxw0 = bus.read32(RX_DESC).unwrap();
    assert_eq!(rxw0 >> 31, 0, "IN descriptor handed back");
    assert_eq!((rxw0 >> 12) & 0xfff, 256, "IN length writeback");
    assert_ne!(rxw0 & (1 << 30), 0, "IN SUC_EOF writeback");
    let c = bus.periph.gdma.inp[0];
    assert_eq!((c.int_raw & 3, c.eof_desc, c.running), (3, RX_DESC, false), "IN_DONE|IN_SUC_EOF");
}

#[test]
fn slave_frame_without_dma_stays_on_the_pio_window() {
    let mut bus = SocBus::new(1024, 1024, [0; 6]);
    bus.write32(SPI2 + 0x98, 0x4433_2211).unwrap(); // W0 preset
    bus.write32(SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE, DMA_CONF TX/RX clear
    bus.write32(SPI2 + 0x1c, 100 * 8 - 1).unwrap(); // MS_DLEN must not uncap the PIO path
    bus.write32(SPI2, 1 << 24).unwrap();
    let frame: Vec<u8> = (0..100).map(|i| i as u8).collect();
    let miso = bus.periph.spi2.slave_host_transfer(&frame).unwrap();
    assert_eq!(miso.len(), 64, "PIO window caps the frame");
    assert_eq!(miso[..4], [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(bus.read32(SPI2 + 0x98).unwrap(), u32::from_le_bytes([0, 1, 2, 3]), "first MOSI word in W0");
    assert_eq!(bus.read32(SPI2 + 0xe4).unwrap() & 0x3_ffff, 64 * 8);
    assert!(bus.periph.spi2.take_slave_dma_rx().is_none(), "nothing staged for DMA");
    bus.tick(64); // the pump stays idle: zero work, no GDMA channel touched
    assert_eq!(bus.periph.gdma.out[0].int_raw, 0);
    assert_eq!(bus.periph.gdma.inp[0].int_raw, 0);
}
