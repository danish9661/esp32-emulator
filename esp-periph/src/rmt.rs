use std::collections::VecDeque;
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;
use emu_core::ClockDomain;

/// The WS2812 bit of one RMT symbol's durations and levels: 1 when its high time exceeds its
/// low time. A macro so the RMT engine's per-symbol loop keeps exactly this inline code.
#[macro_export]
macro_rules! ws2812_bit {
    ($d0:ident, $l0:ident, $d1:ident, $l1:ident) => {{
        let high = if $l0 { $d0 } else { 0 } + if $l1 { $d1 } else { 0 };
        let low = if !$l0 { $d0 } else { 0 } + if !$l1 { $d1 } else { 0 };
        high > low
    }};
}

/// Decode the WS2812 bit carried by one RMT symbol.
pub fn symbol_bit(sym: u32) -> bool {
    let (d0, l0, d1, l1) = ((sym & 0x7fff) as i64, sym & 0x8000 != 0, ((sym >> 16) & 0x7fff) as i64, sym & 0x8000_0000 != 0);
    ws2812_bit!(d0, l0, d1, l1)
}

// ------------------------------------------------------------------ RMT (TX channels 0-3, RX channels 4-7 on the S3 map) — enough for WS2812 via the legacy driver
pub const RMT_MEM_WORDS: usize = 48;
/// First word of the RX half of the shared RAM window: TX channels own words 0..192,
/// RX channels 4-7 own 192..384 (S3 rmt_reg.h:285 SOC_RMT_MEM_WORDS_PER_CHANNEL=48).
pub const RX_MEM_BASE: usize = RMT_MEM_WORDS * 4;
/// The last word of the RMT RAM window at 0x800: eight channels' blocks of 48 words, 384 words on
/// the S3 (`SOC_RMT_CHANNELS_PER_GROUP` 8 and `SOC_RMT_MEM_WORDS_PER_CHANNEL` 48 in
/// components/soc/esp32s3/include/soc/soc_caps.h, `RMTMEM` 0x6001_6800 in
/// components/soc/esp32s3/ld/esp32s3.peripherals.ld, IDF v5.5.4; `rmt.ram_start` in
/// esp-metadata), which a channel given several blocks reads past the first 256.
const MEM_LAST: u32 = 0x800 + (RMT_MEM_WORDS as u32 * 8 - 1) * 4;
/// Longest transmission handed to the board: 4096 WS2812 pixels, the S3's RMT DMA limit
/// (`esp32s3/src/bus/dma.rs`). A wrap-mode or DMA stream with no end marker never completes, so
/// capture stops one bit past the limit to keep host memory bounded. A longer transmission still
/// completes and raises its interrupt, but does not reach the board: a truncated frame would
/// light the wrong LEDs.
pub const MAX_FRAME_BITS: usize = 24 * 4096;
#[derive(Clone, Default)]
pub struct RmtTxCh {
    pub conf0: u32, pub tx_lim: u32, pub carrier: u32,
    pub running: bool, pub rd: usize, pub since_thr: u32, pub wr: usize,
    pub mem_empty: bool,
    /// An end marker has been decoded; any preceding pulse must finish first.
    end_pending: bool,
    /// The end marker is a whole word whose first duration is 0, not the second half of a pulse.
    end_word: bool,
    loop_count: u32,
    pub acc_cycles: i64,
    pub bits: Vec<bool>,
}
/// One S3 RX channel (hardware 4-7, index 0-3 here). Registers are stored in S3 layout:
/// CONF0 div_cnt [7:0], idle_thres [22:8], mem_size [27:24] (esp32s3/register/soc/rmt_reg.h:593-615);
/// CONF1 rx_en bit0, mem_wr_rst bit1, apb_mem_rst bit2, mem_owner bit3, rx_filter_en bit4,
/// rx_filter_thres [12:5] (glitch pulses narrower than thres are absorbed into
/// the surrounding half), mem_rx_wrap_en bit13 (rmt_reg.h:639-708).
/// `cur` is the level of the half being timed; the baseline level sampled at enable is
/// discarded at the first edge, so the idle line before a frame is not recorded.
#[derive(Clone, Default)]
pub struct RmtRxCh {
    pub conf0: u32, pub conf1: u32, pub rx_lim: u32, pub carrier_rm: u32,
    pub running: bool, pub wr: usize, pub apb_rd: usize,
    acc: u64, idle: u64, dur: u64, cur: Option<bool>, seen: bool, phase: u8, since_lim: u32, full: bool, cand: u64,
}
/// Pack one elapsed half into its symbol word: duration [14:0], level bit15, then
/// duration [30:16], level bit31. Durations saturate at 15 bits.
fn rx_pack(mem: &mut [u32], base: usize, wr: usize, phase: u8, dur: u64, level: bool) {
    let Some(slot) = mem.get_mut(base + wr) else { return };
    let d = dur.min(0x7fff) as u32;
    if phase == 0 { *slot = d | ((level as u32) << 15); } else { *slot |= (d << 16) | ((level as u32) << 31); }
}
pub struct Rmt {
    pub ch: [RmtTxCh; 4],
    /// RX channels 4-7 (index 0-3); their symbols are packed into `mem[RX_MEM_BASE..]`.
    pub rx: [RmtRxCh; 4],
    /// Latest pin level per RX channel fed by the SoC level seam; `None` = unrouted,
    /// no sampling progress (an unmounted bus simply never feeds these).
    rx_levels: [Option<bool>; 4],
    pub mem: [u32; RMT_MEM_WORDS * 8],
    pub int_raw: u32, pub int_ena: u32, pub sys_conf: u32,
    ram: RegRam,
    /// completed transmissions: (channel, bits)
    pub done: Vec<(usize, Vec<bool>)>,
    pub tx_count: u64,
    pub rx_count: u64,
    /// S3 TX3 DMA symbols staged at MMIO boundaries; allocated on first use. It takes the
    /// slot of the former `i64` clock ratio (now a `u8` after `running`), so `Rmt` keeps its layout.
    dma_fifo: Option<Box<DmaQueue>>,
    running: u8,
    cpu_per_apb: u8,
}
impl Rmt {
    pub fn new(cpu_hz: u64) -> Self { Self::new_with_clock(cpu_hz, crate::APB_HZ) }
    /// As `new`, with the chip's APB clock instead of the shared 80 MHz default
    /// (the ESP32-H2's APB is 32 MHz: soc/esp32h2/include/soc/soc.h:140).
    pub fn new_with_clock(cpu_hz: u64, apb_hz: u64) -> Self { Rmt { running: 0, dma_fifo: None, cpu_per_apb: u8::try_from(cpu_hz / apb_hz).expect("CPU clock ratio fits u8"), ch: Default::default(), rx: Default::default(), rx_levels: [None; 4], mem: [0; RMT_MEM_WORDS * 8], int_raw: 0, int_ena: 0, sys_conf: 0, ram: RegRam::new(), done: Vec::new(), tx_count: 0, rx_count: 0 } }
    pub fn is_running(&self) -> bool { self.running != 0 }
    fn mem_words(c: &RmtTxCh) -> usize { (((c.conf0 >> 16) & 0xf).max(1) as usize) * RMT_MEM_WORDS }
    fn raddr(n: usize, c: &RmtTxCh) -> u32 { ((n * RMT_MEM_WORDS + c.rd % Self::mem_words(c)) & 0x3ff) as u32 }
    /// Any RX channel enabled (its bit shares the TX `running` mask at bit 4+n).
    pub fn rx_active(&self) -> bool { self.running & 0xf0 != 0 }
    /// Feed the current routed-pin level per RX channel (index 0 = hardware channel 4).
    /// SoC buses call this before `tick`; model tests may use `tick_with_rx_levels`.
    pub fn set_rx_levels(&mut self, levels: [Option<bool>; 4]) { self.rx_levels = levels; }
    pub fn irq(&self) -> bool { self.int_raw & self.int_ena != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            // TX_START / MEM_RD_RST / APB_MEM_RST / TX_STOP / AFIFO_RST / CONF_UPDATE are self-clearing command bits: they read as 0
            0x20..=0x2c => { let c = &self.ch[((off - 0x20) / 4) as usize]; c.conf0 & !(1 << 0) & !(1 << 1) & !(1 << 2) & !(1 << 7) & !(1 << 23) & !(1 << 24) }
            // MEM_RADDR_EX in bits [9:0] on the S3 (`mem_raddr_ex_chn`,
            // components/soc/esp32s3/register/soc/rmt_struct.h:338-342, IDF v5.5.4) and in
            // [8:0] on the C3, C6 and C5 (esp32c3/register/soc/rmt_struct.h:69,
            // esp32c6/register/soc/rmt_struct.h:297-301, esp32c5/register/soc/rmt_struct.h:327-330):
            // the RAM word the transmitter reads, counted from the start of the RMT RAM. esp-hal
            // 1.3 checks after TX_END that it is one word past the end marker, and reports an
            // underrun otherwise.
            0x50..=0x5c => { let n = ((off - 0x50) / 4) as usize; let c = &self.ch[n]; ((c.wr as u32 + (n as u32) * 48) << 11) | ((c.mem_empty as u32) << 25) | if c.running { 2 << 22 } else { 0 } | Self::raddr(n, c) }
            // RX DATA (S3 CH4DATA 0x10, rmt_reg.h:62-72) is read-only; guests normally read the
            // RAM window. This peeks the APB cursor word (the inherent read takes &self).
            0x10..=0x1c => { let n = ((off - 0x10) / 4) as usize; let c = &self.rx[n]; self.mem.get(RX_MEM_BASE + n * RMT_MEM_WORDS + c.apb_rd).copied().unwrap_or(0) }
            // RX CONF0/CONF1 pairs at 0x30/0x34 .. 0x48/0x4c (rmt_reg.h:593,639); CONF1 strobes read 0.
            0x30..=0x4c => { let n = ((off - 0x30) / 8) as usize; if (off - 0x30).is_multiple_of(8) { self.rx[n].conf0 } else { self.rx[n].conf1 & !((1 << 1) | (1 << 2) | (1 << 14) | (1 << 15)) } }
            // RX STATUS (rmt_reg.h:1245-1289): mem_waddr_ex [9:0] (global), apb_mem_raddr [20:11],
            // state [24:22] (3 = receive, cf. classic rmt_reg.h:1029-1031), owner_err bit25, mem_full bit26.
            0x60..=0x6c => { let n = ((off - 0x60) / 4) as usize; let c = &self.rx[n]; let base = (RX_MEM_BASE + n * RMT_MEM_WORDS) as u32; let alloc = ((((c.conf0 >> 24) & 0xf).max(1) as usize) * RMT_MEM_WORDS).min(self.mem.len() - RX_MEM_BASE - n * RMT_MEM_WORDS); (base + c.wr.min(alloc) as u32) | ((base + c.apb_rd.min(alloc) as u32) << 11) | if c.running { 3 << 22 } else { 0 } | if c.running && c.conf1 & (1 << 3) == 0 { 1 << 25 } else { 0 } | ((c.full as u32) << 26) }
            0x70 => self.int_raw, 0x74 => self.int_raw & self.int_ena, 0x78 => self.int_ena,
            0x80..=0x8c => self.ch[((off - 0x80) / 4) as usize].carrier,
            0x90..=0x9c => self.rx[((off - 0x90) / 4) as usize].carrier_rm,
            0xa0..=0xac => self.ch[((off - 0xa0) / 4) as usize].tx_lim,
            0xb0..=0xbc => self.rx[((off - 0xb0) / 4) as usize].rx_lim,
            0xc0 => self.sys_conf, 0xcc => 0x2101271,
            0x800..=MEM_LAST => self.mem[((off - 0x800) / 4) as usize],
            _ => self.ram.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x0..=0xc => { let n = ((off) / 4) as usize; let c = &mut self.ch[n]; if c.wr < RMT_MEM_WORDS { self.mem[n * RMT_MEM_WORDS + c.wr] = v; c.wr += 1; } }
            0x20..=0x2c => {
                let n = ((off - 0x20) / 4) as usize;
                let c = &mut self.ch[n];
                c.conf0 = v & !(1 << 7);   // TX_STOP is a command, not state: a read-modify-write after a stop must not stop the next start
                if v & (1 << 2) != 0 { c.wr = 0; }                          // APB_MEM_RST
                if v & (1 << 1) != 0 { c.rd = 0; c.mem_empty = false; c.end_pending = false; c.end_word = false; }      // MEM_RD_RST
                if v & (1 << 0) != 0 { c.running = true; c.rd = 0; c.mem_empty = false; c.end_pending = false; c.end_word = false; c.since_thr = 0; c.acc_cycles = 0; c.bits.clear(); c.loop_count = 0; }   // TX_START
                if v & (1 << 7) != 0 { c.running = false; }                 // TX_STOP
                self.running = (self.running & !(1 << n)) | ((c.running as u8) << n);
            }
            0x78 => self.int_ena = v, 0x7c => self.int_raw &= !v,
            0x80..=0x8c => self.ch[((off - 0x80) / 4) as usize].carrier = v,
            0xa0..=0xac => { let c = &mut self.ch[((off - 0xa0) / 4) as usize]; c.tx_lim = v & !(1 << 20); if v & (1 << 20) != 0 { c.loop_count = 0; } },
            0x10..=0x1c => {} // RX DATA is read-only (rmt_reg.h:66)
            0x30..=0x4c => self.rx_conf_write(off, v),
            0x90..=0x9c => self.rx[((off - 0x90) / 4) as usize].carrier_rm = v,
            // RX_LIM [8:0] (rmt_reg.h:2649-2656); 0 disables the limit end.
            0xb0..=0xbc => { let c = &mut self.rx[((off - 0xb0) / 4) as usize]; c.rx_lim = v & 0x1ff; },
            0xc0 => self.sys_conf = v,
            0x800..=MEM_LAST => self.mem[((off - 0x800) / 4) as usize] = v,
            _ => self.ram.write(off, v),
        }
    }
    /// RX CONF0/CONF1 write (S3 rmt_reg.h:593-708). RX_EN (CONF1 bit0) starts reception
    /// fresh; clearing it stops without RX_END. MEM_WR_RST/APB_MEM_RST (bits1-2) rewind
    /// the hardware/APB cursors. Reception proceeds even when MEM_OWNER (bit3) is 0;
    /// STATUS then raises the owner-error bit (rmt_reg.h:1268-1274).
    fn rx_conf_write(&mut self, off: u32, v: u32) {
        let n = ((off - 0x30) / 8) as usize;
        if (off - 0x30).is_multiple_of(8) { self.rx[n].conf0 = v; return; }
        let c = &mut self.rx[n];
        c.conf1 = v & !((1 << 1) | (1 << 2) | (1 << 14) | (1 << 15));
        if v & (1 << 1) != 0 { c.wr = 0; c.phase = 0; c.dur = 0; c.cur = None; c.seen = false; c.idle = 0; c.since_lim = 0; }
        if v & (1 << 2) != 0 { c.apb_rd = 0; c.wr = 0; c.phase = 0; c.dur = 0; c.cur = None; c.seen = false; c.idle = 0; c.since_lim = 0; }
        if v & 1 != 0 && !c.running {
            c.running = true; c.wr = 0; c.apb_rd = 0; c.phase = 0; c.dur = 0; c.cur = None; c.seen = false; c.idle = 0; c.acc = 0; c.since_lim = 0; c.full = false;
            self.running |= 1 << (4 + n);
        } else if v & 1 == 0 && c.running {
            c.running = false;
            self.running &= !(1 << (4 + n));
        }
    }
    /// Advance transmitters and receivers by CPU cycles; symbols are consumed at their
    /// programmed duration, RX halves are timed from the fed pin levels.
    pub fn tick(&mut self, cycles: u64) {
        self.tick_all::<false>(cycles);
    }
    /// Feed one level snapshot per RX channel, then advance everything (model-test seam).
    pub fn tick_with_rx_levels(&mut self, cycles: u64, levels: [Option<bool>; 4]) {
        self.set_rx_levels(levels);
        self.tick_all::<false>(cycles);
    }
    fn tick_all<const DMA: bool>(&mut self, cycles: u64) {
        self.tick_tx::<DMA>(cycles);
        // Zero-cost while no RX channel runs (the mask's RX bits, set/cleared with
        // `rx[].running` on start/stop/finish): the bus tick reaches here every round.
        if self.running & 0xf0 != 0 { self.tick_rx(cycles); }
    }
    /// Sample RX pins: the level held over this call is one snapshot, so at most one
    /// edge per channel is seen and whole RMT ticks are added in bulk — O(channels)
    /// compares per call, no per-tick loop, no allocation. Ends: idle_thres ticks
    /// without an edge (pack the final half, rmt_reg.h:601-608), rx_lim symbols without
    /// wrap (RX_THR + RX_END, rmt_reg.h:1618-1649,2649-2656), or a full memory block
    /// (RX_END + RX_ERR, rmt_reg.h:1590-1617). With wrap, rx_lim is only the RX_THR
    /// threshold and the block wraps (rmt_reg.h:687-694).
    fn tick_rx(&mut self, cycles: u64) {
        for n in 0..4 {
            if !self.rx[n].running { continue; }
            let Some(level) = self.rx_levels[n] else { continue };
            let conf0 = self.rx[n].conf0;
            let step = u64::from(self.cpu_per_apb) * u64::from((conf0 & 0xff).max(1));
            let base = RX_MEM_BASE + n * RMT_MEM_WORDS;
            let alloc = ((((conf0 >> 24) & 0xf).max(1) as usize) * RMT_MEM_WORDS).min(self.mem.len() - base);
            let thres = ((conf0 >> 8) & 0x7fff) as u64;
            let lim = self.rx[n].rx_lim as usize;
            let wrap = self.rx[n].conf1 & (1 << 13) != 0;
            let whole = { let c = &mut self.rx[n]; c.acc += cycles; let w = c.acc / step; c.acc %= step; w };
            if whole == 0 { continue; }
            let (mut cur, mut dur, mut idle, mut seen, mut phase, mut wr, mut since_lim, mut cand) = { let c = &self.rx[n]; (c.cur, c.dur, c.idle, c.seen, c.phase, c.wr, c.since_lim, c.cand) };
            let mut finished: Option<bool> = None; // Some(full)
            match cur {
                None => { cur = Some(level); dur = whole; idle = whole; }
                Some(prev) if prev == level => { dur += whole; idle += whole; cand = 0; }
                Some(prev) => {
                    let filt = self.rx[n].conf1 & (1 << 4) != 0;
                    let fthres = ((self.rx[n].conf1 >> 5) & 0xff) as u64;
                    if filt && cand + whole < fthres {
                        // Glitch pulse narrower than the filter threshold: absorb
                        // it into the current half; the accepted level never changed.
                        cand += whole; dur += whole; idle += whole;
                    } else {
                    cand = 0;
                    if seen {
                        rx_pack(&mut self.mem, base, wr, phase, dur, prev);
                        if phase == 1 {
                            phase = 0; wr += 1; since_lim += 1;
                            if wrap {
                                if wr >= alloc { wr = 0; }
                                if lim != 0 && (since_lim as usize) >= lim { self.int_raw |= 1 << (24 + n); since_lim = 0; }
                            } else if lim != 0 && wr >= lim { self.int_raw |= 1 << (24 + n); finished = Some(false); }
                            else if wr >= alloc { finished = Some(true); }
                        } else { phase = 1; }
                    }
                    if finished.is_none() { seen = true; cur = Some(level); dur = whole; idle = whole; }
                    }
                }
            }
            if finished.is_none() && thres != 0 && idle >= thres {
                if seen { rx_pack(&mut self.mem, base, wr, phase, dur, cur.unwrap()); if phase == 1 { wr += 1; } }
                finished = Some(false);
            }
            if let Some(full) = finished {
                self.running &= !(1 << (4 + n));
                self.int_raw |= 1 << (16 + n);
                if full { self.int_raw |= 1 << (20 + n); }
                self.rx_count += 1;
            }
            let c = &mut self.rx[n];
            c.cur = cur; c.dur = dur; c.idle = idle; c.seen = seen; c.phase = phase; c.wr = wr; c.since_lim = since_lim; c.cand = cand;
            if let Some(full) = finished { c.running = false; c.full = full; c.conf1 &= !1; }
        }
    }
    #[inline(always)]
    fn tick_tx<const DMA: bool>(&mut self, cycles: u64) {
        if !self.is_running() { return; }
        for n in 0..4 {
            if !self.ch[n].running { continue; }
            if DMA && n == 3 && self.ch[n].conf0 & (1 << 25) != 0 {
                self.tick_channel::<true>(n, cycles);
            } else {
                self.tick_channel::<false>(n, cycles);
            }
        }
    }
    #[inline(always)]
    fn tick_channel<const DMA: bool>(&mut self, n: usize, cycles: u64) {
        let c = &mut self.ch[n];
        c.acc_cycles += cycles as i64;
        let div = ((c.conf0 >> 8) & 0xff).max(1) as i64;
        let cycles_per_tick = i64::from(self.cpu_per_apb) * div;   // RMT clock = APB 80 MHz / div
        let mem_words = Self::mem_words(c);
        let base = n * RMT_MEM_WORDS;
        let mut guard = 0;
        while (c.acc_cycles > 0 || (c.acc_cycles == 0 && c.end_pending)) && guard < 4096 {
            guard += 1;
            if c.end_pending {
                c.end_pending = false;
                if c.conf0 & (1 << 3) != 0 {
                    let progressed = c.rd != 0;
                    // Continuous output is not a completed WS2812 frame. Retain only
                    // the current lap, so a buzzer cannot accumulate host memory.
                    c.bits.clear();
                    c.rd = 0;
                    c.end_word = false;
                    if c.tx_lim & (1 << 19) != 0 {
                        c.loop_count += 1;
                        if c.loop_count >= ((c.tx_lim >> 9) & 0x3ff).max(1) {
                            self.int_raw |= 1 << (12 + n); // TX_LOOP
                            c.loop_count = 0;
                            if c.tx_lim & (1 << 21) != 0 { c.running = false; break; }
                        }
                    }
                    if !progressed { c.acc_cycles = 0; break; }
                    continue;
                }
                c.running = false;
                // The hardware's read address ends one word past the word that stopped it.
                if c.end_word { c.rd += 1; c.end_word = false; }
                self.int_raw |= 1 << n;
                self.tx_count += 1;
                let bits = std::mem::take(&mut c.bits);
                if bits.len() <= MAX_FRAME_BITS { self.done.push((n, bits)); }
                break;
            }
            // No-wrap exhaustion is an empty-memory error, not an end marker
            // (S3 TRM 37.4). Invalid block allocations must not index host RAM.
            let repeats = c.conf0 & ((1 << 3) | (1 << 4)) != 0; // continuous or wrap TX
            if !DMA && (mem_words > self.mem.len() - base || (c.rd >= mem_words && !repeats)) {
                c.running = false;
                c.mem_empty = true;
                self.int_raw |= 1 << (4 + n);
                break;
            }
            if !DMA && c.rd != 0 && c.rd.is_multiple_of(mem_words) && c.conf0 & (1 << 3) != 0 { c.bits.clear(); }
            let sym = if DMA {
                let Some(symbol) = self.dma_fifo.as_deref_mut().and_then(|fifo| fifo.symbols.pop_front()) else { c.acc_cycles = 0; break; };
                symbol
            } else { self.mem[base + (c.rd % mem_words)] };
            let (d0, l0, d1, l1) = ((sym & 0x7fff) as i64, sym & 0x8000 != 0, ((sym >> 16) & 0x7fff) as i64, sym & 0x8000_0000 != 0);
            if d0 == 0 { // end marker
                c.end_pending = true;
                c.end_word = true;
                continue;
            }
            if c.bits.len() <= MAX_FRAME_BITS { c.bits.push(ws2812_bit!(d0, l0, d1, l1)); }
            c.acc_cycles -= (d0 + d1) * cycles_per_tick;
            c.rd += 1;
            c.since_thr += 1;
            if !DMA && c.tx_lim & 0x1ff != 0 && c.since_thr >= c.tx_lim & 0x1ff { c.since_thr = 0; self.int_raw |= 1 << (8 + n); }   // TX_THR_EVENT
            c.end_pending = d1 == 0;
        }
        if !c.running { self.running &= !(1 << n); }
    }
}

