//! PARLIO TX on the S31 (the RX unit is storage only here). Register layout: ESP-IDF
//! v6.1 (fff9895c82d744c7237be8847347bdd1b07c6643)
//! `soc/esp32s31/register/soc/parl_io_reg.h` — note this is *not* the C6 map the shared
//! shape came from: TX_DATA_CFG is at 0x10 (TX_BITLEN [27:9], TX_DATA_ORDER_INV bit 28,
//! TX_BUS_WID_SEL [31:29], header :142-173), TX_START_CFG at 0x14 (TX_START bit 31,
//! :173-185), TX_GENRL_CFG at 0x18 (TX_EOF_GEN_SEL bit 13, :185-219), FIFO_CFG at 0x1c
//! (TX_FIFO_SRST bit 30, :219-238), ST at 0x24 (TX_READY bit 31, :250-262), INT_ENA/
//! INT_RAW/INT_ST/INT_CLR at 0x28/0x2c/0x30/0x34 (TX_FIFO_REMPTY bit 0, RX_FIFO_WOVF
//! bit 1, TX_EOF bit 2, :262-366), TX_ST0 at 0x40 (:397-416), TX_CLK_CFG at 0x48,
//! CLK_REG at 0x120, VERSION at 0x3fc (PARL_IO_DATE default 37786160, :473-496). Base
//! DR_REG_PARL_IO_BASE 0x2038_e000 (reg_base.h); caps SOC_PARLIO_TX_UNIT_MAX_DATA_WIDTH
//! 16 (soc_caps.h:379). The TX clock lives in HP_SYS_CLKRST PARLIO_TX_CTRL0 (BASE+0xa0,
//! hp_sys_clkrst_reg.h:1756ff): RST_EN bit 0, CLK_SRC_SEL [3:2] (0 XTAL, 1 RC_FAST,
//! 2 PLL_F160M, 3 external — clk_tree_defs.h:554-565, parlio_ll.h TX source switch),
//! CLK_EN bit 4, and the fractional divider DIV_NUM [12:5] / NUMERATOR [20:13] /
//! DENOMINATOR [28:21] (parlio_ll.h: integer stored minus one).
//!
//! Behaviour follows the C6 PARLIO TX model (`esp32c6/src/parlio.rs`): transactions
//! complete at MMIO boundaries (a TX_START write with the FIFO already staged unpacks
//! the samples and latches TX_EOF) — there is no wire timing or FIFO backpressure
//! claim. DMA staging is wired in the bus (`stage_parlio_dma`): the AXI-GDMA OUT
//! channel bound to PARLIO (SOC_GDMA_TRIG_PERIPH_PARLIO0 = 3, AXI bus, IDF v6.1
//! esp_hal_dma esp32s31 gdma_channel.h:30,62; the driver allocates
//! `gdma_new_axi_channel`, parlio_priv.h:94, and connects trigger PARLIO 0,
//! parlio_tx.c:145-146) gathers its descriptor chain into the FIFO at the
//! `gdma_start` write, capped at 65535 staged bytes like the C6 bus.
//! TX_EOF_GEN_SEL=1 (DMA-eof; S31 sets PARLIO_LL_SUPPORT_TX_EOF_FROM_DMA,
//! parlio_ll_s31.h:30, so the driver uses DMA-EOF for non-loop frames,
// parlio_tx.c:524) completes over the staged FIFO instead of TX_BITLEN; =0 is
//! bit-length EOF. Config/status accesses are served with the TX core clock
//! gated: the driver gates it around `gdma_start` (parlio_tx.c:501-557, FIFO
//! reset :504 and the TX_READY spin :539 happen clock-off, TX_START :541 before
//! the clock is re-enabled :543), so reads/writes are not gated on CLK_EN —
//! `clock_hz` (0 while gated) is what blocks completion. IRQ source
//! ETS_HP_PARLIO_TX_INTR_SOURCE = 118 (interrupts.h); the RX overflow source
//! 117 stays unmodelled with the RX unit.
use esp_periph::{Device, RegRam, WriteEffect};
use std::collections::VecDeque;

/// One PARLIO TX unit behind its HP_SYS_CLKRST clock word (see module docs).
pub struct Parlio {
    tx: Tx,
    clock: u32,
}

impl Default for Parlio {
    fn default() -> Self {
        Self::new()
    }
}

impl Parlio {
    pub fn new() -> Self {
        Self { tx: Tx::new(), clock: 0 }
    }

    pub fn tx(&mut self) -> &mut Tx {
        &mut self.tx
    }

