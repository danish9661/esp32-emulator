//! Optional host-controlled device bridge for the browser ABI (OpenHW experiment).
//!
//! Installed only by `esp32sim_new_bridge`, before boot. With the stock `esp32sim_new`
//! nothing here runs and no exported symbol changes the existing machine. The bridge
//! wraps a `BoardModel`, so it needs no chip-crate or `esp-soc` changes: I2C replies and
//! GP-SPI MISO are supplied through the board callbacks the S3/C3/C6 buses already make.
//! The two extra `*_txn_take` exports expose controller-observed START/STOP/RW
//! framing (see `TxnStream`); the original byte-stream exports stay unchanged.
//!
//! Each I2C address is in one of two mutually exclusive modes, last `_set` wins: the
//! scripted queue (`esp32sim_bridge_i2c_set`; reads pop bytes in order, 0xff when empty),
//! or the register file (`esp32sim_bridge_i2c_regfile_set`; a write's first `reg_width`
//! bytes set the internal register pointer — big-endian for width 2, as the in-tree
//! `Gt911`/`Ov5640` models decode it — later bytes and reads auto-increment through a
//! shadow of the supplied contents, wrapping at the address space (256 or 65536 registers)
//! and returning 0x00 past the supplied bytes). The register pointer persists across
//! transactions and STOP. Captured writes, txn framing and the NACK flag are shared by
//! both modes and survive a mode switch.
use super::{bytes, Emu};
use esp_periph::gpspi::{HdLaneFrame, HdLaneSegment};
use esp_periph::i2c::I2cDevice;
use esp_soc::board::{Board, BoardEdge, BoardModel, SpiPins, VirtualCycle};
use esp_soc::picture::{Jpeg, JpegError, Picture};
use esp_soc::pins::PinRoutes;
use esp_soc::uart::{UartInput, UartRoute};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_EDGES: usize = 1024;
const MAX_CAPTURE: usize = 8192;

/// Framed transaction capture. One flat byte stream of variable-length records;
/// `complete` is a record boundary so `take` never returns half a record.
/// I2C record (little-endian): `u8 bus, u8 addr, u8 flags (bit0 read, bit1 nack,
/// bit2 truncated), u8 reserved, u16 len, u16 seq, [u8; len] data, u8 stop`
/// (STOP = 1, repeated start = 0). `data` is what the guest wrote for a write
/// transaction and what it actually received for a read, excluding the address
/// byte. SPI record: same header with `u8 host` in byte 0, `addr` = rx_len, and
/// the MOSI bytes as data; seq is shared with I2C for evidence ordering.
const TXN_HEADER: usize = 8;
const TXN_TRAILER: usize = 1;
const MAX_TXN_BYTES: usize = 65_536;
const MAX_TXN_PAYLOAD: usize = 4095;

#[derive(Default)]
struct TxnStream {
    buf: Vec<u8>,
    complete: usize,
    /// Header offset of the transaction currently open, if any.
    open: Option<usize>,
    seq: u16,
}

impl TxnStream {
    fn begin(&mut self, byte0: u8, byte1: u8, read: bool, nack: bool) {
        self.begin_dc(byte0, byte1, read, nack, None);
    }

    /// `dc_stamp`: Some(level) records flag bit4 (stamped) + bit3 (DC level)
    /// so SPI hosts can attribute command-vs-data per transaction at the
    /// exact transfer instant instead of drain-time heuristics.
    fn begin_dc(&mut self, byte0: u8, byte1: u8, read: bool, nack: bool, dc_stamp: Option<bool>) {
        self.finish(false, false);
        // Drop the whole pending stream rather than split a record; hosts drain
        // every tick, so this is only reachable when nobody consumes records.
        if self.buf.len() + TXN_HEADER + TXN_TRAILER > MAX_TXN_BYTES {
            self.buf.clear();
            self.complete = 0;
        }
        let at = self.buf.len();
        let seq = self.seq.wrapping_add(1);
        self.seq = seq;
        let flags = u8::from(read) | dc_stamp.map_or(0, |lvl| 0x10 | u8::from(lvl) << 3);
        self.buf.extend_from_slice(&[byte0, byte1, flags, u8::from(nack), 0, 0]);
        self.buf.extend_from_slice(&seq.to_le_bytes());
        self.open = Some(at);
    }

    fn byte(&mut self, b: u8) {
        let Some(at) = self.open else { return };
        let len = usize::from(u16::from_le_bytes([self.buf[at + 4], self.buf[at + 5]]));
        if len >= MAX_TXN_PAYLOAD || self.buf.len() + TXN_TRAILER >= MAX_TXN_BYTES {
            self.buf[at + 2] |= 1 << 2;                 // truncated flag
            return;
        }
        self.buf.push(b);
        self.buf[at + 4..at + 6].copy_from_slice(&((len + 1) as u16).to_le_bytes());
    }

    fn finish(&mut self, stop: bool, nack: bool) {
        let Some(at) = self.open.take() else { return };
        if self.buf.len() + TXN_TRAILER > MAX_TXN_BYTES { return; }
        self.buf.push(u8::from(stop));
        self.buf[at + 3] = u8::from(nack);
        self.complete = self.buf.len();
    }

    /// Copy whole records into `out`, drain them, and return the byte count.
    fn take(&mut self, out: &mut [u8]) -> usize {
        let limit = self.complete.min(out.len());
        let mut end = 0;
        while end < limit {
            let len = usize::from(u16::from_le_bytes([self.buf[end + 4], self.buf[end + 5]]));
            let record = TXN_HEADER + len + TXN_TRAILER;
            if end + record > limit { break; }
            end += record;
        }
        if end == 0 { return 0; }
        out[..end].copy_from_slice(&self.buf[..end]);
        self.buf.drain(..end);
        self.complete -= end;
        if let Some(at) = &mut self.open { *at -= end; }
        end
    }
}

/// Register-file shadow for one I2C address (`esp32sim_bridge_i2c_regfile_set`).
struct Regfile {
    shadow: Vec<u8>,
    /// Register-address width in bytes (1 or 2).
    reg_width: u8,
    /// Internal register pointer, in `0..space()`; persists across transactions and STOP,
    /// as in the in-tree register devices (`Reg8Device`, `Ft5x06`, `Gt911`).
    ptr: usize,
    /// Register-address bytes consumed so far in the current write transaction.
    addr_seen: u8,
}

impl Regfile {
    /// Address-space size the pointer wraps at (the `u8`/`u16` pointer wrap of
    /// `Reg8Device`/`Gt911` generalized; also the cap on shadow growth).
    fn space(&self) -> usize { if self.reg_width == 1 { 256 } else { 65_536 } }
    fn advance(&self, ptr: usize) -> usize { ptr.wrapping_add(1) & (self.space() - 1) }
}

#[derive(Default)]
struct I2cSlot {
    /// Bytes the guest reads from this device, in order. Empty reads return 0xff.
    /// Only consulted in queue mode; cleared when register-file mode is installed.
    rx: VecDeque<u8>,
    /// Bytes the guest wrote (register pointer and data), bounded by MAX_CAPTURE.
    writes: Vec<u8>,
    /// When set, address and data bytes are NACKed.
    nack: bool,
    /// Register-file mode, when installed; takes precedence over `rx` for reads.
    regfile: Option<Regfile>,
}


/// Synchronous SPI slave kinds registerable via
/// `esp32sim_bridge_spi_slave_set`. Values are the ABI `kind` numbers.
pub const SPI_SLAVE_MFRC522: u32 = 1;
pub const SPI_SLAVE_NRF24: u32 = 2;
pub const SPI_SLAVE_CC1101: u32 = 3;
pub const SPI_SLAVE_MCP3008: u32 = 4;
pub const SPI_SLAVE_SD: u32 = 5;
/// Serial NAND flash (`esp_periph::spi_nand`); cfg[0] selects the chip index
/// (0=gd5f1gm7, 1=w25n01gv, 2=w35n04jw, 3=zb35q01c; absent = gd5f1gm7).
pub const SPI_SLAVE_NAND: u32 = 6;

#[derive(Default)]
struct SdState {
    image: Vec<u8>,
    idle: bool,
    out: VecDeque<u8>,
    cmd: Vec<u8>,
    phase: u8, // 0 cmd, 1 write-token, 2 write-data, 3 stream-write-token
    wdata: Vec<u8>,
    waddr: u32,
    raddr: u32,
    stream_r: bool,
    wstream: bool,
}

fn crc16_sd(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

fn crc_a_mfrc(data: &[u8]) -> [u8; 2] {
    let mut crc: u16 = 0x6363;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if crc & 1 != 0 { crc = (crc >> 1) ^ 0x8408; } else { crc >>= 1; }
        }
    }
    [(crc & 0xff) as u8, (crc >> 8) as u8]
}

struct SpiSlave {
    kind: u32,
    regs: Vec<u8>,
    fifo_in: VecDeque<u8>,
    fifo_out: VecDeque<u8>,
    transceive_active: bool,
    idx: usize,
    cs_was_asserted: bool,
    addr_byte: u8,
    cmd: u8,
    status_bits: u8,
    payload: Vec<u8>,
    marcstate: u8,
    cc_ptr: usize,
    ain_volts: [f32; 8],
    vref: f32,
    mcp_code: u16,
    sd: Option<Box<SdState>>,
    nand: Option<Box<esp_periph::spi_nand::SpiNand<esp_periph::spi_nand::MemNandStore>>>,
}

impl SpiSlave {
    fn new(kind: u32, cfg: &[u8]) -> Self {
        let mut s = SpiSlave {
            kind,
            regs: vec![0; 128], // MFRC UID shadow lives at 0x40..0x43 (past the 6-bit reg space)
            fifo_in: VecDeque::new(),
            fifo_out: VecDeque::new(),
            transceive_active: false,
            idx: 0,
            cs_was_asserted: false,
            addr_byte: 0,
            cmd: 0,
            status_bits: 0,
            payload: Vec::new(),
            marcstate: 0x01,
            cc_ptr: 0,
            ain_volts: [0.0, 1.0, 2.0, 3.0, 4.0, 1.5, 2.5, 3.5],
            vref: 5.0,
            mcp_code: 0,
            sd: None,
            nand: None,
        };
        match kind {
            SPI_SLAVE_MFRC522 => {
                s.regs[0x37] = 0x92; // VersionReg
                if cfg.len() >= 4 {
                    // UID supplied via cfg is mirrored through fifo responses
                    // computed in mfrc_transceive from the default DEADBEEF;
                    // cfg UID overrides below in fifo_uid().
                    s.regs[0x40] = cfg[0];
                    s.regs[0x41] = cfg[1];
                    s.regs[0x42] = cfg[2];
                    s.regs[0x43] = cfg[3];
                }
            }
            SPI_SLAVE_NRF24 => {
                s.regs[0x00] = 0x08; // CONFIG
                s.regs[0x01] = 0x3F; // EN_AA
                s.regs[0x02] = 0x03; // EN_RXADDR
                s.regs[0x03] = 0x03; // SETUP_AW
                s.regs[0x04] = 0x03; // SETUP_RETR
                s.regs[0x05] = 0x02; // RF_CH
                s.regs[0x06] = 0x0E; // RF_SETUP
                for r in &mut s.regs[0x0A..0x0F] { *r = 0xE7; }
                s.regs[0x0B] = 0xC2;
                s.regs[0x0C] = 0xC3;
                s.regs[0x0D] = 0xC4;
                s.regs[0x0E] = 0xC5;
                s.regs[0x0F] = 0xC6;
                for r in &mut s.regs[0x10..0x15] { *r = 0xE7; }
                s.regs[0x17] = 0x11; // FIFO_STATUS TX_EMPTY|RX_EMPTY
                s.status_bits = 0x0E;
            }
            SPI_SLAVE_CC1101 => {
                // Datasheet reset defaults for the registers guest libraries
                // read back during init (Elechouse-style flows).
                let defaults: [(usize, u8); 12] = [
                    (0x00, 0x06), (0x01, 0x00), (0x08, 0x3F), (0x09, 0x13),
                    (0x0A, 0x26), (0x0B, 0x16), (0x0E, 0x58), (0x12, 0x00),
                    (0x18, 0x16), (0x19, 0x6F), (0x1B, 0x43), (0x23, 0x59),
                ];
                for (r, v) in defaults { s.regs[r] = v; }
            }
            SPI_SLAVE_MCP3008 => {
                if cfg.len() >= 36 {
                    let f = |i: usize| f32::from_le_bytes([cfg[i * 4], cfg[i * 4 + 1], cfg[i * 4 + 2], cfg[i * 4 + 3]]);
                    s.vref = f(0);
                    for (i, v) in s.ain_volts.iter_mut().enumerate() { *v = f(i + 1); }
                }
            }
            SPI_SLAVE_NAND => {
                let idx = cfg.first().copied().unwrap_or(0) as usize;
                let chip = esp_periph::spi_nand::CHIPS.get(idx).unwrap_or(&esp_periph::spi_nand::CHIPS[0]);
                s.nand = Some(Box::new(esp_periph::spi_nand::SpiNand::new(
                    esp_periph::spi_nand::MemNandStore::new(chip.record_len()),
                    chip,
                )));
            }
            SPI_SLAVE_SD => {
                // Seed from cfg when the host supplied a card image (the FE
                // passes the JS SD model's storage): truncate/zero-pad to
                // the fixed 8MiB card the CSD below describes. A short cfg
                // cannot hold a FAT image, so it falls back to zeros.
                let image = if cfg.len() >= 512 {
                    let mut image = cfg.to_vec();
                    image.resize(8 << 20, 0);
                    image
                } else {
                    vec![0u8; 8 << 20]
                };
                s.sd = Some(Box::new(SdState {
                    image,
                    idle: false,
                    out: VecDeque::new(),
                    cmd: Vec::new(),
                    phase: 0,
                    wdata: Vec::new(),
                    waddr: 0,
                    raddr: 0,
                    stream_r: false,
                    wstream: false,
                }));
            }
            _ => {}
        }
        s
    }

    fn mfrc_uid(&self) -> [u8; 4] {
        if self.kind == SPI_SLAVE_MFRC522 && self.regs.len() > 0x43 && (self.regs[0x40] != 0 || self.regs[0x41] != 0 || self.regs[0x42] != 0 || self.regs[0x43] != 0) {
            [self.regs[0x40], self.regs[0x41], self.regs[0x42], self.regs[0x43]]
        } else {
            [0xDE, 0xAD, 0xBE, 0xEF]
        }
    }

    fn mfrc_transceive(&mut self) {
        let queued: Vec<u8> = self.fifo_in.drain(..).collect();
        self.fifo_out.clear();
        self.transceive_active = true;
        let uid = self.mfrc_uid();
        let bcc = uid[0] ^ uid[1] ^ uid[2] ^ uid[3];
        if queued.len() == 1 && (queued[0] == 0x26 || queued[0] == 0x52) {
            self.fifo_out.extend([0x04, 0x00]); // ATQA (MIFARE 1K)
        } else if queued.len() >= 2 && queued[0] == 0x93 && queued[1] == 0x20 {
            self.fifo_out.extend(uid);
            self.fifo_out.push_back(bcc);
        } else if queued.len() >= 2 && queued[0] == 0x93 && queued[1] == 0x70 {
            let crc = crc_a_mfrc(&[0x08]);
            self.fifo_out.extend([0x08, crc[0], crc[1]]); // SAK + CRC-A
        } else if !queued.is_empty() && queued[0] == 0x50 {
            // HLTA: no response (TimerIRq only via comirq read path below)
            self.transceive_active = false;
            self.regs[0x04] = 0x01;
            return;
        } else {
            // JS-model parity fallback: UID+BCC for any other transceive.
            self.fifo_out.extend(uid);
            self.fifo_out.push_back(bcc);
        }
        self.regs[0x04] = 0x30; // RxIRq + IdleIRq
    }

    fn mfrc_write_reg(&mut self, reg: usize, v: u8) {
        if reg < self.regs.len() { self.regs[reg] = v; }
        match reg {
            0x01 => {
                if v == 0x0C { self.mfrc_transceive(); }
                else if v == 0x0F {
                    // SoftReset: clear registers, keep VersionReg.
                    let ver = self.regs[0x37];
                    for r in self.regs.iter_mut() { *r = 0; }
                    self.regs[0x37] = ver;
                    self.fifo_in.clear();
                    self.fifo_out.clear();
                    self.transceive_active = false;
                } else if v == 0x00 {
                    self.transceive_active = false;
                }
            }
            0x0A => if v & 0x80 != 0 { self.fifo_in.clear(); self.fifo_out.clear(); },
            0x09 if self.fifo_in.len() < 4096 => { self.fifo_in.push_back(v); }
            0x04 if v == 0x7F => { self.regs[0x04] = 0; self.transceive_active = false; }
            _ => {}
        }
    }

    fn mfrc_read_reg(&mut self, reg: usize) -> u8 {
        match reg {
            0x04 => {
                if self.transceive_active { 0x30 } else { self.regs.get(reg).copied().unwrap_or(0) }
            }
            0x0A => (self.fifo_out.len() & 0xFF) as u8,
            0x09 => self.fifo_out.pop_front().unwrap_or(0),
            0x06 => 0x00,
            _ => self.regs.get(reg).copied().unwrap_or(0),
        }
    }

    fn nrf_status(&self) -> u8 {
        // RX_DR/TX_DS/MAX_RT shadow bits + RX_P_NO=111 (RX empty) + TX_FULL=0.
        (self.status_bits & 0x70) | 0x0E
    }

    fn cc_read_reg(&mut self, reg: usize) -> u8 {
        match reg {
            0x30 => 0x00,      // PARTNUM
            0x31 => 0x14,      // VERSION (CC1101)
            0x35 => self.marcstate,
            0x3A | 0x3B => 0x00, // RXBYTES / TXBYTES empty
            0x3C | 0x3D => 0x00,
            0x3E | 0x3F => 0x00, // FIFOs empty
            _ => self.regs.get(reg).copied().unwrap_or(0),
        }
    }

    fn cc_strobe(&mut self, op: u8) -> u8 {
        let before = self.marcstate;
        match op {
            0x30..=0x33 => { self.marcstate = 0x01; } // SCAL* -> IDLE
            0x34 => { self.marcstate = 0x0D; } // SRX -> RX
            0x35 => { self.marcstate = 0x01; } // STX -> TX done -> IDLE
            0x36 => { self.marcstate = 0x01; } // SIDLE
            0x39 => { self.marcstate = 0x00; } // SPWD -> SLEEP
            _ => {}
        }
        let _ = before;
        self.marcstate
    }

    /// Queue one read sector: 0xFE data token + 512 bytes + CRC16, the
    /// exact framing CMD17 has always used (shared with CMD18).
    fn sd_queue_read_block(sd: &mut SdState, sector: u32) {
        // u64 offset math: a wild guest sector must zero-fill, never wrap
        // or panic (same discipline as the CMD24 store path).
        let off = u64::from(sector) * 512;
        let mut block = [0u8; 512];
        for (i, b) in block.iter_mut().enumerate() {
            *b = sd.image.get((off + i as u64) as usize).copied().unwrap_or(0);
        }
        let crc = crc16_sd(&block);
        sd.out.push_back(0xFE);
        sd.out.extend(block);
        sd.out.push_back((crc >> 8) as u8);
        sd.out.push_back((crc & 0xFF) as u8);
    }

    fn sd_exec(sd: &mut SdState) {
        if sd.out.len() > 16384 { sd.out.clear(); }
        let cmd = sd.cmd[0] & 0x3F;
        let arg = u32::from_be_bytes([sd.cmd[1], sd.cmd[2], sd.cmd[3], sd.cmd[4]]);
        match cmd {
            0 => { sd.idle = true; sd.out.push_back(0x01); }
            8 => {
                sd.out.push_back(0x01);
                sd.out.push_back(0x00);
                sd.out.push_back(0x00);
                sd.out.push_back(0x01);
                sd.out.push_back((arg & 0xFF) as u8);
                // No trailing CRC byte: SdFat reads R1+4 echo bytes only and
                // leaves any extra byte queued, misaligning the next command
                // (observed CMD58 R1 reading the leftover CRC byte).
            }
            55 => { sd.out.push_back(if sd.idle { 0x01 } else { 0x00 }); }
            41 => {
                sd.idle = false;
                sd.out.push_back(0x00); // ready immediately (SDHC assumed)
            }
            42 => { sd.out.push_back(0x00); }
            58 => {
                // R1 idle bit is live state: FatFs glue (arduino-esp32
                // sd_diskio, READ_OCR after CMD0/CMD8) requires token==1
                // while idle and aborts init on 0x00. OCR bytes unchanged.
                let r1 = if sd.idle { 0x01 } else { 0x00 };
                sd.out.push_back(r1);
                sd.out.extend([0x40, 0xFF, 0x80, 0x00]);
            }
            16 => { sd.out.push_back(0x00); }
            13 => { sd.out.extend([0x00, 0x00]); }
            9 => {
                let csd: [u8; 16] = [0x40,0x0E,0x00,0x32,0x5B,0x59,0x00,0x00,0x76,0x7F,0x80,0x0A,0x40,0x00,0x00,0x00];
                let crc = crc16_sd(&csd);
                sd.out.push_back(0x00);
                sd.out.push_back(0xFE);
                sd.out.extend(csd);
                sd.out.push_back((crc >> 8) as u8);
                sd.out.push_back((crc & 0xFF) as u8);
            }
            17 => {
                sd.out.push_back(0x00);
                Self::sd_queue_read_block(sd, arg);
            }
            18 => {
                // Multiple-block read: R1, then one token+data+CRC sector
                // queued now; `byte` refills on demand while the guest
                // clocks 0xFF against an empty queue (see SPI_SLAVE_SD).
                sd.out.push_back(0x00);
                Self::sd_queue_read_block(sd, arg);
                sd.raddr = arg.wrapping_add(1);
                sd.stream_r = true;
            }
            24 => {
                sd.out.push_back(0x00);
                sd.phase = 1;
                sd.waddr = arg;
                sd.wstream = false;
                sd.wdata.clear();
            }
            25 => {
                // Multiple-block write: 0xFC data blocks land at waddr,
                // waddr+1, ... (phase 3 token wait); 0xFD ends the stream.
                sd.out.push_back(0x00);
                sd.phase = 3;
                sd.waddr = arg;
                sd.wstream = true;
                sd.wdata.clear();
            }
            12 => {
                // Stop transmission: drop any queued stream sector so the
                // R1 lands clean even when CMD12 arrives mid-sector.
                sd.stream_r = false;
                sd.phase = 0;
                sd.out.clear();
                sd.out.push_back(0x00);
            }
            _ => { sd.out.push_back(0x05); } // illegal command (R1 bit2 + idle bit)
        }
        sd.cmd.clear();
    }

    /// One clocked byte: consume MOSI, produce MISO for this position.
    fn byte(&mut self, mosi: u8) -> u8 {
        match self.kind {
            SPI_SLAVE_MFRC522 => {
                if self.idx == 0 {
                    self.addr_byte = mosi;
                    self.idx = 1;
                    0x00
                } else {
                    self.idx += 1;
                    let read = self.addr_byte & 0x80 != 0;
                    let reg = ((self.addr_byte >> 1) & 0x3F) as usize;
                    if read { self.mfrc_read_reg(reg) } else { self.mfrc_write_reg(reg, mosi); 0x00 }
                }
            }
            SPI_SLAVE_NRF24 => {
                if self.idx == 0 {
                    self.cmd = mosi;
                    self.idx = 1;
                    // FLUSH commands act immediately (JS parity).
                    if mosi == 0xE1 { self.payload.clear(); }
                    return self.nrf_status();
                }
                self.idx += 1;
                let masked = self.cmd & 0xE0;
                let reg = (self.cmd & 0x1F) as usize;
                if masked == 0x00 {
                    let r = reg + (self.idx - 2);
                    if r == 0x07 { return self.nrf_status(); }
                    return self.regs.get(r).copied().unwrap_or(0);
                }
                if masked == 0x20 {
                    let r = reg + (self.idx - 2);
                    if r == 0x07 {
                        self.status_bits &= !(mosi & 0x70);
                    } else if r < self.regs.len() {
                        self.regs[r] = mosi;
                    }
                    return 0x00;
                }
                if self.cmd == 0xA0 {
                    if self.payload.len() < 4096 { self.payload.push(mosi); }
                    return 0x00;
                }
                0x00
            }
            SPI_SLAVE_CC1101 => {
                if self.idx == 0 {
                    self.addr_byte = mosi;
                    self.idx = 1;
                    self.cc_ptr = (mosi & 0x3F) as usize;
                    // Strobe: write-access, no burst, addr in strobe range.
                    if mosi & 0x80 == 0 && mosi & 0x40 == 0 && (mosi & 0x3F) >= 0x30 {
                        return self.cc_strobe(mosi & 0x3F);
                    }
                    return 0xFF;
                }
                self.idx += 1;
                let read = self.addr_byte & 0x80 != 0;
                let burst = self.addr_byte & 0x40 != 0;
                let reg = self.cc_ptr;
                let out = if read {
                    self.cc_read_reg(reg)
                } else {
                    if reg < 0x30 && reg < self.regs.len() { self.regs[reg] = mosi; }
                    0xFF
                };
                if burst { self.cc_ptr += 1; }
                out
            }
            SPI_SLAVE_MCP3008 => {
                if self.idx == 0 {
                    let ch = ((mosi >> 4) & 0x07) as usize;
                    let diff = mosi & 0x08 == 0;
                    let v = if diff { self.ain_volts[ch] - self.ain_volts[ch ^ 1] } else { self.ain_volts[ch] };
                    let raw = ((v / self.vref.max(0.001)) * 1023.0).round();
                    self.mcp_code = raw.clamp(0.0, 1023.0) as u16;
                    self.idx = 1;
                    return 0x00;
                }
                let pos = self.idx;
                self.idx += 1;
                match pos {
                    1 => (self.mcp_code >> 2) as u8,
                    2 => ((self.mcp_code & 0x3) << 6) as u8,
                    _ => 0x00,
                }
            }
            SPI_SLAVE_SD => {
                let Some(sd) = self.sd.as_deref_mut() else { return 0xFF };
                // CMD18 on-demand refill: the guest clocks 0xFF to pull the
                // next sector; a non-0xFF MOSI byte (e.g. the 0x4C of
                // CMD12) must fall through to command collection instead.
                if sd.stream_r && sd.phase == 0 && sd.out.is_empty() && mosi == 0xFF {
                    let sector = sd.raddr;
                    Self::sd_queue_read_block(sd, sector);
                    sd.raddr = sector.wrapping_add(1);
                }
                let miso = sd.out.pop_front().unwrap_or(0xFF);
                match sd.phase {
                    1 => {
                        if mosi == 0xFE { sd.phase = 2; sd.wdata.clear(); }
                    }
                    3 => {
                        if mosi == 0xFC { sd.phase = 2; sd.wdata.clear(); }
                        else if mosi == 0xFD {
                            // Stop token: brief busy while the last block
                            // programs, then the 0xFF default reads ready.
                            sd.phase = 0;
                            sd.wstream = false;
                            for _ in 0..4 { sd.out.push_back(0x00); }
                        }
                    }
                    2 => {
                        sd.wdata.push(mosi);
                        if sd.wdata.len() == 514 {
                            // waddr is guest-controlled: u64 math (no wrap) and a
                            // hard image cap so a wild CMD24 cannot force a huge
                            // host allocation or an out-of-range slice panic.
                            let off = u64::from(sd.waddr) * 512;
                            let end = off + 512;
                            if end <= 64 << 20 {
                                let (off, end) = (off as usize, end as usize);
                                if end > sd.image.len() { sd.image.resize(end, 0); }
                                sd.image[off..end].copy_from_slice(&sd.wdata[..512]);
                            }
                            sd.out.push_back(0x05); // data accepted
                            for _ in 0..4 { sd.out.push_back(0x00); } // busy
                            if sd.wstream {
                                sd.waddr = sd.waddr.wrapping_add(1);
                                sd.phase = 3;
                            } else {
                                sd.phase = 0;
                            }
                            sd.wdata.clear();
                        }
                    }
                    _ => {
                        if sd.cmd.is_empty() && mosi == 0xFF {
                            // idle pad before command start
                        } else {
                            sd.cmd.push(mosi);
                            if sd.cmd.len() == 6 { Self::sd_exec(sd); }
                        }
                    }
                }
                miso
            }
            _ => 0xFF,
        }
    }

    /// CS release: latch per-kind end-of-frame effects, then re-arm byte
    /// framing for the next assertion. Reached from a deselected exchange
    /// and from the observed CS rising edge (see `BridgeState::note_gpio_level`):
    /// manual-CS sketches toggle the pin between logical frames without ever
    /// clocking a deselected byte, so the pin edge is the only release signal
    /// production actually produces. Idempotent while no frame is in flight
    /// (`!cs_was_asserted`): the idle-high a guest programs at setup, or a
    /// release flushed twice, changes nothing.
    fn cs_released(&mut self) {
        if !self.cs_was_asserted { return; }
        if self.kind == SPI_SLAVE_NRF24 && self.cmd == 0xA0 && !self.payload.is_empty() {
            let _ = std::mem::take(&mut self.payload);
            self.status_bits |= 0x20; // TX_DS
        }
        if self.kind == SPI_SLAVE_SD {
            if let Some(sd) = self.sd.as_deref_mut() {
                if sd.phase == 2 {
                    // Aborted write: discard partial block.
                    sd.wdata.clear();
                }
                sd.stream_r = false;
                sd.wstream = false;
                sd.phase = 0;
                sd.cmd.clear();
                sd.out.clear();
            }
        }
        self.idx = 0;
        self.cs_was_asserted = false;
    }