/// Staged TX3 DMA symbols and, while a descriptor ring is being fed, where staging resumes.
#[derive(Default)]
pub struct DmaQueue { symbols: VecDeque<u32>, resume: u32 }

/// S3 TX3 DMA view of the shared transmitter; compact C3/C6 transmitters never select DMA.
/// IDF v5.5.4 components/soc/esp32s3/register/soc/rmt_struct.h:117-120 puts
/// DMA_ACCESS_EN at bit 25 (v4.4.8 calls bits 25..31 reserved).
/// The queue is allocated only when staged symbols are inserted.
#[repr(transparent)]
pub struct RmtDma(Rmt);
impl std::ops::Deref for RmtDma {
    type Target = Rmt;
    fn deref(&self) -> &Rmt { &self.0 }
}
impl std::ops::DerefMut for RmtDma {
    fn deref_mut(&mut self) -> &mut Rmt { &mut self.0 }
}
impl RmtDma {
    pub fn new(cpu_hz: u64) -> Self { Self(Rmt::new(cpu_hz)) }
    pub fn dma_fifo(&mut self) -> &mut VecDeque<u32> { &mut self.0.dma_fifo.get_or_insert_with(Default::default).symbols }
    pub fn dma_fifo_len(&self) -> usize { self.0.dma_fifo.as_ref().map_or(0, |fifo| fifo.symbols.len()) }
    /// The descriptor after the last staged SUC_EOF node of a ring still being fed, or 0.
    pub fn dma_resume(&self) -> u32 { self.0.dma_fifo.as_ref().map_or(0, |fifo| fifo.resume) }
    pub fn set_dma_resume(&mut self, next: u32) { self.0.dma_fifo.get_or_insert_with(Default::default).resume = next; }
    /// Forget a GDMA continuation without allocating or discarding staged symbols.
    pub fn clear_dma_resume(&mut self) { if let Some(fifo) = self.0.dma_fifo.as_mut() { fifo.resume = 0; } }
    #[cold]
    #[inline(never)]
    pub fn clear_dma_fifo(&mut self) { self.0.dma_fifo = None; }
    pub fn write(&mut self, off: u32, v: u32) {
        self.0.write(off, v);
        // IDF v5.5.4 components/hal/esp32s3/include/hal/rmt_ll.h:237-240: DMA is TX3 only.
        // components/soc/esp32s3/register/soc/rmt_reg.h:575-581: AFIFO_RST bit 23.
        if off == 0x2c && (v & (1 << 23) != 0 || v & (1 << 25) == 0) { self.clear_dma_fifo(); }
    }
    /// Out of line like `Rmt::tick`, so the SoC tick loop keeps one call per round.
    #[inline(never)]
    pub fn tick(&mut self, cycles: u64) { self.0.tick_all::<true>(cycles); }
}
impl Device for RmtDma {
    fn read(&mut self, off: u32) -> u32 { self.0.read(off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { RmtDma::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.0.irq() as u64 }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Cpu) }
    fn tick(&mut self, cycles: u64) { RmtDma::tick(self, cycles) }
}

