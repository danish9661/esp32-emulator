//! Serial (SPI) NAND flash slave device: the byte-level model behind `--nand`.
//!
//! Image format mirrors upstream esp-emulator: page records interleaved
//! main+spare from page 0, the file grows to the highest written record and
//! unwritten gaps read as erased (0xFF). Chips modelled (datasheets + IDF
//! `spi_nand_flash` device tables):
//! - `gd5f1gm7` (default): JEDEC `C8 91`, 2048+128 B/page, 64 ppb, 1024 blocks;
//! - `w25n01gv`: JEDEC `EF AA 21`, 2048+64, 64 ppb, 1024 blocks;
//! - `w35n04jw`: JEDEC `EF DF 23`, 4096+128, 64 ppb, 2048 blocks (4 dies);
//! - `zb35q01c`: JEDEC `5E C1`, 2048+64, 64 ppb, 1024 blocks, block-locked at
//!   power-up (BSP clears the lock via the protection register).
//!
//! Not modelled: bad blocks, ECC errors, quad/octal modes, async cache ops.
//! Commands complete instantly (no busy timing).

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Static geometry + identification of one supported SPI NAND part.
#[derive(Clone, Copy, Debug)]
pub struct NandChip {
    pub name: &'static str,
    /// JEDEC ID bytes answered after the opcode-address prefix.
    pub jedec: &'static [u8],
    /// Dummy cycles (bytes) after the 0x9F opcode before ID bytes flow.
    pub id_dummy_bytes: usize,
    pub page_main: usize,
    pub page_spare: usize,
    pub pages_per_block: u32,
    pub blocks: u32,
    /// Power-up protection-register value (ZB35Q01C boots block-locked).
    pub lock_power_on: u8,
}

impl NandChip {
    pub fn record_len(&self) -> usize { self.page_main + self.page_spare }
    pub fn pages(&self) -> u32 { self.blocks * self.pages_per_block }
    pub fn by_name(name: &str) -> Option<&'static NandChip> {
        CHIPS.iter().find(|c| c.name == name)
    }
}

pub static CHIPS: &[NandChip] = &[
    NandChip { name: "gd5f1gm7", jedec: &[0xc8, 0x91], id_dummy_bytes: 1, page_main: 2048, page_spare: 128, pages_per_block: 64, blocks: 1024, lock_power_on: 0x00 },
    NandChip { name: "w25n01gv", jedec: &[0xef, 0xaa, 0x21], id_dummy_bytes: 1, page_main: 2048, page_spare: 64, pages_per_block: 64, blocks: 1024, lock_power_on: 0x00 },
    NandChip { name: "w35n04jw", jedec: &[0xef, 0xdf, 0x23], id_dummy_bytes: 1, page_main: 4096, page_spare: 128, pages_per_block: 64, blocks: 2048, lock_power_on: 0x00 },
    NandChip { name: "zb35q01c", jedec: &[0x5e, 0xc1], id_dummy_bytes: 1, page_main: 2048, page_spare: 64, pages_per_block: 64, blocks: 1024, lock_power_on: 0x38 },
];

/// Backing store: whole page records (main+spare) at `page * record_len`.
pub trait NandStore {
    fn record_len(&self) -> usize;
    fn read_record(&mut self, page: u32, buf: &mut [u8]) -> Result<(), String>;
    fn write_record(&mut self, page: u32, buf: &[u8]) -> Result<(), String>;
}

/// In-memory image (tests, wasm host).
pub struct MemNandStore {
    records: Vec<u8>,
    record_len: usize,
}

impl MemNandStore {
    pub fn new(record_len: usize) -> Self { Self { records: Vec::new(), record_len } }
}

