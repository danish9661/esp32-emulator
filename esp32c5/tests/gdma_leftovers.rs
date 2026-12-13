//! ESP32-C5 GDMA v2 leftovers: DONE_DES_ADDR (+0x410..0x424, ahb_dma_reg.h:3863-3933)
//! reads the last completed descriptor after a transfer; an AHB bus fault on the OUT
//! path (a buffer in an unfitted PSRAM window) asserts the v2 resp-err raw bit
//! (OUT bit 6, :792-798) and records addr/id in RESP_ERR_STATUS0/1 (+0x408/+0x40c,
//! ahb_dma_struct.h:1209-1234), and the same on the IN path asserts IN bit 7
//! (:67-73) with WR following the faulting access direction (buffer write = 1,
//! descriptor read = 0); FIFO_STATUS composes the v2 REMAIN_UNDER bits [23:26]
//! at their header defaults of 1 (:796-814) with CNT [14:8] = 0.
use emu_core::Bus;
use esp32c5::bus::{SocBus, SRAM_LOW as RAM};

const AES: u32 = 0x6008_8000;
const GDMA: u32 = 0x6008_0000;
const OUT_DESC: u32 = RAM;
const IN_DESC: u32 = RAM + 0x20;
const SRC: u32 = RAM + 0x100;
const DST: u32 = RAM + 0x200;
const FLASH_LOW: u32 = 0x4200_0000;

fn fixture() -> SocBus {
    let mut bus = SocBus::new(4 << 20, [0; 6]);
    for (addr, word) in [(OUT_DESC, (1 << 31) | (1 << 30) | (16 << 12) | 16), (OUT_DESC + 4, SRC), (OUT_DESC + 8, 0),
        (IN_DESC, (1 << 31) | 16), (IN_DESC + 4, DST), (IN_DESC + 8, 0)] {
        bus.write32(addr, word).unwrap();
    }
    bus.write32(GDMA + 0x100, 6).unwrap(); // OUT_PERI_SEL: AES (trigger 6)
    bus.write32(GDMA + 0xa0, 6).unwrap();  // IN_PERI_SEL: AES
    bus.write32(AES + 0x90, 1).unwrap();   // DMA_ENABLE
    bus.write32(AES + 0x98, 1).unwrap();   // BLOCK_NUM
    bus
}
fn run(bus: &mut SocBus) {
    bus.write32(GDMA + 0x80, (1 << 22) | (IN_DESC & 0xf_ffff)).unwrap();  // IN_LINK: START (legacy C6 shape)
    bus.write32(GDMA + 0xe0, (1 << 21) | (OUT_DESC & 0xf_ffff)).unwrap(); // OUT_LINK: START
    bus.write32(AES + 0x48, 1).unwrap();                                  // TRIGGER
    for _ in 0..4 {
        if bus.read32(AES + 0x4c).unwrap() == 2 { break; }
        bus.tick(64);
    }
}

#[test]
fn done_des_addr_reports_the_completed_descriptors() {
    let mut bus = fixture();
    assert_eq!(bus.read32(GDMA + 0x410).unwrap(), 0, "IN_DONE_DES_ADDR_CH0 reset 0");
    assert_eq!(bus.read32(GDMA + 0x414).unwrap(), 0, "OUT_DONE_DES_ADDR_CH0 reset 0");
    run(&mut bus);
    assert_eq!(bus.read32(AES + 0x4c).unwrap(), 2, "AES done");
    assert_eq!(bus.read32(GDMA + 0x414).unwrap(), OUT_DESC, "OUT_DONE_DES_ADDR_CH0 = the EOF descriptor");
    assert_eq!(bus.read32(GDMA + 0x410).unwrap(), IN_DESC, "IN_DONE_DES_ADDR_CH0 = the EOF descriptor");
}

#[test]
fn out_resp_err_asserts_on_unfitted_window_buffer_fault() {
    let mut bus = fixture();
    // Buffer in the flash/PSRAM window with no valid PSRAM MMU entry fitted: the
    // OUT gather faults with Fault::Unmapped — an AHB response error, not merely
    // a descriptor-logic error.
    bus.write32(OUT_DESC + 4, FLASH_LOW).unwrap();
    run(&mut bus);
    let out = bus.periph.gdma.gdma.out[0];
    assert_ne!(out.int_raw & (1 << 2), 0, "OUT_DSCR_ERR still raised");
    assert_ne!(out.int_raw & (1 << 6), 0, "OUT resp-err raw bit 6 asserted (ahb_dma_reg.h:792-798)");
    assert_eq!(bus.read32(GDMA + 0x30).unwrap() & (1 << 6), 1 << 6, "OUT_INT_RAW_CH0 bit 6");
    assert_eq!(bus.read32(GDMA + 0x408).unwrap(), FLASH_LOW, "RESP_ERR_STATUS0 = faulting address");
    // STATUS1: wr=0 (a buffer READ fault, not a write) | id 15<<1 | ch_id (ch0 | TX bit2=4)<<5 = 0x1e + 0x80.
    assert_eq!(bus.read32(GDMA + 0x40c).unwrap(), 0x9e, "RESP_ERR_STATUS1 wr/id/ch");
    assert_eq!(bus.read32(GDMA + 0x414).unwrap(), 0, "no descriptor completed: DONE_DES_ADDR stays 0");
}