impl Device for Rmt {
    fn read(&mut self, off: u32) -> u32 { Rmt::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Rmt::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.irq() as u64 }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Cpu) }
    fn tick(&mut self, cycles: u64) { Rmt::tick(self, cycles) }
}

#[cfg(test)]
mod tx_stop_tests {
    use super::*;
    #[test]
    fn running_mask_tracks_stop_and_completion_on_each_channel() {
        let mut r = Rmt::new(160_000_000);
        assert!(!r.is_running());
        for n in 0..4 {
            r.write(0x20 + n * 4, 1);
            r.write(0x20 + ((n + 1) % 4) * 4, 1);
            r.write(0x20 + n * 4, 1 << 7);
            assert!(r.is_running());
            r.tick(1);
            assert!(!r.is_running());
            assert!(!r.ch.iter().any(|c| c.running));
            assert_eq!(r.done.pop().unwrap().0, ((n + 1) % 4) as usize);
        }
    }
    /// The IDF 4.4 legacy driver stops a channel (TX_STOP = 1) and later starts it with a
    /// read-modify-write of CONF0: the stop must not come back and cancel the start.
    #[test]
    fn tx_stop_is_a_command_not_state() {
        let mut r = Rmt::new(240_000_000);
        r.write(0x20, 1 << 7);                    // stop
        assert_eq!(r.read(0x20) & (1 << 7), 0);
        let v = r.read(0x20) | 1;                 // RMW start
        r.write(0x20, v);
        assert!(r.ch[0].running);
    }
}