impl NandStore for MemNandStore {
    fn record_len(&self) -> usize { self.record_len }
    fn read_record(&mut self, page: u32, buf: &mut [u8]) -> Result<(), String> {
        if buf.len() != self.record_len { return Err("record buffer length mismatch".into()); }
        let off = page as usize * self.record_len;
        if off + self.record_len <= self.records.len() {
            buf.copy_from_slice(&self.records[off..off + self.record_len]);
        } else {
            buf.fill(0xff);
            if off < self.records.len() {
                let n = self.records.len() - off;
                buf[..n].copy_from_slice(&self.records[off..off + n]);
            }
        }
        Ok(())
    }
    fn write_record(&mut self, page: u32, buf: &[u8]) -> Result<(), String> {
        if buf.len() != self.record_len { return Err("record buffer length mismatch".into()); }
        let off = page as usize * self.record_len;
        let end = off + self.record_len;
        if self.records.len() < end { self.records.resize(end, 0xff); }
        self.records[off..end].copy_from_slice(buf);
        Ok(())
    }
}

/// File-backed image: created blank when missing, grown to the highest record.
pub struct FileNandStore {
    file: std::fs::File,
    record_len: usize,
}

impl FileNandStore {
    pub fn open(path: &Path, record_len: usize) -> Result<Self, String> {
        #[allow(clippy::suspicious_open_options)]
        let file = OpenOptions::new().read(true).write(true).create(true).open(path)
            .map_err(|e| format!("open NAND image {}: {e}", path.display()))?;
        Ok(Self { file, record_len })
    }
}

impl NandStore for FileNandStore {
    fn record_len(&self) -> usize { self.record_len }
    fn read_record(&mut self, page: u32, buf: &mut [u8]) -> Result<(), String> {
        if buf.len() != self.record_len { return Err("record buffer length mismatch".into()); }
        buf.fill(0xff);
        let off = page as u64 * self.record_len as u64;
        self.file.seek(SeekFrom::Start(off)).map_err(|e| format!("seek {off}: {e}"))?;
        let mut got = 0usize;
        while got < buf.len() {
            match self.file.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => return Err(format!("read at {off}: {e}")),
            }
        }
        Ok(())
    }
    fn write_record(&mut self, page: u32, buf: &[u8]) -> Result<(), String> {
        if buf.len() != self.record_len { return Err("record buffer length mismatch".into()); }
        let off = page as u64 * self.record_len as u64;
        self.file.seek(SeekFrom::Start(off)).map_err(|e| format!("seek {off}: {e}"))?;
        self.file.write_all(buf).map_err(|e| format!("write at {off}: {e}"))
    }
}

/// The NAND device behind the board's SPI slave dispatch: call
/// [`SpiNand::exchange`] with the full MOSI frame (opcode first) plus the
/// number of MISO bytes the master clocks; returns exactly `rx_len` bytes.
pub struct SpiNand<S: NandStore> {
    store: S,
    chip: &'static NandChip,
    /// Protection register (0xA0): ZB35Q01C boots with block locks set.
    protect: u8,
    /// Feature register (0xB0).
    feature: u8,
    /// Write-enable latch (WREN/WRDI).
    wel: bool,
    /// Decoded cache for PAGE READ (0x13) → READ sequential (0x03/0x0B).
    cache_page: u32,
    cache_col: u32,
    /// PROGRAM LOAD (0x02) staging buffer + column.
    load_buf: Vec<u8>,
    load_col: u32,
}

impl<S: NandStore> SpiNand<S> {
    pub fn new(store: S, chip: &'static NandChip) -> Self {
        Self {
            store,
            chip,
            protect: chip.lock_power_on,
            feature: 0,
            wel: false,
            cache_page: 0,
            cache_col: 0,
            load_buf: Vec::new(),
            load_col: 0,
        }
    }

    /// Block-locked? (protection register bits 2-5 on the ZB part; other chips
    /// model the same register near-identically for the shared driver subset.)
    fn locked(&self) -> bool { self.protect & 0x3c != 0 }

    fn record(&mut self, page: u32) -> Result<Vec<u8>, String> {
        let mut buf = vec![0xffu8; self.chip.record_len()];
        self.store.read_record(page, &mut buf)?;
        Ok(buf)
    }