    pub fn clock_on(&self) -> bool {
        self.clock & (1 << 4) != 0
    }

    pub fn clock_read(&self) -> u32 {
        self.clock
    }

    /// HP_SYS_CLKRST PARLIO_TX_CTRL0 write: RST_EN (bit 0) resets the TX core
    /// (FIFO/samples/start dropped, configuration and interrupt enable kept,
    /// as the C6 model's clock reset); the fractional divider and source
    /// selection recompute `tx.clock_hz` (external source and a dead RC_FAST
    /// both read as 0 Hz, which blocks completion).
    pub fn set_clock_word(&mut self, value: u32, rc_fast_hz: u32) {
        if value & 1 != 0 {
            self.tx.reset_core();
        }
        let source = match (value >> 2) & 3 {
            0 => 40_000_000,
            1 => rc_fast_hz,
            2 => 160_000_000,
            _ => 0,
        };
        let (div, num, den) = ((value >> 5) & 0xff, (value >> 13) & 0xff, (value >> 21) & 0xff);
        self.tx.clock_hz = if value & (1 << 4) == 0 || source == 0 {
            0
        } else if den == 0 {
            source / (div + 1)
        } else {
            (u64::from(source) * u64::from(den) / (u64::from(div + 1) * u64::from(den) + u64::from(num))) as u32
        };
        self.clock = value;
    }

    pub fn irq(&self) -> bool {
        self.clock_on() && Device::irq_sources(&self.tx) != 0
    }
}

impl Device for Parlio {
    // Served with the TX clock gated (see module docs): the IDF driver polls
    // ST.TX_READY and pulses FIFO reset while CLK_EN is clear.
    fn read(&mut self, off: u32) -> u32 {
        self.tx.read(off)
    }

    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        self.tx.write(off, value)
    }

    fn irq_sources(&self) -> u64 {
        if self.clock_on() {
            Device::irq_sources(&self.tx)
        } else {
            0
        }
    }
}

pub struct Tx {
    ram: RegRam,
    pub fifo: VecDeque<u8>,
    data_cfg: u32,
    start_cfg: u32,
    genrl_cfg: u32,
    ena: u32,
    raw: u32,
    remaining_bits: u32,
    samples: Vec<u16>,
    pub clock_hz: u32,
    pub done: Option<Vec<u16>>,
}

impl Default for Tx {
    fn default() -> Self {
        Self::new()
    }
}

impl Tx {
    pub fn new() -> Self {
        Self {
            ram: RegRam::new(),
            fifo: VecDeque::new(),
            data_cfg: 3 << 29, // TX_BUS_WID_SEL power-on default 3 (8-bit bus)
            start_cfg: 0,
            genrl_cfg: 0,
            ena: 0,
            raw: 0,
            remaining_bits: 0,
            samples: Vec::new(),
            clock_hz: 0,
            done: None,
        }
    }

    /// TX_BUS_WID_SEL (TX_DATA_CFG [31:29]): 0..4 select 1/2/4/8/16-bit buses.
    pub fn width(&self) -> u8 {
        match self.data_cfg >> 29 {
            0 => 1,
            1 => 2,
            2 => 4,
            3 => 8,
            4 => 16,
            _ => 0,
        }
    }

    pub fn running(&self) -> bool {
        self.start_cfg & (1 << 31) != 0 && self.remaining_bits > 0
    }

    /// TX_GENRL_CFG.TX_EOF_GEN_SEL (bit 13): EOF comes from the DMA chain end
    /// over the staged FIFO, not from TX_BITLEN.
    pub fn dma_eof(&self) -> bool {
        self.genrl_cfg & (1 << 13) != 0
    }

    /// Core-clock reset (PARLIO_TX_CTRL0 RST_EN): staged bytes, produced
    /// samples and the start latch drop; data/general configuration and the
    /// interrupt enable/raw state survive, as the C6 model's clock reset.
    pub fn reset_core(&mut self) {
        self.fifo.clear();
        self.samples.clear();
        self.remaining_bits = 0;
        self.start_cfg &= !(1 << 31);
    }

    fn bitlen(&self) -> u32 {
        (self.data_cfg >> 9) & 0x7_ffff
    }
}

const INT_TX_EOF: u32 = 1 << 2;
const INT_MASK: u32 = 0x7;