#[cfg(test)]
mod dma_tests {
    use super::*;
    #[test]
    fn dma_reset_disable_starvation_and_threshold_suppression() {
        assert_eq!(size_of::<RmtDma>(), size_of::<Rmt>());
        let mut r = RmtDma::new(240_000_000);
        assert!(r.dma_fifo.is_none());
        r.write(0x2c, (1 << 25) | 1);
        r.tick(1000);
        assert!(r.dma_fifo.is_none());
        assert!(r.is_running());
        assert_eq!(r.int_raw, 0);
        r.write(0xac, 1);
        r.dma_fifo().extend([0x8000 | 35 | (15 << 16), 0]);
        r.tick(1000);
        assert_eq!(r.done, [(3, vec![true])]);
        assert_eq!(r.int_raw, 1 << 3);
        r.dma_fifo().push_back(123);
        r.write(0x2c, (1 << 25) | (1 << 23));
        assert_eq!(r.dma_fifo_len(), 0);
        r.dma_fifo().push_back(456);
        r.write(0x28, 0);
        assert_eq!(r.dma_fifo_len(), 1, "only CH3 CONF0 clears the queue");
        r.write(0x2c, 0);
        assert_eq!(r.dma_fifo_len(), 0);
        assert!(r.dma_fifo.is_none());
    }
    #[test]
    fn wrap_mode_without_end_marker_keeps_capture_bounded() {
        let mut r = Rmt::new(160_000_000);
        for w in 0..RMT_MEM_WORDS as u32 { r.write(0x800 + w * 4, 0x8000 | 1 | (1 << 16)); }   // 1-tick high, 1-tick low, never an end marker
        r.write(0x20, (1 << 16) | (1 << 8) | (1 << 4) | 1);   // one block, divider 1, MEM_TX_WRAP_EN, TX_START
        for _ in 0..100 { r.tick(1 << 20); }
        assert!(r.ch[0].running, "wrap mode with no end marker transmits forever");
        assert_eq!(r.ch[0].bits.len(), MAX_FRAME_BITS + 1);
    }
    /// 4096 pixels over TX3 DMA reach the board whole; one bit more completes but is not delivered.
    #[test]
    fn dma_frame_at_the_limit_is_delivered_and_a_longer_one_is_not() {
        for (bits, delivered) in [(24 * 4096, true), (24 * 4096 + 1, false)] {
            let mut r = RmtDma::new(240_000_000);
            r.write(0x2c, (1 << 25) | (1 << 8) | 1);   // DMA_ACCESS_EN, divider 1, TX_START
            r.dma_fifo().extend(std::iter::repeat_n(0x8000 | 1 | (1 << 16), bits));
            r.dma_fifo().push_back(0);   // end marker
            for _ in 0..1000 { if !r.ch[3].running { break; } r.tick(1 << 16); }
            assert!(!r.ch[3].running);
            assert_eq!(r.int_raw & (1 << 3), 1 << 3, "the transmission completes either way");
            assert_eq!(r.tx_count, 1);
            assert_eq!(r.done.first().map(|(_, b)| b.len()), delivered.then_some(bits));
        }
    }
}