    /// One full-duplex SPI frame. `tx[0]` is the opcode; the response is
    /// `rx_len` bytes (0xFF where the device sends nothing).
    pub fn exchange(&mut self, tx: &[u8], rx_len: usize) -> Vec<u8> {
        let mut rx = vec![0xffu8; rx_len];
        let Some(&op) = tx.first() else { return rx };
        match op {
            0x9f => { // JEDEC ID: opcode, dummy byte(s), ID...
                let start = 1 + self.chip.id_dummy_bytes;
                for (i, b) in self.chip.jedec.iter().enumerate() {
                    if start + i < rx_len { rx[start + i] = *b; }
                }
            }
            0x05 => { // READ STATUS: bit0 BUSY=0, bit1 WEL
                if !rx.is_empty() { rx[0] = if self.wel { 0x02 } else { 0x00 }; }
            }
            0x0f => { // GET FEATURE (register in tx[1])
                if tx.len() > 1 && !rx.is_empty() {
                    rx[0] = match tx[1] {
                        0xa0 => self.protect,
                        0xb0 => self.feature,
                        _ => 0,
                    };
                }
            }
            0x1f => { // SET FEATURE (register in tx[1], value in tx[2])
                if tx.len() > 2 {
                    match tx[1] {
                        0xa0 => self.protect = tx[2],
                        0xb0 => self.feature = tx[2],
                        _ => {}
                    }
                }
            }
            0x06 => self.wel = true,  // WRITE ENABLE
            0x04 => self.wel = false, // WRITE DISABLE
            0x13 => { // PAGE READ: 24-bit row address in tx[1..4]
                if tx.len() >= 4 {
                    let row = u32::from_be_bytes([0, tx[1], tx[2], tx[3]]);
                    self.cache_page = row % self.chip.pages();
                    self.cache_col = 0;
                }
            }
            0x03 | 0x0b => { // READ: 16-bit column in tx[1..3] (+ dummy on 0x0B)
                let hdr = if op == 0x0b { 4 } else { 3 };
                if tx.len() >= 3 {
                    let col = u16::from_be_bytes([tx[1], tx[2]]) as u32;
                    self.cache_col = col;
                }
                let off = hdr + self.cache_col as usize;
                if rx_len > 0 {
                    if let Ok(rec) = self.record(self.cache_page) {
                        let avail = rec.len().saturating_sub(self.cache_col as usize);
                        let n = avail.min(rx_len);
                        rx[..n].copy_from_slice(&rec[self.cache_col as usize..self.cache_col as usize + n]);
                    }
                    let _ = off;
                }
            }
            0x02 => { // PROGRAM LOAD: 16-bit column in tx[1..3], data follows
                if tx.len() >= 3 {
                    self.load_col = u16::from_be_bytes([tx[1], tx[2]]) as u32;
                    self.load_buf = tx[3..].to_vec();
                }
            }
            0x10 => { // PROGRAM EXECUTE: 24-bit row in tx[1..4]
                if tx.len() >= 4 && self.wel && !self.locked() {
                    let row = u32::from_be_bytes([0, tx[1], tx[2], tx[3]]) % self.chip.pages();
                    if let Ok(mut rec) = self.record(row) {
                        let start = self.load_col as usize;
                        for (i, b) in self.load_buf.iter().enumerate() {
                            if start + i < rec.len() { rec[start + i] &= *b; } // NAND programs 1→0
                        }
                        let _ = self.store.write_record(row, &rec);
                    }
                }
                self.wel = false;
            }
            0xd8 => { // BLOCK ERASE: 24-bit row (block addressed) in tx[1..4]
                if tx.len() >= 4 && self.wel && !self.locked() {
                    let row = u32::from_be_bytes([0, tx[1], tx[2], tx[3]]);
                    let block = (row / self.chip.pages_per_block) % self.chip.blocks;
                    let blank = vec![0xffu8; self.chip.record_len()];
                    for p in 0..self.chip.pages_per_block {
                        let _ = self.store.write_record(block * self.chip.pages_per_block + p, &blank);
                    }
                }
                self.wel = false;
            }
            0xff => { // RESET
                self.wel = false;
                self.protect = self.chip.lock_power_on;
                self.load_buf.clear();
            }
            _ => {}
        }
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str) -> SpiNand<MemNandStore> {
        let chip = NandChip::by_name(name).unwrap();
        SpiNand::new(MemNandStore::new(chip.record_len()), chip)
    }