    fn exchange(&mut self, tx: &[u8], rx_len: usize, cs_asserted: bool) -> Vec<u8> {
        if !cs_asserted { self.cs_released(); }
        self.cs_was_asserted = cs_asserted;
        // NAND is frame-oriented (opcode + address + data phase): buffer the
        // whole transfer, run it through the shared model, return its bytes.
        if self.nand.is_some() {
            let dev = self.nand.as_deref_mut().unwrap();
            return dev.exchange(tx, rx_len);
        }
        let total = tx.len().max(rx_len);
        let mut rx = vec![0xFFu8; rx_len];
        let mut rx_iter = rx.iter_mut();
        for pos in 0..total {
            let mosi = tx.get(pos).copied().unwrap_or(0xFF);
            let miso = self.byte(mosi);
            if let Some(slot) = rx_iter.next() { *slot = miso; }
        }
        rx
    }
}

#[derive(Default)]
struct SpiSlot {
    /// MISO bytes returned to successive guest transfers, padded with 0xff.
    rx: Vec<u8>,
    /// Next byte of `rx` to hand to the guest (one scripted reply per transfer).
    pos: usize,
    writes: Vec<u8>,
}

#[derive(Default)]
pub struct BridgeState {
    /// I2S consume cursors per port (absolute frames_out units).
    i2s_cursor: [u64; 2],
    /// (cycle, pin, level); edges without a bus timestamp carry cycle 0.
    edges: VecDeque<(u64, u8, bool)>,
    /// Last output level per GPIO (index = pin), for SPI DC stamping.
    /// Lazily sized to 64 on first use.
    gpio_levels: Vec<bool>,
    /// Previous GPIO output-enable mask, to synthesize release edges
    /// (open-drain bus release reads as a rising edge to host models).
    gpio_enabled_prev: u64,
    /// (host, cs_gpio) -> dc_gpio for per-transaction DC stamping.
    spi_dc: HashMap<(u8, u8), u8>,
    /// (host, cs_gpio) -> synchronous SPI slave (answered in-engine).
    spi_slaves: HashMap<(u8, u8), SpiSlave>,
    /// Completed RMT TX frames (gpio, decoded WS2812 data bits) captured at
    /// the board callback for the runner's NeoPixel replay; the bridge board
    /// otherwise drops every frame.
    rmt_frames: VecDeque<(u8, Vec<bool>)>,
    i2c: HashMap<(u8, u8), I2cSlot>,
    spi: HashMap<u8, SpiSlot>,
    /// Controller-observed transactions, framed at the device callbacks the
    /// I2C controller itself invokes (not reconstructed from a byte stream).
    i2c_txns: TxnStream,
    /// One framed stream per GP-SPI host (2 or 3), drained separately.
    spi_txns: HashMap<u8, TxnStream>,
}

impl BridgeState {
    fn lock(state: &Arc<Mutex<Self>>) -> std::sync::MutexGuard<'_, Self> {
        state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn edge(&mut self, cycle: u64, pin: u8, level: bool) {
        if self.edges.len() >= MAX_EDGES { self.edges.pop_front(); }
        self.edges.push_back((cycle, pin, level));
    }
    /// Record a guest output level in the `gpio_levels` shadow (the DC stamp
    /// reads it), releasing every slave registered on `pin` when the level
    /// rises: CS is active-low, so that edge ends the frame. Every chip
    /// flushes these changes to the board before the next SPI transfer, and
    /// a release+re-assert pair inside one flush is processed in order, so
    /// the release resets framing even though the pin is low again by the
    /// time the next byte clocks. With no slave registered this is the
    /// shadow update the callbacks already did, plus one empty-map check.
    fn note_gpio_level(&mut self, pin: u8, level: bool) {
        if (pin as usize) >= 64 { return; }
        if self.gpio_levels.len() < 64 { self.gpio_levels.resize(64, false); }
        let prev = self.gpio_levels[pin as usize];
        self.gpio_levels[pin as usize] = level;
        if level && !prev && !self.spi_slaves.is_empty() {
            for (&(_, cs), slave) in self.spi_slaves.iter_mut() {
                if cs == pin { slave.cs_released(); }
            }
        }
    }
    /// Scripted-queue mode for `key`: replaces the reply bytes and any register file there.
    /// Captured writes and the NACK flag are kept, so `*_take`/`*_nack` stay order-independent.
    fn set_queue(&mut self, key: (u8, u8), data: &[u8]) {
        let slot = self.i2c.entry(key).or_default();
        slot.rx.clear();
        slot.rx.extend(data.iter().copied());
        slot.regfile = None;
    }
    /// Append host MISO bytes for `host` behind any unconsumed tail; the consumed
    /// prefix is dropped. Reactive hosts (exchange taken txns, set replies) rely on
    /// the reply stream staying sequential across batches: replacing the queue here
    /// would discard the unconsumed tail and shift every later byte.
    fn spi_append(&mut self, host: u8, data: &[u8]) {
        let slot = self.spi.entry(host).or_default();
        let drop = slot.pos.min(slot.rx.len());
        if drop > 0 { slot.rx.drain(..drop); slot.pos = 0; }
        slot.rx.extend_from_slice(data);
    }
    /// Next `rx_len` MISO bytes for `host`, padded with 0xff past the supplied tail.
    /// Padded bytes do not advance the cursor, so replies appended later are not skipped.
    fn spi_reply_bytes(&mut self, host: u8, rx_len: usize) -> Option<Vec<u8>> {
        let slot = self.spi.get_mut(&host)?;
        let start = slot.pos.min(slot.rx.len());
        let end = start.saturating_add(rx_len).min(slot.rx.len());
        let mut rx = slot.rx[start..end].to_vec();
        slot.pos = end;
        rx.resize(rx_len, 0xff);
        Some(rx)
    }
    /// Register-file mode for `key`: replaces the reply queue with a shadow seeded from
    /// `data` (index 0 = register 0, truncated at the address space), pointer at register 0.
    fn set_regfile(&mut self, key: (u8, u8), reg_width: u8, data: &[u8]) {
        let space = if reg_width == 1 { 256 } else { 65_536 };
        let slot = self.i2c.entry(key).or_default();
        slot.rx.clear();
        slot.regfile = Some(Regfile { shadow: data[..data.len().min(space)].to_vec(), reg_width, ptr: 0, addr_seen: 0 });
    }
    /// Merge `data` into the installed register-file shadow at `offset`,
    /// preserving the guest-visible pointer/address phase (a host model
    /// refreshing live measurement registers must not reset the pointer
    /// the guest set with its last write). Returns false when no register
    /// file is installed for `key`; the merge is truncated at the space.
    fn update_regfile(&mut self, key: (u8, u8), offset: usize, data: &[u8]) -> bool {
        let Some(slot) = self.i2c.get_mut(&key) else { return false };
        let Some(r) = slot.regfile.as_mut() else { return false };
        let end = offset.saturating_add(data.len()).min(r.space());
        if offset >= end { return true; }
        if r.shadow.len() < end { r.shadow.resize(end, 0); }
        r.shadow[offset..end].copy_from_slice(&data[..end - offset]);
        true
    }
}

struct HostI2cDevice {
    state: Arc<Mutex<BridgeState>>,
    key: (u8, u8),
}

impl I2cDevice for HostI2cDevice {
    // These four callbacks are invoked by the I2C controller at the real
    // address/write/read/STOP command boundaries, so the framed records below
    // are observations of guest transactions, never a byte-pattern guess.
    fn start(&mut self, read: bool) -> bool {
        let mut s = BridgeState::lock(&self.state);
        let nack = s.i2c.get(&self.key).is_some_and(|slot| slot.nack);
        // A write transaction re-arms the register-address phase; the pointer itself
        // persists (the `if !read { first/phase = .. }` of the in-tree register devices).
        if !read {
            if let Some(r) = s.i2c.get_mut(&self.key).and_then(|slot| slot.regfile.as_mut()) { r.addr_seen = 0; }
        }
        s.i2c_txns.finish(false, nack);                   // close a repeated start
        s.i2c_txns.begin(self.key.0, self.key.1, read, nack);
        !nack
    }
    fn write(&mut self, b: u8) -> bool {
        let mut s = BridgeState::lock(&self.state);
        s.i2c_txns.byte(b);
        let Some(slot) = s.i2c.get_mut(&self.key) else { return true };
        if slot.writes.len() < MAX_CAPTURE { slot.writes.push(b); }
        if slot.nack { return false; }                    // captured, but a NACKing device stores nothing
        if let Some(r) = slot.regfile.as_mut() {
            if r.addr_seen < r.reg_width {
                // Width 2 is big-endian (high byte first), as in `Gt911`/`Ov5640`.
                r.ptr = if r.addr_seen == 0 { usize::from(b) } else { (r.ptr << 8) | usize::from(b) };
                r.addr_seen += 1;
            } else {
                if r.ptr >= r.shadow.len() && r.ptr < r.space() { r.shadow.resize(r.ptr + 1, 0); }
                if let Some(cell) = r.shadow.get_mut(r.ptr) { *cell = b; }
                let next = r.advance(r.ptr);
                r.ptr = next;
            }
        }
        true
    }
    fn read(&mut self) -> u8 {
        let mut s = BridgeState::lock(&self.state);
        let b = match s.i2c.get_mut(&self.key) {
            Some(slot) => match slot.regfile.as_mut() {
                // Past the supplied/extended contents a register file reads 0x00, and reads
                // never grow the shadow; queue mode keeps its 0xff empty read.
                Some(r) => { let b = r.shadow.get(r.ptr).copied().unwrap_or(0); let next = r.advance(r.ptr); r.ptr = next; b }
                None => slot.rx.pop_front().unwrap_or(0xff),
            },
            None => 0xff,
        };
        s.i2c_txns.byte(b);
        b
    }
    fn stop(&mut self) {
        let mut s = BridgeState::lock(&self.state);
        let nack = s.i2c.get(&self.key).is_some_and(|slot| slot.nack);
        s.i2c_txns.finish(true, nack);
    }
}

/// A board decorator. Every callback except the ones the bridge owns is forwarded
/// unchanged, so a real board keeps its panel, touch and LEDs when a host opts in.
pub struct BridgeBoard {
    inner: Board,
    state: Arc<Mutex<BridgeState>>,
}

impl BridgeBoard {
    pub fn new(inner: Board, state: Arc<Mutex<BridgeState>>) -> Self { Self { inner, state } }

    fn spi_reply(&self, host: u8, tx: &[u8], rx_len: usize) -> Option<Vec<u8>> {
        self.spi_reply_cs(host, tx, rx_len, None, None)
    }

    fn spi_reply_cs(&self, host: u8, tx: &[u8], rx_len: usize, cs_gpio: Option<u8>, mask_hit: Option<u8>) -> Option<Vec<u8>> {
        let mut s = BridgeState::lock(&self.state);
        if !s.spi.contains_key(&host) { return None; }
        // Stamp the DC level at the exact transfer instant when the host
        // registered a (cs -> dc) mapping: drain-time heuristics misread
        // phases that straddle tick slices (tight cmd/dat sketches).
        let dc_stamp = cs_gpio.and_then(|cs| s.spi_dc.get(&(host, cs)).map(|&dc| s.gpio_levels.get(dc as usize).copied().unwrap_or(false)));
        // One controller USR transfer is one SPI transaction. Record its real
        // boundary (host, requested MISO length, MOSI bytes) before consuming
        // the scripted reply queue.
        let stream = s.spi_txns.entry(host).or_default();
        stream.begin_dc(host, rx_len.min(255) as u8, rx_len > 0, false, dc_stamp);
        for &b in tx { stream.byte(b); }
        stream.finish(true, false);
        {
            let slot = s.spi.get_mut(&host)?;
            let room = MAX_CAPTURE.saturating_sub(slot.writes.len());
            if room > 0 { slot.writes.extend_from_slice(&tx[..tx.len().min(room)]); }
        }
        // Synchronous slave (registered per CS): answer in-engine now.
        // The JS model still receives the MOSI stream via the runner drain
        // for state/telemetry, but its staged replies are not consumed.
        if let Some(cs) = cs_gpio {
            if let Some(slave) = s.spi_slaves.get_mut(&(host, cs)) {
                // CS framing: reset byte framing on release. Mask-hit is the
                // truthful assertion signal; under the sole-candidate
                // fallback (mask miss) treat dispatch as asserted so framing
                // state persists across the burst (SD idle-clock case).
                let asserted = match mask_hit { Some(m) => m == cs, None => cs_gpio == Some(cs) };
                let rx = slave.exchange(tx, rx_len, asserted);
                return Some(rx);
            }
        }
        s.spi_reply_bytes(host, rx_len)
    }
}

impl BoardModel for BridgeBoard {
    fn name(&self) -> &'static str { "host-bridge" }
    fn gpio_changes(&mut self, changes: &[(u8, bool)]) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes {
            s.edge(0, pin, level);
            s.note_gpio_level(pin, level);
        }
        drop(s);
        self.inner.gpio_changes(changes);
    }
    fn gpio_output_at(&mut self, cycle: VirtualCycle, changes: &[(u8, bool)], enabled: u64, output: u64) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes {
            s.edge(cycle, pin, level);
            s.note_gpio_level(pin, level);
        }
        // Bus release (output-enable falls) is not a level change, so the
        // changes list misses it — but open-drain protocols (DHT22,
        // OneWire) read release as the rising edge that ends the guest's
        // start pulse. Synthesize it (to pull-up HIGH) at this cycle.
        let released = s.gpio_enabled_prev & !enabled;
        if released != 0 {
            if s.gpio_levels.len() < 64 { s.gpio_levels.resize(64, false); }
            for pin in 0..64u8 {
                if (released >> pin) & 1 == 1 && !s.gpio_levels[pin as usize] {
                    s.edge(cycle, pin, true);
                    // A released CS pin releases its slave too.
                    s.note_gpio_level(pin, true);
                }
            }
        }
        s.gpio_enabled_prev = enabled;
        drop(s);
        self.inner.gpio_output_at(cycle, changes, enabled, output);
    }
    fn rmt_frame(&mut self, pin: u8, bits: &[bool]) {
        if !bits.is_empty() {
            let mut s = BridgeState::lock(&self.state);
            if s.rmt_frames.len() < 64 { s.rmt_frames.push_back((pin, bits.to_vec())); }
        }
        self.inner.rmt_frame(pin, bits);
    }
    fn spi_tx(&mut self, host: u8, data: &[u8]) {
        if self.spi_reply(host, data, 0).is_none() { self.inner.spi_tx(host, data); }
    }
    fn spi_transfer(&mut self, host: u8, tx: &[u8], rx_len: usize) -> Vec<u8> {
        self.spi_reply(host, tx, rx_len).unwrap_or_else(|| self.inner.spi_transfer(host, tx, rx_len))
    }
    fn uses_spi_pins(&self) -> bool {
        { let s = BridgeState::lock(&self.state); self.inner.uses_spi_pins() || !s.spi_dc.is_empty() || !s.spi_slaves.is_empty() }
    }
    fn spi_transfer_pins(&mut self, host: u8, pins: SpiPins, tx: &[u8], rx_len: usize) -> Vec<u8> {
        // CS asserted = bit set in the low-outputs mask. Pick the lowest
        // registered CS present in the mask (deterministic for shared buses).
        let (cs_gpio, mask_hit) = {
            let s = BridgeState::lock(&self.state);
            let mut best: Option<u8> = None;
            for &(h, cs) in s.spi_dc.keys().chain(s.spi_slaves.keys()) {
                if h == host && (pins.cs >> cs) & 1 == 1 {
                    best = Some(best.map_or(cs, |b| b.min(cs)));
                }
            }
            // Fallback: with Arduino, CS may be routed through the SPI
            // peripheral's own CS signal (pad driven low, GPIO-out bit
            // clear), so the low-outputs mask can miss the asserted CS
            // entirely (observed: SD/MFRC replies stayed on the lagged
            // JS queue). When exactly one candidate is registered for the
            // host there is no ambiguity — use it for dispatch/stamping.
            let mask_hit = best;
            let chosen = if best.is_none() {
                let mut only: Option<u8> = None;
                for &(h, cs) in s.spi_slaves.keys().chain(s.spi_dc.keys()) {
                    if h != host { continue; }
                    match only {
                        None => only = Some(cs),
                        Some(c) if c == cs => {}
                        Some(_) => { only = None; break; }
                    }
                }
                only
            } else { best };
            (chosen, mask_hit)
        };
        self.spi_reply_cs(host, tx, rx_len, cs_gpio, mask_hit).unwrap_or_else(|| self.inner.spi_transfer_pins(host, pins, tx, rx_len))
    }
    fn uses_uart_pins(&self) -> bool { self.inner.uses_uart_pins() }
    fn uart_tx(&mut self, cycle: VirtualCycle, route: UartRoute, byte: u8) { self.inner.uart_tx(cycle, route, byte); }
    fn uart_rx(&mut self, cycle: VirtualCycle) -> Vec<UartInput> { self.inner.uart_rx(cycle) }
    fn gpio_events(&self) -> u64 { self.inner.gpio_events() }
    fn i2c_devices(&mut self) -> Vec<(u8, u8, Box<dyn I2cDevice>)> {
        let mut devices = self.inner.i2c_devices();
        let s = BridgeState::lock(&self.state);
        for &key in s.i2c.keys() {
            devices.push((key.0, key.1, Box::new(HostI2cDevice { state: self.state.clone(), key })));
        }
        devices
    }
    fn set_camera_picture(&mut self, p: Picture) -> Result<(), &'static str> { self.inner.set_camera_picture(p) }
    fn camera_frame(&mut self) -> Option<(u32, u32, Arc<Vec<u8>>)> { self.inner.camera_frame() }
    fn camera_preview(&self, w: u32, h: u32) -> Option<Vec<u8>> { self.inner.camera_preview(w, h) }
    fn lcd_frame(&mut self, w: u32, h: u32, rgb565: &[u8]) { self.inner.lcd_frame(w, h, rgb565); }
    fn display(&self) -> Option<(u32, u32, Vec<u16>, u64)> { self.inner.display() }
    fn display_size(&self) -> Option<(u32, u32)> { self.inner.display_size() }
    fn display_frames(&self) -> u64 { self.inner.display_frames() }
    fn display_version(&self) -> u64 { self.inner.display_version() }
    fn display_quiet_push(&self) -> bool { self.inner.display_quiet_push() }
    fn display_push_hz(&self) -> u64 { self.inner.display_push_hz() }
    fn set_smooth_display(&mut self, on: bool) -> bool { self.inner.set_smooth_display(on) }
    fn set_imu_motion(&mut self, mode: u32) -> bool { self.inner.set_imu_motion(mode) }
    fn imu_motion(&self) -> u32 { self.inner.imu_motion() }
    fn gram(&self) -> Option<(Vec<u16>, usize, usize)> { self.inner.gram() }
    fn leds(&self) -> Option<(&[[u8; 3]], u64)> { self.inner.leds() }
    fn led_grids(&self) -> Vec<(&'static str, &[[u8; 3]], u64)> { self.inner.led_grids() }
    fn touch(&mut self, x: u16, y: u16, down: bool) { self.inner.touch(x, y, down); }
    fn touch_at(&mut self, cycle: VirtualCycle, x: u16, y: u16, down: bool) { self.inner.touch_at(cycle, x, y, down); }
    fn touch_irq(&self) -> Option<(u8, bool)> { self.inner.touch_irq() }
    fn input_levels(&self) -> Vec<(u8, bool)> { self.inner.input_levels() }
    fn pull_downs(&self) -> u64 { self.inner.pull_downs() }
    // The classic bus gates `gpio_output_at` on `uses_gpio_edges`; without this
    // a bare NoBoard would hide the host's LED/output-edge capture.
    fn uses_gpio_edges(&self) -> bool { true }
    fn uses_gpio_waveform(&self) -> bool { self.inner.uses_gpio_waveform() }
    fn next_deadline(&self) -> Option<VirtualCycle> { self.inner.next_deadline() }
    fn advance_to(&mut self, cycle: VirtualCycle) { self.inner.advance_to(cycle); }
    fn released_inputs(&mut self) -> Vec<u8> { self.inner.released_inputs() }
    fn take_edges(&mut self) -> Vec<BoardEdge> {
        let mut edges: Vec<_> = BridgeState::lock(&self.state).edges.iter().map(|&(cycle, pin, level)| BoardEdge { cycle, pin, level }).collect();
        edges.extend(self.inner.take_edges());
        edges
    }
    fn named_pin(&self, name: &str) -> Option<u8> { self.inner.named_pin(name) }
    fn encoder(&self) -> Option<(u8, u8)> { self.inner.encoder() }
    fn report(&self) -> String { self.inner.report() }
    fn gpio_waveform_at(&mut self, cycle: VirtualCycle, routes: PinRoutes<'_>) { self.inner.gpio_waveform_at(cycle, routes); }
    fn camera_frame_with_clock(&mut self, clock: &dyn Fn(u8) -> Option<(f64, u32)>) -> Option<(u32, u32, Arc<Vec<u8>>)> {
        self.inner.camera_frame_with_clock(clock)
    }
    fn advance_inputs_with_clock(&mut self, cycle: VirtualCycle, clock: &dyn Fn(u8) -> Option<(f64, u32)>) {
        self.inner.advance_inputs_with_clock(cycle, clock);
    }
    fn camera_dvp_pins(&self) -> Option<[u8; 11]> { self.inner.camera_dvp_pins() }
    fn camera_frame_start(&mut self, claim: bool) -> Option<VirtualCycle> { self.inner.camera_frame_start(claim) }
    fn invalidate_camera_frame_start(&mut self) { self.inner.invalidate_camera_frame_start(); }
    fn set_camera_jpeg(&mut self, jpeg: Jpeg) -> Result<(), JpegError> { self.inner.set_camera_jpeg(jpeg) }
    fn camera_frame_is_jpeg(&self) -> bool { self.inner.camera_frame_is_jpeg() }
}

/// Shared handle used by the exports below and stored on `Emu`.
pub type Shared = Arc<Mutex<BridgeState>>;
pub fn new_state() -> Shared { Arc::new(Mutex::new(BridgeState::default())) }
pub fn board(inner: Board, state: &Shared) -> Board { Box::new(BridgeBoard::new(inner, state.clone())) }

/// Classic ESP32 bus for the guest-slave seams below. The shared `esp_soc::SocBus`
/// trait has no slave-host methods, and adding them there is outside this bridge
/// file's flagged scope; the classic machine is borrowed directly instead (the
/// C3/C6/C5 I2C-slave mounts are the named gap: they need either trait methods or
/// per-chip borrows here; the C6/C5/C61 SLC mounts below are per-chip borrows of this
/// shape). The S3 GP-SPI HD lane seam has its own per-chip borrow (`esp32s3_bus`).
fn esp32_bus(e: &mut Emu) -> Option<&mut esp32::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::Esp32(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// ESP32-C3 bus for the guest I2C/SPI slave bridge seams.
fn esp32c3_bus(e: &mut Emu) -> Option<&mut esp32c3::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::C3(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// ESP32-C6 bus for the SLC bridge seam (`esp32sim_bridge_slc_*`): the C6 mounts the
/// shared-core SDIO slave, whose bus forwards (`slc_host_push`/`slc_host_peek_len`/
/// `slc_take_host_packet`) mirror the classic arm's queue shapes. `None` on every
/// other chip (the S3 has no SLC map and stays refused there).
fn esp32c6_bus(e: &mut Emu) -> Option<&mut esp32c6::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::C6(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// ESP32-C5 bus for the SLC bridge seam, the C5 sibling of `esp32c6_bus`.
fn esp32c5_bus(e: &mut Emu) -> Option<&mut esp32c5::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::C5(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// ESP32-C61 bus for the SLC bridge seam, the C61 sibling of `esp32c5_bus`: the
/// C61 mounts the same shared-core SDIO slave at the same HINF/SLC/HOST bases
/// (0x60016000/0x60017000/0x60018000 — IDF v5.5.4 soc/esp32c61/register/soc/
/// reg_base.h:25-27, HOST named `DR_REG_HOST_BASE` there), with the identical
/// `slc_host_push`/`slc_host_peek_len`/`slc_take_host_packet` bus forwards.
fn esp32c61_bus(e: &mut Emu) -> Option<&mut esp32c61::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::C61(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// ESP32-S3 bus for the GP-SPI HD lane seam (`esp32s3_bus` above its classic
/// sibling): `None` on every other chip, which the HD-lanes export reports
/// as its -1 refusal, exactly as `esp32_bus` failures read there.
fn esp32s3_bus(e: &mut Emu) -> Option<&mut esp32s3::bus::SocBus> {
    use super::machine::MachineKind;
    match &mut e.m {
        MachineKind::S3(m) => Some(&mut m.bus),
        _ => None,
    }
}

/// Take the SD card out of the SDMMC socket at runtime (hot eject, the wasm
/// `sd_eject()`): an in-flight transfer ends in a data error and the slot reads
/// empty; `esp32sim_bridge_spi_slave_set` kind 5 / SDMMC attach can reinsert.
/// Returns 0 when a card was present and is now out, 1 when the slot was
/// already empty, the machine is not a bridge emulator, or the chip has no
/// SDMMC host.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_sd_detach(e: *mut Emu) -> u32 {
    use super::machine::MachineKind;
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    let had = match &mut emu.m {
        MachineKind::Esp32(m) => esp_soc::SocBus::detach_sd_card(&mut m.bus),
        MachineKind::S3(m) => esp_soc::SocBus::detach_sd_card(&mut m.bus),
        MachineKind::P4Rev3(m) => esp_soc::SocBus::detach_sd_card(&mut m.bus),
        MachineKind::P4(m) => esp_soc::SocBus::detach_sd_card(&mut m.bus),
        MachineKind::P4C6(m) => esp_soc::SocBus::detach_sd_card(&mut m.p4.bus),
        MachineKind::P4Rev3C6(m) => esp_soc::SocBus::detach_sd_card(&mut m.p4.bus),
        MachineKind::S31(m) => esp_soc::SocBus::detach_sd_card(&mut m.bus),
        _ => false,
    };
    if had { *emu.m.bus().irq_dirty() = true; }
    if had { 0 } else { 1 }
}

fn state<'a>(e: *mut Emu) -> Option<std::sync::MutexGuard<'a, BridgeState>> {
    // SAFETY: the ABI caller guarantees a live, exclusively borrowed emulator.
    let emu = unsafe { &*e };
    emu.bridge.as_ref().map(BridgeState::lock)
}

/// Drive a GPIO input directly (no inversion, unlike the page's `btn` message).
/// 0 on success, 1 if this emulator was not created with `esp32sim_new_bridge`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_set(e: *mut Emu, pin: u32, level: u32) -> u32 {
    if pin > 255 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().gpio_set_input(pin as u8, level != 0);
    *emu.m.bus().irq_dirty() = true;
    0
}

/// Schedule host GPIO levels at exact emulated cycles (additive one-wire reply ABI).
/// Each 10-byte record is `u64le cycle, u8 pin, u8 level`. Only records strictly
/// after the current cycle are accepted; the count of accepted records is
/// returned. This is the same script timeline the CLI uses for `gpio`, so a
/// bit-banged DHT22 answer can be placed at microsecond offsets from the
/// guest's start edge instead of at a host-tick boundary.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `cap` bytes for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_schedule(e: *mut Emu, ptr: *const u8, cap: u32) -> u32 {
    if !cap.is_multiple_of(10) { return 0; }
    let emu = unsafe { &mut *e };
    let raw = unsafe { super::bytes(ptr, cap as usize) };
    let now = emu.m.bus().cycles();
    let mut events = Vec::new();
    for rec in raw.as_chunks::<10>().0 {
        let at = u64::from_le_bytes([rec[0], rec[1], rec[2], rec[3], rec[4], rec[5], rec[6], rec[7]]);
        let pin = rec[8];
        if at <= now { continue; }
        events.push((at, pin, rec[9] != 0));
    }
    emu.m.schedule_gpio(&events) as u32
}

/// Release a host drive, restoring the chip's pad resolution.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_release(e: *mut Emu, pin: u32) -> u32 {
    if pin > 255 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().gpio_release_input(pin as u8);
    *emu.m.bus().irq_dirty() = true;
    0
}

/// Programmed GPIO state: bit 0 = input level, bit 1 = output latch, bit 2 = output
/// enable, bit 3 = pull-up, bit 4 = pull-down. -1 for an unsupported pin.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_get(e: *mut Emu, pin: u32) -> i32 {
    if pin > 255 { return -1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    let bus = emu.m.bus();
    let mut out = 0i32;
    if pin < 64 && bus.gpio_input() & (1u64 << pin) != 0 { out |= 1; }
    match bus.gpio_state(pin as u8) {
        Some(s) => {
            if s.output { out |= 2; }
            if s.output_enable { out |= 4; }
            if s.pull_up { out |= 8; }
            if s.pull_down { out |= 16; }
            out
        }
        None => -1,
    }
}

/// Drain captured GPIO output edges into `ptr`. Each record is 16 bytes:
/// `u64le cycle, u8 pin, u8 level, 6 reserved`. Returns the number of records
/// written (up to `cap`); further records remain for the next call.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of at least cap*16 bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, (cap as usize).saturating_mul(16)) };
    let n = s.edges.len().min(cap as usize);
    for (i, &(cycle, pin, level)) in s.edges.iter().take(n).enumerate() {
        out[i * 16..i * 16 + 8].copy_from_slice(&cycle.to_le_bytes());
        out[i * 16 + 8] = pin;
        out[i * 16 + 9] = u8::from(level);
    }
    s.edges.drain(..n);
    n as u32
}

/// Set the bytes an I2C device at (`bus`, `addr`) returns to guest reads. The
/// bus's device list is refreshed immediately when the machine has not booted
/// yet; changing the reply bytes after boot is safe, attaching a new address
/// after boot is not. Calling this for an address in register-file mode switches
/// it back to queue mode (the shadow is discarded). 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_set(e: *mut Emu, bus: u32, addr: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 { return 1; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    {
        let mut s = BridgeState::lock(&shared);
        s.set_queue((bus as u8, addr as u8), data);
    }
    // `attach_board_devices` already ran at create, so refresh the device list
    // now that a new address exists. After boot this would disturb live devices.
    if !emu.booted { emu.m.attach_devices(); }
    0
}

