//! Waveshare ESP32-S3-CAM-OV5640 SCCB probe, driven at register level with the
//! transaction shape of esp32-camera v2.1.4 driver/sccb.c SCCB_Read16 /
//! SCCB_Write16 / SCCB_Probe: separate STOP-terminated transactions, address
//! write first, then a read transaction. The guest sketch leaves
//! pin_sccb_sda set, so SCCB_Init runs and picks SCCB_I2C_PORT_DEFAULT from
//! CONFIG_SCCB_HARDWARE_I2C_PORT (Kconfig default: PORT1); the board wires
//! the one OV5640 to GPIO8 (SDA) / GPIO7 (SCL), so either controller routed
//! there must reach the same register file (as on ai-thinker-cam).
use emu_core::Bus;

const SDA: u8 = 8;
const SCL: u8 = 7;
const ADDR: u8 = 0x3c;

fn route(bus: &mut esp32s3::bus::SocBus, controller: usize) {
    for (pin, sig) in [(SDA, 90 + 2 * controller), (SCL, 89 + 2 * controller)] {
        bus.write32(0x6000_9004 + 4 * pin as u32, 1 << 12 | 1 << 9).unwrap();
        bus.write32(0x6000_4554 + 4 * pin as u32, sig as u32).unwrap();
        bus.write32(0x6000_4154 + 4 * sig as u32, 0x80 | pin as u32).unwrap();
    }
}

/// One STOP-terminated I2C transaction on `controller`; returns (nacked, rx bytes).
fn transfer(bus: &mut esp32s3::bus::SocBus, controller: usize, tx: &[u8], read_len: u32) -> (bool, Vec<u8>) {
    let base = [0x6001_3000, 0x6002_7000][controller];
    bus.write32(base + 0x24, u32::MAX).unwrap();
    bus.write32(base + 0x18, 3 << 12).unwrap();
    for &b in tx {
        bus.write32(base + 0x1c, u32::from(b)).unwrap();
    }
    let mut cmds = vec![6 << 11];
    if !tx.is_empty() {
        cmds.push(1 << 11 | 1 << 8 | tx.len() as u32);
    }
    if read_len > 0 {
        cmds.push(3 << 11 | 1 << 10 | read_len);
    }
    cmds.push(2 << 11);
    for (i, c) in cmds.iter().enumerate() {
        bus.write32(base + 0x58 + 4 * i as u32, *c).unwrap();
    }
    bus.write32(base + 4, 1 << 5).unwrap();
    bus.tick(2_000_000);
    let nacked = bus.read32(base + 0x20).unwrap() & (1 << 10) != 0;
    let rx: Vec<u8> = (0..read_len).map(|_| bus.read32(base + 0x1c).unwrap() as u8).collect();
    eprintln!("[sccb] ctl{controller} tx={tx:02x?} read={read_len} nacked={nacked} rx={rx:02x?}");
    (nacked, rx)
}
fn probe(bus: &mut esp32s3::bus::SocBus, c: usize) -> bool {
    // SCCB_Probe: address-only write transaction, ACK expected.
    !transfer(bus, c, &[(ADDR << 1)], 0).0
}
fn read16(bus: &mut esp32s3::bus::SocBus, c: usize, reg: u16) -> u8 {
    // SCCB_Read16: write 2-byte register address + STOP, then read 1 byte.
    let hi = (reg >> 8) as u8;
    let lo = reg as u8;
    assert!(!transfer(bus, c, &[(ADDR << 1), hi, lo], 0).0, "reg addr write nacked ctl{c} reg {reg:#06x}");
    let (nacked, rx) = transfer(bus, c, &[(ADDR << 1) | 1], 1);
    assert!(!nacked, "read nacked ctl{c} reg {reg:#06x}");
    rx[0]
}
fn write16(bus: &mut esp32s3::bus::SocBus, c: usize, reg: u16, value: u8) {
    let hi = (reg >> 8) as u8;
    let lo = reg as u8;
    assert!(!transfer(bus, c, &[(ADDR << 1), hi, lo, value], 0).0, "write nacked ctl{c} reg {reg:#06x}");
}

#[test]
fn waveshare_cam_ov5640_id_reads_on_both_controllers() {
    let mut m = esp32s3::machine([0; 6]);
    m.bus.board = esp32s3::board::make_board("waveshare-cam").unwrap();
    m.bus.attach_board_devices();
    let bus = &mut m.bus;
    for c in 0..2 {
        route(bus, c);
        assert!(probe(bus, c), "SCCB_Probe nacked on controller {c}");
        // esp32_camera_ov5640_detect (ov5640.c): PID from 0x300A/0x300B == 0x5640.
        let pid = ((read16(bus, c, 0x300a) as u16) << 8) | read16(bus, c, 0x300b) as u16;
        assert_eq!(pid, 0x5640, "OV5640 PID on controller {c}");
    }
    // One sensor on GPIO7/8: a register written through I2C1 is read back on I2C0
    // (the GPIO matrix output is per-pin, so reroute before each controller's turn),
    // and the board's frame source follows it (streaming geometry + format).
    write16(bus, 1, 0x3809, 2);
    write16(bus, 1, 0x380b, 1);
    write16(bus, 1, 0x4300, 0x61);
    route(bus, 0);
    assert_eq!(read16(bus, 0, 0x3809), 2);
    assert_eq!(read16(bus, 0, 0x4300), 0x61);
    assert_eq!(*bus.board.camera_frame().unwrap().2, [0; 4]);
    // Wrong pins route nowhere: point I2C1's SDA/SCL inputs at other GPIOs.
    for (pin, sig) in [(4u32, 92u32), (5u32, 91u32)] {
        bus.write32(0x6000_4154 + 4 * sig, 0x80 | pin).unwrap();
    }
    assert!(!probe(bus, 1), "sensor answered on a route that is not GPIO7/8");
}
