//! GP-SPI slave HD command decode on the S3 mount: the shared `esp_periph::GpSpi` HD
//! seam (esp-periph/src/gpspi.rs, fixed commands 1..A, no CMD_DEFINE on this chip)
//! reached through the S3 `Peripherals` MMIO decode (SPI2 0x6002_4000, IDF v5.5.4
//! soc/esp32s3/register/soc/reg_base.h:38) and, for the DMA commands, the S3 bus pump
//! (`bus::dma::gpspi_slave_dma_one`, the same staging the FD slave-DMA path uses).
//! HD guest config per `spi_slave_hd_hal_init`: SLAVE 0xe0 SLAVE_MODE bit 26
//! (spi_reg.h:1615,1632), USER 0x10 DOUTDIN=0 + USR_COMMAND|ADDR|DUMMY bits 31/30/29
//! (:198-219,339-346), USER1 0x14 addr-bitlen/dummy-cyclelen (:348-383), USER2 0x18
//! command-bitlen (:386-392), DMA_CONF 0x30 DMA_SLV_SEG_TRANS_EN bit 18 (:802-807),
//! SLAVE1 0xe4 LAST_ADDR [31:26]/LAST_COMMAND [25:18]/DATA_BITLEN [17:0] (:1693-1711).
use emu_core::Bus as _;
use esp32s3::bus::{SocBus, DRAM_LOW};
use esp32s3::periph::Peripherals;
use esp_periph::gpspi::{HdLaneFrame, HdLaneSegment};

const SPI2: u32 = 0x6002_4000;
const GDMA: u32 = 0x6003_f000;
const TX_DESC: u32 = DRAM_LOW + 0x1000;
const TX_BUF: u32 = DRAM_LOW + 0x1100;
const RX_DESC: u32 = DRAM_LOW + 0x1200;
const RX_BUF: u32 = DRAM_LOW + 0x1300;
const LEN: usize = 16;

/// HD guest phase config: 8-bit command/address/dummy, DOUTDIN=0 (halfduplex).
fn hd_config(p: &mut Peripherals) {
    p.write32(SPI2 + 0xe0, 1 << 26); // SLAVE_MODE
    p.write32(SPI2 + 0x10, (1 << 31) | (1 << 30) | (1 << 29)); // USR_COMMAND|ADDR|DUMMY
    p.write32(SPI2 + 0x14, (7 << 27) | 7); // 8-bit address, 8 dummy clocks
    p.write32(SPI2 + 0x18, 7 << 28); // 8-bit command
    p.write32(SPI2 + 0x30, 1 << 18); // DMA_SLV_SEG_TRANS_EN (no DMA_TX/RX_ENA: PIO window)
    p.write32(SPI2 + 0x34, (1 << 12) | (1 << 11) | (1 << 10)); // TRANS_DONE|WR_BUF|RD_BUF inten
}

#[test]
fn spi2_hd_wrbuf_rdbuf_round_trip_through_the_s3_mmio_decode() {
    let mut p = Peripherals::new([0; 6]);
    p.write32(SPI2 + 0x98, 0x4433_2211); // W0 preset
    hd_config(&mut p);
    assert!(p.spi2.slave_hd_mode() && !p.spi2.slave_armed(), "HD guest, no USR arm");
    // WRBUF 0x01, byte addr 2, dummy, payload: lands in W0 at offset 2 via the FD seam dispatch.
    let miso = p.spi2.slave_host_transfer(&[0x01, 0x02, 0x00, 0xde, 0xad]).unwrap();
    assert_eq!(miso, [0, 0], "WRBUF returns zero clocks");
    assert_eq!(p.read32(SPI2 + 0x98), 0xadde_2211, "payload at W0 byte addr 2");
    let s1 = p.read32(SPI2 + 0xe4);
    assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x01, 2, 16), "SLAVE1 LAST_COMMAND/ADDR/DATA_BITLEN");
    assert_eq!(p.read32(SPI2 + 0x3c) & ((1 << 12) | (1 << 11)), (1 << 12) | (1 << 11), "TRANS_DONE|SLV_WR_BUF_DONE");
    // RDBUF 0x02: the preset at byte addr 2 clocks back out.
    let miso = p.spi2.slave_host_transfer_hd(&[0x02, 0x02, 0x00, 0, 0]).unwrap();
    assert_eq!(miso, [0xde, 0xad]);
    let s1 = p.read32(SPI2 + 0xe4);
    assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f), (0x02, 2), "LAST_COMMAND=RDBUF, LAST_ADDR held");
    assert_ne!(p.read32(SPI2 + 0x3c) & (1 << 10), 0, "SLV_RD_BUF_DONE");
    assert_eq!(p.spi2.transfers, 2);
}

