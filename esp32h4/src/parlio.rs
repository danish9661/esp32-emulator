//! Functional H4 PARLIO TX. Register layout: ESP-IDF v5.5.4
//! components/soc/esp32h4/register/soc/parl_io_reg.h: TX_DATA_CFG +0x10
//! (:142, TX_BITLEN [27:9] in bits, TX_DATA_ORDER_INV bit 28, TX_BUS_WID_SEL
//! [31:29] 0=1/1=2/2=4/3=8 bits), TX_START_CFG +0x14 (:172, TX_START bit 31),
//! TX_GENRL_CFG +0x18 (:184, TX_EOF_GEN_SEL bit 13), FIFO_CFG +0x1c (:218,
//! TX_FIFO_SRST bit 30), ST +0x24 (:249, TX_READY bit 31), INT_ENA/RAW/ST/CLR
//! +0x28/+0x2c/+0x30/+0x34 (:261-339), VERSION +0x3fc (:484, DATE reset
//! 37786160). This map differs from the C6's (TX_CFG0 +0x08 etc.) — the C6
//! clone this file started from mapped the C6 offsets, so a H4 guest's
//! TX_DATA_CFG/TX_START writes landed on the model's ST/ENA words and no
//! transfer ever started. PCR clock: PARL_CLK_TX_CONF +0xb4 (pcr_reg.h:1313;
//! the C6's is +0xac), fields DIV_NUM [15:0], SEL [17:16], EN bit 18, RST
//! bit 19 (pcr_reg.h:1310-1339); SEL encoding follows
//! components/hal/esp32h4/include/hal/parlio_ll.h TX clock source (XTAL 0,
//! RC_FAST 1, PLL_F240M 2, EXTERNAL 3) — again unlike the C6 table.
//! SOC_PARLIO_TX_SUPPORT_EOF_FROM_DMA is 1 on the H4 (soc_caps.h:394), so
//! IDF's driver sets TX_EOF_GEN_SEL=1 and never programs TX_BITLEN: EOF
//! comes from the DMA payload, staged whole at MMIO boundaries here.
//! Unpack order: components/hal/include/hal/parlio_types.h:28-50 (LSB enum 0
//! drives ORDER_INV 0: first cycle carries the low bits); XTAL is the H4's
//! 48 MHz part (clk_tree_defs.h SOC_XTAL_FREQ_48M), RC_FAST budgeted at
//! 17.5 MHz. No wire-timing or FIFO-backpressure claim.
use esp_periph::{Device, RegRam, WriteEffect};
use std::collections::VecDeque;

// Keep transaction storage out of the hot peripheral layout until MMIO uses it.
#[derive(Default)]
pub struct Parlio {
    pub(crate) tx: Option<Box<Tx>>,
}
impl Parlio {
    pub fn new() -> Self { Self::default() }
    pub fn tx(&mut self) -> &mut Tx { self.tx.get_or_insert_with(Default::default) }
}
impl Device for Parlio {
    fn read(&mut self, off: u32) -> u32 { self.tx().read(off) }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect { self.tx().write(off, value) }
    fn irq_sources(&self) -> u64 { self.tx.as_ref().map_or(0, |tx| tx.irq_sources()) }
}

pub struct Tx {
    ram: RegRam,
    pub fifo: VecDeque<u8>,
    data_cfg: u32,
    start_cfg: u32,
    genrl: u32,
    raw: u32,
    ena: u32,
    remaining: usize,
    bitlen: u32,
    dma_eof: bool,
    samples: Vec<u16>,
    pub clock_hz: u32,
    pub done: Option<Vec<u16>>,
}

impl Default for Tx { fn default() -> Self { Self::new() } }

impl Tx {
    pub fn new() -> Self {
        Self {
            ram: RegRam::new(),
            fifo: VecDeque::new(),
            data_cfg: 3 << 29, // TX_BUS_WID_SEL resets to 3 (8 bits, parl_io_reg.h:142-170)
            start_cfg: 0,
            genrl: 0,
            raw: 0,
            ena: 0,
            remaining: 0,
            bitlen: 0,
            dma_eof: false,
            samples: Vec::new(),
            clock_hz: 40_000_000,
            done: None,
        }
    }
    pub fn width(&self) -> u8 {
        // TX_BUS_WID_SEL [31:29]: 0/1/2/3 = 1/2/4/8 bits (parl_io_reg.h:165-170); no 16-bit bus on the H4.
        match (self.data_cfg >> 29) & 7 {
            sel @ 0..=3 => 1u8 << sel,
            _ => 0,
        }
    }
    pub fn running(&self) -> bool {
        self.start_cfg & (1 << 31) != 0 && (self.dma_eof || self.remaining > 0)
    }
    pub fn set_clock(&mut self, value: u32) {
        // PCR_PARL_CLK_TX_CONF fields (pcr_reg.h:1310-1339); SEL table is the H4 parlio_ll.h one.
        self.clock_hz = if value & (1 << 18) == 0 {
            0
        } else {
            let source = match (value >> 16) & 3 {
                0 => 48_000_000,  // PARLIO_CLK_SRC_XTAL (48 MHz part)
                1 => 17_500_000,  // PARLIO_CLK_SRC_RC_FAST
                2 => 240_000_000, // PARLIO_CLK_SRC_PLL_F240M
                _ => 0,           // PARLIO_CLK_SRC_EXTERNAL: no modelled source
            };
            source / ((value & 0xffff) + 1)
        };
        if value & (1 << 19) != 0 {
            self.fifo.clear();
            self.start_cfg &= !(1 << 31);
            self.remaining = 0;
            self.samples.clear();
        }
    }
}