/// Install a register-file I2C device at (`bus`, `addr`) whose registers initially
/// hold `ptr[0..len]` (index 0 = register 0): the opt-in alternative to the scripted
/// reply queue of `esp32sim_bridge_i2c_set`, for firmware that reads ID/config
/// registers by address. Replaces any device mode previously set for the address.
///
/// Semantics mirror the in-tree register devices (`Reg8Device` in `esp-periph`,
/// `Ft5x06`/`Gt911`/`Ov5640`): the first `reg_width` bytes of a write transaction set
/// the internal register pointer — most-significant byte first when `reg_width` is 2
/// (big-endian, as `Gt911`/`Ov5640` decode it) — and later bytes write the shadow at
/// the pointer, auto-incrementing. The pointer persists across STOP and repeated
/// starts; only a write transaction's address bytes move it. Reads return the shadow
/// from the pointer, auto-incrementing and wrapping at the address space (256
/// registers for width 1, 65536 for width 2). Reads past the supplied or extended
/// contents return 0x00 (not queue mode's 0xff) and never grow the shadow; a write
/// past the contents extends it with 0x00 up to the address space, and initial
/// contents longer than the address space are truncated to it.
///
/// Mode precedence is last `_set` wins per address: installing a register file here
/// discards the scripted queue (and `esp32sim_bridge_i2c_set` discards the shadow),
/// so a register-file address never reads queue bytes. Captured writes
/// (`esp32sim_bridge_i2c_take` and txn framing) and the `esp32sim_bridge_i2c_nack`
/// flag behave the same in both modes and survive a mode switch; while NACK is set,
/// writes are still captured but change neither shadow nor pointer. Like
/// `esp32sim_bridge_i2c_set`, a new address attaches only before boot (the device
/// list is refreshed immediately when the machine has not booted yet).
///
/// Returns 0 on success, 1 if this emulator was not created with
/// `esp32sim_new_bridge`, 2 on bad arguments: a null `ptr`, `len` of 0 or over
/// 65536, `reg_width` other than 1 or 2, `bus` over 255 or `addr` over 127.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_regfile_set(e: *mut Emu, bus: u32, addr: u32, reg_width: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 || !(1..=2).contains(&reg_width) || len == 0 || len > 65_536 || ptr.is_null() { return 2; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    {
        let mut s = BridgeState::lock(&shared);
        s.set_regfile((bus as u8, addr as u8), reg_width as u8, data);
    }
    // Same refresh as `esp32sim_bridge_i2c_set`: the new address joins the bus's
    // device list now; after boot this would disturb live devices.
    if !emu.booted { emu.m.attach_devices(); }
    0
}

/// Merge fresh bytes into an installed register-file shadow at `offset`
/// without resetting its pointer (see `BridgeState::update_regfile`).
/// Returns 0 on success, 1 if this emulator was not created with
/// `esp32sim_new_bridge`, 2 on bad arguments (null `ptr`, `len` 0 or over
/// 65536, `bus` over 255, `addr` over 127, `offset` at/past the address
/// space), 3 when no register file is installed for (`bus`, `addr`).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_regfile_update(e: *mut Emu, bus: u32, addr: u32, offset: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 || len == 0 || len > 65_536 || ptr.is_null() { return 2; }
    // SAFETY: the caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    let mut s = BridgeState::lock(&shared);
    let Some(slot) = s.i2c.get(&(bus as u8, addr as u8)) else { return 3 };
    let space = slot.regfile.as_ref().map(|r| r.space()).unwrap_or(0);
    if space == 0 { return 3; }
    if (offset as usize) >= space { return 2; }
    if s.update_regfile((bus as u8, addr as u8), offset as usize, data) { 0 } else { 3 }
}

/// Drain bytes the guest wrote to a bridged I2C device into `ptr`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_take(e: *mut Emu, bus: u32, addr: u32, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    let Some(slot) = s.i2c.get_mut(&(bus as u8, addr as u8)) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let n = slot.writes.len().min(out.len());
    out[..n].copy_from_slice(&slot.writes[..n]);
    slot.writes.drain(..n);
    n as u32
}

/// Drain controller-framed I2C transactions into `ptr`. Returns the number of
/// BYTES written (0 with no bridge or no complete record); whole records only,
/// so a record larger than `cap` stays queued until the caller passes a larger
/// buffer. Record layout is documented on `TxnStream` above. 0 on a null state.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_txn_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if cap == 0 { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    s.i2c_txns.take(out) as u32
}

/// Append MISO bytes a GP-SPI host (2 or 3) returns, behind any unconsumed tail
/// (see `BridgeState::spi_append`). 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_set(e: *mut Emu, host: u32, ptr: *const u8, len: usize) -> u32 {
    if host != 2 && host != 3 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    s.spi_append(host as u8, data);
    0
}

/// Register the DC GPIO for SPI transfers under (`host`, `cs_gpio`): every
/// subsequent transaction record for that chip-select carries flag bit4
/// (stamped) + bit3 (DC level at the transfer instant), letting hosts
/// attribute command vs data exactly instead of drain-time heuristics.
/// `dc_gpio` >= 64 clears the mapping. 0 on success, 1 on bad arguments or
/// an emulator not created with `esp32sim_new_bridge`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_dc_set(e: *mut Emu, host: u32, cs_gpio: u32, dc_gpio: u32) -> u32 {
    if !(host == 2 || host == 3) || cs_gpio >= 64 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    if dc_gpio >= 64 {
        s.spi_dc.remove(&(host as u8, cs_gpio as u8));
    } else {
        s.spi_dc.insert((host as u8, cs_gpio as u8), dc_gpio as u8);
    }
    0
}


/// Register (or with kind 0, unregister) a synchronous SPI slave answered
/// in-engine during the guest transfer on (`host`, `cs_gpio`). Registered
/// slaves bypass the scripted reply queue: their responses are computed
/// synchronously per clocked byte, so guest register reads and SD block
/// polling see correctly aligned replies with no tick-drain lag.
/// `cfg` is kind-specific: MCP3008 takes 9 x f32le (vref, ch0..ch7 volts);
/// MFRC522 takes an optional 4-byte UID (default DE AD BE EF); others ignore it.
/// 0 on success, 1 on bad arguments or a non-bridge emulator.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_slave_set(e: *mut Emu, host: u32, cs_gpio: u32, kind: u32, ptr: *const u8, len: usize) -> u32 {
    if !(host == 2 || host == 3) || cs_gpio >= 64 || kind > 6 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    let key = (host as u8, cs_gpio as u8);
    if kind == 0 {
        s.spi_slaves.remove(&key);
        return 0;
    }
    // Include the host slot so txn recording (spi_reply_cs contains_key gate)
    // stays active and MOSI capture keeps flowing to the JS model drain.
    s.spi.entry(host as u8).or_default();
    let cfg: &[u8] = if len == 0 || ptr.is_null() { &[] } else { unsafe { bytes(ptr, len) } };
    s.spi_slaves.insert(key, SpiSlave::new(kind, cfg));
    0
}

/// Drain MOSI bytes the guest sent on a bridged GP-SPI host.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_take(e: *mut Emu, host: u32, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    let Some(slot) = s.spi.get_mut(&(host as u8)) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let n = slot.writes.len().min(out.len());
    out[..n].copy_from_slice(&slot.writes[..n]);
    slot.writes.drain(..n);
    n as u32
}

/// Drain controller-framed GP-SPI transfers on `host` (2 or 3) into `ptr`.
/// Returns the number of BYTES written; same record layout as the I2C stream,
/// with `bus` = host, `addr` = requested MISO byte count, `data` = MOSI bytes.
/// One record per controller USR transfer, not a concatenation across transfers.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_txn_take(e: *mut Emu, host: u32, ptr: *mut u8, cap: u32) -> u32 {
    if cap == 0 || (host != 2 && host != 3) { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    s.spi_txns.entry(host as u8).or_default().take(out) as u32
}

/// Select ACK (0) or NACK (1) for a bridged I2C device. 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_nack(e: *mut Emu, bus: u32, addr: u32, nack: u32) -> u32 {
    if bus > 255 || addr > 127 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    s.i2c.entry((bus as u8, addr as u8)).or_default().nack = nack != 0;
    0
}

/// Guest I2C-slave host write (classic ESP32): clock `ptr[0..len]` into the guest
/// slave's RX FIFO at (`bus` 0/1, `addr` <= 127) — the model-level
/// `I2c::slave_host_write` (esp-periph), which ACKs only when the guest programmed
/// SLAVE_ADDR with MS_MODE clear. Like `esp32sim_bridge_adc_set` this borrows the
/// classic bus directly and needs no bridge state. 0 on ACK, 1 on NACK, bad
/// arguments (`bus` > 1, `addr` > 127, `len` > 65536, null `ptr` with `len` > 0),
/// or a non-classic machine.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_slave_write(e: *mut Emu, bus: u32, addr: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 1 || addr > 127 || len > 65_536 || (len > 0 && ptr.is_null()) { return 1; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    let ok = if let Some(b) = esp32_bus(emu) {
        let r = b.periph.i2c[bus as usize].slave_host_write(addr as u16, data);
        if r { b.irq_dirty = true; } r
    } else if let Some(b) = esp32s3_bus(emu) {
        let r = b.periph.i2c[bus as usize].slave_host_write(addr as u16, data);
        if r { b.irq_dirty = true; } r
    } else if let Some(b) = esp32c3_bus(emu) {
        if bus != 0 { return 1; }
        let r = b.periph.i2c.slave_host_write(addr as u16, data);
        if r { b.irq_dirty = true; } r
    } else if let Some(b) = esp32c6_bus(emu) {
        if bus != 0 { return 1; }
        let r = b.periph.i2c.slave_host_write(addr as u16, data);
        if r { b.irq_dirty = true; } r
    } else if let Some(b) = esp32c5_bus(emu) {
        if bus != 0 { return 1; }
        let r = b.periph.i2c.slave_host_write(addr as u16, data);
        if r { b.irq_dirty = true; } r
    } else { false };
    if ok { 0 } else { 1 }
}

/// Guest I2C-slave host read (classic ESP32): copy up to `cap` bytes the guest
/// preset in its slave TX FIFO into `ptr`, returning the count clocked out
/// (0 on NACK — address mismatch or master personality — bad arguments, or a
/// non-classic machine). Mirrors `I2c::slave_host_read`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_slave_read(e: *mut Emu, bus: u32, addr: u32, ptr: *mut u8, cap: u32) -> u32 {
    if bus > 1 || addr > 127 || cap > 65_536 || (cap > 0 && ptr.is_null()) { return 0; }
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let res = if let Some(b) = esp32_bus(emu) {
        b.periph.i2c[bus as usize].slave_host_read(addr as u16, out).inspect(|_| { b.irq_dirty = true; })
    } else if let Some(b) = esp32s3_bus(emu) {
        b.periph.i2c[bus as usize].slave_host_read(addr as u16, out).inspect(|_| { b.irq_dirty = true; })
    } else if let Some(b) = esp32c3_bus(emu) {
        if bus != 0 { return 0; }
        b.periph.i2c.slave_host_read(addr as u16, out).inspect(|_| { b.irq_dirty = true; })
    } else if let Some(b) = esp32c6_bus(emu) {
        if bus != 0 { return 0; }
        b.periph.i2c.slave_host_read(addr as u16, out).inspect(|_| { b.irq_dirty = true; })
    } else if let Some(b) = esp32c5_bus(emu) {
        if bus != 0 { return 0; }
        b.periph.i2c.slave_host_read(addr as u16, out).inspect(|_| { b.irq_dirty = true; })
    } else { None };
    res.map_or(0, |n| n as u32)
}

/// Guest GP-SPI-slave host transfer (classic ESP32, hosts 2/3): deliver one MOSI
/// CS frame (`mosi_ptr[0..mosi_len]`) to the guest slave and copy the MISO reply
/// into `out_ptr` (up to `out_cap` bytes; pass `out_cap >= mosi_len` for a whole
/// frame). Returns the MISO bytes written, or -1 when the guest is not an armed
/// slave / arguments are bad (host other than 2/3, lengths over 65536, null
/// buffers) / the machine is not classic. This is `ClassicGpSpi::slave_host_transfer`;
/// DMA-mode frames (>64 B through INLINK/OUTLINK descriptors) drain through
/// `spi_slave_dma_step` here, exactly as on the native bus.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `mosi_ptr` must be readable for `mosi_len` bytes and `out_ptr` writable for
/// `out_cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_slave_transfer(e: *mut Emu, host: u32, mosi_ptr: *const u8, mosi_len: usize, out_ptr: *mut u8, out_cap: u32) -> i32 {
    if !(host == 2 || host == 3) || mosi_len > 65_536 || out_cap > 65_536 || (mosi_len > 0 && mosi_ptr.is_null()) || (out_cap > 0 && out_ptr.is_null()) { return -1; }
    // SAFETY: the caller supplies readable/writable buffers of the stated sizes.
    let mosi = unsafe { bytes(mosi_ptr, mosi_len) };
    let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, out_cap as usize) };
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(miso) = (if let Some(b) = esp32_bus(emu) {
        b.spi_slave_dma_step(); // stage any OUTLINK preset before the frame clocks
        let m = b.periph.spi[(host - 2) as usize].slave_host_transfer(mosi);
        if m.is_some() { b.spi_slave_dma_step(); b.irq_dirty = true; }
        m
    } else if let Some(b) = esp32s3_bus(emu) {
        b.gpspi_slave_dma_step();
        let spi = if host == 2 { &mut b.periph.spi2 } else { &mut b.periph.spi3 };
        let m = spi.slave_host_transfer(mosi);
        if m.is_some() { b.gpspi_slave_dma_step(); b.irq_dirty = true; }
        m
    } else if let Some(b) = esp32c3_bus(emu) {
        if host != 2 { return -1; }
        b.spi2_slave_dma_step();
        let m = b.periph.spi2.slave_host_transfer(mosi);
        if m.is_some() { b.spi2_slave_dma_step(); b.irq_dirty = true; }
        m
    } else if let Some(b) = esp32c6_bus(emu) {
        if host != 2 { return -1; }
        b.spi2_slave_dma_step();
        let m = b.periph.spi2.slave_host_transfer(mosi);
        if m.is_some() { b.spi2_slave_dma_step(); b.irq_dirty = true; }
        m
    } else { None }) else { return -1 };
    let n = miso.len().min(out.len());
    out[..n].copy_from_slice(&miso[..n]);
    n as i32
}

/// Pin-level GP-SPI slave-HD lane transfer (ESP32-S3 only, hosts 2/3): deliver one
/// HD CS frame to the guest slave as a host pin capture sees it, through the S3 bus
/// pump `gpspi_slave_hd_lanes_transfer` (which stages GDMA presets before the frame
/// and scatters staged WRDMA MOSI after it, the ordering the classic export above
/// mirrors through `spi_slave_dma_step`). Each phase segment is described by
/// (`*_lanes`, `*_clocks`, `*_ptr`, `*_len`): `lanes` is 1, 2 or 4 data lines,
/// `clocks` the phase's wire-clock count, and `ptr[0..len]` the segment bits packed
/// MSB-first clock-major exactly as `esp_periph::gpspi::HdLaneSegment` specifies
/// (bit `p` of the segment is lane `p % lanes` of clock `p / lanes`, lane 0 carrying
/// the earliest bit of each clock group), so `len` must equal
/// `ceil(clocks * lanes / 8)` — the bridge refuses an inconsistent descriptor before
/// anything reaches the guest. The dummy phase has no segment (it carries no bits;
/// its length derives from the guest config, as on the logical seam).
///
/// Returns the lane-packed MISO bytes written to `miso_ptr[0..miso_cap]`, or a
/// negative code, mirroring the classic export's conventions with one deliberate
/// deviation:
/// - `>= 0`: packed MISO bytes written (0 is a delivered frame with no MISO clocks:
///   a zero-clock data phase, a control command, or all-zero segments), as on the
///   classic seam. For a data command the returned segment is exactly
///   `ceil(data_clocks * data_lanes / 8)` bytes long (which the segment rule above
///   makes equal to `data_len`).
/// - `-1`: bad arguments (null `e`; host other than 2/3; a lane count other than
///   1/2/4; a segment length over 65536 or unequal to `ceil(clocks * lanes / 8)`;
///   null segment/MISO buffer with nonzero length/capacity; `miso_cap` over
///   65536), the machine is not an ESP32-S3 (classic/C3/C6/C5/S31/P4 all refuse
///   here, the same -1 the classic export and `esp32sim_bridge_sco_push` give a
///   mismatched chip), or the guest refused the frame (not an HD slave, or the
///   engine latched SLV_CMD_ERR for a command/lane/modifier mismatch).
/// - `-2`: `miso_cap` is smaller than the packed MISO segment this frame can
///   return (`data_len`, per the equality rule). Unlike the classic export, which
///   truncates the reply to `out_cap`, this is refused *before* delivery — the
///   frame is not consumed and no guest state changes — so the caller can retry
///   the identical frame with a large enough MISO buffer.
///
/// # Safety
/// `e` must be null or point to a live emulator to which the caller has exclusive
/// access; each segment `*_ptr` must be readable for `*_len` bytes and `miso_ptr`
/// writable for `miso_cap` bytes (a null pointer is accepted only with a zero
/// length/capacity).
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_slave_transfer_hd_lanes(
    e: *mut Emu,
    host: u32,
    cmd_lanes: u32, cmd_clocks: u32, cmd_ptr: *const u8, cmd_len: usize,
    addr_lanes: u32, addr_clocks: u32, addr_ptr: *const u8, addr_len: usize,
    data_lanes: u32, data_clocks: u32, data_ptr: *const u8, data_len: usize,
    miso_ptr: *mut u8, miso_cap: u32,
) -> i32 {
    if e.is_null() || !(host == 2 || host == 3) { return -1; }
    // Segment descriptors: 1/2/4 lanes, and a packed length of exactly
    // ceil(clocks * lanes / 8) bytes, capped like the classic export's lengths.
    // u64 math so a wild clock count cannot wrap the check.
    let segment_ok = |lanes: u32, clocks: u32, len: usize| {
        (lanes == 1 || lanes == 2 || lanes == 4) && len <= 65_536
            && (u64::from(clocks) * u64::from(lanes)).div_ceil(8) == len as u64
    };
    if !segment_ok(cmd_lanes, cmd_clocks, cmd_len)
        || !segment_ok(addr_lanes, addr_clocks, addr_len)
        || !segment_ok(data_lanes, data_clocks, data_len)
        || miso_cap > 65_536
        || (cmd_len > 0 && cmd_ptr.is_null())
        || (addr_len > 0 && addr_ptr.is_null())
        || (data_len > 0 && data_ptr.is_null())
        || (miso_cap > 0 && miso_ptr.is_null())
    { return -1; }
    // The packed MISO segment a delivered data frame returns is data_len bytes
    // (see the doc above); refuse an undersized buffer before consuming it.
    if (miso_cap as usize) < data_len { return -2; }
    // SAFETY: the caller supplies readable segment buffers of the stated sizes.
    let cmd = unsafe { bytes(cmd_ptr, cmd_len) };
    let addr = unsafe { bytes(addr_ptr, addr_len) };
    let data = unsafe { bytes(data_ptr, data_len) };
    // SAFETY: the caller supplies a writable MISO buffer of `miso_cap` bytes.
    // A zero capacity takes an empty slice instead of forming one from a
    // possibly-null pointer.
    let mut no_miso: [u8; 0] = [];
    let miso_out: &mut [u8] = if miso_cap == 0 {
        &mut no_miso
    } else {
        unsafe { std::slice::from_raw_parts_mut(miso_ptr, miso_cap as usize) }
    };
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(b) = esp32s3_bus(emu) else { return -1 };
    let frame = HdLaneFrame {
        cmd: HdLaneSegment { lanes: cmd_lanes as u8, clocks: cmd_clocks, bytes: cmd },
        addr: HdLaneSegment { lanes: addr_lanes as u8, clocks: addr_clocks, bytes: addr },
        data: HdLaneSegment { lanes: data_lanes as u8, clocks: data_clocks, bytes: data },
    };
    let Some(miso) = b.gpspi_slave_hd_lanes_transfer(host as u8, frame) else { return -1 };
    let n = miso.len().min(miso_out.len());
    miso_out[..n].copy_from_slice(&miso[..n]);
    n as i32
}

/// SLC host push (classic ESP32, ESP32-C6, ESP32-C5, ESP32-C61): queue one host->guest packet
/// (`ptr[0..len]`, 1..=16384 bytes, the ClassicSlc/shared-core frame cap) for the
/// slave's receive (TX) DMA links, then run the SLC step so owned descriptors fill
/// now. 0 on success, 1 when the queue is full, the packet is out of range, or the
/// machine has no SLC slave (the S3 has no sourced SLC map and stays refused here).
/// The peer SDIO host (CMD5/52/53 + SLCHOST) is not modelled by this seam — it is
/// the packet queue only.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_slc_host_push(e: *mut Emu, ptr: *const u8, len: usize) -> u32 {
    if len == 0 || len > 16_384 || ptr.is_null() { return 1; }
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    if let Some(b) = esp32c6_bus(emu) { return u32::from(!b.slc_host_push(data)); }
    if let Some(b) = esp32c5_bus(emu) { return u32::from(!b.slc_host_push(data)); }
    if let Some(b) = esp32c61_bus(emu) { return u32::from(!b.slc_host_push(data)); }
    let Some(b) = esp32_bus(emu) else { return 1 };
    if !b.periph.slc.slave_host_push(data) { return 1; }
    b.slc_step();
    0
}

/// SLC host take (classic ESP32, ESP32-C6, ESP32-C5, ESP32-C61): drain guest->host packets
/// completed by the slave's send (RX) DMA links. Wire format per frame:
/// `[len u32le][payload]`, a frame is only consumed whole (the
/// `esp32sim_bridge_rmt_take` pattern), so a too-small buffer defers it. Returns
/// bytes written (0 when nothing fits, on bad arguments, or on a machine with no
/// SLC slave — the S3 stays refused).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_slc_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 4 || ptr.is_null() { return 0; }
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    if let Some(b) = esp32c6_bus(emu) {
        let mut n = 0usize;
        while let Some(len) = b.slc_host_peek_len() {
            if n + 4 + len > out.len() { break; }
            let packet = b.slc_take_host_packet().unwrap_or_default();
            out[n..n + 4].copy_from_slice(&(packet.len() as u32).to_le_bytes());
            out[n + 4..n + 4 + packet.len()].copy_from_slice(&packet);
            n += 4 + packet.len();
        }
        return n as u32;
    }
    if let Some(b) = esp32c5_bus(emu) {
        let mut n = 0usize;
        while let Some(len) = b.slc_host_peek_len() {
            if n + 4 + len > out.len() { break; }
            let packet = b.slc_take_host_packet().unwrap_or_default();
            out[n..n + 4].copy_from_slice(&(packet.len() as u32).to_le_bytes());
            out[n + 4..n + 4 + packet.len()].copy_from_slice(&packet);
            n += 4 + packet.len();
        }
        return n as u32;
    }
    if let Some(b) = esp32c61_bus(emu) {
        let mut n = 0usize;
        while let Some(len) = b.slc_host_peek_len() {
            if n + 4 + len > out.len() { break; }
            let packet = b.slc_take_host_packet().unwrap_or_default();
            out[n..n + 4].copy_from_slice(&(packet.len() as u32).to_le_bytes());
            out[n + 4..n + 4 + packet.len()].copy_from_slice(&packet);
            n += 4 + packet.len();
        }
        return n as u32;
    }
    let Some(b) = esp32_bus(emu) else { return 0 };
    let mut n = 0usize;
    while let Some(len) = b.periph.slc.host_peek_len() {
        if n + 4 + len > out.len() { break; }
        let packet = b.periph.slc.take_host_packet().unwrap_or_default();
        out[n..n + 4].copy_from_slice(&(packet.len() as u32).to_le_bytes());
        out[n + 4..n + 4 + packet.len()].copy_from_slice(&packet);
        n += 4 + packet.len();
    }
    n as u32
}

/// Peer SCO injection (classic ESP32): deliver one host SCO payload
/// (`ptr[0..len]`, 1..=255 bytes — the HCI SCO packet's one-octet length
/// cap; Bluetooth packet types run HV3 30 B up to EV4 120 B and EV5) on
/// connection `handle` (1..=0xfff) into the built-in controller, so the
/// guest VHCI task receives it as an H4 type-3 packet. Returns the payload
/// bytes accepted (`len`), or -1 when there is no live built-in link on
/// `handle` (including one still paging), HCI forwarding is on (hosts push
/// type-3 packets with `push_hci` there instead), the machine is not
/// classic, or the arguments are bad (handle/length out of range, null
/// `ptr`). This is `esp32::ble::host_sco_push`, borrowing the classic bus
/// directly like `esp32sim_bridge_adc_set`; there is no drain/counter
/// export (the controller's per-link SCO count stays engine-internal).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_sco_push(e: *mut Emu, handle: u32, ptr: *const u8, len: usize) -> i32 {
    if handle == 0 || handle > 0xfff || len == 0 || len > 255 || ptr.is_null() { return -1; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(b) = esp32_bus(emu) else { return -1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    if esp32::ble::host_sco_push(b, handle as u16, data) { len as i32 } else { -1 }
}

/// Routed PWM frequency in Hz at a GPIO, or -1 when there is no running snapshot.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_pwm_hz(e: *mut Emu, pin: u32) -> f64 {
    if pin > 255 { return -1.0; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().pwm_output(pin as u8).map_or(-1.0, |(hz, _)| hz)
}

/// Routed PWM duty in 0..65535 at a GPIO, or `u32::MAX` when there is no snapshot.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_pwm_duty(e: *mut Emu, pin: u32) -> u32 {
    if pin > 255 { return u32::MAX; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().pwm_output(pin as u8).map_or(u32::MAX, |(_, duty)| duty)
}

/// Supply a post-attenuation 12-bit ADC count (0..4095) for a pad. 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_adc_set(e: *mut Emu, pin: u32, raw: u32) -> u32 {
    if pin > 255 || raw > 4095 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    if emu.m.bus().adc_set_raw(pin as u8, raw as u16) { 0 } else { 1 }
}

/// Last ADC conversion: `(generation << 16) | raw`, or `u64::MAX` for an unsupported pad.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_adc_get(e: *mut Emu, pin: u32) -> u64 {
    if pin > 255 { return u64::MAX; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().adc_observation(pin as u8).map_or(u64::MAX, |o| ((o.generation & 0xffff_ffff) << 16) | u64::from(o.raw))
}

/// Supply the host die temperature in millidegrees Celsius (e.g. 37_500 for
/// 37.5 C). The value is stored at the chip's TSENS model consume point, so
/// guest temperature reads convert from it through the model exactly as from
/// silicon (every chip's in-engine TSENS model; each model's raw8 transfer is
/// the inverse of its guest conversion — classic `(raw-32)/1.8`, the IDF
/// `0.4386*raw - 20.52` degree math at DAC offset 0 on S3/S31/C3/C6/C5/H2/P4).
/// Returns 0 on success, -1 for a null emulator or a chip with no consumable
/// TSENS model (the `SocBus::temp_set` default refuses rather than inventing
/// behavior).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_temp_set(e: *mut Emu, millidegrees: i32) -> i32 {
    if e.is_null() { return -1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    if emu.m.bus().temp_set(millidegrees) { 0 } else { -1 }
}

/// Drive a capacitive touch pad's host-side touched state (classic
/// GPIO4/0/2/15/13/12/14/27/33/32, S3 GPIO1..=14): a touched pad measures
/// ~300 counts against the ~1000 untouched default in the guest's
/// touchRead path. 0 on success (a real touch pad on this chip), 1 for a
/// non-touch pin, an out-of-range pin, or a chip with no touch pads.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_touch_set(e: *mut Emu, pin: u32, touched: u32) -> u32 {
    if pin > 255 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    let bus = emu.m.bus();
    if !bus.has_touch_pad(pin as u8) { return 1; }
    bus.set_touch_input(pin as u8, touched != 0);
    0
}

/// Push stereo i16le frames to an I2S input port. Returns frames accepted,
/// or `u32::MAX` for an unsupported port or a length not divisible by four.
/// The same seam under the RX-feed name is `esp32sim_bridge_i2s_feed` (below).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_pcm(e: *mut Emu, port: u32, ptr: *const u8, len: usize) -> u32 {
    if !len.is_multiple_of(4) { return u32::MAX; }
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    let frames: Vec<[i16; 2]> = data.as_chunks::<4>().0.iter()
        .map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]).collect();
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    match emu.m.bus().i2s_input(port as usize) { Some(src) => src.push(&frames) as u32, None => u32::MAX }
}