#[cfg(test)]
mod read_address_tests {
    use super::*;
    const PULSE: u32 = 0x8000 | 2 | (2 << 16);
    fn send(r: &mut Rmt, n: usize, words: &[u32]) -> u32 {
        for (w, &word) in words.iter().enumerate() { r.write(0x800 + ((n * RMT_MEM_WORDS + w) * 4) as u32, word); }
        r.write(0x20 + (n as u32) * 4, (1 << 16) | (1 << 8) | 1);   // one block, divider 1, TX_START
        for _ in 0..100 { if !r.ch[n].running { break; } r.tick(1 << 10); }
        assert!(!r.ch[n].running);
        r.read(0x50 + (n as u32) * 4) & 0x3ff
    }
    /// After a stop the read address is one word past the word that ended the data, counted
    /// from the start of the RMT RAM: what esp-hal 1.3's `RmtWriter::finish` compares.
    #[test]
    fn stops_one_word_past_an_end_marker_word() {
        let mut r = Rmt::new(160_000_000);
        assert_eq!(send(&mut r, 0, &[PULSE, PULSE, 0]), 3);
        assert_eq!(send(&mut r, 2, &[PULSE, 0]), (2 * RMT_MEM_WORDS + 2) as u32);
    }
    /// Channel 0 with seven blocks plays a frame of twelve WS2812s, 289 codes, through the
    /// RAM of channels 0 to 6, past the window's first 256 words.
    #[test]
    fn seven_blocks_hold_a_frame_of_289_codes() {
        let mut r = Rmt::new(160_000_000);
        let mut frame = vec![PULSE; 288];
        frame.push(2);   // low, then a zero half: the end
        for (w, &word) in frame.iter().enumerate() { r.write(0x800 + (w * 4) as u32, word); }
        assert_eq!(r.read(0x800 + 288 * 4), 2, "the RAM reads back past word 255");
        r.write(0x20, (7 << 16) | (1 << 8) | 1);   // seven blocks, divider 1, TX_START
        for _ in 0..100 { if !r.ch[0].running { break; } r.tick(1 << 12); }
        assert!(!r.ch[0].running);
        assert_eq!(r.read(0x50) & 0x3ff, 289);
        // Every code with a first half is captured, the reset's too.
        assert_eq!(r.done.first().map(|(_, bits)| bits.len()), Some(289));
    }
    #[test]
    fn stops_one_word_past_a_pulse_with_a_zero_second_half() {
        let mut r = Rmt::new(160_000_000);
        assert_eq!(send(&mut r, 1, &[PULSE, 0x8000 | 2, 0]), (RMT_MEM_WORDS + 2) as u32);
    }
    /// An end-marker word in the last word of a one-block channel: esp-hal's stop_offset is
    /// (47 + 1) % 48 = 0, so the read address wraps to the start of the channel's block.
    #[test]
    fn end_marker_in_the_last_word_wraps_to_the_channel_start() {
        let mut words = [PULSE; RMT_MEM_WORDS];
        words[RMT_MEM_WORDS - 1] = 0;
        let mut r = Rmt::new(160_000_000);
        for n in [0usize, 2] {
            assert_eq!(send(&mut r, n, &words), (n * RMT_MEM_WORDS) as u32, "ch {n}");
        }
        // The C3/C6/C5 map: channel 1's STATUS at 0x28 + 4, its block at 0x400 + 48 * 4.
        let mut c = crate::rmt_compact::RmtCompact::new(160_000_000);
        for (w, &word) in words.iter().enumerate() { c.write(0x400 + ((RMT_MEM_WORDS + w) * 4) as u32, word); }
        c.write(0x14, (1 << 16) | (1 << 8) | 1);
        for _ in 0..200 { if !c.rmt.ch[1].running { break; } c.tick(1 << 12); }
        assert!(!c.rmt.ch[1].running);
        assert_eq!(c.read(0x2c) & 0x1ff, RMT_MEM_WORDS as u32);
    }
}