impl Device for Tx {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x10 => self.data_cfg,
            0x14 => self.start_cfg,
            0x18 => self.genrl,
            0x24 => {
                if !self.fifo.is_empty() {
                    1 << 31
                } else {
                    0
                }
            }
            0x28 => self.ena,
            0x2c => self.raw,
            0x30 => self.raw & self.ena,
            0x3fc => 0x240_9230, // PARL_IO_DATE reset 37786160 (parl_io_reg.h:485)
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        match off {
            0x10 => self.data_cfg = value,
            0x14 => {
                // TX_START rising edge triggers the transfer (parlio_ll_tx_start);
                // clearing it resets the register state only, it does not stop a
                // running transfer — remaining/dma_eof keep the latched shape.
                let start = value & (1 << 31) != 0 && self.start_cfg & (1 << 31) == 0;
                self.start_cfg = value & (1 << 31);
                if start {
                    self.bitlen = (self.data_cfg >> 9) & 0x7_ffff;
                    self.dma_eof = self.genrl & (1 << 13) != 0;
                    self.remaining = (self.bitlen / 8) as usize;
                    self.samples.clear();
                }
            }
            0x18 => self.genrl = value,
            0x1c => {
                self.ram.write(off, value);
                if value & (1 << 30) != 0 {
                    self.fifo.clear();
                    self.samples.clear();
                }
            }
            0x28 => self.ena = value & 7,
            0x34 => self.raw &= !value,
            _ => self.ram.write(off, value),
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        u64::from(self.raw & self.ena != 0)
    }
 }