#[test]
fn spi2_hd_qio_modifiers_round_trip_logical_payload_through_the_s3_mmio_decode() {
    // QIO addr+data modifiers (0xA0, spi_ll.h:1619-1623): logical-seam layout is
    // unchanged -- cmd byte carries the modifier, addr/dummy/payload bytes follow.
    let mut p = Peripherals::new([0; 6]);
    p.write32(SPI2 + 0x98, 0x4433_2211);
    hd_config(&mut p);
    let miso = p.spi2.slave_host_transfer(&[0xa1, 0x02, 0x00, 0xde, 0xad]).unwrap(); // WRBUF|QIO
    assert_eq!(miso, [0, 0]);
    assert_eq!(p.read32(SPI2 + 0x98), 0xadde_2211, "QIO WRBUF payload at W0 byte addr 2");
    let s1 = p.read32(SPI2 + 0xe4);
    assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0xa1, 2, 16), "LAST_COMMAND=WRBUF|QIO");
    assert_eq!(p.read32(SPI2 + 0x3c) & ((1 << 12) | (1 << 11)), (1 << 12) | (1 << 11), "TRANS_DONE|SLV_WR_BUF_DONE");
    let miso = p.spi2.slave_host_transfer_hd(&[0xa2, 0x02, 0x00, 0, 0]).unwrap(); // RDBUF|QIO
    assert_eq!(miso, [0xde, 0xad]);
    assert_eq!((p.read32(SPI2 + 0xe4) >> 18) & 0xff, 0xa2, "LAST_COMMAND=RDBUF|QIO");
    assert_ne!(p.read32(SPI2 + 0x3c) & (1 << 10), 0, "SLV_RD_BUF_DONE");
    // DIO data-only WRBUF (0x11) lands the same way.
    let miso = p.spi2.slave_host_transfer_hd(&[0x11, 0x00, 0x00, 0x7e]).unwrap();
    assert_eq!(miso, [0]);
    assert_eq!(p.read32(SPI2 + 0x98), 0xadde_227e, "DIO WRBUF payload at W0 byte addr 0");
    assert_eq!((p.read32(SPI2 + 0xe4) >> 18) & 0xff, 0x11, "LAST_COMMAND=WRBUF|DIO-data");
}

fn preset(i: usize) -> u8 { (i as u8) ^ 0x5a }
fn payload(i: usize) -> u8 { (i as u8).wrapping_mul(7).wrapping_add(1) }