    #[test]
    fn jedec_ids_match_the_datasheets() {
        let mut d = dev("gd5f1gm7");
        assert_eq!(d.exchange(&[0x9f, 0x00], 4), [0xff, 0xff, 0xc8, 0x91]);
        let mut d = dev("w25n01gv");
        assert_eq!(d.exchange(&[0x9f, 0x00], 5), [0xff, 0xff, 0xef, 0xaa, 0x21]);
        let mut d = dev("zb35q01c");
        assert_eq!(d.exchange(&[0x9f, 0x00], 4), [0xff, 0xff, 0x5e, 0xc1]);
    }

    #[test]
    fn program_read_erase_round_trip() {
        let mut d = dev("gd5f1gm7");
        // erase a fresh (never-written) block reads as 0xFF
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0); // PAGE READ row 0
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 4), [0xff; 4]);
        // program LOAD at col 0, EXECUTE row 0
        d.exchange(&[0x06], 0);
        d.exchange(&[0x02, 0x00, 0x00, 0x41, 0x42, 0x43], 0);
        d.exchange(&[0x10, 0x00, 0x00, 0x00], 0);
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 3), [0x41, 0x42, 0x43]);
        // overwrite attempt without erase ANDs down (1→0 only)
        d.exchange(&[0x06], 0);
        d.exchange(&[0x02, 0x00, 0x00, 0x0f], 0);
        d.exchange(&[0x10, 0x00, 0x00, 0x00], 0);
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 1), [0x01]);
        // block erase (row field carries the block number in the high bits here: block 0)
        d.exchange(&[0x06], 0);
        d.exchange(&[0xd8, 0x00, 0x00, 0x00], 0);
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 2), [0xff, 0xff]);
    }

    #[test]
    fn zb35q01c_boots_locked_and_unlocks_via_protect_register() {
        let mut d = dev("zb35q01c");
        assert!(d.locked(), "power-up protection register locks blocks");
        d.exchange(&[0x06], 0);
        d.exchange(&[0x02, 0x00, 0x00, 0x55], 0);
        d.exchange(&[0x10, 0x00, 0x00, 0x00], 0);
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 1), [0xff], "locked: program refused");
        // clear protection (SET FEATURE 0xA0 = 0), then program lands
        assert_eq!(d.exchange(&[0x0f, 0xa0], 1), [0x38]);
        d.exchange(&[0x1f, 0xa0, 0x00], 0);
        assert!(!d.locked());
        d.exchange(&[0x06], 0);
        d.exchange(&[0x02, 0x00, 0x00, 0x55], 0);
        d.exchange(&[0x10, 0x00, 0x00, 0x00], 0);
        d.exchange(&[0x13, 0x00, 0x00, 0x00], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x00], 1), [0x55]);
    }

    #[test]
    fn file_store_round_trips_across_reopen() {
        let chip = NandChip::by_name("w25n01gv").unwrap();
        let mut p = std::env::temp_dir();
        p.push(format!("esp32sim-nand-{}-{}.img", std::process::id(), chip.record_len()));
        let mut d = SpiNand::new(FileNandStore::open(&p, chip.record_len()).unwrap(), chip);
        d.exchange(&[0x06], 0);
        d.exchange(&[0x02, 0x00, 0x05, 0xaa], 0);
        d.exchange(&[0x10, 0x00, 0x00, 0x03], 0); // row 3
        drop(d);
        let mut d = SpiNand::new(FileNandStore::open(&p, chip.record_len()).unwrap(), chip);
        d.exchange(&[0x13, 0x00, 0x00, 0x03], 0);
        assert_eq!(d.exchange(&[0x03, 0x00, 0x05], 1), [0xaa]);
        std::fs::remove_file(&p).unwrap();
    }
}