impl Tx {
    fn unpack_byte(&mut self, byte: u8, width: u8) {
        let count = 8 / usize::from(width);
        let mask = u16::MAX >> (16 - width);
        for i in 0..count {
            // ORDER_INV 0 (PARLIO_BIT_PACK_ORDER_LSB): first cycle carries the low bits.
            let shift = if self.data_cfg & (1 << 28) == 0 {
                i
            } else {
                count - i - 1
            } * usize::from(width);
            self.samples.push((u16::from(byte) >> shift) & mask);
        }
    }
    fn finish(&mut self) {
        self.raw |= 4; // TX_EOF_INT_RAW bit 2
        self.start_cfg &= !(1 << 31);
        self.done = Some(std::mem::take(&mut self.samples));
    }
    /// Functional TX completion after the complete DMA payload is staged.
    /// FIFO backpressure and wire timing are not modeled. In DMA-EOF mode
    /// (TX_EOF_GEN_SEL=1, the IDF driver's H4 path) the staged payload's end
    /// is the EOF; in data-length mode TX_BITLEN bytes are sent.
    pub fn complete(&mut self) {
        let width = self.width();
        if !self.running() || width == 0 || self.clock_hz == 0 {
            return;
        }
        if self.dma_eof {
            if self.fifo.is_empty() { return; }
            let n = self.fifo.len();
            for _ in 0..n {
                let byte = self.fifo.pop_front().unwrap();
                self.unpack_byte(byte, width);
            }
            self.finish();
            return;
        }
        if self.bitlen & 7 != 0 || self.remaining == 0 || self.fifo.len() < self.remaining { return; }
        while self.remaining > 0 {
            let byte = self.fifo.pop_front().unwrap();
            self.unpack_byte(byte, width);
            self.remaining -= 1;
            if self.remaining == 0 {
                self.finish();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Guest-shaped TX_DATA_CFG write: bitlen in bits [27:9], order inv bit 28, width sel [31:29].
    fn data_cfg(bitlen: u32, order_inv: bool, wid_sel: u32) -> u32 {
        (bitlen << 9) | (u32::from(order_inv) << 28) | (wid_sel << 29)
    }
    #[test]
    fn fifo_readiness_lane_samples_and_eof_interrupt() {
        let mut p = Tx::new();
        p.set_clock((1 << 18) | (2 << 16) | 59); // PLL_F240M (sel 2) / 60
        assert_eq!(p.read(0x24), 0);
        p.fifo.extend([0b11_10_01_00, 0b00_01_10_11]);
        assert_eq!(p.read(0x24), 1 << 31);
        p.write(0x28, 4);
        p.write(0x10, data_cfg(16, true, 1));
        p.write(0x14, 1 << 31);
        p.complete();
        let frame = p.done.take().unwrap();
        assert_eq!(frame, vec![3, 2, 1, 0, 0, 1, 2, 3]);
        assert_eq!(p.width(), 2);
        assert_eq!(p.clock_hz, 4_000_000);
        assert_eq!(p.irq_sources(), 1);
        p.write(0x34, 4);
        assert_eq!(p.irq_sources(), 0);
        p.write(0x10, data_cfg(8, false, 1));
        p.write(0x14, 1 << 31);
        p.fifo.push_back(0b11_10_01_00);
        p.complete();
        assert_eq!(p.done.take().unwrap(), vec![0, 1, 2, 3]);
    }
    #[test]
    fn absent_clock_and_fifo_do_not_complete_transfer() {
        let mut p = Tx::new();
        p.write(0x10, data_cfg(8, false, 0));
        p.write(0x14, 1 << 31);
        p.complete();
        assert!(p.done.is_none());
        assert!(p.running());
        p.set_clock(0);
        p.fifo.push_back(5);
        p.complete();
        assert!(p.done.is_none());
        assert_eq!(p.read(0x24), 1 << 31);
        p.set_clock(1 << 18);
        p.complete();
        assert_eq!(p.done.take().unwrap(), vec![1, 0, 1, 0, 0, 0, 0, 0]); // width 1: bits of 5, LSB first
    }
    #[test]
    fn dma_eof_mode_sends_staged_payload_without_bitlen() {
        // IDF on the H4 (SOC_PARLIO_TX_SUPPORT_EOF_FROM_DMA): TX_EOF_GEN_SEL=1,
        // TX_BITLEN never programmed — EOF follows the staged DMA payload.
        let mut p = Tx::new();
        p.set_clock((1 << 18) | (2 << 16) | 59);
        p.write(0x28, 4);
        p.write(0x18, 1 << 13);
        p.write(0x10, data_cfg(0, false, 3)); // 8-bit bus, bitlen untouched
        p.fifo.extend([0x81, 0x02, 0xff]);
        p.write(0x14, 1 << 31);
        p.complete();
        assert_eq!(p.done.take().unwrap(), vec![0x81, 0x02, 0xff]);
        assert!(!p.running());
        assert_eq!(p.read(0x30) & 4, 4, "TX_EOF in INT_ST");
        // No staged payload: no EOF, transfer stays armed.
        p.write(0x14, 1 << 31);
        p.complete();
        assert!(p.done.is_none());
        assert!(p.running());
    }
    #[test]
    fn widths_reset_and_invalid_formats() {
        for (sel, expected) in [(0, vec![1, 1, 1, 0, 0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 0]),
            (1, vec![3, 1, 0, 2, 2, 0, 1, 0]), (2, vec![7, 8, 2, 1]), (3, vec![0x87, 0x12])] {
            let mut p = Tx::new();
            p.fifo.extend([0x87, 0x12]);
            p.write(0x10, data_cfg(16, false, sel));
            p.write(0x14, 1 << 31);
            p.complete();
            assert_eq!(p.done.take().unwrap(), expected, "width sel {sel}");
            assert!(!p.running());
        }
        let mut p = Tx::new();
        p.fifo.push_back(1);
        p.write(0x10, data_cfg(12, false, 0));
        p.write(0x14, 1 << 31);
        p.complete();
        assert!(p.done.is_none(), "bit length must be a multiple of 8");
        p.write(0x14, 0);
        p.write(0x10, data_cfg(8, false, 4));
        p.write(0x14, 1 << 31);
        p.complete();
        assert!(p.done.is_none(), "reserved width sel must not shift or consume input");
        assert_eq!(p.fifo.len(), 1);
        p.write(0x1c, 1 << 30);
        assert!(p.fifo.is_empty());
        p.fifo.push_back(1);
        p.set_clock((1 << 18) | (1 << 19));
        assert!(p.fifo.is_empty());
        assert!(!p.running());
        for (source, hz) in [(0, 48_000_000), (1, 17_500_000), (2, 240_000_000), (3, 0)] {
            p.set_clock((1 << 18) | (source << 16) | 4);
            assert_eq!(p.clock_hz, hz / 5, "clock sel {source}");
        }
    }
}