/// Feed stereo i16le PCM frames INTO a guest I2S RX port: the host-microphone seam
/// (`onMicrophoneRequest` -> runner `i2sPcm(port, frames)` -> this export). Frames queue
/// in the same per-controller `PcmInput` (`SocBus::i2s_input`) the GDMA-IN RX model
/// consumes at the guest's programmed RX clock, so a guest `i2s_read` receives them in
/// order; an unsupported RX mode simply holds the queue (esp-periph i2s rx model).
///
/// ABI (identical to the `i2sPcm` service, which passes a byte count):
/// `esp32sim_bridge_i2s_feed(e, port, ptr, len) -> u32` — `len` is a byte length of
/// little-endian i16 pairs `[L, R]` (4 bytes per stereo frame). Returns frames accepted
/// (`<= len / 4`; the per-controller queue caps at 65536 frames), or the `u32::MAX`
/// sentinel the FE service checks for: a null emulator, a null `ptr` with `len > 0`, a
/// length not divisible by four, or a port the chip does not have (`i2s_input` is `None`:
/// classic/S3/S31 ports 0-1, C3/C6/C5 port 0, P4 ports 0-2). This is the same seam
/// as the pre-existing `esp32sim_bridge_i2s_pcm`, kept working for pinned callers; `_feed`
/// is the canonical RX name at the next wasm repin.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_feed(e: *mut Emu, port: u32, ptr: *const u8, len: usize) -> u32 {
    if e.is_null() || (ptr.is_null() && len != 0) { return u32::MAX; }
    // SAFETY: forwards the caller's emulator and buffer unchanged; the null checks above
    // run before any dereference.
    unsafe { esp32sim_bridge_i2s_pcm(e, port, ptr, len) }
}

/// Snapshot the engine's captured I2S TX samples (i16le, left channel of
/// whichever port has produced frames) into `ptr`. Returns the number of
/// i16 samples written, capped at `cap / 2` — zero on chips whose bus does
/// not record TX PCM (C3/C6). The snapshot is cumulative; hosts that feed a
/// component once per tick should drain only samples beyond the last count.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// Drain completed RMT TX frames captured at the board callback. Wire
/// format per frame: [gpio u8][nbits u32le][bits packed MSB-first]. A frame
/// is only consumed whole, so a too-small buffer defers it (the runner
/// allocates generously). Bits are the engine's decoded WS2812 data bits
/// (one per RMT item, MSB-first per byte), which is all a NeoPixel model
/// needs to reconstruct the DIN waveform.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive
/// access; `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_rmt_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 5 || ptr.is_null() { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let mut n = 0usize;
    while let Some((pin, bits)) = s.rmt_frames.front() {
        let nb = bits.len();
        let packed = nb.div_ceil(8);
        if n + 5 + packed > out.len() { break; }
        out[n] = *pin;
        out[n + 1..n + 5].copy_from_slice(&(nb as u32).to_le_bytes());
        for i in 0..packed { out[n + 5 + i] = 0; }
        for (i, &b) in bits.iter().enumerate() {
            if b { out[n + 5 + i / 8] |= 0x80 >> (i % 8); }
        }
        n += 5 + packed;
        s.rmt_frames.pop_front();
    }
    n as u32
}

/// `ptr` must be writable for `cap` bytes.
/// Consume window over a head-trimmed PCM bank: `base` is the absolute
/// frame index of bank[0] (frames_out - bank.len()), `cursor` the next
/// absolute frame the host wants. Returns (start, count) clamped to the
/// retained window; a cursor behind base (host lagged past the trim)
/// resyncs to the oldest retained sample.
fn i2s_window(base: u64, bank_len: usize, cursor: u64, cap_samples: usize) -> (usize, usize) {
    let cur = cursor.max(base);
    let start = ((cur - base) as usize).min(bank_len);
    let avail = bank_len - start;
    (start, avail.min(cap_samples))
}

/// # Safety
/// `e` must be a live `Emu` from `esp32sim_new_bridge`, exclusively borrowed
/// for the call; `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_take(e: *mut Emu, port: u32, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 2 || port > 1 { return 0; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    // Consume-offset semantics: copy only frames after this port's cursor
    // (O(new samples) per call, independent of bank size — the previous
    // cumulative-from-zero copy cost grew linearly with cell duration and
    // churned the WASM heap on long I2S cells). The bank itself is allowed
    // to head-trim via capture() once the consumer is cursor-based.
    let (base, start, n, chunk) = {
        let frames = emu.m.bus().audio_frames();
        let (pcm, _rate) = emu.m.bus().audio();
        let base = frames.saturating_sub(pcm.len() as u64);
        let prev = match state(e) { Some(s) => s.i2s_cursor[port as usize], None => return 0 };
        let (start, n) = i2s_window(base, pcm.len(), prev, cap as usize / 2);
        (base, start, n, pcm[start..start + n].to_vec())
    };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n * 2) };
    for (i, sample) in chunk.iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
    }
    if let Some(mut s) = state(e) {
        s.i2s_cursor[port as usize] = base + (start + n) as u64;
    }
    n as u32
}

/// Guest-as-host USB: install a Rust CDC gadget peer (`esp_periph::usb_otg::CdcGadgetPeer`,
/// the port of the JS `openhw-usb-cdc-gadget` token model) behind the chip's DWC2 host
/// port, through the `SocBus::set_usb_host_peer` trait seam (wired on the ESP32-S3,
/// ESP32-S31 and ESP32-P4, whose buses mount a DWC2 host port; every other chip
/// refuses). Installing a
/// peer alone connects nothing: the guest firmware still routes the PHY, forces host mode
/// (`GUSBCFG.FHMOD`), powers the port and resets it, exactly as on silicon — then its own
/// host stack enumerates the gadget (GET_DESCRIPTOR / SET_ADDRESS / SET_CONFIGURATION)
/// and exchanges bulk data with it inside `esp32sim_run`. Unlike the other bridge exports
/// this one does not require an `esp32sim_new_bridge` emulator: the FE runner's
/// `startUsbHostDevice` calls it on its regular emulator.
///
/// ABI (the shape the FE runner `startUsbHostDevice` already calls):
/// `esp32sim_usb_host_peer_attach(emu, vid, pid, mps0, speed) -> i32`, also exported
/// under the host-bridge name `esp32sim_bridge_usb_host_peer_attach` with the same ABI.
/// `vid`/`pid` are the gadget's USB vendor/product ids (0..=0xffff; the runner masks to
/// 16 bits and defaults to the gadget component's 0x303a/0x4001), `mps0` is endpoint 0's
/// packet size (8, 16, 32 or 64), `speed` is 1 = full speed or 2 = high speed (0 = none
/// and anything else is refused; `Speed` has no low-speed device). A successful call
/// replaces any peer installed before it on the port. Returns 0 on success and -1 on bad
/// arguments (a null `emu`, checked first, a vid/pid over 0xffff, an `mps0` outside
/// {8,16,32,64}, or a speed outside {1,2}) or when the chip has no DWC2 host port to
/// install on (the trait default `Err`).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_host_peer_attach(e: *mut Emu, vid: u32, pid: u32, mps0: u32, speed: u32) -> i32 {
    if e.is_null() { return -1; }
    let speed = match speed {
        1 => esp_periph::usb_otg::Speed::Full,
        2 => esp_periph::usb_otg::Speed::High,
        _ => return -1,
    };
    if vid > 0xffff || pid > 0xffff || ![8, 16, 32, 64].contains(&mps0) { return -1; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let peer = Box::new(esp_periph::usb_otg::CdcGadgetPeer::new(vid as u16, pid as u16, mps0 as u8, speed));
    match emu.m.bus().set_usb_host_peer(peer, speed) { Ok(()) => 0, Err(_) => -1 }
}