#[test]
fn spi2_hd_rddma_wrdma_stream_through_the_bus_gdma_pump() {
    let mut bus = SocBus::new(1024, 1024, [0; 6]);
    bus.write32(SPI2 + 0x30, (1 << 18) | (1 << 28) | (1 << 27)).unwrap(); // seg + DMA_TX|RX_ENA
    bus.write32(SPI2 + 0x1c, (LEN * 8 - 1) as u32).unwrap(); // MS_DLEN: pump preset gather length
    bus.write32(SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE
    bus.write32(SPI2 + 0x10, (1 << 31) | (1 << 30) | (1 << 29)).unwrap(); // HD phases, DOUTDIN=0
    bus.write32(SPI2 + 0x14, (7 << 27) | 7).unwrap();
    bus.write32(SPI2 + 0x18, 7 << 28).unwrap();
    bus.write32(SPI2 + 0x34, (1 << 12) | (1 << 9) | (1 << 8)).unwrap(); // TRANS|WR_DMA|RD_DMA inten
    // GDMA OUT/IN chains on trigger 0 (SPI2), started exactly as the FD slave-DMA test arms
    // them; the link-start writes run the pump, which now stages without any USR arm.
    for i in 0..LEN { bus.write8(TX_BUF + i as u32, preset(i)).unwrap(); }
    bus.write32(TX_DESC, (LEN | (LEN << 12) | (1 << 30) | (1 << 31)) as u32).unwrap();
    bus.write32(TX_DESC + 4, TX_BUF).unwrap(); bus.write32(TX_DESC + 8, 0).unwrap();
    bus.write32(RX_DESC, LEN as u32 | (1 << 31)).unwrap();
    bus.write32(RX_DESC + 4, RX_BUF).unwrap(); bus.write32(RX_DESC + 8, 0).unwrap();
    bus.write32(GDMA + 0x48, 0).unwrap(); // IN PERI_SEL: SPI2
    bus.write32(GDMA + 0x20, (1 << 22) | (RX_DESC & 0xf_ffff)).unwrap(); // IN_LINK START
    bus.write32(GDMA + 0x60, 1 << 2).unwrap(); // OUT_CONF0: AUTO_WRBACK
    bus.write32(GDMA + 0xa8, 0).unwrap(); // OUT PERI_SEL: SPI2
    bus.write32(GDMA + 0x80, (1 << 21) | (TX_DESC & 0xf_ffff)).unwrap(); // OUT_LINK START: pump stages preset
    assert!(!bus.periph.spi2.slave_dma_prepare_needed(), "preset staged by the pump at link start, no USR arm");
    assert!(!bus.periph.spi2.slave_armed());

    // RDDMA 0x04: command, addr, dummy, then LEN master clocks out the GDMA preset.
    let mut frame = vec![0x04, 0x00, 0x00];
    frame.resize(3 + LEN, 0);
    let miso = bus.periph.spi2.slave_host_transfer(&frame).unwrap();
    assert_eq!(miso, (0..LEN).map(preset).collect::<Vec<_>>(), "GDMA preset as MISO");
    assert_eq!(bus.periph.spi2.int_raw & ((1 << 12) | (1 << 9) | (1 << 8)), (1 << 12) | (1 << 8), "TRANS_DONE|SLV_RD_DMA_DONE");
    let s1 = bus.read32(SPI2 + 0xe4).unwrap();
    assert_eq!(((s1 >> 18) & 0xff, s1 & 0x3_ffff), (0x04, (LEN * 8) as u32), "LAST_COMMAND=RDDMA, bitlen");

    // WRDMA 0x03: payload stages for the GDMA IN scatter the pump drains on tick.
    let mut frame = vec![0x03, 0x00, 0x00];
    frame.extend((0..LEN).map(payload));
    let miso = bus.periph.spi2.slave_host_transfer(&frame).unwrap();
    assert_eq!(miso, vec![0; LEN]);
    assert_eq!(bus.periph.spi2.int_raw & ((1 << 12) | (1 << 9)), (1 << 12) | (1 << 9), "TRANS_DONE|SLV_WR_DMA_DONE");
    bus.tick(64); // the pump scatters the staged payload through the IN chain
    let got: Vec<u8> = (0..LEN).map(|i| bus.read8(RX_BUF + i as u32).unwrap()).collect();
    assert_eq!(got, (0..LEN).map(payload).collect::<Vec<_>>(), "payload in the guest DMA buffer");
    assert_eq!(bus.periph.spi2.transfers, 2);
}

/// Pack per-clock lane groups MSB-first clock-major (the `HdLaneSegment` wire shape).
fn lane_pack(groups: &[(u32, usize)]) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    for &(v, n) in groups { for i in (0..n).rev() { bits.push((v >> i) & 1 == 1); } }
    while !bits.len().is_multiple_of(8) { bits.push(false); }
    bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | u8::from(b))).collect()
}

