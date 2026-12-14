//! ESP32-P4 HP I2C0/I2C1 master transactions driven through the mounted SocBus
//! the way IDF v5.5.4 `i2c_master` (hal/esp32p4/include/hal/i2c_ll.h) sequences
//! them: APB clock gate in HP_SYS_CLKRST SOC_CLK_CTRL2 (I2C0 bit 12 / I2C1
//! bit 13, hp_sys_clkrst_reg.h:690-703), function-clock gate + divider in
//! PERI_CLK_CTRL10/11 (I2C0: SRC_SEL bit 0, CLK_EN bit 1, DIV_NUM [9:2] at
//! :1379-1413; I2C1: SRC_SEL bit 26 / CLK_EN bit 27 in CTRL10 and DIV_NUM in
//! CTRL11 at :1414-1453), reset pulse in HP_RST_EN1 (RST_EN_I2C1 bit 21 /
//! RST_EN_I2C0 bit 22 at :3441-3454; i2c_ll_reset_register), IO_MUX pad
//! FUN_IE sync on GPIO7/8 (Arduino P4 SDA=7/SCL=8, io_mux_reg.h FUN_IE bit 9),
//! then the FIFO + command list (RSTART/WRITE/READ/STOP/END opcodes, i2c_ll.h
//! master cmd encoding) ending in TRANS_START. A Reg8Device slave at 0x68
//! stands in for the DS3231-class register file the sweep-5 guest used.
//!
//! Sweep-5 evidence (pin f09555bf, before the I2C0 mount in a6324889): Wire1
//! (I2C1) exact PASS, Wire0 (I2C0) master timeout. This is the regression
//! test for the mounted I2C0: both controllers must complete write + readback.
use emu_core::Bus as _;
use esp_periph::i2c::Reg8Device;

const HP_CLKRST: u32 = 0x500E_6000;
const SOC_CLK_CTRL2: u32 = 0x1c;
const PERI_CLK_CTRL10: u32 = 0x40;
const PERI_CLK_CTRL11: u32 = 0x44;
const HP_RST_EN1: u32 = 0xc4;
const IO_MUX: u32 = 0x500E_1000;
const I2C0: u32 = 0x500C_4000;
const I2C1: u32 = 0x500C_5000;

const CTR: u32 = 0x04;
const SR: u32 = 0x08;
const FIFO_CONF: u32 = 0x18;
const DATA: u32 = 0x1c;
const INT_RAW: u32 = 0x20;
const INT_ENA: u32 = 0x28;
const SCL_LOW: u32 = 0x00;
const SCL_HIGH: u32 = 0x38;
const CMD0: u32 = 0x58;

const MS_MODE: u32 = 1 << 4;
const TRANS_START: u32 = 1 << 5;
const FSM_RST: u32 = 1 << 10;
const CONF_UPGATE: u32 = 1 << 11;
const INT_END_DETECT: u32 = 1 << 3;
const INT_TRANS_COMPLETE: u32 = 1 << 7;
const INT_NACK: u32 = 1 << 10;

fn wr(b: &mut esp32p4::bus::SocBus, addr: u32, v: u32) { b.write32(addr, v).unwrap(); }
fn rd(b: &mut esp32p4::bus::SocBus, addr: u32) -> u32 { b.read32(addr).unwrap() }

/// IDF bring-up for one HP I2C port, in i2c_ll.h order.
fn idf_bringup(b: &mut esp32p4::bus::SocBus, port: usize) {
    let (apb_bit, rst_bit) = if port == 0 { (12, 22) } else { (13, 21) };
    // i2c_ll_enable_bus_clock: SOC_CLK_CTRL2 APB gate.
    let v = rd(b, HP_CLKRST + SOC_CLK_CTRL2) | (1 << apb_bit);
    wr(b, HP_CLKRST + SOC_CLK_CTRL2, v);
    // i2c_ll_master_set_bus_timing: function clock enable + divider (XTAL src).
    // DIV_NUM 9 -> /10 of 40 MHz; numerator/denominator 0 (i2c_ll writes 0).
    if port == 0 {
        let v = rd(b, HP_CLKRST + PERI_CLK_CTRL10) & !(0xff << 2) & !(1 << 0);
        wr(b, HP_CLKRST + PERI_CLK_CTRL10, v | (1 << 1) | (9 << 2));
    } else {
        let c10 = rd(b, HP_CLKRST + PERI_CLK_CTRL10) & !(1 << 26) | (1 << 27);
        wr(b, HP_CLKRST + PERI_CLK_CTRL10, c10);
        let c11 = rd(b, HP_CLKRST + PERI_CLK_CTRL11) & !0xff;
        wr(b, HP_CLKRST + PERI_CLK_CTRL11, c11 | 9);
    }
    // i2c_ll_reset_register: HP_RST_EN1 pulse.
    let v = rd(b, HP_CLKRST + HP_RST_EN1) | (1 << rst_bit);
    wr(b, HP_CLKRST + HP_RST_EN1, v);
    wr(b, HP_CLKRST + HP_RST_EN1, v & !(1 << rst_bit));
    // Pin sync: GPIO7 (SDA) / GPIO8 (SCL) FUN_IE + pull-up (io_mux pad word at
    // +4+4*pin in this model's IO_MUX block, as the SD-slot tests use).
    for pad in [7u32, 8] {
        wr(b, IO_MUX + 4 + 4 * pad, (1 << 9) | (1 << 7));
    }
    let base = if port == 0 { I2C0 } else { I2C1 };
    // Controller init: master mode, force-outs, FSM reset, FIFO resets, timing.
    wr(b, base + CTR, MS_MODE | (1 << 0) | (1 << 1) | FSM_RST);
    wr(b, base + CTR, MS_MODE | (1 << 0) | (1 << 1));
    wr(b, base + FIFO_CONF, (1 << 13) | (1 << 12)); // tx/rx fifo rst
    wr(b, base + SCL_LOW, 39);
    wr(b, base + SCL_HIGH, 39);
    wr(b, base + 0x3c, 9); // scl_start_hold
    wr(b, base + 0x40, 9); // scl_rstart_setup
    wr(b, base + 0x48, 9); // scl_stop_setup (schedule reads 0x48/0x4c for STOP)
    wr(b, base + INT_ENA, INT_TRANS_COMPLETE | INT_NACK | INT_END_DETECT);
}