#[cfg(test)]
mod rx_tests {
    use super::*;
    // 160 MHz CPU = 2 cycles per APB tick; RX divider 1, so 2 CPU cycles = 1 RMT tick.
    fn rx_model(thres: u32, lim: u32) -> Rmt {
        let mut r = Rmt::new(160_000_000);
        r.write(0x30, (1 << 24) | (thres << 8) | 1); // CH4: 1 block, idle thres, div 1
        r.write(0xb0, lim);                          // CH4 RX_LIM
        r.write(0x34, (1 << 3) | 1);                 // MEM_OWNER=HW, RX_EN
        r
    }
    fn feed(r: &mut Rmt, level: bool, ticks: u64) { r.tick_with_rx_levels(ticks * 2, [Some(level), None, None, None]); }
    #[test]
    fn idle_high_low_high_idle_timeout_packs_symbol_and_raises_rx_end() {
        let mut r = rx_model(10, 0);
        r.write(0x78, 1 << 16); // RX_END ena
        feed(&mut r, true, 2);  // idle-high baseline, discarded at the first edge
        feed(&mut r, false, 3); // low pulse
        feed(&mut r, true, 2);  // high pulse closes the low half
        assert_eq!(r.int_raw, 0);
        feed(&mut r, true, 8); // idle reaches the threshold of 10 from the last edge
        assert_eq!(r.mem[RX_MEM_BASE], 3 | (10 << 16) | (1 << 31), "low 3, high timed out at 10");
        assert_eq!(r.int_raw, 1 << 16);
        assert!(r.irq());
        assert_eq!(r.rx_count, 1);
        assert!(!r.rx[0].running && r.read(0x34) & 1 == 0, "RX_EN cleared at the end");
        assert_eq!(r.read(0x60) & 0x3ff, RX_MEM_BASE as u32 + 1, "STATUS waddr past one word");
        assert_eq!(r.read(0x60) >> 22 & 7, 0, "state idle");
        feed(&mut r, false, 5);
        assert_eq!(r.mem[RX_MEM_BASE + 1], 0, "stopped channel records nothing more");
    }
    #[test]
    fn idle_threshold_edge_and_unfed_levels_make_no_progress() {
        let mut r = rx_model(5, 0);
        r.tick_with_rx_levels(1000, [None, None, None, None]);
        assert!(r.rx[0].running && r.int_raw == 0, "no level fed: no spurious end");
        feed(&mut r, true, 4);
        assert_eq!(r.int_raw, 0);
        feed(&mut r, true, 1);
        assert_eq!(r.int_raw, 1 << 16, "the fifth idle tick ends reception");
        assert_eq!(r.rx[0].wr, 0, "no edge, no symbols");
        assert_eq!(r.mem[RX_MEM_BASE], 0);
    }
    #[test]
    fn rx_lim_truncates_and_raises_thr_and_end() {
        let mut r = rx_model(1000, 1);
        feed(&mut r, true, 1);
        feed(&mut r, false, 3);
        feed(&mut r, true, 2);
        assert_eq!(r.int_raw, 0, "one half is not yet a symbol");
        feed(&mut r, false, 4); // closing the high half completes symbol 0 = the limit
        assert_eq!(r.mem[RX_MEM_BASE], 3 | (2 << 16) | (1 << 31));
        assert_eq!(r.int_raw, (1 << 24) | (1 << 16), "RX_THR and RX_END");
        assert!(!r.rx[0].running);
        feed(&mut r, true, 10);
        assert_eq!(r.rx[0].wr, 1);
    }
    #[test]
    fn stop_clears_without_rx_end_and_restart_rewinds() {
        let mut r = rx_model(1000, 0);
        feed(&mut r, true, 1);
        feed(&mut r, false, 3);
        r.write(0x34, 1 << 3); // RX_EN cleared
        assert!(!r.rx_active() && !r.is_running());
        feed(&mut r, true, 9);
        assert_eq!(r.int_raw, 0);
        assert_eq!(r.mem[RX_MEM_BASE], 0, "the open low half was never closed");
        r.write(0x34, (1 << 3) | 1); // restart
        assert!(r.rx[0].running && r.rx[0].wr == 0);
        feed(&mut r, false, 2); // baseline, discarded at the first edge
        feed(&mut r, true, 3);
        feed(&mut r, false, 2); // closes the high half (3)
        feed(&mut r, true, 2);  // closes the low half (2), completing word 0
        assert_eq!(r.mem[RX_MEM_BASE], 3 | (1 << 15) | (2 << 16));
    }

    #[test]
    fn rx_glitch_filter_absorbs_pulses_narrower_than_thres() {
        let mut r = rx_model(30, 0);
        r.write(0x34, (1 << 3) | (1 << 4) | (5 << 5) | 1); // owner HW, filter en, thres 5, RX_EN
        r.write(0x78, 1 << 16); // RX_END ena
        feed(&mut r, true, 2);  // baseline, discarded at first edge
        feed(&mut r, false, 10); // low 10: first real half
        feed(&mut r, true, 2);   // glitch high 2 < 5: absorbed into low
        feed(&mut r, false, 10); // low continues: total low 22
        feed(&mut r, true, 30);  // real edge + idle timeout at 30
        assert_eq!(r.mem[RX_MEM_BASE], 22 | (30 << 16) | (1 << 31), "glitch absorbed into the low half");
        assert_eq!(r.int_raw, 1 << 16);
    }
}