/// The host-bridge name for `esp32sim_usb_host_peer_attach` (same ABI, see there).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_usb_host_peer_attach(e: *mut Emu, vid: u32, pid: u32, mps0: u32, speed: u32) -> i32 {
    // SAFETY: forwards the caller's emulator and arguments unchanged; the null check
    // inside runs before any dereference.
    unsafe { esp32sim_usb_host_peer_attach(e, vid, pid, mps0, speed) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i2s_window_clamps_to_retained_bank() {
        // Cursor inside the window: starts mid-bank, capped by caller cap.
        assert_eq!(i2s_window(1000, 100, 1050, 50), (50, 50));
        // Cursor behind the trim base (host lagged): resync to oldest.
        assert_eq!(i2s_window(1000, 100, 990, 50), (0, 50));
        // Cursor past the end: nothing new.
        assert_eq!(i2s_window(1000, 100, 1200, 50), (100, 0));
        // Zero cap and empty bank edge cases.
        assert_eq!(i2s_window(0, 0, 0, 50), (0, 0));
        assert_eq!(i2s_window(42, 10, 42, 0), (0, 0));
    }

    #[test]
    fn i2s_feed_delivers_pcm_to_s3_guest_dma_rx() {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        // Stereo i16le frames [L, R]: the exact pattern the guest DMA buffer must hold.
        let frames: [[i16; 2]; 4] = [[0x1234, -2345], [0x5678, 0x1111], [-30000, 30000], [-1, 1]];
        let mut bytes = Vec::new();
        for f in frames { for s in f { bytes.extend_from_slice(&s.to_le_bytes()); } }
        assert_eq!(bytes.len(), 16);
        // SAFETY: p is live and exclusively borrowed; bytes readable for len.
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 0, bytes.as_ptr(), bytes.len()) }, 4, "frames accepted");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 0, bytes.as_ptr(), bytes.len() - 1) }, u32::MAX, "length not a whole number of stereo frames");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 2, bytes.as_ptr(), bytes.len()) }, u32::MAX, "S3 has ports 0 and 1 only");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(std::ptr::null_mut(), 0, bytes.as_ptr(), bytes.len()) }, u32::MAX, "null emulator");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let bus = emu.m.bus();
            const I2S: u32 = 0x6000_f000;
            const DMA: u32 = 0x6003_f000;
            const RAM: u32 = 0x3fc9_0000;
            // Guest configures I2S0 RX standard 16-bit stereo at 8 kHz (the register
            // sequence of cli/tests/i2s_rx.rs, mirrored): PLL240 clock divider,
            // RX_CONF1 16-bit, TDM two slots, EOF after the four fed frames.
            bus.write32(I2S + 0x30, (1 << 26) | (2 << 27) | 25).unwrap();
            bus.write32(I2S + 0x28, (24 << 7) | (15 << 13) | (15 << 18) | (15 << 24)).unwrap();
            bus.write32(I2S + 0x50, (1 << 16) | 3).unwrap();
            bus.write32(I2S + 0x64, 16).unwrap();
            bus.write32(RAM, 16 | (1 << 31)).unwrap();
            bus.write32(RAM + 4, RAM + 64).unwrap();
            bus.write32(RAM + 8, 0).unwrap();
            bus.write32(DMA + 4, 1 << 12).unwrap();
            bus.write32(DMA + 0x48, 3).unwrap();
            bus.write32(DMA + 0x20, (RAM & 0xfffff) | (1 << 22)).unwrap();
            bus.write32(DMA + 0x10, 3).unwrap();
            bus.write32(I2S + 0x20, 4).unwrap(); // RX_START
            for _ in 0..4 { bus.tick(30_000); } // 240 MHz / 8 kHz: one frame each
            assert_eq!(bus.read32(DMA + 0xc).unwrap() & 3, 3, "GDMA-IN EOF + done");
            assert_eq!(bus.read32(RAM + 64).unwrap(), 0xf6d7_1234, "frame 0 [0x1234, -2345]");
            assert_eq!(bus.read32(RAM + 68).unwrap(), 0x1111_5678, "frame 1 [0x5678, 0x1111]");
            assert_eq!(bus.read32(RAM + 72).unwrap(), 0x7530_8ad0, "frame 2 [-30000, 30000]");
            assert_eq!(bus.read32(RAM + 76).unwrap(), 0x0001_ffff, "frame 3 [-1, 1]");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn i2s_feed_accepts_pcm_on_p4_ports_0_to_2() {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "P4 bridge factory");
        // Two stereo i16le frames, the probe pattern every other board accepts.
        let mut bytes = Vec::new();
        for s in [0x1234i16, -2345, 0x5678, 0x1111] { bytes.extend_from_slice(&s.to_le_bytes()); }
        // SAFETY: p is live and exclusively borrowed; bytes readable for len.
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 0, bytes.as_ptr(), bytes.len()) }, 2, "P4 port 0 frames accepted");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 1, bytes.as_ptr(), bytes.len()) }, 2, "P4 port 1 frames accepted");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 2, bytes.as_ptr(), bytes.len()) }, 2, "P4 port 2 frames accepted");
        assert_eq!(unsafe { esp32sim_bridge_i2s_feed(p, 3, bytes.as_ptr(), bytes.len()) }, u32::MAX, "P4 has ports 0 to 2 only");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn txn_stream_frames_address_rw_bytes_and_stop() {
        let mut s = TxnStream::default();
        s.begin(0, 0x3c, false, false);
        for b in [0x00, 0xaf, 0xd5] { s.byte(b); }
        s.finish(true, false);
        s.begin(0, 0x3c, true, false);
        for b in [0x5a, 0xa5] { s.byte(b); }
        s.finish(true, false);
        let mut out = [0u8; 64];
        assert_eq!(s.take(&mut out), 12 + 11);
        // write record: bus 0, addr 0x3c, rw 0, nack 0, len 3, seq 1, data, STOP
        assert_eq!(&out[..8], &[0, 0x3c, 0, 0, 3, 0, 1, 0]);
        assert_eq!(&out[8..11], &[0x00, 0xaf, 0xd5]);
        assert_eq!(out[11], 1);
        assert_eq!(&out[12..18], &[0, 0x3c, 1, 0, 2, 0]);
        assert_eq!(&out[20..22], &[0x5a, 0xa5]);
        assert_eq!(out[22], 1);
        assert_eq!(s.take(&mut out), 0);
    }

    #[test]
    fn txn_stream_never_splits_a_record_and_keeps_open_records() {
        let mut s = TxnStream::default();
        s.begin(2, 4, false, false);
        for b in [1, 2, 3, 4] { s.byte(b); }
        s.finish(true, false);
        // An un-STOPped repeated start stays out of `take` until it closes.
        s.begin(2, 4, false, false);
        s.byte(9);
        let mut small = [0u8; 12];
        assert_eq!(s.take(&mut small), 0);
        s.finish(false, true);                          // repeated start, NACK
        let mut out = [0u8; 32];
        assert_eq!(s.take(&mut out), 13 + 10);
        assert_eq!(out[12], 1);
        assert_eq!(&out[13..17], &[2, 4, 0, 1]);
        assert_eq!(out[21], 9);
        assert_eq!(out[22], 0);                          // no STOP
        assert_eq!(s.take(&mut out), 0);
    }

    fn reg_device(state: &Shared) -> HostI2cDevice {
        HostI2cDevice { state: state.clone(), key: (0, 0x42) }
    }
    fn install_regfile(state: &Shared, reg_width: u8, data: &[u8]) {
        BridgeState::lock(state).set_regfile((0, 0x42), reg_width, data);
    }
    fn write_reg(d: &mut HostI2cDevice, reg: &[u8], data: &[u8]) {
        assert!(d.start(false));
        for &b in reg.iter().chain(data) { assert!(d.write(b)); }
        d.stop();
    }
    fn read_reg(d: &mut HostI2cDevice, reg: &[u8], n: usize) -> Vec<u8> {
        assert!(d.start(false));
        for &b in reg { assert!(d.write(b)); }
        assert!(d.start(true));
        (0..n).map(|_| d.read()).collect()
    }

    #[test]
    fn regfile_write_then_readback_shadow() {
        let state = new_state();
        install_regfile(&state, 1, &[0x10, 0x20, 0x30, 0x40]);
        let mut d = reg_device(&state);
        assert_eq!(read_reg(&mut d, &[0], 2), [0x10, 0x20], "initial contents by register");
        write_reg(&mut d, &[2], &[0xEE]);
        assert_eq!(read_reg(&mut d, &[2], 2), [0xEE, 0x40]);
        // Captured writes still see the register-address byte and the data byte.
        let s = BridgeState::lock(&state);
        assert_eq!(s.i2c[&(0, 0x42)].writes, [0, 2, 0xEE, 2]);
    }

    #[test]
    fn regfile_pointer_persists_across_stop_and_start() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2, 0xa3]);
        let mut d = reg_device(&state);
        assert!(d.start(false));
        assert!(d.write(1));
        d.stop();
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa1);
        assert_eq!(d.read(), 0xa2);
        d.stop();
        // A bare read transaction continues where the pointer stopped.
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa3);
    }

    #[test]
    fn regfile_update_merges_without_resetting_pointer() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2, 0xa3]);
        let mut d = reg_device(&state);
        // Guest sets the pointer to register 2 and reads one byte.
        assert!(d.start(false));
        assert!(d.write(2));
        d.stop();
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa2);
        // Host refreshes registers 0..2 (live measurements) mid-stream:
        // the pointer (now at 3) and the guest phase must survive.
        assert!(BridgeState::lock(&state).update_regfile((0, 0x42), 0, &[0xb0, 0xb1, 0xb2]));
        assert_eq!(d.read(), 0xa3, "pointer preserved across host refresh");
        d.stop();
        assert_eq!(read_reg(&mut d, &[0], 3), [0xb0, 0xb1, 0xb2]);
        // No register file installed -> update reports false.
        assert!(!BridgeState::lock(&state).update_regfile((0, 0x43), 0, &[1]));
    }

    #[test]
    fn regfile_two_byte_address_is_big_endian() {
        let state = new_state();
        let mut shadow = [0u8; 512];
        shadow[1] = 0xaa;
        shadow[0x100] = 0xbb;
        install_regfile(&state, 2, &shadow);
        let mut d = reg_device(&state);
        // 0x0100 sent high byte first (Gt911/Ov5640 order); little-endian would land on 0x0001.
        assert_eq!(read_reg(&mut d, &[0x01, 0x00], 1), [0xbb]);
        write_reg(&mut d, &[0x01, 0x00], &[0x5c]);
        assert_eq!(read_reg(&mut d, &[0x01, 0x00], 1), [0x5c]);
        assert_eq!(read_reg(&mut d, &[0x00, 0x01], 1), [0xaa]);
    }

    #[test]
    fn regfile_read_past_end_is_zero_and_write_extends_the_shadow() {
        let state = new_state();
        install_regfile(&state, 1, &[1, 2, 3]);
        let mut d = reg_device(&state);
        assert_eq!(read_reg(&mut d, &[0], 5), [1, 2, 3, 0, 0]);
        write_reg(&mut d, &[5], &[0x77]);
        assert_eq!(read_reg(&mut d, &[3], 4), [0, 0, 0x77, 0]);
    }

    #[test]
    fn regfile_pointer_wraps_at_the_address_space() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1]);
        let mut d = reg_device(&state);
        assert!(d.start(false));
        assert!(d.write(0xff));
        assert!(d.write(0xee));
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa0, "the data write at 0xff wrapped the pointer to register 0");
    }

    #[test]
    fn regfile_nack_nacks_and_leaves_the_shadow_and_pointer_alone() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2]);
        let mut d = reg_device(&state);
        write_reg(&mut d, &[1], &[]);
        BridgeState::lock(&state).i2c.entry((0, 0x42)).or_default().nack = true;
        assert!(!d.start(false));
        assert!(!d.write(0));
        assert!(!d.write(0xee));
        assert!(!d.start(true));
        BridgeState::lock(&state).i2c.entry((0, 0x42)).or_default().nack = false;
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa1, "the nacked write moved neither pointer nor shadow");
    }

    #[test]
    fn regfile_and_queue_modes_replace_each_other_per_address() {
        let state = new_state();
        let mut d = reg_device(&state);
        BridgeState::lock(&state).set_queue((0, 0x42), &[0xde, 0xad]);
        assert!(d.start(true));
        assert_eq!(d.read(), 0xde);
        install_regfile(&state, 1, &[0x11, 0x22]);
        assert_eq!(read_reg(&mut d, &[0], 3), [0x11, 0x22, 0], "the queued 0xad is not consulted");
        BridgeState::lock(&state).set_queue((0, 0x42), &[0x99]);
        assert!(d.start(true));
        assert_eq!(d.read(), 0x99, "back in queue mode");
        assert_eq!(d.read(), 0xff, "an empty queue still reads 0xff");
    }

    #[test]
    fn spi_append_keeps_the_unconsumed_tail_ahead_of_new_replies() {
        let mut s = BridgeState::default();
        s.spi_append(2, &[1, 2, 3, 4]);
        assert_eq!(s.spi_reply_bytes(2, 2), Some(vec![1, 2]));
        s.spi_append(2, &[5, 6]);
        assert_eq!(s.spi_reply_bytes(2, 3), Some(vec![3, 4, 5]), "the old tail precedes the appended bytes");
        assert_eq!(s.spi_reply_bytes(2, 4), Some(vec![6, 0xff, 0xff, 0xff]), "past the tail reads 0xff");
        s.spi_append(2, &[7]);
        assert_eq!(s.spi_reply_bytes(2, 2), Some(vec![7, 0xff]), "padding did not consume the appended byte");
        assert_eq!(s.spi_reply_bytes(3, 1), None, "an untouched host has no slot");
    }

    // --- Synchronous SPI slave proofs (MFRC522/NRF24/CC1101/MCP3008/SD) ---
    // Each CS assertion starts at byte index 0; releasing CS (an empty
    // exchange with cs_asserted=false after an asserted one) re-arms framing.
    fn slave_xfer(s: &mut SpiSlave, tx: &[u8]) -> Vec<u8> { s.exchange(tx, tx.len(), true) }
    fn slave_release(s: &mut SpiSlave) { let _ = s.exchange(&[], 0, false); }

    fn sd_responses(s: &mut SpiSlave, cmd: [u8; 6], resp_len: usize) -> Vec<u8> {
        slave_release(s);
        let mut tx = cmd.to_vec();
        tx.resize(6 + resp_len, 0xFF);
        slave_xfer(s, &tx)[6..].to_vec()
    }
    fn sd_write_block(s: &mut SpiSlave, sector: u32, data: &[u8]) -> Vec<u8> {
        assert_eq!(data.len(), 512);
        let arg = sector.to_be_bytes();
        assert_eq!(sd_responses(s, [0x58, arg[0], arg[1], arg[2], arg[3], 0xFF], 1), [0x00], "CMD24 R1");
        let mut tx = vec![0xFE];
        tx.extend_from_slice(data);
        tx.extend_from_slice(&[0xFF, 0xFF]); // block CRC16, model compares none
        let _ = slave_xfer(s, &tx);
        slave_xfer(s, &[0xFF; 5]) // data-response 0x05, then busy 0x00s
    }

    #[test]
    fn spi_slave_sd_init17_24_and_wild_sector_rejected() {
        let mut s = SpiSlave::new(SPI_SLAVE_SD, &[]);
        let block0: Vec<u8> = (0..512).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
        {
            let sd = s.sd.as_deref_mut().unwrap();
            sd.image[..512].copy_from_slice(&block0);
            assert_eq!(sd.image.len(), 8 << 20);
        }
        assert_eq!(sd_responses(&mut s, [0x40, 0, 0, 0, 0, 0x95], 1), [0x01], "CMD0 R1 idle");
        assert_eq!(sd_responses(&mut s, [0x48, 0, 0, 0x01, 0xAA, 0xFF], 5), [0x01, 0, 0, 0x01, 0xAA], "CMD8 R7 echo");
        assert_eq!(sd_responses(&mut s, [0x77, 0, 0, 0, 0, 0xFF], 1), [0x01], "CMD55 while idle");
        assert_eq!(sd_responses(&mut s, [0x7A, 0, 0, 0, 0, 0xFF], 5), [0x01, 0x40, 0xFF, 0x80, 0x00], "CMD58 while idle: R1 idle bit + OCR");
        assert_eq!(sd_responses(&mut s, [0x69, 0x40, 0, 0, 0, 0xFF], 1), [0x00], "CMD41 ready");
        assert_eq!(sd_responses(&mut s, [0x7A, 0, 0, 0, 0, 0xFF], 5), [0x00, 0x40, 0xFF, 0x80, 0x00], "CMD58 after ACMD41: idle cleared");
        assert_eq!(sd_responses(&mut s, [0x6A, 0, 0, 0, 0, 0xFF], 1), [0x00], "CMD42 R1");
        let r = sd_responses(&mut s, [0x51, 0, 0, 0, 0, 0xFF], 516);
        assert_eq!((r[0], r[1]), (0x00, 0xFE), "CMD17 R1 + token");
        assert_eq!(&r[2..514], block0.as_slice(), "CMD17 block 0 at offset 0*512");
        let crc = crc16_sd(&block0);
        assert_eq!((r[514], r[515]), ((crc >> 8) as u8, (crc & 0xFF) as u8), "CMD17 CRC16");
        let block1: Vec<u8> = (0..512).map(|i| (i as u8) ^ 0x5A).collect();
        assert_eq!(sd_write_block(&mut s, 1, &block1), [0x05, 0, 0, 0, 0], "CMD24 data accepted");
        {
            let sd = s.sd.as_deref().unwrap();
            let off = (u64::from(1u32) * 512) as usize;
            assert_eq!(&sd.image[off..off + 512], block1.as_slice(), "CMD24 landed at sector 1*512");
            assert_eq!(sd.image.len(), 8 << 20);
        }
        let r = sd_responses(&mut s, [0x51, 0, 0, 0, 1, 0xFF], 516);
        assert_eq!(&r[2..514], block1.as_slice(), "CMD24 readback");
        // Wild sector: u64 offset math + 64MiB cap must drop the write, not
        // panic or grow the image (the byte-wise 0x05 ack is existing intent).
        assert_eq!(sd_write_block(&mut s, 0xFFFF_FFFF, &vec![0xEE; 512])[0], 0x05);
        {
            let sd = s.sd.as_deref().unwrap();
            assert_eq!(sd.image.len(), 8 << 20, "wild CMD24 did not grow the image");
            assert_eq!(&sd.image[..512], block0.as_slice());
            assert_eq!(&sd.image[512..1024], block1.as_slice(), "wild CMD24 left block 1 intact");
        }
        let r = sd_responses(&mut s, [0x51, 0, 0, 0, 1, 0xFF], 516);
        assert_eq!(&r[2..514], block1.as_slice(), "block 1 still reads back after wild CMD24");
    }

    #[test]
    fn spi_slave_sd_cfg_seed_stream18_cmd12_and_write25() {
        // cfg seeding: a >=512B host image lands at offset 0, zero-padded
        // to the fixed 8MiB card (the FE passes its JS model's storage).
        let blk = |seed: u8| -> Vec<u8> { (0..512).map(|i| seed.wrapping_add(i as u8)).collect() };
        let (b0, b1, b2) = (blk(0x10), blk(0x41), blk(0x72));
        let mut cfg = Vec::new();
        cfg.extend_from_slice(&b0);
        cfg.extend_from_slice(&b1);
        cfg.extend_from_slice(&b2);
        let mut s = SpiSlave::new(SPI_SLAVE_SD, &cfg);
        {
            let sd = s.sd.as_deref().unwrap();
            assert_eq!(sd.image.len(), 8 << 20, "cfg image resized to 8MiB");
            assert_eq!(&sd.image[..512], b0.as_slice(), "cfg sector 0 seeded");
            assert_eq!(&sd.image[1024..1536], b2.as_slice(), "cfg sector 2 seeded");
            assert_eq!(sd.image[1536], 0, "past cfg end zero-padded");
        }
        // Init dance the FatFs glue drives: CMD58 must report idle (R1=1)
        // until ACMD41 clears it.
        assert_eq!(sd_responses(&mut s, [0x40, 0, 0, 0, 0, 0x95], 1), [0x01], "CMD0 R1 idle");
        assert_eq!(sd_responses(&mut s, [0x48, 0, 0, 0x01, 0xAA, 0xFF], 5), [0x01, 0, 0, 0x01, 0xAA], "CMD8 R7 echo");
        assert_eq!(sd_responses(&mut s, [0x7A, 0, 0, 0, 0, 0xFF], 5), [0x01, 0x40, 0xFF, 0x80, 0x00], "CMD58 idle R1=1 + OCR");
        assert_eq!(sd_responses(&mut s, [0x77, 0, 0, 0, 0, 0xFF], 1), [0x01], "CMD55 idle");
        assert_eq!(sd_responses(&mut s, [0x69, 0x40, 0, 0, 0, 0xFF], 1), [0x00], "ACMD41 ready");
        assert_eq!(sd_responses(&mut s, [0x7A, 0, 0, 0, 0, 0xFF], 5), [0x00, 0x40, 0xFF, 0x80, 0x00], "CMD58 ready R1=0 + OCR");
        assert_eq!(sd_responses(&mut s, [0x6A, 0, 0, 0, 0, 0xFF], 1), [0x00], "CMD42 R1");

        // CMD18 streaming read: sector 0 rides the command frame, then
        // each further 0xFF-clocked frame pulls the next sector on demand
        // (no CS release between — sd_responses would abort the stream).
        let check_sector = |r: &[u8], data: &[u8], what: &str| {
            assert_eq!(r[1], 0xFE, "{what} data token");
            assert_eq!(&r[2..514], data, "{what} exact bytes");
            let crc = crc16_sd(data);
            assert_eq!((r[514], r[515]), ((crc >> 8) as u8, (crc & 0xFF) as u8), "{what} CRC16");
        };
        let r = sd_responses(&mut s, [0x52, 0, 0, 0, 0, 0xFF], 516);
        assert_eq!(r[0], 0x00, "CMD18 R1");
        check_sector(&r, &b0, "CMD18 sector 0");
        let r = slave_xfer(&mut s, &[0xFF; 515]);
        assert_eq!(&r[..515], &{
            let mut v = vec![0xFE];
            v.extend_from_slice(&b1);
            let crc = crc16_sd(&b1);
            v.push((crc >> 8) as u8);
            v.push((crc & 0xFF) as u8);
            v
        }, "CMD18 sector 1 token stream");
        let r = slave_xfer(&mut s, &[0xFF; 515]);
        let mut expect2 = vec![0xFE];
        expect2.extend_from_slice(&b2);
        let crc2 = crc16_sd(&b2);
        expect2.push((crc2 >> 8) as u8);
        expect2.push((crc2 & 0xFF) as u8);
        assert_eq!(&r[..515], expect2.as_slice(), "CMD18 sector 2 token stream");

        // CMD12 at a sector boundary queues R1=0x00 and ends the stream.
        let r = slave_xfer(&mut s, &[0x4C, 0, 0, 0, 0, 0xFF, 0xFF]);
        assert_eq!(r[6], 0x00, "CMD12 R1 after boundary stop");
        assert!(!s.sd.as_deref().unwrap().stream_r, "stream_r cleared by CMD12");

        // CMD12 mid-sector: restart CMD18, clock only part of sector 0,
        // then CMD12 — the queued remainder is dropped, R1 stays clean.
        let _ = sd_responses(&mut s, [0x52, 0, 0, 0, 0, 0xFF], 10);
        let r = slave_xfer(&mut s, &[0x4C, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF]);
        assert_eq!(r[6], 0x00, "CMD12 R1 after mid-sector stop");
        assert_eq!(r[7], 0xFF, "ready after CMD12 R1");
        assert!(!s.sd.as_deref().unwrap().stream_r, "mid-sector CMD12 ends stream");

        // CMD25 streaming write: two 0xFC blocks at sectors 3..4, 0xFD stop.
        let (d3, d4) = (blk(0xA0), blk(0xC3));
        assert_eq!(sd_responses(&mut s, [0x59, 0, 0, 0, 3, 0xFF], 1), [0x00], "CMD25 R1");
        for data in [&d3, &d4] {
            let mut tx = vec![0xFC];
            tx.extend_from_slice(data);
            tx.extend_from_slice(&[0xFF, 0xFF]); // block CRC16, model ignores
            let _ = slave_xfer(&mut s, &tx);
            assert_eq!(slave_xfer(&mut s, &[0xFF; 5]), [0x05, 0, 0, 0, 0], "CMD25 block accepted + busy");
        }
        let r = slave_xfer(&mut s, &[0xFD, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&r[1..5], &[0x00, 0x00, 0x00, 0x00], "CMD25 stop token busy");
        assert_eq!(r[5], 0xFF, "ready after stop busy");
        // Exact readback of both streamed blocks via CMD17.
        let r = sd_responses(&mut s, [0x51, 0, 0, 0, 3, 0xFF], 516);
        assert_eq!((r[0], r[1]), (0x00, 0xFE), "CMD17 R1 + token");
        check_sector(&r, &d3, "CMD25 sector 3 readback");
        let r = sd_responses(&mut s, [0x51, 0, 0, 0, 4, 0xFF], 516);
        check_sector(&r, &d4, "CMD25 sector 4 readback");
    }

    fn cc_read(s: &mut SpiSlave, reg: u8) -> u8 {
        slave_release(s);
        let rx = slave_xfer(s, &[0x80 | reg, 0xFF]);
        slave_release(s);
        rx[1]
    }

    #[test]
    fn spi_slave_cc1101_marcstate_after_cs_framing() {
        let mut s = SpiSlave::new(SPI_SLAVE_CC1101, &[]);
        let _ = slave_xfer(&mut s, &[0x8A]); // header only: leaves idx mid-frame
        slave_release(&mut s); // release must re-arm idx, else 0xB5 is eaten as data
        assert_eq!(cc_read(&mut s, 0x35), 0x01, "MARCSTATE IDLE, not 0xFF");
        assert_eq!(cc_read(&mut s, 0x30), 0x00, "PARTNUM");
        assert_eq!(cc_read(&mut s, 0x31), 0x14, "VERSION (CC1101)");
        assert_eq!(cc_read(&mut s, 0x0B), 0x16, "FREQCTRL0 reset default");
        slave_release(&mut s);
        assert_eq!(slave_xfer(&mut s, &[0x34]), [0x0D], "SRX strobe -> RX");
        slave_release(&mut s);
        assert_eq!(cc_read(&mut s, 0x35), 0x0D, "MARCSTATE follows SRX");
        slave_release(&mut s);
        assert_eq!(slave_xfer(&mut s, &[0x36]), [0x01], "SIDLE strobe -> IDLE");
        slave_release(&mut s);
        assert_eq!(cc_read(&mut s, 0x35), 0x01, "MARCSTATE follows SIDLE");
    }

    fn mfrc_read(s: &mut SpiSlave, reg: u8) -> u8 {
        slave_release(s);
        let rx = slave_xfer(s, &[0x80 | ((reg & 0x3F) << 1), 0xFF]);
        slave_release(s);
        rx[1]
    }
    fn mfrc_write(s: &mut SpiSlave, reg: u8, v: u8) {
        slave_release(s);
        let _ = slave_xfer(s, &[(reg & 0x3F) << 1, v]);
        slave_release(s);
    }

    #[test]
    fn spi_slave_mfrc522_version_comirq_and_oob_reg() {
        let mut s = SpiSlave::new(SPI_SLAVE_MFRC522, &[]);
        assert_eq!(mfrc_read(&mut s, 0x37), 0x92, "VersionReg");
        assert_eq!(mfrc_read(&mut s, 0x04), 0x00, "ComIrqReg idle");
        assert_eq!(mfrc_read(&mut s, 0x0A), 0x00, "FIFOLevelReg empty");
        mfrc_write(&mut s, 0x09, 0x26); // FIFOData: REQA
        mfrc_write(&mut s, 0x01, 0x0C); // CommandReg: Transceive
        assert_eq!(mfrc_read(&mut s, 0x04), 0x30, "ComIrqReg RxIRq|IdleIRq after REQA");
        assert_eq!(mfrc_read(&mut s, 0x0A), 2, "ATQA reply queued");
        assert_eq!(mfrc_read(&mut s, 0x09), 0x04, "ATQA low byte");
        slave_release(&mut s);
        let rx = slave_xfer(&mut s, &[0xFF, 0xFF]); // addr field 0x3F, the wire maximum
        slave_release(&mut s);
        assert_eq!(rx[1], 0x00);
        assert_eq!(s.mfrc_read_reg(0x7F), 0);
        assert_eq!(s.mfrc_read_reg(0xFFFF), 0);
        s.mfrc_write_reg(0x1234, 0xAB);
        assert_eq!(s.regs.len(), 128, "guest-controlled register index cannot grow/panic the file");
        assert_eq!(s.mfrc_read_reg(0x37), 0x92);
    }

    fn nrf_read(s: &mut SpiSlave, reg: u8) -> (u8, u8) {
        slave_release(s);
        let rx = slave_xfer(s, &[reg & 0x1F, 0xFF]);
        slave_release(s);
        (rx[0], rx[1])
    }
    fn nrf_write(s: &mut SpiSlave, reg: u8, v: u8) {
        slave_release(s);
        let _ = slave_xfer(s, &[0x20 | (reg & 0x1F), v]);
        slave_release(s);
    }

    #[test]
    fn spi_slave_nrf24_config_rfch_status_and_fifo() {
        let mut s = SpiSlave::new(SPI_SLAVE_NRF24, &[]);
        assert_eq!(nrf_read(&mut s, 0x00), (0x0E, 0x08), "STATUS byte + CONFIG reset");
        assert_eq!(nrf_read(&mut s, 0x05), (0x0E, 0x02), "RF_CH reset");
        assert_eq!(nrf_read(&mut s, 0x17), (0x0E, 0x11), "FIFO_STATUS TX_EMPTY|RX_EMPTY");
        assert_eq!(nrf_read(&mut s, 0x07), (0x0E, 0x0E), "STATUS sane, RX empty");
        nrf_write(&mut s, 0x00, 0x0E);
        assert_eq!(nrf_read(&mut s, 0x00), (0x0E, 0x0E), "CONFIG write/readback");
        nrf_write(&mut s, 0x05, 42);
        assert_eq!(nrf_read(&mut s, 0x05), (0x0E, 42), "RF_CH write/readback");
        slave_release(&mut s);
        assert_eq!(slave_xfer(&mut s, &[0xA0, b'H', b'i'])[0], 0x0E, "W_TX_PAYLOAD status");
        slave_release(&mut s); // CS release latches TX_DS
        assert_eq!(nrf_read(&mut s, 0x07), (0x2E, 0x2E), "STATUS TX_DS after payload release");
        nrf_write(&mut s, 0x07, 0x20);
        assert_eq!(nrf_read(&mut s, 0x07), (0x0E, 0x0E), "STATUS TX_DS cleared");
        assert_eq!(nrf_read(&mut s, 0x17), (0x0E, 0x11), "FIFO_STATUS still sane");
    }

    #[test]
    fn spi_slave_mcp3008_ch2_single_ended_2v_over_3v3() {
        let mut cfg = Vec::new();
        for v in [3.3f32, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let mut s = SpiSlave::new(SPI_SLAVE_MCP3008, &cfg); // cfg: vref, then ch0..ch7
        slave_release(&mut s);
        // Model first-byte decode: bits 6..4 = channel, bit 3 set = single-ended.
        let rx = slave_xfer(&mut s, &[0x28, 0xFF, 0xFF]);
        slave_release(&mut s);
        assert_eq!(rx[0], 0x00);
        let code = ((rx[1] as u16) << 2) | ((rx[2] as u16) >> 6);
        assert_eq!(code, 620, "round(2.0/3.3*1023)");
        assert_eq!(s.mcp_code, 620);
    }

    // --- Manual-CS per-byte framing through the S3 bridge machine ---
    // The spi-b/spi-c pattern: the guest transfers one byte per GP-SPI USR
    // transfer and toggles a software CS GPIO around the whole logical frame.
    // No deselected transfer is ever clocked into the slave, so byte framing
    // must re-arm from the observed CS rising edge alone. CS is GPIO10 routed
    // to the software-output signal (ESP32-S3 gpio_sig_map.h SIG_GPIO_OUT_IDX
    // 256; io_mux_reg.h function 1), driven via OUT_W1TS/OUT_W1TC, mirroring
    // esp32s3/tests/pin_transport.rs's software-CS fixture.
    const SF_SPI2: u32 = 0x6002_4000;
    const SF_CS: u32 = 10;

    fn sf_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn sf_read(p: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    /// One bridge machine with `kind` registered on (host 2, GPIO10), the CS
    /// pin configured as a software output idled high. `cfg` is copied by the
    /// registration call, so the caller's buffer may drop afterwards.
    fn sf_new_slave(kind: u32, cfg: &[u8]) -> *mut Emu {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        // SAFETY: p live; cfg readable for cfg.len() bytes.
        let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, SF_CS, kind, cfg.as_ptr(), cfg.len()) };
        assert_eq!(rc, 0, "slave registration");
        sf_write(p, 0x6000_9004 + 4 * SF_CS, 1 << 12 | 1 << 9); // IO_MUX: GPIO function + FUN_IE
        sf_write(p, 0x6000_4554 + 4 * SF_CS, 256); // matrix OUT_SEL: SIG_GPIO_OUT
        sf_write(p, 0x6000_4024, 1 << SF_CS); // GPIO_ENABLE_W1TS
        sf_write(p, 0x6000_4008, 1 << SF_CS); // GPIO_OUT_W1TS: CS idle high
        p
    }

    fn sf_cs(p: *mut Emu, asserted: bool) {
        // OUT_W1TC clears the latch (CS low), OUT_W1TS sets it (CS high).
        sf_write(p, if asserted { 0x6000_400c } else { 0x6000_4008 }, 1 << SF_CS);
    }

    /// One guest byte: a single 8-bit GP-SPI USR transfer on SPI2, the
    /// pin_transport.rs `spi()` shape (USER MOSI|MISO, MS_DLEN 7, W0, CMD USR).
    fn sf_byte(p: *mut Emu, mosi: u8) -> u8 {
        sf_write(p, SF_SPI2 + 0x10, (1 << 27) | (1 << 28));
        sf_write(p, SF_SPI2 + 0x1c, 7);
        sf_write(p, SF_SPI2 + 0x98, u32::from(mosi));
        sf_write(p, SF_SPI2, 1 << 24);
        sf_read(p, SF_SPI2 + 0x98) as u8
    }

    #[test]
    fn spi_slave_mcp3008_per_byte_manual_cs_windows_rearm_framing() {
        // cfg: vref 5.0, then ch0..ch7 volts; ch0=1.0, ch2=2.0.
        let mut cfg = Vec::new();
        for v in [5.0f32, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let p = sf_new_slave(SPI_SLAVE_MCP3008, &cfg);
        // One logical read per CS window, each byte its own guest transfer
        // (the Arduino SPI.transfer shape). First byte per the model's decode
        // (bits 6..4 = channel, bit 3 set = single-ended, as above).
        let read_ch = |first: u8| -> u16 {
            sf_cs(p, true);
            let b0 = sf_byte(p, first);
            let b1 = sf_byte(p, 0xFF);
            let b2 = sf_byte(p, 0xFF);
            sf_cs(p, false);
            assert_eq!(b0, 0x00);
            (u16::from(b1) << 2) | (u16::from(b2) >> 6)
        };
        assert_eq!(read_ch(0x28), 409, "first window: ch2 2.0V over 5.0V -> round(2/5*1023)");
        assert_eq!(read_ch(0x28), 409, "second window re-arms at idx 0 (was idx 3..5 -> 0x00)");
        assert_eq!(read_ch(0x08), 205, "third window decodes its own first byte: ch0 1.0V -> round(1/5*1023)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn spi_slave_nrf24_per_byte_manual_cs_windows_rearm_framing() {
        let p = sf_new_slave(SPI_SLAVE_NRF24, &[]);
        let read_reg = |reg: u8| -> (u8, u8) {
            sf_cs(p, true);
            let b0 = sf_byte(p, reg & 0x1F);
            let b1 = sf_byte(p, 0xFF);
            sf_cs(p, false);
            (b0, b1)
        };
        assert_eq!(read_reg(0x00), (0x0E, 0x08), "first window: STATUS + CONFIG reset");
        assert_eq!(read_reg(0x00), (0x0E, 0x08), "second window: STATUS + CONFIG again, not shifted regs[1]/regs[2]");
        assert_eq!(read_reg(0x05), (0x0E, 0x02), "RF_CH reset");
        // A write window, then a read window: framing (cmd decode) re-arms too.
        sf_cs(p, true);
        let _ = sf_byte(p, 0x20 | 0x05);
        let _ = sf_byte(p, 42);
        sf_cs(p, false);
        assert_eq!(read_reg(0x05), (0x0E, 42), "RF_CH write/readback across windows");
        // W_TX_PAYLOAD latches TX_DS on the CS rising edge itself.
        sf_cs(p, true);
        let _ = sf_byte(p, 0xA0);
        let _ = sf_byte(p, b'H');
        sf_cs(p, false);
        assert_eq!(read_reg(0x07), (0x2E, 0x2E), "STATUS TX_DS latched by the CS release edge");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    // --- The virt-2 browser arrangement on C3: SCK4/MISO5/MOSI6/CS7, MFRC522 ---
    // Arduino SPI.begin(4,5,6,7) matrix-attaches FSPI pins (CLK 63, Q-in 64,
    // D 65, CS0 68); the sketch then toggles CS7 with digitalWrite around
    // per-byte SPI.transfer calls. Register shape per esp32c3/tests/
    // pin_transport.rs (IO_MUX 0x60009004+4p, OUT_SEL 0x60004554+4p, IN_SEL
    // 0x60004254, GPIO banks 0x60004008/0c/24, SPI2 at 0x60024000).
    const C3_SPI2: u32 = 0x6002_4000;

    fn c3_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::C3(m) = &mut emu.m else { panic!("C3 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn c3_read(p: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::C3(m) = &mut emu.m else { panic!("C3 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    fn c3_byte(p: *mut Emu, mosi: u8) -> u8 {
        c3_write(p, C3_SPI2 + 0x10, (1 << 27) | (1 << 28));
        c3_write(p, C3_SPI2 + 0x1c, 7);
        c3_write(p, C3_SPI2 + 0x98, u32::from(mosi));
        c3_write(p, C3_SPI2, 1 << 24);
        c3_read(p, C3_SPI2 + 0x98) as u8
    }

    /// virt-2's C3 bridge-SPI cell hangs at the first MFRC522 transfer in the
    /// browser (CS=GPIO7). This fixture replays the sketch's pin arrangement
    /// natively: CS7 starts as a software output idled high (pinMode +
    /// digitalWrite before SPI.begin), SPI.begin matrix-attaches
    /// 4/5/6/7, the sketch drops CS7 and clocks VersionReg read 0xEE/0xFF.
    #[test]
    fn spi_slave_mfrc522_c3_virt2_pins_cs7() {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32c3".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "C3 bridge factory");
        // Three slaves on host 2 exactly as the cell wires them (CS 7/10/21):
        // dispatch cannot use the sole-candidate fallback, so the CS mask
        // itself must name GPIO7.
        for (cs, kind) in [(7u32, SPI_SLAVE_MFRC522), (10, SPI_SLAVE_NRF24), (21, SPI_SLAVE_CC1101)] {
            let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, cs, kind, [0u8; 1].as_ptr(), 0) };
            assert_eq!(rc, 0, "slave registration cs={cs}");
        }
        // pinMode(7, OUTPUT) + digitalWrite(7, HIGH): software output (signal 128).
        c3_write(p, 0x6000_9004 + 4 * 7, 1 << 12 | 1 << 9);
        c3_write(p, 0x6000_4554 + 4 * 7, 128);
        c3_write(p, 0x6000_4024, 1 << 7);
        c3_write(p, 0x6000_4008, 1 << 7);
        // SPI.begin(4,5,6,7): matrix attach CLK63->4, D65->6, CS0 68->7, Q64<-5.
        for (pin, sig) in [(4u32, 63u32), (6, 65), (7, 68)] {
            c3_write(p, 0x6000_9004 + 4 * pin, 1 << 12 | 1 << 9);
            c3_write(p, 0x6000_4554 + 4 * pin, sig);
        }
        c3_write(p, 0x6000_9004 + 4 * 5, 1 << 12 | 1 << 9);
        c3_write(p, 0x6000_4254, 0x40 | 5);
        c3_write(p, C3_SPI2 + 0x20, 0x3e); // CS0 enabled, CS1..5 disabled
        // Sketch: digitalWrite(7, LOW); transfer(0xEE); ver=transfer(0xFF); CS high.
        c3_write(p, 0x6000_400c, 1 << 7);
        assert_eq!(c3_byte(p, 0xEE), 0x00, "address byte clocks out");
        assert_eq!(c3_byte(p, 0xFF), 0x92, "VersionReg answers on the second byte (no hang, right slave)");
        c3_write(p, 0x6000_4008, 1 << 7);
        // Second window re-arms framing on the CS release edge.
        c3_write(p, 0x6000_400c, 1 << 7);
        assert_eq!(c3_byte(p, 0xEE), 0x00);
        assert_eq!(c3_byte(p, 0xFF), 0x92, "second window reads VersionReg again");
        c3_write(p, 0x6000_4008, 1 << 7);
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    // --- The same manual-CS framing through the S31 bridge machine ---
    // GP-SPI2 at 0x2038_f000 (esp32s31 bus.rs GPSPI2); CS is GPIO10 as a
    // software output on the S31 pad map (IO_MUX function 1 + FUN_IE, OUT_SEL
    // reset 256 = SIG_GPIO_OUT; ENABLE/OUT banks at GPIO+0x38/+0x08 W1TS,
    // +0x0c W1TC — esp32s31 pads.rs). Transfers deliver synchronously on the
    // CMD store, as on the S3 fixture above.
    const S31_SPI2: u32 = 0x2038_f000;

    fn s31_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn s31_read(p: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    /// One bare S31 bridge machine with `kind` registered on (host 2, GPIO10),
    /// the CS pin a software output idled high.
    fn s31_new_slave(kind: u32, cfg: &[u8]) -> *mut Emu {
        use esp32s31::pads::{GPIO_BASE, IO_MUX_BASE};
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "S31 bridge factory");
        // SAFETY: p live; cfg readable for cfg.len() bytes.
        let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, SF_CS, kind, cfg.as_ptr(), cfg.len()) };
        assert_eq!(rc, 0, "slave registration");
        s31_write(p, IO_MUX_BASE + 4 * SF_CS, 1 << 12 | 1 << 9); // IO_MUX: GPIO function + FUN_IE
        s31_write(p, GPIO_BASE + 0x38, 1 << SF_CS); // ENABLE_W1TS
        s31_write(p, GPIO_BASE + 8, 1 << SF_CS); // OUT_W1TS: CS idle high
        p
    }

    fn s31_cs(p: *mut Emu, asserted: bool) {
        use esp32s31::pads::GPIO_BASE;
        // OUT_W1TC clears the latch (CS low), OUT_W1TS sets it (CS high).
        s31_write(p, GPIO_BASE + if asserted { 12 } else { 8 }, 1 << SF_CS);
    }

    /// One guest byte: a single 8-bit GP-SPI USR transfer on SPI2, the
    /// `sf_byte` shape above (USER MOSI|MISO, MS_DLEN 7, W0, CMD USR).
    fn s31_byte(p: *mut Emu, mosi: u8) -> u8 {
        s31_write(p, S31_SPI2 + 0x10, (1 << 27) | (1 << 28));
        s31_write(p, S31_SPI2 + 0x1c, 7);
        s31_write(p, S31_SPI2 + 0x98, u32::from(mosi));
        s31_write(p, S31_SPI2, 1 << 24);
        s31_read(p, S31_SPI2 + 0x98) as u8
    }

    #[test]
    fn spi_slave_mcp3008_s31_per_byte_manual_cs_windows_rearm_framing() {
        // cfg: vref 5.0, then ch0..ch7 volts; ch0=1.0, ch2=2.0.
        let mut cfg = Vec::new();
        for v in [5.0f32, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let p = s31_new_slave(SPI_SLAVE_MCP3008, &cfg);
        let read_ch = |first: u8| -> u16 {
            s31_cs(p, true);
            let b0 = s31_byte(p, first);
            let b1 = s31_byte(p, 0xFF);
            let b2 = s31_byte(p, 0xFF);
            s31_cs(p, false);
            assert_eq!(b0, 0x00);
            (u16::from(b1) << 2) | (u16::from(b2) >> 6)
        };
        assert_eq!(read_ch(0x28), 409, "first window: ch2 2.0V over 5.0V -> round(2/5*1023)");
        assert_eq!(read_ch(0x28), 409, "second window re-arms at idx 0");
        assert_eq!(read_ch(0x08), 205, "third window decodes its own first byte: ch0 1.0V -> round(1/5*1023)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    // --- The same manual-CS framing through the P4 machine ---
    // GP-SPI2 at 0x500d_0000 (esp32p4 periph.rs dispatch 0x500d0); CS is
    // GPIO10 as a software output on the P4 pad map (IO_MUX 0x500e_1000
    // function 1 + FUN_IE, GPIO 0x500e_0000 OUT_SEL at +0x558 reset 256 =
    // SIG_GPIO_OUT, ENABLE/OUT at +0x24/+0x08 W1TS, +0x0c W1TC —
    // esp32p4 periph.rs GpioP4). This fixture constructs the bare machine via
    // esp32sim_new (the internal p4_machine path, as
    // p4_family_attach_devices_* does) and installs the bridge board + state
    // by hand; the factory path (esp32sim_new_bridge, which now accepts P4
    // names and wraps in p4_machine) is covered by the factory variant below.
    const P4_SPI2: u32 = 0x500d_0000;

    fn p4_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn p4_read(p: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 machine") };
        m.bus.read32(addr).unwrap()
    }

    /// One bare P4 machine with the host bridge installed by hand (see the
    /// note above) and `kind` registered on (host 2, GPIO10), the CS pin a
    /// software output idled high.
    fn p4_new_slave(kind: u32, cfg: &[u8]) -> *mut Emu {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare P4 machine constructs");
        {
            use crate::machine::MachineKind;
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let state = new_state();
            emu.bridge = Some(state.clone());
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 machine") };
            let inner = std::mem::replace(&mut m.bus.board, Box::new(esp_soc::NoBoard));
            m.bus.board = board(inner, &state);
        }
        // SAFETY: p live; cfg readable for cfg.len() bytes.
        let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, SF_CS, kind, cfg.as_ptr(), cfg.len()) };
        assert_eq!(rc, 0, "slave registration");
        p4_write(p, 0x500e_1004 + 4 * SF_CS, 1 << 12 | 1 << 9); // IO_MUX: GPIO function + FUN_IE
        p4_write(p, 0x500e_0558 + 4 * SF_CS, 256); // matrix OUT_SEL: SIG_GPIO_OUT (P4 FUNCn_OUT_SEL_CFG)
        p4_write(p, 0x500e_0024, 1 << SF_CS); // GPIO_ENABLE_W1TS
        p4_write(p, 0x500e_0008, 1 << SF_CS); // GPIO_OUT_W1TS: CS idle high
        p
    }

    fn p4_cs(p: *mut Emu, asserted: bool) {
        // OUT_W1TC clears the latch (CS low), OUT_W1TS sets it (CS high).
        p4_write(p, 0x500e_0000 + if asserted { 12 } else { 8 }, 1 << SF_CS);
    }

    /// One guest byte: a single 8-bit GP-SPI USR transfer on SPI2, the
    /// `sf_byte` shape above (USER MOSI|MISO, MS_DLEN 7, W0, CMD USR).
    fn p4_byte(p: *mut Emu, mosi: u8) -> u8 {
        p4_write(p, P4_SPI2 + 0x10, (1 << 27) | (1 << 28));
        p4_write(p, P4_SPI2 + 0x1c, 7);
        p4_write(p, P4_SPI2 + 0x98, u32::from(mosi));
        p4_write(p, P4_SPI2, 1 << 24);
        p4_read(p, P4_SPI2 + 0x98) as u8
    }

    #[test]
    fn spi_slave_mcp3008_p4_per_byte_manual_cs_windows_rearm_framing() {
        // cfg: vref 5.0, then ch0..ch7 volts; ch0=1.0, ch2=2.0.
        let mut cfg = Vec::new();
        for v in [5.0f32, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let p = p4_new_slave(SPI_SLAVE_MCP3008, &cfg);
        let read_ch = |first: u8| -> u16 {
            p4_cs(p, true);
            let b0 = p4_byte(p, first);
            let b1 = p4_byte(p, 0xFF);
            let b2 = p4_byte(p, 0xFF);
            p4_cs(p, false);
            assert_eq!(b0, 0x00);
            (u16::from(b1) << 2) | (u16::from(b2) >> 6)
        };
        assert_eq!(read_ch(0x28), 409, "first window: ch2 2.0V over 5.0V -> round(2/5*1023)");
        assert_eq!(read_ch(0x28), 409, "second window re-arms at idx 0");
        assert_eq!(read_ch(0x08), 205, "third window decodes its own first byte: ch0 1.0V -> round(1/5*1023)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// Factory-path variant of `p4_new_slave`: `esp32sim_new_bridge` installs
    /// the wrapped bare board, so no hand installation is needed.
    fn p4_new_slave_factory(kind: u32, cfg: &[u8]) -> *mut Emu {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "P4 bridge factory");
        // SAFETY: p live; cfg readable for cfg.len() bytes.
        let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, SF_CS, kind, cfg.as_ptr(), cfg.len()) };
        assert_eq!(rc, 0, "slave registration");
        p4_write(p, 0x500e_1004 + 4 * SF_CS, 1 << 12 | 1 << 9); // IO_MUX: GPIO function + FUN_IE
        p4_write(p, 0x500e_0558 + 4 * SF_CS, 256); // matrix OUT_SEL: SIG_GPIO_OUT (P4 FUNCn_OUT_SEL_CFG)
        p4_write(p, 0x500e_0024, 1 << SF_CS); // GPIO_ENABLE_W1TS
        p4_write(p, 0x500e_0008, 1 << SF_CS); // GPIO_OUT_W1TS: CS idle high
        p
    }

    #[test]
    fn spi_slave_mcp3008_p4_factory_per_byte_manual_cs_windows_rearm_framing() {
        // cfg: vref 5.0, then ch0..ch7 volts; ch0=1.0, ch2=2.0.
        let mut cfg = Vec::new();
        for v in [5.0f32, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let p = p4_new_slave_factory(SPI_SLAVE_MCP3008, &cfg);
        let read_ch = |first: u8| -> u16 {
            p4_cs(p, true);
            let b0 = p4_byte(p, first);
            let b1 = p4_byte(p, 0xFF);
            let b2 = p4_byte(p, 0xFF);
            p4_cs(p, false);
            assert_eq!(b0, 0x00);
            (u16::from(b1) << 2) | (u16::from(b2) >> 6)
        };
        assert_eq!(read_ch(0x28), 409, "factory window: ch2 2.0V over 5.0V -> round(2/5*1023)");
        assert_eq!(read_ch(0x28), 409, "factory window re-arms at idx 0");
        assert_eq!(read_ch(0x08), 205, "factory third window: ch0 1.0V -> round(1/5*1023)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    // --- The same manual-CS framing through the C5 bridge machine ---
    // Regression guard for the audit: esp32c5 bus.rs deliver_board_events
    // already gates on uses_spi_pins (unlike the pre-fix S31), so this passed
    // before the S31 wiring; it pins the end-to-end BridgeBoard dispatch on C5
    // (esp32c5/tests/spi_routes.rs covers the chip routes with a fake board).
    // SPI2 at 0x6008_1000, IO_MUX at 0x6009_0000, GPIO at 0x6009_1000
    // (OUT_W1TS +0x08, OUT_W1TC +0x0c, ENABLE_W1TS +0x38).
    const C5_SPI2: u32 = 0x6008_1000;

    fn c5_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::C5(m) = &mut emu.m else { panic!("C5 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    fn c5_read(p: *mut Emu, addr: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::C5(m) = &mut emu.m else { panic!("C5 bridge machine") };
        m.bus.read32(addr).unwrap()
    }

    /// One bare C5 bridge machine with `kind` registered on (host 2, GPIO10),
    /// the CS pin a software output idled high (OUT_SEL reset 256 on the C5).
    fn c5_new_slave(kind: u32, cfg: &[u8]) -> *mut Emu {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32c5".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "C5 bridge factory");
        // SAFETY: p live; cfg readable for cfg.len() bytes.
        let rc = unsafe { esp32sim_bridge_spi_slave_set(p, 2, SF_CS, kind, cfg.as_ptr(), cfg.len()) };
        assert_eq!(rc, 0, "slave registration");
        c5_write(p, 0x6009_0000 + 4 * SF_CS, 1 << 12 | 1 << 9); // IO_MUX: GPIO function + FUN_IE
        c5_write(p, 0x6009_1038, 1 << SF_CS); // ENABLE_W1TS
        c5_write(p, 0x6009_1008, 1 << SF_CS); // OUT_W1TS: CS idle high
        p
    }

    fn c5_cs(p: *mut Emu, asserted: bool) {
        c5_write(p, if asserted { 0x6009_100c } else { 0x6009_1008 }, 1 << SF_CS);
    }

    fn c5_byte(p: *mut Emu, mosi: u8) -> u8 {
        c5_write(p, C5_SPI2 + 0x10, (1 << 27) | (1 << 28));
        c5_write(p, C5_SPI2 + 0x1c, 7);
        c5_write(p, C5_SPI2 + 0x98, u32::from(mosi));
        c5_write(p, C5_SPI2, 1 << 24);
        c5_read(p, C5_SPI2 + 0x98) as u8
    }

    #[test]
    fn spi_slave_mcp3008_c5_per_byte_manual_cs_windows_rearm_framing() {
        let mut cfg = Vec::new();
        for v in [5.0f32, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0] { cfg.extend_from_slice(&v.to_le_bytes()); }
        let p = c5_new_slave(SPI_SLAVE_MCP3008, &cfg);
        let read_ch = |first: u8| -> u16 {
            c5_cs(p, true);
            let b0 = c5_byte(p, first);
            let b1 = c5_byte(p, 0xFF);
            let b2 = c5_byte(p, 0xFF);
            c5_cs(p, false);
            assert_eq!(b0, 0x00);
            (u16::from(b1) << 2) | (u16::from(b2) >> 6)
        };
        assert_eq!(read_ch(0x28), 409, "first window: ch2 2.0V over 5.0V -> round(2/5*1023)");
        assert_eq!(read_ch(0x28), 409, "second window re-arms at idx 0");
        assert_eq!(read_ch(0x08), 205, "third window: ch0 1.0V -> round(1/5*1023)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// Sweep-2 C5 LEDC bridge snapshot: a guest-programmed C5 LEDC channel
    /// (real C5 PCR offsets, esp32c5/tests/pwm.rs sequence) must be visible
    /// through esp32sim_bridge_pwm_hz/duty. Before the C5 PCR offset fix the
    /// guest's clock-enable writes landed on the C6-cloned +0x34/+0x38, the
    /// source clock stayed 0, and the buzzer cell read Silent/0 Hz forever.
    #[test]
    fn c5_bridge_pwm_snapshot_reports_guest_ledc() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32c5".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "C5 bridge factory");
        // SAFETY: no snapshot before the guest programs anything.
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, -1.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, u32::MAX);
        // PCR LEDC_CONF +0x48 / SCLK_CONF +0x4c (IDF v5.5.4 esp32c5 pcr_reg.h):
        // clock on, XTAL (sel 0) enabled.
        c5_write(p, 0x6009_6048, 1);
        c5_write(p, 0x6009_604c, 1 << 22);
        c5_write(p, 0x6009_1038, 1 << 4); // GPIO ENABLE_W1TS pin4
        // LEDC timer0 (LEDC base 0x60007000): 8-bit, divider 1.0, PARA_UP.
        c5_write(p, 0x6000_70d0, 3); // LEDC_CLK_CONF src=XTAL
        c5_write(p, 0x6000_70a0, 8 | (256 << 5) | (1 << 26));
        c5_write(p, 0x6000_7008, 64 << 4); // CH0_DUTY 25%
        c5_write(p, 0x6000_700c, 1 << 31); // DUTY_START
        c5_write(p, 0x6000_7000, 4 | (1 << 4)); // SIG_OUT_EN | PARA_UP, timer 0
        c5_write(p, 0x6009_1ae4, 0); // GPIO4 matrix: LEDC ch0 (C5 signal 0)
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::C5(m) = &mut emu.m else { panic!("C5 bridge machine") };
            m.bus.tick(10_000); // duty latches at the first timer wrap
        }
        // SAFETY: p live; bridge reads the machine bus snapshot.
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, 48_000_000.0 / 256.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, 16384);
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    fn h2_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::H2(m) = &mut emu.m else { panic!("H2 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    /// Sweep-B2 H2 LEDC bridge snapshot: a guest-programmed H2 LEDC channel (the Arduino
    /// `ledcAttach(4,1000,8)` + `ledcWrite(4,128)` sequence through the IDF driver) must be
    /// visible through esp32sim_bridge_pwm_hz/duty at 1000 Hz / 50%. The driver's AUTO clock
    /// pick on the H2 is XTAL (SOC_LEDC_CLKS tries XTAL first, soc/esp32h2 clk_tree_defs.h:453)
    /// and ledc_ll_set_slow_clk_sel encodes XTAL as LEDC_SCLK_SEL=0 (hal/esp32h2 ledc_ll.h:85-99);
    /// the model decoded SEL with the C6 table (3=XTAL), so the source clock read 0 and this
    /// snapshot never appeared (guest printed LEDC_ATTACH:1 + BZ=DONE, host stayed Silent/0 Hz).
    #[test]
    fn h2_bridge_pwm_snapshot_reports_guest_ledc() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32h2".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "H2 bridge factory");
        // SAFETY: no snapshot before the guest programs anything.
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, -1.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, u32::MAX);
        // PCR LEDC_CONF +0x3c: bus clock on, reset released (pcr_reg.h:468-490).
        h2_write(p, 0x6009_603c, 1);
        // PCR LEDC_SCLK_CONF +0x40: SCLK_EN bit 22, SEL=0 = XTAL (ledc_ll.h:85-99).
        h2_write(p, 0x6009_6040, 1 << 22);
        h2_write(p, 0x6009_1024, 1 << 4); // GPIO ENABLE_W1TS pin4
        // LEDC timer0 (LEDC base 0x60008000): 8-bit, clk_div 32000 (Q8: 32 MHz -> 1000 Hz), PARA_UP.
        h2_write(p, 0x6000_80a0, 8 | (32000 << 5) | (1 << 26));
        h2_write(p, 0x6000_8008, 128 << 4); // CH0_DUTY: ledcWrite(128) at 8-bit resolution
        h2_write(p, 0x6000_800c, 1 << 31); // DUTY_START
        h2_write(p, 0x6000_8000, 4 | (1 << 4)); // SIG_OUT_EN | PARA_UP, timer 0
        h2_write(p, 0x6009_1564, 0); // GPIO4 matrix: LEDC ch0 (H2 signal 0)
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::H2(m) = &mut emu.m else { panic!("H2 bridge machine") };
            m.bus.tick(1_000_000); // duty latches at the first 1 ms timer wrap
        }
        // SAFETY: p live; bridge reads the machine bus snapshot.
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, 1000.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, 32768);
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    fn h4_write(p: *mut Emu, addr: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::H4(m) = &mut emu.m else { panic!("H4 bridge machine") };
        m.bus.write32(addr, v).unwrap();
    }

    /// H4 factory routing + LEDC bridge snapshot: `esp32sim_new_bridge("esp32h4")`
    /// constructs a MachineKind::H4 through the bridge allowlist, and a
    /// guest-programmed LEDC channel (PCR LEDC_CONF/SCLK_CONF at the cloned
    /// offsets, SEL 0 = XTAL 32 MHz on the H4) is visible through
    /// esp32sim_bridge_pwm_hz/duty at 1000 Hz. Mirrors the H2 snapshot test.
    #[test]
    fn h4_bridge_factory_and_pwm_snapshot() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32h4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "H4 bridge factory");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(matches!(emu.m, MachineKind::H4(_)), "esp32h4 routes to MachineKind::H4");
            emu.m.attach_devices(); // re-attach path must not panic for H4
        }
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, -1.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, u32::MAX);
        // PCR LEDC_CONF +0x48 (cloned offset at the H4 PCR base 0x6009_4000): bus clock on.
        h4_write(p, 0x6009_4048, 1);
        // PCR LEDC_SCLK_CONF +0x4c: SCLK_EN bit 22, SEL=0 = XTAL (32 MHz on the H4).
        h4_write(p, 0x6009_404c, 1 << 22);
        h4_write(p, 0x6009_3038, 1 << 4); // GPIO ENABLE_W1TS pin4 (C5-layout ENABLE +0x34, W1TS +0x38)
        // LEDC timer0 (LEDC base 0x6001_b000): 8-bit, clk_div 32000 (Q8: 32 MHz -> 1000 Hz), PARA_UP.
        h4_write(p, 0x6001_b0a0, 8 | (32000 << 5) | (1 << 26));
        h4_write(p, 0x6001_b008, 128 << 4); // CH0_DUTY: duty 128 at 8-bit resolution
        h4_write(p, 0x6001_b00c, 1 << 31); // DUTY_START
        h4_write(p, 0x6001_b000, 4 | (1 << 4)); // SIG_OUT_EN | PARA_UP, timer 0
        h4_write(p, 0x6009_3ae4, 0); // GPIO4 matrix: LEDC ch0 (signal 0)
        {
            use emu_core::Bus as _;
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::H4(m) = &mut emu.m else { panic!("H4 bridge machine") };
            m.bus.tick(1_000_000); // duty latches at the first 1 ms timer wrap
        }
        // SAFETY: p live; bridge reads the machine bus snapshot.
        assert_eq!(unsafe { esp32sim_bridge_pwm_hz(p, 4) }, 1000.0);
        assert_eq!(unsafe { esp32sim_bridge_pwm_duty(p, 4) }, 32768);
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // The bare (non-bridge) factory routes "h4" the same way.
        let p = unsafe { crate::esp32sim_new(b"h4".as_ptr(), 2, 4, 0) };
        assert!(!p.is_null(), "h4 bare factory");
        unsafe { crate::esp32sim_delete(p) };
    }

    /// C61 factory routing: `esp32sim_new_bridge("esp32c61")` constructs a
    /// MachineKind::C61 through the bridge allowlist (160 MHz, the C61's
    /// ESP32-C61 CPU_HZ), and the bare factory routes the same way. The
    /// factory-ordered machine also carries the seeded default strap word:
    /// GPIO_STRAP_REG (0x6009_1000+0x0, gpio_reg.h:17) reads 0xf, bit3/GPIO9
    /// selecting SPI_FAST_FLASH_BOOT in the rev100 ROM decode — the same
    /// default the CLI path inherits from `esp32c61::machine()`.
    #[test]
    fn c61_bridge_factory_and_bare_factory_route_to_c61() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32c61".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "C61 bridge factory");
        {
            use emu_core::Bus as _;
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(matches!(emu.m, MachineKind::C61(_)), "esp32c61 routes to MachineKind::C61");
            assert!(emu.bridge.is_some(), "host bridge installed");
            emu.m.attach_devices(); // re-attach path must not panic for C61
            let MachineKind::C61(m) = &mut emu.m else { panic!("C61 bridge machine") };
            assert_eq!(m.bus.read32(0x6009_1000).unwrap(), 0x0f, "C61 default GPIO_STRAPPING (SPI_FAST_FLASH_BOOT)");
        }
        assert_eq!(unsafe { crate::esp32sim_cpu_hz(p) }, 160_000_000.0, "C61 CPU clock");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // The bare (non-bridge) factory routes "esp32c61" the same way.
        let p = unsafe { crate::esp32sim_new(b"esp32c61".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "C61 bare factory");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(matches!(emu.m, MachineKind::C61(_)), "esp32c61 routes to MachineKind::C61");
            assert!(emu.bridge.is_none(), "no bridge on the bare factory");
        }
        assert_eq!(unsafe { crate::esp32sim_cpu_hz(p) }, 160_000_000.0, "C61 CPU clock");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// H21 factory routing, the C61 test's sibling: MachineKind::H21 existed
    /// with its board crate and radio/CAN dispatch but no factory arm, so
    /// both factories returned null. Mirrors the H2 arm (96 MHz).
    #[test]
    fn h21_bridge_factory_and_bare_factory_route_to_h21() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32h21".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "H21 bridge factory");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(matches!(emu.m, MachineKind::H21(_)), "esp32h21 routes to MachineKind::H21");
            assert!(emu.bridge.is_some(), "host bridge installed");
            emu.m.attach_devices(); // re-attach path must not panic for H21
        }
        assert_eq!(unsafe { crate::esp32sim_cpu_hz(p) }, 96_000_000.0, "H21 CPU clock");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // The bare (non-bridge) factory routes "esp32h21" the same way.
        let p = unsafe { crate::esp32sim_new(b"esp32h21".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "H21 bare factory");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(matches!(emu.m, MachineKind::H21(_)), "esp32h21 routes to MachineKind::H21");
            assert!(emu.bridge.is_none(), "no bridge on the bare factory");
        }
        assert_eq!(unsafe { crate::esp32sim_cpu_hz(p) }, 96_000_000.0, "H21 CPU clock");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn spi_slave_gpio_callback_edges_release_only_the_registered_cs() {
        use esp_soc::board::NoBoard;
        const CS: u8 = 10;
        let state = new_state();
        {
            let mut s = BridgeState::lock(&state);
            s.spi.entry(2).or_default();
            s.spi_slaves.insert((2, CS), SpiSlave::new(SPI_SLAVE_NRF24, &[]));
        }
        let mut board = BridgeBoard::new(Box::new(NoBoard), state.clone());
        let xfer = |tx: &[u8]| -> Vec<u8> {
            let mut s = BridgeState::lock(&state);
            s.spi_slaves.get_mut(&(2, CS)).unwrap().exchange(tx, tx.len(), true)
        };
        let idx = |state: &Shared| BridgeState::lock(state).spi_slaves[&(2, CS)].idx;
        board.gpio_changes(&[(CS, false)]);
        assert_eq!(xfer(&[0x00, 0xFF]), [0x0E, 0x08]);
        assert_eq!(idx(&state), 2);
        board.gpio_changes(&[(CS, true)]); // rising edge: CS release
        assert_eq!(idx(&state), 0, "gpio_changes rising edge re-arms framing");
        // A rising unrelated pin mid-frame does not touch this slave.
        assert_eq!(xfer(&[0x00]), [0x0E]);
        board.gpio_changes(&[(9, true)]);
        assert_eq!(idx(&state), 1, "unrelated pin rising keeps the frame");
        assert_eq!(xfer(&[0xFF]), [0x08], "frame completes across the unrelated edge");
        // The timestamped callback releases the same way.
        board.gpio_output_at(0, &[(CS, false)], 1 << CS, 0);
        board.gpio_output_at(0, &[(CS, true)], 1 << CS, 1 << CS);
        assert_eq!(idx(&state), 0, "gpio_output_at rising edge re-arms framing");
        assert_eq!(xfer(&[0x00, 0xFF]), [0x0E, 0x08]);
        // A repeated high report is not a new edge.
        board.gpio_changes(&[(CS, true)]);
        assert_eq!(idx(&state), 2, "duplicate level report does not re-release mid-frame");
    }

    // --- Guest-as-host USB peer attach (`esp32sim_usb_host_peer_attach`) ---
    const UH_USB0: u32 = 0x6008_0000;
    const UH_RTC_USB_CONF: u32 = 0x6000_8120;
    const UH_BUF: u32 = 0x3FC9_0000; // DRAM, as in esp32s3/tests/dwc2_host_peer.rs
    const UH_HZ: u64 = 240_000_000;

    fn uh_wr(p: *mut Emu, off: u32, v: u32) { sf_write(p, UH_USB0 + off, v); }
    fn uh_rd(p: *mut Emu, off: u32) -> u32 { sf_read(p, UH_USB0 + off) }
    fn uh_hc(off: u32, ch: u32) -> u32 { off + ch * esp_periph::usb_otg::reg::HC_STRIDE }

    fn uh_advance(p: *mut Emu, cycles: u64) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
        let mut left = cycles;
        while left > 0 {
            let step = 24_000u64.min(left) as u32;
            m.bus.tick(step);
            m.bus.flush_ticks();
            left -= u64::from(step);
        }
    }
    fn uh_run_until(p: *mut Emu, max_cycles: u64, f: impl Fn(*mut Emu) -> bool) -> bool {
        let mut spent = 0u64;
        while spent < max_cycles {
            if f(p) { return true; }
            uh_advance(p, 24_000);
            spent += 24_000;
        }
        f(p)
    }
    fn uh_put_bytes(p: *mut Emu, addr: u32, bytes: &[u8]) {
        let mut padded = bytes.to_vec();
        while !padded.len().is_multiple_of(4) { padded.push(0); }
        for (i, w) in padded.as_chunks::<4>().0.iter().enumerate() {
            sf_write(p, addr + 4 * i as u32, u32::from_le_bytes(*w));
        }
    }
    fn uh_get_bytes(p: *mut Emu, addr: u32, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len { out.extend_from_slice(&sf_read(p, addr + out.len() as u32).to_le_bytes()); }
        out.truncate(len);
        out
    }
    /// Program channel `ch` (HCDMA/HCTSIZ/HCINTMSK/HAINTMSK/HCCHAR, as usb_dwc_ll sequences
    /// them) and enable it, after clearing the channel's sticky status bits.
    fn uh_program_ch(p: *mut Emu, ch: u32, chr: u32, tsiz: u32, dma: u32) {
        use esp_periph::usb_otg::{hcchar, hcint, reg};
        uh_wr(p, uh_hc(reg::HCINT0, ch), hcint::W1C);
        uh_wr(p, uh_hc(reg::HCDMA0, ch), dma);
        uh_wr(p, uh_hc(reg::HCTSIZ0, ch), tsiz);
        uh_wr(p, uh_hc(reg::HCINTMSK0, ch), hcint::W1C);
        let m = uh_rd(p, reg::HAINTMSK);
        uh_wr(p, reg::HAINTMSK, m | 1 << ch);
        uh_wr(p, uh_hc(reg::HCCHAR0, ch), chr | hcchar::CHENA);
    }
    fn uh_wait_ch(p: *mut Emu, ch: u32, what: &str) {
        use esp_periph::usb_otg::{hcint, reg};
        assert!(uh_run_until(p, UH_HZ, |p| uh_rd(p, uh_hc(reg::HCINT0, ch)) & hcint::XFERCOMPL != 0),
            "{what} completes, HCINT={:#x}", uh_rd(p, uh_hc(reg::HCINT0, ch)));
    }

    #[test]
    fn usb_host_peer_attach_accepts_s3_s31_p4_refuses_classic_c3_and_bad_args() {
        use crate::{esp32sim_delete, esp32sim_new_bridge};
        // SAFETY: a null emulator is checked before any dereference, so it is safe here.
        unsafe {
            assert_eq!(esp32sim_usb_host_peer_attach(std::ptr::null_mut(), 0x303a, 0x4001, 64, 1), -1, "null emu");
            assert_eq!(esp32sim_bridge_usb_host_peer_attach(std::ptr::null_mut(), 0x303a, 0x4001, 64, 1), -1, "null emu (bridge alias)");
        }
        // S3 bridge machine: the FE shape and the bridge alias both install (each
        // successful call replaces the peer), bad arguments refuse.
        // SAFETY: board literals readable for their lengths; pointers owned until delete.
        unsafe {
            let p = esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0);
            assert!(!p.is_null(), "S3 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 1), 0, "S3 accepts the FE shape (full speed)");
            assert_eq!(esp32sim_bridge_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 2), 0, "bridge alias accepts (high speed)");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x1_0000, 0x4001, 64, 1), -1, "vid over u16");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x1_0000, 64, 1), -1, "pid over u16");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 7, 1), -1, "mps0 not an EP0 size");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 0, 1), -1, "mps0 zero");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 0), -1, "speed none");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 3), -1, "speed past high");
            esp32sim_delete(p);
            // S31 mounts the same DWC2 host port and is wired the same way.
            let p31 = esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 8, 0);
            assert!(!p31.is_null(), "S31 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p31, 0x303a, 0x4001, 64, 1), 0, "S31 accepts");
            esp32sim_delete(p31);
            // P4 mounts the HS DWC2 (`Dwc2Config::esp32p4_hs`): both speeds of the
            // closed `Speed` enum install, through the FE shape and the bridge alias.
            let p4 = esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0);
            assert!(!p4.is_null(), "P4 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p4, 0x303a, 0x4001, 64, 1), 0, "P4 accepts (full speed)");
            assert_eq!(esp32sim_bridge_usb_host_peer_attach(p4, 0x303a, 0x4001, 64, 2), 0, "P4 bridge alias accepts (high speed)");
            esp32sim_delete(p4);
            // Classic ESP32 and C3 have no DWC2 host port: the trait default refuses.
            let pc = esp32sim_new_bridge(b"esp32".as_ptr(), 5, 4, 0);
            assert!(!pc.is_null(), "classic bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(pc, 0x303a, 0x4001, 64, 1), -1, "classic refuses");
            esp32sim_delete(pc);
            let p3 = esp32sim_new_bridge(b"esp32c3".as_ptr(), 7, 4, 0);
            assert!(!p3.is_null(), "C3 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p3, 0x303a, 0x4001, 64, 1), -1, "C3 refuses");
            esp32sim_delete(p3);
        }
    }

    /// Enumeration and bulk echo through the installed gadget, driven exactly as
    /// esp32s3/tests/dwc2_host_peer.rs drives its mock peer: hand the PHY to the OTG
    /// core, force host mode, power + reset the port, then program DWC2 host channels
    /// over MMIO with every transfer buffer in DRAM.
    #[test]
    fn usb_host_peer_enumerates_and_echoes_through_the_s3_bridge_machine() {
        use crate::{esp32sim_delete, esp32sim_new_bridge};
        use esp_periph::usb_otg::{gint, gusbcfg, hcchar, hprt, reg, GAHBCFG_DMAEN, GAHBCFG_GINT, HCTSIZ_PID_SHIFT, PKTCNT_SHIFT};
        // SAFETY: p is live, uniquely owned, and not used after the delete below.
        unsafe {
            let p = esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0);
            assert!(!p.is_null(), "S3 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 1), 0, "gadget installed");
            sf_write(p, UH_RTC_USB_CONF, 1 << 20 | 1 << 19);
            uh_wr(p, reg::GUSBCFG, gusbcfg::FHMOD | gusbcfg::PHYSEL | 5 << 10);
            uh_wr(p, reg::GAHBCFG, GAHBCFG_GINT | GAHBCFG_DMAEN);
            uh_wr(p, reg::GINTMSK, gint::PRTINT | gint::HCHINT);
            uh_wr(p, reg::HPRT, hprt::PWR);
            assert!(uh_run_until(p, UH_HZ / 10, |p| uh_rd(p, reg::HPRT) & hprt::CONNSTS != 0), "connect under power");
            uh_wr(p, reg::HPRT, hprt::PWR | hprt::RST);
            uh_advance(p, 49 * UH_HZ / 1000);
            uh_wr(p, reg::HPRT, hprt::PWR);
            assert!(uh_run_until(p, UH_HZ / 10, |p| uh_rd(p, reg::HPRT) & hprt::ENA != 0), "port enabled after the reset width");

            // GET_DESCRIPTOR(device) at address 0: the answer carries VID/PID 0x303a/0x4001.
            let setup = [0x80u8, 6, 0x00, 0x01, 0x00, 0x00, 18, 0];
            uh_put_bytes(p, UH_BUF, &setup);
            uh_program_ch(p, 0, 64, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UH_BUF);
            uh_wait_ch(p, 0, "GET_DESCRIPTOR(device)");
            let desc = uh_get_bytes(p, UH_BUF + 8, 18);
            assert_eq!(&desc[..8], &[18, 1, 0x00, 0x02, 0, 0, 0, 64]);
            assert_eq!(&desc[8..12], &[0x3a, 0x30, 0x01, 0x40], "VID 0x303a / PID 0x4001 in the device descriptor");

            // SET_ADDRESS(5): setup + status IN, two packets. The gadget latches 5 at
            // the status stage, so the next transfer at 5 answers (at 0 it would not).
            let setup = [0x00u8, 5, 5, 0x00, 0x00, 0x00, 0, 0];
            uh_put_bytes(p, UH_BUF, &setup);
            uh_program_ch(p, 0, 64, 8 | 2 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UH_BUF);
            uh_wait_ch(p, 0, "SET_ADDRESS(5)");

            // GET_DESCRIPTOR(config) at the new address 5: 62-byte total, CDC layout.
            let setup = [0x80u8, 6, 0x00, 0x02, 0x00, 0x00, 64, 0];
            uh_put_bytes(p, UH_BUF, &setup);
            uh_program_ch(p, 0, 64 | 5 << hcchar::DEVADDR_SHIFT, 70 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UH_BUF);
            uh_wait_ch(p, 0, "GET_DESCRIPTOR(config) at address 5");
            let cfg = uh_get_bytes(p, UH_BUF + 8, 62);
            assert_eq!(&cfg[..9], &[9, 2, 62, 0, 2, 1, 0, 0x80, 50]);
            assert_eq!(&cfg[32..39], &[7, 5, 0x82, 3, 8, 0, 16], "CDC notify endpoint");
            assert_eq!(&cfg[55..62], &[7, 5, 0x81, 2, 64, 0, 0], "CDC bulk IN endpoint");

            // SET_CONFIGURATION(1) at address 5.
            let setup = [0x00u8, 9, 1, 0x00, 0x00, 0x00, 0, 0];
            uh_put_bytes(p, UH_BUF, &setup);
            uh_program_ch(p, 0, 64 | 5 << hcchar::DEVADDR_SHIFT, 8 | 2 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UH_BUF);
            uh_wait_ch(p, 0, "SET_CONFIGURATION(1)");

            // Bulk echo on channel 1: OUT drains DRAM to the gadget, IN brings it back.
            let payload = b"echo-me-dwc2".to_vec();
            uh_put_bytes(p, UH_BUF + 0x1000, &payload);
            uh_program_ch(p, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
                payload.len() as u32 | 1 << PKTCNT_SHIFT, UH_BUF + 0x1000);
            uh_wait_ch(p, 1, "bulk OUT");
            uh_program_ch(p, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
                payload.len() as u32 | 1 << PKTCNT_SHIFT, UH_BUF + 0x2000);
            uh_wait_ch(p, 1, "bulk IN (echo)");
            assert_eq!(uh_get_bytes(p, UH_BUF + 0x2000, payload.len()), payload, "guest bytes round-trip through the gadget echo");
            esp32sim_delete(p);
        }
    }

    // --- Guest-as-host USB peer attach on the P4 bridge machine ---
    // The S3 fixture above adapted: USB_OTG at 0x5000_0000 (periph.rs USB_OTG_BLOCK
    // 0x50000, the high-speed core of `Dwc2Config::esp32p4_hs` at 360 MHz), transfer
    // buffers in L2MEM (the P4 DWC2 DMA view reaches L2MEM/PSRAM, bus.rs `DmaView`),
    // and no RTC_USB_CONF PHY routing: the P4 core's PHY is connected by default
    // (`Dwc2::phy` starts true; the S3 routing register exists for its shared PHY).
    // `sf_write`/`uh_*` are S3-locked, so the P4 machine gets its own `up_*` helpers.
    const UP_USB0: u32 = 0x5000_0000;
    const UP_BUF: u32 = 0x4FF4_0000; // L2MEM, as in esp32p4 bus tests
    const UP_HZ: u64 = 360_000_000;

    fn up_wr(p: *mut Emu, off: u32, v: u32) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        m.bus.write32(UP_USB0 + off, v).unwrap();
    }
    fn up_rd(p: *mut Emu, off: u32) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        m.bus.read32(UP_USB0 + off).unwrap()
    }
    fn up_advance(p: *mut Emu, cycles: u64) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        let mut left = cycles;
        while left > 0 {
            let step = 24_000u64.min(left) as u32;
            m.bus.tick(step);
            left -= u64::from(step);
        }
    }
    fn up_run_until(p: *mut Emu, max_cycles: u64, f: impl Fn(*mut Emu) -> bool) -> bool {
        let mut spent = 0u64;
        while spent < max_cycles {
            if f(p) { return true; }
            up_advance(p, 24_000);
            spent += 24_000;
        }
        f(p)
    }
    fn up_put_bytes(p: *mut Emu, addr: u32, bytes: &[u8]) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        let mut padded = bytes.to_vec();
        while !padded.len().is_multiple_of(4) { padded.push(0); }
        for (i, w) in padded.as_chunks::<4>().0.iter().enumerate() {
            m.bus.write32(addr + 4 * i as u32, u32::from_le_bytes(*w)).unwrap();
        }
    }
    fn up_get_bytes(p: *mut Emu, addr: u32, len: usize) -> Vec<u8> {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        let mut out = Vec::with_capacity(len);
        while out.len() < len { out.extend_from_slice(&m.bus.read32(addr + out.len() as u32).unwrap().to_le_bytes()); }
        out.truncate(len);
        out
    }
    fn up_program_ch(p: *mut Emu, ch: u32, chr: u32, tsiz: u32, dma: u32) {
        use esp_periph::usb_otg::{hcchar, hcint, reg};
        up_wr(p, uh_hc(reg::HCINT0, ch), hcint::W1C);
        up_wr(p, uh_hc(reg::HCDMA0, ch), dma);
        up_wr(p, uh_hc(reg::HCTSIZ0, ch), tsiz);
        up_wr(p, uh_hc(reg::HCINTMSK0, ch), hcint::W1C);
        let m = up_rd(p, reg::HAINTMSK);
        up_wr(p, reg::HAINTMSK, m | 1 << ch);
        up_wr(p, uh_hc(reg::HCCHAR0, ch), chr | hcchar::CHENA);
    }
    fn up_wait_ch(p: *mut Emu, ch: u32, what: &str) {
        use esp_periph::usb_otg::{hcint, reg};
        assert!(up_run_until(p, UP_HZ, |p| up_rd(p, uh_hc(reg::HCINT0, ch)) & hcint::XFERCOMPL != 0),
            "{what} completes, HCINT={:#x}", up_rd(p, uh_hc(reg::HCINT0, ch)));
    }

    /// Enumeration and bulk echo through the installed gadget on the P4 bridge
    /// machine, sequenced as the S3 test: force host mode (UTMI+ select on the HS
    /// core), power + reset the port, then program DWC2 host channels over MMIO
    /// with every transfer buffer in L2MEM.
    #[test]
    fn usb_host_peer_enumerates_and_echoes_through_the_p4_bridge_machine() {
        use crate::{esp32sim_delete, esp32sim_new_bridge};
        use esp_periph::usb_otg::{gint, gusbcfg, hcchar, hprt, reg, GAHBCFG_DMAEN, GAHBCFG_GINT, HCTSIZ_PID_SHIFT, PKTCNT_SHIFT};
        // SAFETY: p is live, uniquely owned, and not used after the delete below.
        unsafe {
            let p = esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0);
            assert!(!p.is_null(), "P4 bridge factory");
            assert_eq!(esp32sim_usb_host_peer_attach(p, 0x303a, 0x4001, 64, 1), 0, "gadget installed");
            up_wr(p, reg::GUSBCFG, gusbcfg::FHMOD | gusbcfg::ULPI_UTMI_SEL | 5 << 10);
            up_wr(p, reg::GAHBCFG, GAHBCFG_GINT | GAHBCFG_DMAEN);
            up_wr(p, reg::GINTMSK, gint::PRTINT | gint::HCHINT);
            up_wr(p, reg::HPRT, hprt::PWR);
            assert!(up_run_until(p, UP_HZ / 10, |p| up_rd(p, reg::HPRT) & hprt::CONNSTS != 0), "connect under power");
            up_wr(p, reg::HPRT, hprt::PWR | hprt::RST);
            up_advance(p, 49 * UP_HZ / 1000);
            up_wr(p, reg::HPRT, hprt::PWR);
            assert!(up_run_until(p, UP_HZ / 10, |p| up_rd(p, reg::HPRT) & hprt::ENA != 0), "port enabled after the reset width");

            // GET_DESCRIPTOR(device) at address 0: the answer carries VID/PID 0x303a/0x4001.
            let setup = [0x80u8, 6, 0x00, 0x01, 0x00, 0x00, 18, 0];
            up_put_bytes(p, UP_BUF, &setup);
            up_program_ch(p, 0, 64, 26 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UP_BUF);
            up_wait_ch(p, 0, "GET_DESCRIPTOR(device)");
            let desc = up_get_bytes(p, UP_BUF + 8, 18);
            assert_eq!(&desc[..8], &[18, 1, 0x00, 0x02, 0, 0, 0, 64]);
            assert_eq!(&desc[8..12], &[0x3a, 0x30, 0x01, 0x40], "VID 0x303a / PID 0x4001 in the device descriptor");

            // SET_ADDRESS(5), then GET_DESCRIPTOR(config) at the new address.
            let setup = [0x00u8, 5, 5, 0x00, 0x00, 0x00, 0, 0];
            up_put_bytes(p, UP_BUF, &setup);
            up_program_ch(p, 0, 64, 8 | 2 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UP_BUF);
            up_wait_ch(p, 0, "SET_ADDRESS(5)");
            let setup = [0x80u8, 6, 0x00, 0x02, 0x00, 0x00, 64, 0];
            up_put_bytes(p, UP_BUF, &setup);
            up_program_ch(p, 0, 64 | 5 << hcchar::DEVADDR_SHIFT, 70 | 3 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UP_BUF);
            up_wait_ch(p, 0, "GET_DESCRIPTOR(config) at address 5");
            let cfg = up_get_bytes(p, UP_BUF + 8, 62);
            assert_eq!(&cfg[..9], &[9, 2, 62, 0, 2, 1, 0, 0x80, 50]);
            assert_eq!(&cfg[32..39], &[7, 5, 0x82, 3, 8, 0, 16], "CDC notify endpoint");
            assert_eq!(&cfg[55..62], &[7, 5, 0x81, 2, 64, 0, 0], "CDC bulk IN endpoint");

            // SET_CONFIGURATION(1) at address 5.
            let setup = [0x00u8, 9, 1, 0x00, 0x00, 0x00, 0, 0];
            up_put_bytes(p, UP_BUF, &setup);
            up_program_ch(p, 0, 64 | 5 << hcchar::DEVADDR_SHIFT, 8 | 2 << PKTCNT_SHIFT | 3 << HCTSIZ_PID_SHIFT, UP_BUF);
            up_wait_ch(p, 0, "SET_CONFIGURATION(1)");

            // Bulk echo on channel 1: OUT drains L2MEM to the gadget, IN brings it back.
            let payload = b"echo-me-dwc2".to_vec();
            up_put_bytes(p, UP_BUF + 0x1000, &payload);
            up_program_ch(p, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
                payload.len() as u32 | 1 << PKTCNT_SHIFT, UP_BUF + 0x1000);
            up_wait_ch(p, 1, "bulk OUT");
            up_program_ch(p, 1, 64 | 1 << hcchar::EPNUM_SHIFT | hcchar::EPDIR | hcchar::EPTYPE_BULK << hcchar::EPTYPE_SHIFT | 5 << hcchar::DEVADDR_SHIFT,
                payload.len() as u32 | 1 << PKTCNT_SHIFT, UP_BUF + 0x2000);
            up_wait_ch(p, 1, "bulk IN (echo)");
            assert_eq!(up_get_bytes(p, UP_BUF + 0x2000, payload.len()), payload, "guest bytes round-trip through the gadget echo");
            esp32sim_delete(p);
        }
    }

    #[test]
    fn sco_push_rejects_bad_args_before_touching_the_emulator() {
        let payload = [9, 9, 9];
        let big = [7u8; 256];
        // Bad-argument calls return before the emulator pointer is
        // dereferenced, so a null `e` is safe here (and only here).
        unsafe {
            assert_eq!(esp32sim_bridge_sco_push(std::ptr::null_mut(), 0, payload.as_ptr(), 3), -1, "handle zero");
            assert_eq!(esp32sim_bridge_sco_push(std::ptr::null_mut(), 0x1000, payload.as_ptr(), 3), -1, "handle over 12 bits");
            assert_eq!(esp32sim_bridge_sco_push(std::ptr::null_mut(), 1, payload.as_ptr(), 0), -1, "empty payload");
            assert_eq!(esp32sim_bridge_sco_push(std::ptr::null_mut(), 1, big.as_ptr(), 256), -1, "over the HCI length octet");
            assert_eq!(esp32sim_bridge_sco_push(std::ptr::null_mut(), 1, std::ptr::null(), 3), -1, "null ptr");
        }
    }

    #[test]
    fn sco_push_delivers_a_type3_packet_on_the_classic_bridge() {
        let payload = [9, 9, 9];
        // SAFETY: the board literal is readable for its declared length and
        // the returned pointer is exclusively owned until the delete below.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32".as_ptr(), 5, 4, 0) };
        assert!(!p.is_null(), "classic bridge factory");
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        assert_eq!(unsafe { esp32sim_bridge_sco_push(p, 1, payload.as_ptr(), 3) }, -1, "no link yet");
        {
            let b = esp32_bus(emu).expect("classic bus");
            let mut create = vec![1, 5, 4, 13]; // HCI Create Connection (0x0405)
            create.extend_from_slice(&[2, 0, 0, 0x49, 0x53, 2]);
            create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
            b.ble.session.send(&create);
            assert_eq!(unsafe { esp32sim_bridge_sco_push(p, 1, payload.as_ptr(), 3) }, -1, "still paging");
            b.ble.session.advance_to(esp_soc::ble::PAGING_DELAY);
            while b.ble.session.pop_packet().is_some() {}
        }
        assert_eq!(unsafe { esp32sim_bridge_sco_push(p, 1, payload.as_ptr(), 3) }, 3, "payload bytes accepted");
        {
            let b = esp32_bus(emu).expect("classic bus");
            assert_eq!(b.ble.session.pop_packet(), Some(vec![3, 1, 0, 3, 9, 9, 9]), "type-3 packet intact");
        }
        assert_eq!(unsafe { esp32sim_bridge_sco_push(p, 2, payload.as_ptr(), 3) }, -1, "dead handle");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // A non-classic bridge machine refuses even well-formed pushes.
        // SAFETY: as above.
        let s3 = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!s3.is_null(), "S3 bridge factory");
        assert_eq!(unsafe { esp32sim_bridge_sco_push(s3, 1, payload.as_ptr(), 3) }, -1, "classic only");
        // SAFETY: s3 is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(s3) };
    }

    #[test]
    fn bridge_touch_set_reaches_classic_sens_measure() {
        use emu_core::Bus as _;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32".as_ptr(), 5, 4, 0) };
        assert!(!p.is_null(), "classic bridge factory");
        // GPIO34 is ADC-only, not a touch pad; pin 256 is out of range.
        assert_eq!(unsafe { esp32sim_bridge_touch_set(p, 34, 1) }, 1, "GPIO34 has no touch pad");
        assert_eq!(unsafe { esp32sim_bridge_touch_set(p, 256, 1) }, 1, "pin beyond u8");
        assert_eq!(unsafe { esp32sim_bridge_touch_set(p, 4, 1) }, 0, "GPIO4/T0 accepts host touch");
        const SENS: u32 = 0x3ff4_8800;
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let b = esp32_bus(emu).expect("classic bus");
            // One-shot FSM start (SENS +0x84 bits 11|12|13): T0 measures touched-low.
            b.write32(SENS + 0x84, (1 << 11) | (1 << 12) | (1 << 13)).unwrap();
            assert_eq!(b.read32(SENS + 0x70).unwrap() >> 16, 300, "T0 touched count");
            assert_eq!(b.read32(SENS + 0x70).unwrap() & 0xffff, 1000, "T1 untouched count");
        }
        assert_eq!(unsafe { esp32sim_bridge_touch_set(p, 4, 0) }, 0, "release T0");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let b = esp32_bus(emu).expect("classic bus");
            b.write32(SENS + 0x84, 0).unwrap();
            b.write32(SENS + 0x84, (1 << 11) | (1 << 12) | (1 << 13)).unwrap();
            assert_eq!(b.read32(SENS + 0x70).unwrap() >> 16, 1000, "T0 back to untouched");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn s31_bridge_machine_constructs_and_sco_push_refuses_non_classic() {
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "esp32s31 bridge machine constructs");
        let payload = [1u8, 2, 3];
        let rc = unsafe { crate::esp32sim_bridge_sco_push(p, 1, payload.as_ptr(), 3) };
        assert_eq!(rc, -1, "SCO push is classic-only");
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn s31_bridge_gpio_get_set_round_trip_and_guest_edge_drain() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        use esp32s31::pads::{GPIO_BASE, IO_MUX_BASE};
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "bare S31 bridge machine constructs");
        // Pre-boot: bonded pins describe programmed state (all clear here); unbonded
        // 29/41 and out-of-range pins refuse. Before the fix every pin returned -1.
        for pin in [0u32, 61] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, 0, "pin {pin} pre-boot"); }
        for pin in [29u32, 41, 62, 255, 256] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 256, 1) }, 1, "set beyond a u8 pin");
        // Guest configures GPIO2 as a GPIO-function input (IO_MUX func=1, input enable).
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(IO_MUX_BASE + 2 * 4, 0x1200).unwrap();
        }
        // Host drive is readable by the guest in GPIO_IN and by gpio_get bit 0.
        let in2 = |p: *mut Emu| {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.read32(GPIO_BASE + 0x64).unwrap() >> 2 & 1
        };
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 1, "host high: input bit only");
        assert_eq!(in2(p), 1, "guest IN sees the host drive");
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 0) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 0);
        assert_eq!(in2(p), 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_release(p, 2) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 0, "released, no pulls: low");
        assert_eq!(in2(p), 0);
        // Pull-up programmed: released pin samples high and reports bit 3.
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(IO_MUX_BASE + 2 * 4, 0x1200 | (1 << 8)).unwrap();
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 0b1001, "pull-up + sampled high");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(IO_MUX_BASE + 2 * 4, 0x1200).unwrap();
        }
        // Host drives never appear as guest output edges.
        let mut buf = [0u8; 16 * 4];
        assert_eq!(unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) }, 0, "no guest edges yet");
        // Guest drives GPIO5: enable low, then latch high, then low. Each level
        // change reaches the bridge board synchronously on the pad store.
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(IO_MUX_BASE + 5 * 4, 0x1200).unwrap();
            m.bus.write32(GPIO_BASE + 0x38, 1 << 5).unwrap(); // ENABLE_W1TS, latch 0
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0100, "enabled, driving low");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(GPIO_BASE + 8, 1 << 5).unwrap(); // OUT_W1TS
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0111, "enabled, latch + input high");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.write32(GPIO_BASE + 12, 1 << 5).unwrap(); // OUT_W1TC
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0100);
        let n = unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) };
        assert_eq!(n, 3, "enable-low, high, low edges drain");
        for (i, level) in [0u8, 1, 0].iter().enumerate() {
            assert_eq!(buf[i * 16 + 8], 5, "record {i} pin");
            assert_eq!(buf[i * 16 + 9], *level, "record {i} level");
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) }, 0, "drained");
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn s31_bridge_boarded_mosaico_gpio_get_describes_bonded_pins() {
        // SAFETY: as above.
        let p = unsafe { crate::esp32sim_new_bridge(b"mosaico".as_ptr(), 7, 16, 0) };
        assert!(!p.is_null(), "boarded S31 bridge machine constructs");
        for pin in [0u32, 43, 61] { assert_ne!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        for pin in [29u32, 41, 62, 255] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn s31_bridge_coreboard1_applies_the_function_coreboard_1_preset() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"coreboard1".as_ptr(), 10, 16, 0) };
        assert!(!p.is_null(), "coreboard1 bridge machine constructs");
        // SAFETY: p is live and the query does not overlap mutable access.
        assert_eq!(unsafe { crate::esp32sim_cpu_hz(p) }, 320e6, "S31 CPU clock");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            let inputs = m.bus.board_inputs.as_ref().expect("preset applied");
            assert_eq!(inputs.psram_bytes, 16 << 20, "preset PSRAM size");
            assert_eq!(inputs.psram_mode, Some([0x0c, 0x0d, 0xdd, 0x80, 0x20, 5]), "preset MR2 density 5");
            assert_eq!(inputs.flash_id, [0xef, 0x40, 0x18], "preset 16 MiB NOR");
            assert_eq!(m.bus.inner.psram_controller.mode(), Some([0x0c, 0x0d, 0xdd, 0x80, 0x20, 5]), "die mode attached");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // SAFETY: board literal readable for its length; a refused construction retains nothing.
        let p = unsafe { crate::esp32sim_new_bridge(b"coreboard2".as_ptr(), 10, 16, 0) };
        assert!(p.is_null(), "unknown board refused");
    }

    #[test]
    fn s31_bridge_i2c_staging_attaches_preboot_without_reset() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "bare S31 bridge machine constructs");
        let has = |addr: u8| {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(!emu.booted, "still pre-boot: no reset/boot has run");
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            m.bus.inner.i2c[0].has_device(addr)
        };
        assert!(!has(0x42), "no host device before staging");
        let data = [0xde, 0xad];
        assert_eq!(unsafe { esp32sim_bridge_i2c_set(p, 0, 0x42, data.as_ptr(), data.len()) }, 0, "queue staging");
        assert!(has(0x42), "queue-mode host device attaches pre-boot, without a guest reset");
        let regs = [1u8, 2, 3];
        assert_eq!(unsafe { esp32sim_bridge_i2c_regfile_set(p, 0, 0x43, 1, regs.as_ptr(), regs.len()) }, 0, "regfile staging");
        assert!(has(0x43), "regfile host device attaches pre-boot, without a guest reset");
        assert!(has(0x42), "first device survives the second attach refresh");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// P4 bridge staging for I2C0 (board-bus 1), FE order: queue-stage both
    /// buses, then regfile-stage both. The browser lane read Wire1 (I2C1,
    /// board-bus 0) exact but Wire0 (I2C0, board-bus 1) NACKed the address
    /// (P4_I2C_WIRE0:2) with the slave registered on bus 1. This stages the
    /// same way natively and drives an I2C0 master write+read through the
    /// staged regfile (mirror of esp32p4/tests/i2c_master_p4.rs port 0,
    /// which attaches the slave directly and passes).
    #[test]
    fn p4_bridge_i2c0_regfile_staging_serves_master_readback() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare P4 bridge machine constructs");
        let queue = [0xffu8; 32];
        for bus in [0u32, 1] {
            assert_eq!(unsafe { esp32sim_bridge_i2c_set(p, bus, 0x68, queue.as_ptr(), queue.len()) }, 0, "queue staging bus {bus}");
        }
        let mut shadow = [0u8; 0x12];
        shadow[0x10] = 0xA5;
        for bus in [0u32, 1] {
            assert_eq!(unsafe { esp32sim_bridge_i2c_regfile_set(p, bus, 0x68, 1, shadow.as_ptr(), shadow.len()) }, 0, "regfile staging bus {bus}");
        }
        {
            let emu = unsafe { &mut *p };
            assert!(!emu.booted, "still pre-boot");
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            assert!(m.bus.periph.i2c0.has_device(0x68), "bus-1 regfile device attached to I2C0");
            assert!(m.bus.periph.i2c1.has_device(0x68), "bus-0 regfile device attached to I2C1");
        }
        // IDF-sequence I2C0 master transaction against the staged regfile.
        const HP_CLKRST: u32 = 0x500E_6000;
        const IO_MUX: u32 = 0x500E_1000;
        const I2C0: u32 = 0x500C_4000;
        fn wr(b: &mut esp32p4::bus::SocBus, addr: u32, v: u32) { b.write32(addr, v).unwrap(); }
        fn rd(b: &mut esp32p4::bus::SocBus, addr: u32) -> u32 { b.read32(addr).unwrap() }
        fn complete(b: &mut esp32p4::bus::SocBus, what: &str) {
            for _ in 0..200 {
                b.tick(24_000);
                let raw = rd(b, I2C0 + 0x20);
                if raw & (1 << 7) != 0 {
                    assert_eq!(raw & (1 << 10), 0, "{what}: NACK, INT_RAW={raw:#x}");
                    return;
                }
                assert_eq!(raw & (1 << 10), 0, "{what}: NACK mid-transfer, INT_RAW={raw:#x}");
            }
            panic!("{what}: no TRANS_COMPLETE, INT_RAW={:#x}", rd(b, I2C0 + 0x20));
        }
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            let b = &mut m.bus;
            // i2c_ll bring-up for port 0 (i2c_master_p4.rs).
            let v = rd(b, HP_CLKRST + 0x1c) | (1 << 12); // SOC_CLK_CTRL2 I2C0 APB gate
            wr(b, HP_CLKRST + 0x1c, v);
            let v = (rd(b, HP_CLKRST + 0x40) & !(0xff << 2) & !(1 << 0)) | (1 << 1) | (9 << 2); // PERI_CLK_CTRL10 div9+en
            wr(b, HP_CLKRST + 0x40, v);
            let v = rd(b, HP_CLKRST + 0xc4) | (1 << 22); // HP_RST_EN1 I2C0 reset
            wr(b, HP_CLKRST + 0xc4, v);
            wr(b, HP_CLKRST + 0xc4, v & !(1 << 22));
            for pad in [7u32, 8] { wr(b, IO_MUX + 4 + 4 * pad, (1 << 9) | (1 << 7)); }
            wr(b, I2C0 + 0x04, (1 << 4) | 1 | (1 << 1) | (1 << 10)); // CTR master, force outs, FSM rst
            wr(b, I2C0 + 0x04, (1 << 4) | 1 | (1 << 1));
            wr(b, I2C0 + 0x18, (1 << 13) | (1 << 12)); // FIFO_CONF tx/rx rst
            wr(b, I2C0, 39); wr(b, I2C0 + 0x38, 39);
            wr(b, I2C0 + 0x3c, 9); wr(b, I2C0 + 0x40, 9); wr(b, I2C0 + 0x48, 9);
            wr(b, I2C0 + 0x28, (1 << 7) | (1 << 10) | (1 << 3)); // INT_ENA
            // Write reg 0x10 = 0x5A.
            for byte in [0x68u32 << 1, 0x10, 0x5A] { wr(b, I2C0 + 0x1c, byte); }
            wr(b, I2C0 + 0x58, 6 << 11);
            wr(b, I2C0 + 0x5c, (1 << 11) | (1 << 8) | 3);
            wr(b, I2C0 + 0x60, 2 << 11);
            wr(b, I2C0 + 0x64, 4 << 11);
            wr(b, I2C0 + 0x04, (1 << 4) | 1 | (1 << 1) | (1 << 11) | (1 << 5));
            complete(b, "I2C0 bridge write");
            // Read reg 0x10 back.
            wr(b, I2C0 + 0x24, (1 << 7) | (1 << 3));
            for byte in [0x68u32 << 1, 0x10, (0x68u32 << 1) | 1] { wr(b, I2C0 + 0x1c, byte); }
            wr(b, I2C0 + 0x58, 6 << 11);
            wr(b, I2C0 + 0x5c, (1 << 11) | (1 << 8) | 2);
            wr(b, I2C0 + 0x60, 6 << 11);
            wr(b, I2C0 + 0x64, (3 << 11) | 1);
            wr(b, I2C0 + 0x68, 2 << 11);
            wr(b, I2C0 + 0x6c, 4 << 11);
            wr(b, I2C0 + 0x04, (1 << 4) | 1 | (1 << 1) | (1 << 11) | (1 << 5));
            complete(b, "I2C0 bridge read");
            assert_eq!(rd(b, I2C0 + 0x1c), 0x5A, "reg 0x10 readback through staged regfile");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// Convention pin: P4 board-bus 0 maps to I2C1 and board-bus 1 to I2C0
    /// (esp32p4 attach_board_devices). Staging a slave only on bus 0 — the
    /// pre-5c227b89 FE runner behaviour — leaves I2C0 with no device to ACK
    /// (the reproof-2 browser Wire0 NACK), while I2C1 serves it. The engine
    /// side is correct iff bus-1 registration lands on I2C0, asserted above.
    #[test]
    fn p4_bridge_bus0_only_staging_leaves_i2c0_unserved() {
        use crate::machine::MachineKind;
        // SAFETY: as above.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare P4 bridge machine constructs");
        let regs = [0u8; 4];
        assert_eq!(unsafe { esp32sim_bridge_i2c_regfile_set(p, 0, 0x68, 1, regs.as_ptr(), regs.len()) }, 0, "bus-0 staging");
        let emu = unsafe { &mut *p };
        let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
        assert!(m.bus.periph.i2c1.has_device(0x68), "bus 0 serves I2C1");
        assert!(!m.bus.periph.i2c0.has_device(0x68), "bus 0 does not serve I2C0 (needs bus-1 registration)");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn p4_bridge_gpio_get_set_round_trip_and_guest_edge_drain() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // P4 GPIO at 0x500e_0000 (esp32p4 periph.rs GpioP4): OUT_W1TS +0x08,
        // OUT_W1TC +0x0c, ENABLE_W1TS +0x24, IN +0x3c; IO_MUX at 0x500e_1000,
        // pin n at +4+4n (GPIO function 1 at bits 14:12, FUN_IE bit9, FUN_PU bit8).
        const GPIO: u32 = 0x500e_0000;
        const IO_MUX: u32 = 0x500e_1000;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare P4 bridge machine constructs");
        // Bonded pins (0..=56, the model's 57) describe programmed state; 57+ refuse.
        for pin in [0u32, 56] { assert_ne!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        for pin in [57u32, 255, 256] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 256, 1) }, 1, "set beyond a u8 pin");
        // Guest configures GPIO2 as a GPIO-function input (IO_MUX func=1, input enable).
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(IO_MUX + 4 + 2 * 4, 0x1200).unwrap();
        }
        let in2 = |p: *mut Emu| {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.read32(GPIO + 0x3c).unwrap() >> 2 & 1
        };
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 1, "host high: input bit only");
        assert_eq!(in2(p), 1, "guest IN sees the host drive");
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 0) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 0);
        assert_eq!(in2(p), 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        assert_eq!(unsafe { esp32sim_bridge_gpio_release(p, 2) }, 0);
        // Released, the shared Gpio model floats the pin high (no pull-down
        // programmed in its resolve), unlike the S31 pads which read low.
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 1, "released: floating high in the Gpio model");
        assert_eq!(in2(p), 1);
        // A pull-up programmed in IO_MUX is reported by gpio_get bit3: pulls
        // describe the programmed bits (`SocBus::gpio_state`), here + floating high.
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(IO_MUX + 4 + 2 * 4, 0x1200 | (1 << 8)).unwrap();
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 2) }, 0b1001, "pull-up programmed + floating high");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(IO_MUX + 4 + 2 * 4, 0x1200).unwrap();
        }
        // Host drives never appear as guest output edges.
        let mut buf = [0u8; 16 * 4];
        assert_eq!(unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) }, 0, "no guest edges yet");
        // Guest drives GPIO5: enable (latch 0), latch high, latch low. The P4
        // bus records visible-level (out & enable) changes, so enabling at
        // latch 0 is no edge; the high and low changes drain.
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(IO_MUX + 4 + 5 * 4, 0x1200).unwrap();
            m.bus.write32(GPIO + 0x24, 1 << 5).unwrap(); // ENABLE_W1TS, latch 0
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0100, "enabled, driving low");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(GPIO + 0x08, 1 << 5).unwrap(); // OUT_W1TS
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0111, "enabled, latch + input high");
        {
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.write32(GPIO + 0x0c, 1 << 5).unwrap(); // OUT_W1TC
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, 5) }, 0b0100);
        let n = unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) };
        assert_eq!(n, 2, "high, low visible-level edges drain");
        for (i, level) in [1u8, 0].iter().enumerate() {
            assert_eq!(buf[i * 16 + 8], 5, "record {i} pin");
            assert_eq!(buf[i * 16 + 9], *level, "record {i} level");
        }
        assert_eq!(unsafe { esp32sim_bridge_gpio_take(p, buf.as_mut_ptr(), 4) }, 0, "drained");
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn p4_bridge_boarded_waveshare_keeps_board_devices_on_i2c1() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"waveshare-p4-lcd35".as_ptr(), 18, 4, 0) };
        assert!(!p.is_null(), "boarded P4 bridge machine constructs");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::P4Rev3(m) = &mut emu.m else { panic!("boarded rev3 bridge factory") };
            assert!(m.bus.periph.i2c1.has_device(0x38), "real board wrapped: FT5x06 touch attached at create");
            assert!(m.bus.periph.i2c1.has_device(0x18), "ES8311 codec attached at create");
        }
        assert_ne!(unsafe { esp32sim_bridge_gpio_get(p, 50) }, -1, "touch INT pin described");
        assert_eq!(unsafe { esp32sim_bridge_gpio_set(p, 2, 1) }, 0);
        unsafe { crate::esp32sim_delete(p) };
    }

    /// `esp32sim_bridge_adc_set` accepts the P4/S31 ADC pads and the count is what the
    /// guest's own conversion reads back (P4 LP one-shot DATA, S31 SAR1_DATA_STATUS).
    #[test]
    fn bridge_adc_set_feeds_p4_and_s31_guest_reads() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "P4 bridge machine constructs");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_adc_set(p, 16, 1234) }, 0, "GPIO16 is ADC1 ch0 on the P4");
        assert_eq!(unsafe { esp32sim_bridge_adc_set(p, 15, 1) }, 1, "GPIO15 is not an ADC pad on the P4");
        assert_eq!(unsafe { esp32sim_bridge_adc_set(p, 16, 4096) }, 1, "past the 12-bit count");
        let meas1 = 0x5012_700c; // LP_ADC MEAS1_CTRL2: EN_PAD ch0 + START_FORCE, then START rises
        p4_write(p, meas1, (1 << 19) | (1 << 18));
        p4_write(p, meas1, (1 << 19) | (1 << 18) | (1 << 17));
        assert_eq!(p4_read(p, meas1) & 0xffff, 1234, "guest-visible MEAS1_DATA_SAR");
        assert_eq!(unsafe { esp32sim_bridge_adc_get(p, 16) } & 0xffff, 1234, "observation tracks the conversion");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };

        // SAFETY: as above.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "S31 bridge machine constructs");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_adc_set(p, 42, 1234) }, 0, "GPIO42 is ADC1 ch0 on the S31");
        assert_eq!(unsafe { esp32sim_bridge_adc_set(p, 41, 1) }, 1, "GPIO41 is not an ADC pad on the S31");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            let adc = esp32s31::analog_sensors::ADC_BASE;
            m.bus.write32(adc + 0x1c, 0).unwrap(); // pattern item0: ch0
            m.bus.write32(adc, 1 << 25).unwrap(); // CONTINUE on, PATT_LEN 0
            m.bus.write32(adc + 0x08, (1 << 24) | (2 << 12)).unwrap(); // TIMER_EN, TARGET 2
            m.bus.tick(2); // one paced conversion
            assert_eq!(m.bus.read32(adc + 0x40).unwrap() & 0xfff, 1234, "guest-visible SAR1_DATA_STATUS");
        }
        // SAFETY: p is live and exclusively borrowed for this call.
        assert_eq!(unsafe { esp32sim_bridge_adc_get(p, 42) } & 0xffff, 1234, "observation tracks the conversion");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    /// `esp32sim_bridge_temp_set` (millidegrees C): every chip's TSENS model
    /// surfaces the host value at its guest read point, each inverted from its
    /// guest conversion (classic: round(32 + 1.8T) = 100 at 37.5 C; S3/S31/C3/
    /// C6/C5/H2/P4: round((T + 20.52)/0.4386) = 132, factors computed in-test);
    /// a null emulator still refuses (-1).
    #[test]
    fn bridge_temp_set_drives_tsens_guest_reads() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: the null is the bad argument under test; nothing may be dereferenced.
        assert_eq!(unsafe { esp32sim_bridge_temp_set(std::ptr::null_mut(), 37_500) }, -1);

        // Classic: SENS_SAR_SLAVE_ADDR3 (+0x44 at DR_REG_SENS_BASE 0x3FF48800):
        // TSENS_RDY_OUT bit 30 + TSENS_OUT [29:22] (sens_reg.h:351-356).
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32".as_ptr(), 5, 4, 0) };
        assert!(!p.is_null(), "classic bridge factory");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_temp_set(p, 37_500) }, 0, "classic accepts host temp");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::Esp32(m) = &mut emu.m else { panic!("classic bridge machine") };
            let v = m.bus.read32(0x3ff4_8844).unwrap();
            assert_ne!(v & (1 << 30), 0, "TSENS_RDY_OUT set");
            assert_eq!((v >> 22) & 0xff, 100, "37.5 C -> raw8 round(32 + 1.8*37.5) = 100 (guest (100-32)/1.8 = 37.8 C)");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };

        // S3: SENS_SAR_TSENS_CTRL at RTC_CNTL +0x850: TSENS_READY bit 8 + raw [7:0].
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_temp_set(p, 37_500) }, 0, "S3 accepts host temp");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
            let v = m.bus.periph.read32(0x6000_8000 + 0x850);
            assert_ne!(v & (1 << 8), 0, "TSENS_READY set");
            assert_eq!(v & 0xff, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386) = 132 (guest degree 37)");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };

        // S31: TSENS_CTRL at DR_REG_TSENS_BASE asserts READY once POWER_UP is set.
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32s31".as_ptr(), 8, 4, 0) };
        assert!(!p.is_null(), "S31 bridge machine constructs");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_temp_set(p, 37_500) }, 0, "S31 accepts host temp");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::S31(m) = &mut emu.m else { panic!("S31 bridge machine") };
            let base = esp32s31::analog_sensors::TSENS_BASE;
            m.bus.write32(base, (1 << 22) | (1 << 12)).unwrap();
            let v = m.bus.read32(base).unwrap();
            assert_ne!(v & (1 << 8), 0, "TSENS_READY set");
            assert_eq!(v & 0xff, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386) = 132 (guest degree 37)");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };

        // C3/C6/C5/H2: APB_TSENS_CTRL (+0x58 of each chip's APB_SARADC base —
        // C3 0x60040000, the rest 0x6000E000) carries TSENS_OUT [7:0]. The seam
        // now serves all four (rc 0); expected raw computed in-test from the
        // sourced IDF factors 0.4386/20.52.
        let expected = ((37.5f32 + 20.52) / 0.4386).round() as u32;
        assert_eq!(expected, 132, "37.5 C -> raw8 round((37.5+20.52)/0.4386) = 132 (guest degree 37)");
        for (board, addr) in [
            (b"esp32c3".as_slice(), 0x6004_0058u32),
            (b"esp32c6".as_slice(), 0x6000_e058),
            (b"esp32c5".as_slice(), 0x6000_e058),
            (b"esp32h2".as_slice(), 0x6000_e058),
        ] {
            // SAFETY: board slice readable for its length; ptr exclusively owned until delete.
            let p = unsafe { crate::esp32sim_new_bridge(board.as_ptr(), board.len(), 4, 0) };
            assert!(!p.is_null(), "bridge factory for {}", String::from_utf8_lossy(board));
            // SAFETY: p is live and exclusively borrowed for these calls.
            assert_eq!(unsafe { esp32sim_bridge_temp_set(p, 37_500) }, 0, "{} accepts host temp", String::from_utf8_lossy(board));
            {
                // SAFETY: p is live and exclusively borrowed for this scope.
                let emu = unsafe { &mut *p };
                let v = match &mut emu.m {
                    MachineKind::C3(m) => m.bus.periph.read32(addr),
                    MachineKind::C6(m) => m.bus.periph.read32(addr),
                    MachineKind::C5(m) => m.bus.periph.read32(addr),
                    MachineKind::H2(m) => m.bus.periph.read32(addr),
                    _ => panic!("expected C3/C6/C5/H2 bridge machine for {}", String::from_utf8_lossy(board)),
                };
                assert_eq!(v & 0xff, expected, "{} TSENS_OUT raw8 at {:#x}", String::from_utf8_lossy(board), addr);
            }
            // SAFETY: p is live, uniquely owned, and not subsequently used.
            unsafe { crate::esp32sim_delete(p) };
        }

        // P4: LP_TSENS TSENS_CTRL at 0x5012F000 asserts READY once POWER_UP is set.
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "P4 bridge machine constructs");
        // SAFETY: p is live and exclusively borrowed for these calls.
        assert_eq!(unsafe { esp32sim_bridge_temp_set(p, 37_500) }, 0, "P4 accepts host temp");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.periph.write32(0x5012_f000, (1 << 22) | (6 << 14)); // POWER_UP | CLK_DIV=6
            let v = m.bus.periph.read32(0x5012_f000);
            assert_ne!(v & (1 << 8), 0, "P4 TSENS_READY set");
            assert_eq!(v & 0xff, expected, "P4 TSENS_OUT raw8 (guest degree 37)");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn p4_bridge_i2c_staging_attaches_preboot_without_reset() {
        use crate::machine::MachineKind;
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32p4".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare P4 bridge machine constructs");
        let has = |addr: u8| {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            assert!(!emu.booted, "still pre-boot: no reset/boot has run");
            let MachineKind::P4(m) = &mut emu.m else { panic!("P4 bridge machine") };
            m.bus.periph.i2c1.has_device(addr)
        };
        assert!(!has(0x42), "no host device before staging");
        let data = [0xde, 0xad];
        assert_eq!(unsafe { esp32sim_bridge_i2c_set(p, 0, 0x42, data.as_ptr(), data.len()) }, 0, "queue staging");
        assert!(has(0x42), "queue-mode host device attaches pre-boot on I2C1 (bus 0), without a guest reset");
        let regs = [1u8, 2, 3];
        assert_eq!(unsafe { esp32sim_bridge_i2c_regfile_set(p, 0, 0x43, 1, regs.as_ptr(), regs.len()) }, 0, "regfile staging");
        assert!(has(0x43), "regfile host device attaches pre-boot, without a guest reset");
        assert!(has(0x42), "first device survives the second attach refresh");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn p4_family_attach_devices_reattaches_board_devices() {
        use crate::machine::MachineKind;
        // The bridge factory accepts every P4 board name the plain factory
        // constructs (bare, rev3, boarded and +c6 of each: the MachineKind
        // P4/P4Rev3/P4C6/P4Rev3C6 arms) and wraps the board in
        // `host_bridge::board` in `p4_machine`, as the S31/C6 arms do. The
        // P4 attach arms therefore mirror the creation attach and are
        // exercised here directly: clear the controller, then
        // `attach_devices` must put the board's devices back, exactly as a
        // guest reset's reboot does.
        for board in [b"esp32p4".as_slice(), b"esp32p4-rev3".as_slice(), b"waveshare-p4-lcd35".as_slice(), b"esp32p4+c6".as_slice()] {
            // SAFETY: board slice readable for its length.
            let p = unsafe { crate::esp32sim_new_bridge(board.as_ptr(), board.len(), 4, 0) };
            assert!(!p.is_null(), "bridge factory accepts P4 board {board:?}");
            // SAFETY: p is live, uniquely owned, and not subsequently used.
            unsafe { crate::esp32sim_delete(p) };
        }
        // Boarded rev >= 3 (plain P4Rev3): FT5x06 touch at 0x38 on I2C1.
        let p = unsafe { crate::esp32sim_new(b"waveshare-p4-lcd35".as_ptr(), 18, 4, 0) };
        assert!(!p.is_null(), "boarded P4 machine constructs");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::P4Rev3(m) = &mut emu.m else { panic!("boarded rev3 factory") };
            assert!(m.bus.periph.i2c1.has_device(0x38), "creation attach put the touch controller on I2C1");
            m.bus.periph.i2c1.clear_devices();
            assert!(!m.bus.periph.i2c1.has_device(0x38), "cleared before re-attach");
            emu.m.attach_devices();
            let MachineKind::P4Rev3(m) = &emu.m else { panic!("boarded rev3 factory") };
            assert!(m.bus.periph.i2c1.has_device(0x38), "attach_devices re-attaches the board's devices");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // Boarded rev >= 3 with its C6 co-processor (P4Rev3C6): the page machine
        // is the P4 (MachineApi::bus), whose board devices the arm re-attaches.
        let p = unsafe { crate::esp32sim_new(b"waveshare-p4-lcd35+c6".as_ptr(), 21, 4, 0) };
        assert!(!p.is_null(), "boarded P4+C6 machine constructs");
        {
            // SAFETY: p is live and exclusively borrowed for this scope.
            let emu = unsafe { &mut *p };
            let MachineKind::P4Rev3C6(m) = &mut emu.m else { panic!("boarded rev3+c6 factory") };
            assert!(m.p4.bus.periph.i2c1.has_device(0x38), "creation attach put the touch controller on I2C1");
            m.p4.bus.periph.i2c1.clear_devices();
            emu.m.attach_devices();
            let MachineKind::P4Rev3C6(m) = &emu.m else { panic!("boarded rev3+c6 factory") };
            assert!(m.p4.bus.periph.i2c1.has_device(0x38), "attach_devices re-attaches the P4 board's devices");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // Bare variants have a NoBoard: the arms are harmless no-ops (and must
        // not panic, in particular on the co-sim's borrowed C6 side).
        for (board, board_len) in [(b"esp32p4".as_slice(), 7usize), (b"esp32p4-rev3".as_slice(), 12), (b"esp32p4+c6".as_slice(), 10)] {
            // SAFETY: board slice readable for its length; ptr exclusively owned until delete.
            let p = unsafe { crate::esp32sim_new(board.as_ptr(), board_len, 4, 0) };
            assert!(!p.is_null(), "bare P4 machine {board:?} constructs");
            {
                // SAFETY: p is live and exclusively borrowed for this scope.
                let emu = unsafe { &mut *p };
                emu.m.attach_devices();
                match &emu.m {
                    MachineKind::P4(m) => assert!(!m.bus.periph.i2c1.has_device(0x38), "bare P4 stays deviceless"),
                    MachineKind::P4Rev3(m) => assert!(!m.bus.periph.i2c1.has_device(0x38), "bare P4Rev3 stays deviceless"),
                    MachineKind::P4C6(m) => assert!(!m.p4.bus.periph.i2c1.has_device(0x38), "bare P4C6 stays deviceless"),
                    _ => panic!("expected a bare P4 variant"),
                }
            }
            // SAFETY: p is live, uniquely owned, and not subsequently used.
            unsafe { crate::esp32sim_delete(p) };
        }
    }

    #[test]
    fn bare_h2_bridge_gpio_get_describes_valid_pins_only() {
        // Mirror of the C6 bare test below at the H2 pin count (28): the bridge
        // factory accepts `esp32h2`, describes GPIO0..27, and refuses names
        // outside its allowlist (the refusal is by null return, not a panic).
        // SAFETY: the name buffer outlives the call; ownership passes to the emulator.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32h2".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare H2 bridge machine constructs");
        assert_ne!(unsafe { esp32sim_bridge_gpio_get(p, 27) }, -1, "last H2 pin described");
        for pin in [28u32, 30, 255] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        let bad = unsafe { crate::esp32sim_new_bridge(b"esp32h9".as_ptr(), 7, 4, 0) };
        assert!(bad.is_null(), "an unknown chip name still refuses on the bridge factory");
    }

    #[test]
    fn bare_c6_bridge_gpio_get_describes_valid_pins_only() {
        // The bare semantics S31 now mirrors: NoBoard inner, pad-level state described.
        // SAFETY: as above.
        let p = unsafe { crate::esp32sim_new_bridge(b"esp32c6".as_ptr(), 7, 4, 0) };
        assert!(!p.is_null(), "bare C6 bridge machine constructs");
        assert_ne!(unsafe { esp32sim_bridge_gpio_get(p, 30) }, -1, "last C6 pin described");
        for pin in [31u32, 255] { assert_eq!(unsafe { esp32sim_bridge_gpio_get(p, pin) }, -1, "pin {pin}"); }
        unsafe { crate::esp32sim_delete(p) };
    }

    // --- GP-SPI HD lane slave transfer bridge (S3) ---
    // MMIO through the bridge machine mirrors esp32s3/tests/gpspi_slave_hd.rs:
    // SPI2 at 0x6002_4000, SLAVE_MODE (0xe0 bit 26), USR_COMMAND|ADDR|DUMMY
    // (0x10 bits 31/30/29, DOUTDIN=0), 8-bit address + 8 dummy clocks (0x14),
    // 8-bit command (0x18), DMA_SLV_SEG_TRANS_EN (0x30 bit 18), W0 at +0x98.
    const HD_SPI2: u32 = 0x6002_4000;

    /// Pack per-clock lane groups MSB-first clock-major (the `HdLaneSegment` shape).
    fn hd_lane_pack(groups: &[(u32, usize)]) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        for &(v, n) in groups { for i in (0..n).rev() { bits.push((v >> i) & 1 == 1); } }
        while !bits.len().is_multiple_of(8) { bits.push(false); }
        bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | u8::from(b))).collect()
    }

    /// One segment descriptor for the export: (lanes, clocks, ptr, len).
    type HdSeg = (u32, u32, *const u8, usize);
    fn hd_seg(lanes: u32, clocks: u32, bytes: &[u8]) -> HdSeg { (lanes, clocks, bytes.as_ptr(), bytes.len()) }

    // SAFETY: the caller passes a live `p` and buffers matching every descriptor.
    unsafe fn hd_lanes_call(p: *mut Emu, host: u32, cmd: HdSeg, addr: HdSeg, data: HdSeg, miso_ptr: *mut u8, miso_cap: u32) -> i32 {
        // SAFETY: forwarded unchanged from this helper's contract.
        unsafe {
            esp32sim_bridge_spi_slave_transfer_hd_lanes(
                p, host,
                cmd.0, cmd.1, cmd.2, cmd.3,
                addr.0, addr.1, addr.2, addr.3,
                data.0, data.1, data.2, data.3,
                miso_ptr, miso_cap,
            )
        }
    }

    /// Configure SPI2 as an HD slave with the W0 preset, through the S3 bus
    /// behind the bridge machine (no boot needed: pre-boot MMIO is live).
    fn hd_slave_config(p: *mut Emu) {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
        m.bus.write32(HD_SPI2 + 0x98, 0x4433_2211).unwrap(); // W0 preset
        m.bus.write32(HD_SPI2 + 0xe0, 1 << 26).unwrap(); // SLAVE_MODE
        m.bus.write32(HD_SPI2 + 0x10, (1 << 31) | (1 << 30) | (1 << 29)).unwrap(); // USR_COMMAND|ADDR|DUMMY
        m.bus.write32(HD_SPI2 + 0x14, (7 << 27) | 7).unwrap(); // 8-bit address, 8 dummy clocks
        m.bus.write32(HD_SPI2 + 0x18, 7 << 28).unwrap(); // 8-bit command
        m.bus.write32(HD_SPI2 + 0x30, 1 << 18).unwrap(); // DMA_SLV_SEG_TRANS_EN (PIO window)
    }

    fn hd_w0(p: *mut Emu) -> u32 {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        // SAFETY: p is live and exclusively borrowed for this scope.
        let emu = unsafe { &mut *p };
        let MachineKind::S3(m) = &mut emu.m else { panic!("S3 bridge machine") };
        m.bus.read32(HD_SPI2 + 0x98).unwrap()
    }

    #[test]
    fn hd_lanes_qio_round_trip_through_the_s3_bridge_machine() {
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        // WRBUF|QIO-data (0x21): cmd 1-lane/8 clocks, addr 1-lane/8, data nibbles DE AD on 4 lanes.
        let cmd = hd_lane_pack(&[(0x21, 8)]);
        let addr = hd_lane_pack(&[(2, 8)]);
        let data = hd_lane_pack(&[(0xd, 4), (0xe, 4), (0xa, 4), (0xd, 4)]);
        let mut miso = [0xaau8; 4];
        // SAFETY: p live; every buffer readable/writable for its stated length.
        unsafe {
            let rc = hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 4);
            assert_eq!(rc, -1, "guest is not an HD slave yet");
        }
        assert_eq!(miso, [0xaa; 4], "a refused frame writes no MISO");
        hd_slave_config(p);
        // SAFETY: as above.
        unsafe {
            let rc = hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 1);
            assert_eq!(rc, -2, "MISO buffer smaller than the packed data segment");
        }
        assert_eq!(hd_w0(p), 0x4433_2211, "-2 refuses before delivery: guest buffer untouched");
        assert_eq!(miso[0], 0xaa, "-2 writes no MISO");
        // SAFETY: as above.
        unsafe {
            let rc = hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 4);
            assert_eq!(rc, 2, "WRBUF returns its zero clocks, lane-packed");
        }
        assert_eq!(&miso[..2], &[0, 0], "packed MISO segment");
        assert_eq!(miso[2], 0xaa, "bytes past the returned segment are untouched");
        assert_eq!(hd_w0(p), 0xadde_2211, "QIO payload landed at W0 byte addr 2");
        // RDBUF|QIO addr+data (0xA2): addr on 4 lanes (2 clocks), data clocks return DE AD packed.
        let cmd = hd_lane_pack(&[(0xa2, 8)]);
        let addr4 = hd_lane_pack(&[(0, 4), (2, 4)]);
        let clocks = hd_lane_pack(&[(0, 4), (0, 4), (0, 4), (0, 4)]);
        miso = [0xaau8; 4];
        // SAFETY: as above.
        unsafe {
            let rc = hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(4, 2, &addr4), hd_seg(4, 4, &clocks), miso.as_mut_ptr(), 4);
            assert_eq!(rc, 2, "packed-nibble read segment length");
        }
        assert_eq!(&miso[..2], &[0xde, 0xad], "packed MISO readback of the QIO write");
        // An all-zero frame is the model's empty frame: delivered, 0 bytes back.
        // SAFETY: as above, with zero lengths (null accepted with len 0).
        unsafe {
            let empty = hd_seg(1, 0, &[]);
            let rc = hd_lanes_call(p, 2, empty, empty, empty, std::ptr::null_mut(), 0);
            assert_eq!(rc, 0, "empty frame returns 0 packed bytes");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }

    #[test]
    fn hd_lanes_rejects_bad_args_and_non_s3_machines_without_delivering() {
        let cmd = hd_lane_pack(&[(0x21, 8)]);
        let addr = hd_lane_pack(&[(2, 8)]);
        let data = hd_lane_pack(&[(0xd, 4), (0xe, 4), (0xa, 4), (0xd, 4)]);
        let mut miso = [0xaau8; 4];
        let miso_ptr = miso.as_mut_ptr();
        let frame = |p: *mut Emu| {
            // SAFETY: live p; buffers above outlive every call in this scope.
            unsafe { hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso_ptr, 4) }
        };
        // Null emulator with otherwise valid arguments: refused before any deref.
        assert_eq!(frame(std::ptr::null_mut()), -1, "null emulator");
        assert_eq!(miso, [0xaau8; 4], "nothing written");
        // SAFETY: board literal readable for its length; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        hd_slave_config(p);
        // SAFETY: p live; buffers readable/writable for their stated lengths
        // (the truncated/bad descriptors below still point inside them).
        unsafe {
            for host in [0u32, 1, 4, 9] {
                let rc = hd_lanes_call(p, host, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 4);
                assert_eq!(rc, -1, "host {host} is not SPI2/3");
            }
            // Truncated segment: 4 data clocks on 4 lanes need 2 packed bytes, 1 declared.
            let short = (4, 4, data.as_ptr(), 1);
            assert_eq!(hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), short, miso.as_mut_ptr(), 4), -1, "truncated data segment");
            // Oversized segment: declared length disagrees with clocks*lanes the other way.
            let long = (1, 8, cmd.as_ptr(), cmd.len() + 1);
            assert_eq!(hd_lanes_call(p, 2, long, hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 4), -1, "cmd length != ceil(clocks*lanes/8)");
            // A lane count the HD wire has no meaning for.
            assert_eq!(hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(3, 4, &data), miso.as_mut_ptr(), 4), -1, "3 data lanes");
            // Null buffers with nonzero length/capacity, and an over-capacity MISO buffer.
            assert_eq!(hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), (4, 4, std::ptr::null(), 2), miso.as_mut_ptr(), 4), -1, "null data ptr");
            assert_eq!(hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), std::ptr::null_mut(), 4), -1, "null miso ptr");
            assert_eq!(hd_lanes_call(p, 2, hd_seg(1, 8, &cmd), hd_seg(1, 8, &addr), hd_seg(4, 4, &data), miso.as_mut_ptr(), 65_537), -1, "miso cap over 65536");
        }
        assert_eq!(hd_w0(p), 0x4433_2211, "every refusal above left the guest buffer untouched");
        assert_eq!(frame(p), 2, "the same frame still delivers cleanly afterwards");
        assert_eq!(hd_w0(p), 0xadde_2211, "QIO payload landed");
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
        // Non-S3 machines refuse the same well-formed frame with -1: the classic
        // ESP32 (whose own slave seam is the logical-byte export above) and the
        // S31, like `esp32sim_bridge_sco_push` refusing non-classic machines.
        for (board, len) in [(b"esp32".as_slice(), 5usize), (b"esp32s31".as_slice(), 8)] {
            // SAFETY: board slice readable for its length; ptr exclusively owned until delete.
            let q = unsafe { crate::esp32sim_new_bridge(board.as_ptr(), len, 4, 0) };
            assert!(!q.is_null(), "bridge factory for {board:?}");
            assert_eq!(frame(q), -1, "HD lanes are S3-only");
            // SAFETY: q is live, uniquely owned, and not subsequently used.
            unsafe { crate::esp32sim_delete(q) };
        }
        assert_eq!(miso[2..], [0xaau8; 2], "refusals never touched the MISO tail");
    }

    /// SLC bridge dispatch arms: classic/C6/C5/C61 share the packet-queue call shape and
    /// rc parity (0 queued, 1 refused: empty/over-cap/full); the S3 stays refused (no
    /// sourced SLC map). On C6/C5/C61 a guest send packet completed through the SLC
    /// registers also drains framed (`[len u32le][payload]`) by the take export.
    #[test]
    fn slc_bridge_queue_rc_parity_classic_c6_c5_and_s3_refused() {
        use crate::machine::MachineKind;
        use emu_core::Bus as _;
        let mut out = [0u8; 64];
        for board in [b"esp32".as_slice(), b"esp32c6".as_slice(), b"esp32c5".as_slice(), b"esp32c61".as_slice()] {
            // SAFETY: board literal readable; ptr exclusively owned until delete.
            let p = unsafe { crate::esp32sim_new_bridge(board.as_ptr(), board.len(), 4, 0) };
            assert!(!p.is_null(), "bridge factory for {board:?}");
            // SAFETY: p live; buffers readable/writable for their stated lengths.
            unsafe {
                assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 0), 1, "empty refused");
                assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 16_385), 1, "over the 16 KiB cap refused");
                assert_eq!(esp32sim_bridge_slc_host_push(p, std::ptr::null(), 2), 1, "null refused");
                assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 2), 0, "queued");
                assert_eq!(esp32sim_bridge_slc_take(p, out.as_mut_ptr(), out.len() as u32), 0, "no guest packet completed");
                for _ in 1..64 { assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 2), 0, "queueing to cap"); }
                assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 2), 1, "65th packet refused (queue full)");
                assert_eq!(esp32sim_bridge_slc_take(p, out.as_mut_ptr(), 3), 0, "cap under a frame header");
                assert_eq!(esp32sim_bridge_slc_take(p, std::ptr::null_mut(), 64), 0, "null out refused");
            }
            if board != b"esp32".as_slice() {
                // C6/C5/C61 guest send: one owned EOF descriptor on the rx link, started
                // through the SLC registers (0x60017000 + LINK_ADDR/LINK), completes
                // the packet the take export then drains framed.
                // SAFETY: p live and exclusively borrowed for this scope.
                let emu = unsafe { &mut *p };
                const AT: u32 = 0x4081_0000;
                match &mut emu.m {
                    MachineKind::C6(m) => {
                        for (o, v) in [(0, 8 | 5 << 14 | 1 << 30 | 1 << 31), (4, AT + 0x100), (8, 0)] { m.bus.write32(AT + o, v).unwrap(); }
                        for (i, b) in b"hello".iter().enumerate() { m.bus.write8(AT + 0x100 + i as u32, *b).unwrap(); }
                        m.bus.write32(0x6001_7040, AT).unwrap(); // SLC RX_LINK_ADDR
                        m.bus.write32(0x6001_703c, 1 << 29).unwrap(); // RX_LINK START
                    }
                    MachineKind::C5(m) => {
                        for (o, v) in [(0, 8 | 5 << 14 | 1 << 30 | 1 << 31), (4, AT + 0x100), (8, 0)] { m.bus.write32(AT + o, v).unwrap(); }
                        for (i, b) in b"hello".iter().enumerate() { m.bus.write8(AT + 0x100 + i as u32, *b).unwrap(); }
                        m.bus.write32(0x6001_7040, AT).unwrap();
                        m.bus.write32(0x6001_703c, 1 << 29).unwrap();
                    }
                    MachineKind::C61(m) => {
                        for (o, v) in [(0, 8 | 5 << 14 | 1 << 30 | 1 << 31), (4, AT + 0x100), (8, 0)] { m.bus.write32(AT + o, v).unwrap(); }
                        for (i, b) in b"hello".iter().enumerate() { m.bus.write8(AT + 0x100 + i as u32, *b).unwrap(); }
                        m.bus.write32(0x6001_7040, AT).unwrap(); // SLC RX_LINK_ADDR
                        m.bus.write32(0x6001_703c, 1 << 29).unwrap(); // RX_LINK START
                    }
                    _ => panic!("C6/C5/C61 bridge machine"),
                }
                // SAFETY: p live; out writable for its length.
                let n = unsafe { esp32sim_bridge_slc_take(p, out.as_mut_ptr(), out.len() as u32) };
                assert_eq!(n, 9, "one framed packet");
                assert_eq!(&out[..9], &[5, 0, 0, 0, b'h', b'e', b'l', b'l', b'o']);
            }
            // SAFETY: p is live, uniquely owned, and not subsequently used.
            unsafe { crate::esp32sim_delete(p) };
        }
        // S3: no SLC slave map (esp-periph sdio block notes) — both exports refuse.
        // SAFETY: board literal readable; ptr exclusively owned until delete.
        let p = unsafe { crate::esp32sim_new_bridge(b"none".as_ptr(), 4, 4, 0) };
        assert!(!p.is_null(), "S3 bridge factory");
        // SAFETY: p live; buffers readable/writable for their stated lengths.
        unsafe {
            assert_eq!(esp32sim_bridge_slc_host_push(p, b"hi".as_ptr(), 2), 1, "S3 refused");
            assert_eq!(esp32sim_bridge_slc_take(p, out.as_mut_ptr(), out.len() as u32), 0, "S3 refused");
        }
        // SAFETY: p is live, uniquely owned, and not subsequently used.
        unsafe { crate::esp32sim_delete(p) };
    }
}