fn tick_until_complete(b: &mut esp32p4::bus::SocBus, base: u32, what: &str) {
    for _ in 0..200 {
        b.tick(24_000);
        let raw = rd(b, base + INT_RAW);
        if raw & INT_TRANS_COMPLETE != 0 {
            assert_eq!(raw & INT_NACK, 0, "{what}: NACK instead of complete, INT_RAW={raw:#x}");
            assert_eq!(rd(b, base + SR) & (1 << 4), 0, "{what}: BUS_BUSY after complete");
            return;
        }
        assert_eq!(raw & INT_NACK, 0, "{what}: NACK mid-transfer, INT_RAW={raw:#x}");
    }
    panic!("{what}: no TRANS_COMPLETE within budget, INT_RAW={:#x} SR={:#x} FIFO_ST={:#x}",
        rd(b, base + INT_RAW), rd(b, base + SR), rd(b, base + 0x14));
}

fn cmd(b: &mut esp32p4::bus::SocBus, base: u32, n: u32, v: u32) { wr(b, base + CMD0 + 4 * n, v); }

fn run_port(port: usize) {
    let base = if port == 0 { I2C0 } else { I2C1 };
    let mut b = esp32p4::bus::SocBus::new(16 << 20, [0; 6], (0, 3));
    let slave = Box::new(Reg8Device::new("reg8", &[]));
    if port == 0 { b.periph.i2c0.attach(0x68, slave); } else { b.periph.i2c1.attach(0x68, slave); }
    idf_bringup(&mut b, port);

    // Write transaction: RSTART, WRITE addr+reg+value (ack-checked), STOP, END.
    for byte in [(0x68u32 << 1), 0x10, 0xA5] { wr(&mut b, base + DATA, byte); }
    cmd(&mut b, base, 0, 6 << 11);                       // RSTART
    cmd(&mut b, base, 1, (1 << 11) | (1 << 8) | 3);      // WRITE len 3, ack_en
    cmd(&mut b, base, 2, 2 << 11);                       // STOP
    cmd(&mut b, base, 3, 4 << 11);                       // END
    wr(&mut b, base + CTR, MS_MODE | (1 << 0) | (1 << 1) | CONF_UPGATE | TRANS_START);
    tick_until_complete(&mut b, base, if port == 0 { "I2C0 write" } else { "I2C1 write" });
    // The interrupt the IDF driver's semaphore waits on: INT_ST reads the raw
    // & ena product and the chip source (44 for I2C0, 45 for I2C1) is asserted
    // into the matrix source_status word.
    assert_ne!(rd(&mut b, base + 0x2c) & INT_TRANS_COMPLETE, 0, "port {port}: INT_ST complete");
    let src = if port == 0 { 44 } else { 45 };
    assert_ne!(b.periph.source_status()[src / 32] & (1 << (src % 32)), 0, "port {port}: source {src} asserted");

    // Read transaction: RSTART, WRITE addr+reg, RSTART, READ 1 (NACK last), STOP, END.
    wr(&mut b, base + INT_RAW, INT_TRANS_COMPLETE | INT_END_DETECT); // clear (W1C at +0x24 in model; raw via clr reg)
    wr(&mut b, base + 0x24, INT_TRANS_COMPLETE | INT_END_DETECT);
    for byte in [(0x68u32 << 1), 0x10, (0x68u32 << 1) | 1] { wr(&mut b, base + DATA, byte); }
    cmd(&mut b, base, 0, 6 << 11);                       // RSTART
    cmd(&mut b, base, 1, (1 << 11) | (1 << 8) | 2);      // WRITE len 2, ack_en
    cmd(&mut b, base, 2, 6 << 11);                       // RSTART
    cmd(&mut b, base, 3, (3 << 11) | 1);                 // READ len 1, ack value nack
    cmd(&mut b, base, 4, 2 << 11);                       // STOP
    cmd(&mut b, base, 5, 4 << 11);                       // END
    wr(&mut b, base + CTR, MS_MODE | (1 << 0) | (1 << 1) | CONF_UPGATE | TRANS_START);
    tick_until_complete(&mut b, base, if port == 0 { "I2C0 read" } else { "I2C1 read" });
    assert_eq!(rd(&mut b, base + DATA), 0xA5, "port {port}: reg 0x10 readback through the FSM");
}

#[test]
fn p4_i2c0_master_write_and_readback_like_idf() { run_port(0); }

#[test]
fn p4_i2c1_master_write_and_readback_like_idf() { run_port(1); }