impl Device for Tx {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x10 => self.data_cfg,
            0x14 => self.start_cfg,
            0x18 => self.genrl_cfg,
            0x24 => {
                if self.fifo.is_empty() {
                    0
                } else {
                    1 << 31 // ST.TX_READY
                }
            }
            0x28 => self.ena,
            0x2c => self.raw,
            0x30 => self.raw & self.ena,
            0x40 => {
                // TX_ST0: TX_FIFO_RD_BIT_CNT [31:13] of bits consumed, TX_CNT [12:6]
                // reading the samples produced so far.
                let consumed = self.bitlen().saturating_sub(self.remaining_bits);
                (consumed << 13) | ((self.samples.len() as u32 & 0x7f) << 6)
            }
            0x3fc => 37_786_160,
            _ => self.ram.read(off),
        }
    }

    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        match off {
            0x10 => self.data_cfg = value,
            0x14 => {
                let start = value & (1 << 31) != 0 && self.start_cfg & (1 << 31) == 0;
                self.start_cfg = value;
                if start {
                    self.remaining_bits = self.bitlen();
                    self.samples.clear();
                    self.complete();
                }
            }
            0x18 => self.genrl_cfg = value,
            0x1c => {
                if value & (1 << 30) != 0 {
                    self.fifo.clear();
                    self.samples.clear();
                }
            }
            0x28 => self.ena = value & INT_MASK,
            0x2c | 0x34 => self.raw &= !(value & INT_MASK),
            _ => {
                self.ram.write(off, value);
            }
        }
        WriteEffect::NONE
    }

    fn irq_sources(&self) -> u64 {
        u64::from(self.raw & self.ena & INT_TX_EOF != 0)
    }
}