#[test]
fn spi2_hd_lane_packed_frames_round_trip_through_the_s3_bus_pump() {
    let mut bus = SocBus::new(1024, 1024, [0; 6]);
    bus.write32(SPI2 + 0x98, 0x4433_2211).unwrap(); // W0 preset
    bus.write32(SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE
    bus.write32(SPI2 + 0x10, (1 << 31) | (1 << 30) | (1 << 29)).unwrap(); // HD phases, DOUTDIN=0
    bus.write32(SPI2 + 0x14, (7 << 27) | 7).unwrap();
    bus.write32(SPI2 + 0x18, 7 << 28).unwrap();
    bus.write32(SPI2 + 0x30, 1 << 18).unwrap(); // DMA_SLV_SEG_TRANS_EN (PIO window first)
    bus.write32(SPI2 + 0x34, (1 << 12) | (1 << 11) | (1 << 10)).unwrap(); // TRANS|WR_BUF|RD_BUF inten
    assert!(bus.periph.spi2.slave_hd_mode());

    // WRBUF|QIO-data (0x21): cmd 1-lane, addr 1-lane, data 4-lane packed nibbles D E A D.
    let cmd = lane_pack(&[(0x21, 8)]);
    let addr = lane_pack(&[(2, 8)]);
    let data = lane_pack(&[(0xd, 4), (0xe, 4), (0xa, 4), (0xd, 4)]);
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
        addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr },
        data: HdLaneSegment { lanes: 4, clocks: 4, bytes: &data },
    };
    let miso = bus.gpspi_slave_hd_lanes_transfer(2, frame).unwrap();
    assert_eq!(miso, [0, 0], "WRBUF zero clocks back, lane-packed");
    assert_eq!(bus.read32(SPI2 + 0x98).unwrap(), 0xadde_2211, "QIO payload at W0 byte addr 2 via MMIO");
    let s1 = bus.read32(SPI2 + 0xe4).unwrap();
    assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x21, 2, 16), "SLAVE1 LAST_COMMAND/ADDR/DATA_BITLEN");
    assert_eq!(bus.read32(SPI2 + 0x3c).unwrap() & ((1 << 12) | (1 << 11)), (1 << 12) | (1 << 11), "TRANS_DONE|SLV_WR_BUF_DONE");

    // RDBUF|QIO addr+data (0xA2, addr on 4 lanes): DE AD returns as packed nibbles.
    let cmd = lane_pack(&[(0xa2, 8)]);
    let addr4 = lane_pack(&[(0, 4), (2, 4)]);
    let clocks = lane_pack(&[(0, 4), (0, 4), (0, 4), (0, 4)]);
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
        addr: HdLaneSegment { lanes: 4, clocks: 2, bytes: &addr4 },
        data: HdLaneSegment { lanes: 4, clocks: 4, bytes: &clocks },
    };
    let miso = bus.gpspi_slave_hd_lanes_transfer(2, frame).unwrap();
    assert_eq!(miso, [0xde, 0xad], "packed-nibble read segment");
    assert_eq!((bus.read32(SPI2 + 0xe4).unwrap() >> 18) & 0xff, 0xa2, "LAST_COMMAND=RDBUF|QIO");
    assert_ne!(bus.read32(SPI2 + 0x3c).unwrap() & (1 << 10), 0, "SLV_RD_BUF_DONE");

    // DMA segment through the same pump entry: arm GDMA OUT/IN chains as the FD slave-DMA
    // test does (preset staged at OUT link start, no USR arm in HD mode).
    bus.write32(SPI2 + 0x30, (1 << 18) | (1 << 28) | (1 << 27)).unwrap(); // seg + DMA_TX|RX_ENA
    bus.write32(SPI2 + 0x1c, (LEN * 8 - 1) as u32).unwrap(); // MS_DLEN: pump preset gather length
    bus.write32(SPI2 + 0x34, (1 << 12) | (1 << 9) | (1 << 8)).unwrap(); // TRANS|WR_DMA|RD_DMA inten
    for i in 0..LEN { bus.write8(TX_BUF + i as u32, preset(i)).unwrap(); }
    bus.write32(TX_DESC, (LEN | (LEN << 12) | (1 << 30) | (1 << 31)) as u32).unwrap();
    bus.write32(TX_DESC + 4, TX_BUF).unwrap(); bus.write32(TX_DESC + 8, 0).unwrap();
    bus.write32(RX_DESC, LEN as u32 | (1 << 31)).unwrap();
    bus.write32(RX_DESC + 4, RX_BUF).unwrap(); bus.write32(RX_DESC + 8, 0).unwrap();
    bus.write32(GDMA + 0x48, 0).unwrap(); // IN PERI_SEL: SPI2
    bus.write32(GDMA + 0x20, (1 << 22) | (RX_DESC & 0xf_ffff)).unwrap(); // IN_LINK START
    bus.write32(GDMA + 0x60, 1 << 2).unwrap(); // OUT_CONF0: AUTO_WRBACK
    bus.write32(GDMA + 0xa8, 0).unwrap(); // OUT PERI_SEL: SPI2
    bus.write32(GDMA + 0x80, (1 << 21) | (TX_DESC & 0xf_ffff)).unwrap(); // OUT_LINK START: pump stages preset
    assert!(!bus.periph.spi2.slave_dma_prepare_needed(), "preset staged by the pump at link start");

    // WRDMA|QIO-data (0x23): 4 payload bytes as nibble clocks stage, then the pump's
    // post-frame step scatters them through the GDMA IN chain.
    let cmd = lane_pack(&[(0x23, 8)]);
    let addr0 = lane_pack(&[(0, 8)]);
    let nibbles: Vec<(u32, usize)> = (0..4).flat_map(|i| { let b = payload(i); [(u32::from(b >> 4), 4), (u32::from(b & 0xf), 4)] }).collect();
    let data = lane_pack(&nibbles);
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
        addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr0 },
        data: HdLaneSegment { lanes: 4, clocks: 8, bytes: &data },
    };
    let miso = bus.gpspi_slave_hd_lanes_transfer(2, frame).unwrap();
    assert_eq!(miso, [0, 0, 0, 0]);
    assert_eq!(bus.periph.spi2.int_raw & ((1 << 12) | (1 << 9)), (1 << 12) | (1 << 9), "TRANS_DONE|SLV_WR_DMA_DONE");
    bus.tick(64); // pump scatter (already stepped post-frame; tick is the drain guarantee)
    let got: Vec<u8> = (0..4).map(|i| bus.read8(RX_BUF + i as u32).unwrap()).collect();
    assert_eq!(got, (0..4).map(payload).collect::<Vec<_>>(), "nibble payload in the guest DMA buffer");

    // RDDMA|QIO-data (0x24): LEN master clocks on 4 lanes return the GDMA preset segment.
    let cmd = lane_pack(&[(0x24, 8)]);
    let clocks = vec![0u8; LEN];
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
        addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr0 },
        data: HdLaneSegment { lanes: 4, clocks: (LEN * 2) as u32, bytes: &clocks },
    };
    let miso = bus.gpspi_slave_hd_lanes_transfer(2, frame).unwrap();
    assert_eq!(miso, (0..LEN).map(preset).collect::<Vec<_>>(), "GDMA preset as lane-packed MISO");
    assert_ne!(bus.periph.spi2.int_raw & (1 << 8), 0, "SLV_RD_DMA_DONE");
    let s1 = bus.read32(SPI2 + 0xe4).unwrap();
    assert_eq!(((s1 >> 18) & 0xff, s1 & 0x3_ffff), (0x24, (LEN * 8) as u32), "LAST_COMMAND=RDDMA|QIO, bitlen");
    assert_eq!(bus.periph.spi2.transfers, 4);
    // A bad host number is refused without touching the model.
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
        addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr0 },
        data: HdLaneSegment { lanes: 4, clocks: 8, bytes: &data },
    };
    assert!(bus.gpspi_slave_hd_lanes_transfer(9, frame).is_none());
    assert_eq!(bus.periph.spi2.transfers, 4);
}