#[test]
fn in_resp_err_asserts_on_unfitted_window_dest_buffer() {
    let mut bus = fixture();
    // IN destination buffer in the flash/PSRAM window with no valid PSRAM MMU entry
    // fitted: the IN scatter's first buffer write faults with Fault::Unmapped — a
    // write-direction AHB response error on the IN channel.
    bus.write32(IN_DESC + 4, FLASH_LOW).unwrap();
    run(&mut bus);
    let inp = bus.periph.gdma.gdma.inp[0];
    assert_ne!(inp.int_raw & (1 << 3), 0, "IN_DSCR_ERR still raised");
    assert_ne!(inp.int_raw & (1 << 7), 0, "IN resp-err raw bit 7 asserted (ahb_dma_reg.h:67-73)");
    assert_eq!(bus.read32(GDMA).unwrap() & (1 << 7), 1 << 7, "IN_INT_RAW_CH0 bit 7");
    assert_eq!(bus.read32(GDMA + 0x408).unwrap(), FLASH_LOW, "RESP_ERR_STATUS0 = faulting dest address");
    // STATUS1: wr=1 (a buffer WRITE fault) | id 15<<1 | ch_id (ch0, IN: no TX bit2) = 0x1e + 1.
    assert_eq!(bus.read32(GDMA + 0x40c).unwrap(), 0x1f, "RESP_ERR_STATUS1 wr/id/ch");
    assert_eq!(bus.periph.gdma.gdma.out[0].int_raw & (1 << 6), 0, "OUT resp-err bit 6 unchanged");
    assert_eq!(bus.read32(GDMA + 0x410).unwrap(), 0, "no IN descriptor completed: IN_DONE_DES_ADDR stays 0");
}

#[test]
fn in_resp_err_asserts_on_descriptor_read_fault() {
    let mut bus = fixture();
    // OUT starts first (legacy LINK): the v2 IN LINK write below re-bases the shared
    // addr_base to the descriptor word's high bits, as on hardware.
    bus.write32(GDMA + 0xe0, (1 << 21) | (OUT_DESC & 0xf_ffff)).unwrap(); // OUT_LINK: START
    // IN descriptor itself in the unfitted window, via the v2 LINK_ADDR word: the
    // scatter's first descriptor read (DW0) faults — a read-direction response error.
    bus.write32(GDMA + 0x3ac, FLASH_LOW).unwrap();        // IN_LINK_ADDR_CH0
    bus.write32(GDMA + 0x80, (1 << 2) | 1).unwrap();      // IN_LINK: START (AUTO_RET kept)
    bus.write32(AES + 0x48, 1).unwrap();                  // TRIGGER
    for _ in 0..4 {
        if bus.read32(AES + 0x4c).unwrap() == 2 { break; }
        bus.tick(64);
    }
    let inp = bus.periph.gdma.gdma.inp[0];
    assert_ne!(inp.int_raw & (1 << 3), 0, "IN_DSCR_ERR still raised");
    assert_ne!(inp.int_raw & (1 << 7), 0, "IN resp-err raw bit 7 asserted (ahb_dma_reg.h:67-73)");
    assert_eq!(bus.read32(GDMA + 0x408).unwrap(), FLASH_LOW, "RESP_ERR_STATUS0 = faulting descriptor DW0 address");
    // STATUS1: wr=0 (a descriptor READ fault) | id 15<<1 | ch_id (ch0, IN) = 0x1e.
    assert_eq!(bus.read32(GDMA + 0x40c).unwrap(), 0x1e, "RESP_ERR_STATUS1 wr/id/ch");
    assert_eq!(bus.periph.gdma.gdma.out[0].int_raw & (1 << 6), 0, "OUT resp-err bit 6 unchanged");
    assert_eq!(bus.read32(GDMA + 0x414).unwrap(), OUT_DESC, "OUT completed before the IN fault");
    assert_eq!(bus.read32(GDMA + 0x410).unwrap(), 0, "no IN descriptor completed: IN_DONE_DES_ADDR stays 0");
}

#[test]
fn fifo_status_remain_bits_read_header_defaults() {
    let mut bus = SocBus::new(4 << 20, [0; 6]);
    for off in [0x78u32, 0x138, 0x1f8, 0xd8, 0x198, 0x258] {
        let v = bus.read32(GDMA + off).unwrap();
        assert_eq!((v >> 23) & 0xf, 0xf, "+{off:#x}: REMAIN_UNDER_1..4B default 1 (ahb_dma_struct.h:484-502,796-814)");
        assert_eq!((v >> 8) & 0x7f, 0, "+{off:#x}: CNT [14:8] modelled 0");
        assert_ne!(v & (1 << 1), 0, "+{off:#x}: EMPTY at idle");
        assert_eq!(v & 1, 0, "+{off:#x}: FULL clear (count modelled 0)");
    }
    assert_eq!(bus.read32(GDMA + 0x40c).unwrap(), 15 << 1, "RESP_ERR_STATUS1 reset: id default 15");
    assert_eq!(bus.read32(GDMA + 0x408).unwrap(), 0, "RESP_ERR_STATUS0 reset 0");
}