impl Tx {
    /// Functional TX completion once the staged payload covers TX_BITLEN
    /// (bit-length EOF), or the whole staged FIFO in DMA-EOF mode
    /// (TX_EOF_GEN_SEL=1: the DMA chain end is the frame). FIFO backpressure
    /// and wire timing are not modeled (see module docs).
    pub fn complete(&mut self) {
        let width = self.width();
        if width == 0 || self.clock_hz == 0 || self.start_cfg & (1 << 31) == 0 {
            return;
        }
        if self.dma_eof() {
            if self.fifo.is_empty() {
                return;
            }
            self.remaining_bits = (self.fifo.len() as u32).saturating_mul(8);
        } else if !self.running() {
            return;
        }
        let invert = self.data_cfg & (1 << 28) != 0;
        let bytes_per_unit = if width == 16 { 2 } else { 1 } as usize;
        let need = self.remaining_bits.div_ceil(8) as usize;
        if need == 0 || !need.is_multiple_of(bytes_per_unit) || self.fifo.len() < need {
            return;
        }
        while self.remaining_bits > 0 {
            let take = bytes_per_unit.min(self.remaining_bits.div_ceil(8) as usize);
            if take < bytes_per_unit {
                return;
            }
            let mut value = 0u32;
            for i in 0..bytes_per_unit {
                let mut b = self.fifo.pop_front().unwrap();
                if invert {
                    b = b.reverse_bits();
                }
                value |= u32::from(b) << (8 * i);
            }
            let count = 8 * bytes_per_unit / usize::from(width);
            let mask = (1u32 << width) - 1;
            for i in 0..count {
                self.samples.push(((value >> (i * usize::from(width))) & mask) as u16);
            }
            self.remaining_bits = self.remaining_bits.saturating_sub((8 * bytes_per_unit) as u32);
        }
        self.raw |= INT_TX_EOF;
        self.start_cfg &= !(1 << 31);
        self.done = Some(std::mem::take(&mut self.samples));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clocked_tx() -> Tx {
        let mut p = Tx::new();
        p.clock_hz = 16_000_000;
        p
    }

    #[test]
    fn fifo_readiness_lane_samples_and_eof_interrupt() {
        let mut p = clocked_tx();
        // TX_DATA_CFG: BITLEN 16 bits, BUS_WID_SEL 1 (2-bit lanes).
        p.write(0x10, (16 << 9) | (1 << 29));
        assert_eq!(p.read(0x24), 0, "ST.TX_READY clear with an empty FIFO");
        p.fifo.extend([0b11_10_01_00, 0b00_01_10_11]);
        assert_eq!(p.read(0x24), 1 << 31);
        p.write(0x28, INT_TX_EOF);
        p.write(0x14, 1 << 31);
        let frame = p.done.take().unwrap();
        assert_eq!(frame, vec![0, 1, 2, 3, 3, 2, 1, 0], "2-bit lanes, LSB lane first");
        assert_eq!(p.width(), 2);
        assert_eq!(p.irq_sources(), 1, "TX_EOF enabled and latched");
        p.write(0x34, INT_TX_EOF);
        assert_eq!(p.irq_sources(), 0);
    }

    #[test]
    fn widths_order_invert_and_bitlen() {
        // 8-bit bus: samples are the bytes themselves.
        let mut p = clocked_tx();
        p.write(0x10, (16 << 9) | (3 << 29));
        p.fifo.extend([0x12, 0x87]);
        p.write(0x14, 1 << 31);
        assert_eq!(p.done.take().unwrap(), vec![0x12, 0x87]);
        // 1-bit bus: eight samples per byte, LSB first.
        let mut p = clocked_tx();
        p.write(0x10, 8 << 9); // BUS_WID_SEL 0 = 1-bit lanes
        p.fifo.push_back(0b1011_0001);
        p.write(0x14, 1 << 31);
        assert_eq!(p.done.take().unwrap(), vec![1, 0, 0, 0, 1, 1, 0, 1]);
        // DATA_ORDER_INV reverses each byte before unpacking.
        let mut p = clocked_tx();
        p.write(0x10, (8 << 9) | (1 << 28));
        p.fifo.push_back(0b1000_1101);
        p.write(0x14, 1 << 31);
        assert_eq!(p.done.take().unwrap(), vec![1, 0, 0, 0, 1, 1, 0, 1], "reversed 0x8d = 0xb1, LSB lane first");
        // 16-bit bus needs whole 16-bit units.
        let mut p = clocked_tx();
        p.write(0x10, (16 << 9) | (4 << 29));
        p.fifo.extend([0x87, 0x12]);
        p.write(0x14, 1 << 31);
        assert_eq!(p.done.take().unwrap(), vec![0x1287]);
        // Reserved width select never completes.
        let mut p = clocked_tx();
        p.write(0x10, (8 << 9) | (5 << 29));
        p.fifo.push_back(1);
        p.write(0x14, 1 << 31);
        assert!(p.done.is_none());
    }

    #[test]
    fn absent_clock_and_short_fifo_do_not_complete() {
        let mut p = Tx::new(); // clock_hz 0
        p.write(0x10, (8 << 9) | (3 << 29));
        p.fifo.push_back(5);
        p.write(0x14, 1 << 31);
        assert!(p.done.is_none());
        assert!(p.running());
        p.clock_hz = 1_000_000;
        p.complete();
        assert_eq!(p.done.take().unwrap(), vec![5]);
        // A FIFO shorter than BITLEN never finishes.
        let mut p = clocked_tx();
        p.write(0x10, (32 << 9) | (3 << 29));
        p.fifo.push_back(9);
        p.write(0x14, 1 << 31);
        assert!(p.done.is_none());
        assert!(p.running());
    }

    #[test]
    fn fifo_srst_clears_staged_bytes() {
        let mut p = clocked_tx();
        p.fifo.extend([1, 2, 3]);
        p.write(0x1c, 1 << 30);
        assert!(p.fifo.is_empty());
        assert_eq!(p.read(0x24), 0);
    }

    #[test]
    fn pcr_clock_word_sources_divider_and_reset() {
        let mut p = Parlio::new();
        assert!(!p.clock_on());
        // XTAL 40 MHz, CLK_EN, integer divider DIV_NUM 9 -> 4 MHz.
        p.set_clock_word((1 << 4) | (9 << 5), 17_500_000);
        assert_eq!(p.tx.clock_hz, 4_000_000);
        // PLL_F160M, fractional num 1 den 2 with DIV_NUM 0: 160M * 2 / 3.
        p.set_clock_word((1 << 4) | (2 << 2) | (1 << 13) | (2 << 21), 0);
        assert_eq!(p.tx.clock_hz, 160_000_000 * 2 / 3);
        // RC_FAST follows the supplied rate; external source reads 0 Hz.
        p.set_clock_word((1 << 4) | (1 << 2), 17_500_000);
        assert_eq!(p.tx.clock_hz, 17_500_000);
        p.set_clock_word((1 << 4) | (3 << 2), 17_500_000);
        assert_eq!(p.tx.clock_hz, 0);
        // CLK_EN clear: gated and no clock.
        p.set_clock_word(0, 17_500_000);
        assert!(!p.clock_on() && p.tx.clock_hz == 0);
        // RST_EN resets the TX unit but keeps the written clock word latched.
        p.set_clock_word((1 << 4) | (7 << 29), 17_500_000);
        p.tx.fifo.push_back(1);
        p.set_clock_word((1 << 4) | 1, 17_500_000);
        assert!(p.tx.fifo.is_empty());
        assert_eq!(p.clock_read(), (1 << 4) | 1);
    }
}
