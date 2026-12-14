//! Original ESP32 RMT: eight channels sharing 512 words of RAM, each channel a transmitter
//! or a receiver (MEM_OWNER_CHn CONF1 bit5, rmt_reg.h:123-129).
//! ESP-IDF v5.5.4 components/soc/esp32/register/soc/rmt_reg.h:30-76 (CONF0: idle_thres [23:8],
//! div_cnt [7:0], mem_size [27:24]), 78-159 (CONF1: rx_filter, mem_wr_rst bit2, rx_en bit1,
//! tx_start bit0), 987-1047 (STATUS), 1611-1624 (RX_END at 3n+1), 2499-2569 (TX_LIM; classic
//! has no RX_LIM), 0xa0-0xac interrupt banks and 0x800 RAM window.
//! Transaction completion and timing behavior are inferred, not hardware-validated.
use emu_core::ClockDomain;
use esp_periph::{Device, RegRam, WriteEffect};

const CHANNELS: usize = 8;
const WORDS: usize = 64;
pub const SIGNAL0: usize = 87;
/// RMT_SIG_IN0_IDX (gpio_sig_map.h:177); RX channel n samples signal 83+n, TX drives 87+n.
pub const SIGNAL_IN0: usize = 83;
const CONTINUOUS: u32 = 1 << 6;
const APB_SOURCE: u32 = 1 << 17;
const IDLE_LEVEL: u32 = 1 << 18;
const IDLE_ENABLE: u32 = 1 << 19;
/// Wrap mode refills the 64-word block, so a 256-LED matrix sends 6144 symbols in one
/// transmission. The limit and the policy past it are the shared model's.
use esp_periph::rmt::MAX_FRAME_BITS;

#[derive(Default)]
struct Channel {
    running: bool,
    rd: usize,
    phase: u8,
    symbol: u32,
    remaining: u64,
    since_threshold: u32,
    errors: u32,
    level: bool,
    bits: Vec<bool>,
    // RX state (the channel is an RX channel while rx_mode, latched at RX_EN).
    rx_running: bool,
    rx_mode: bool,
    rx_wr: usize,
    rx_phase: u8,
    rx_acc: u64,
    rx_idle: u64,
    rx_dur: u64,
    rx_cur: Option<bool>,
    rx_seen: bool,
    rx_full: bool,
}

pub struct ClassicRmt {
    regs: RegRam,
    mem: [u32; CHANNELS * WORDS],
    ch: [Channel; CHANNELS],
    raw: u32,
    ena: u32,
    pub clock_enabled: bool,
    pub outputs: Vec<(usize, bool)>,
    /// Stamped pad-level changes (cycle, channel, level) for host models:
    /// RMT TX waveform must reach GPIO-edge consumers (DHT22 start pulse
    /// is RMT-generated), which the `done` bits alone cannot express.
    pub edges: Vec<(u64, usize, bool)>,
    now: u64,
    stamp: u64,
    pub done: Vec<(usize, Vec<bool>)>,
    pub tx_count: u64,
    pub rx_count: u64,
    /// Latest routed-pin level per channel fed by the bus seam; `None` = unrouted.
    rx_levels: [Option<bool>; CHANNELS],
    /// Cached "any RX channel running" for the bus tick's per-round poll;
    /// recomputed at the end of every write and RX tick (the only mutations
    /// of `ch[].rx_running`).
    rx_any: bool,
    #[cfg(test)]
    pub(crate) tick_calls: u64,
}

impl Default for ClassicRmt {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassicRmt {
    pub fn new() -> Self {
        let mut regs = RegRam::new();
        for n in 0..CHANNELS as u32 {
            regs.write(0x20 + n * 8, 0x3110_0002);
            regs.write(0x24 + n * 8, 0xf20);
            regs.write(0xb0 + n * 4, 0x0040_0040);
            regs.write(0xd0 + n * 4, 128);
        }
        regs.write(0xfc, 0x1602_2600);
        Self {
            regs,
            mem: [0; CHANNELS * WORDS],
            ch: Default::default(),
            raw: 0,
            ena: 0,
            clock_enabled: false,
            outputs: (0..CHANNELS).map(|n| (n, false)).collect(),
            edges: Vec::new(),
            now: 0,
            stamp: 0,
            done: Vec::new(),
            tx_count: 0,
            rx_count: 0,
            rx_levels: [None; CHANNELS],
            rx_any: false,
            #[cfg(test)] tick_calls: 0,
        }
    }

    fn conf1(&self, n: usize) -> u32 {
        self.regs.read(0x24 + n as u32 * 8)
    }
    fn words(&self, n: usize) -> usize {
        ((self.regs.read(0x20 + n as u32 * 8) >> 24) & 15) as usize * WORDS
    }
    fn divider(&self, n: usize) -> u64 {
        let div = (self.regs.read(0x20 + n as u32 * 8) & 255) as u64;
        let div = if div == 0 { 256 } else { div };
        div * if self.conf1(n) & APB_SOURCE != 0 {
            1
        } else {
            80
        }
    }
    fn powered(&self) -> bool {
        self.clock_enabled && self.regs.read(0x20) & (1 << 30) == 0
    }
    pub fn rx_active(&self) -> bool {
        self.rx_any
    }
    /// Feed the current routed-pin level per channel (the bus seam: ClassicGpio
    /// `signal_input(SIGNAL_IN0 + n)` sampled before each tick).
    pub fn set_rx_levels(&mut self, levels: [Option<bool>; CHANNELS]) {
        self.rx_levels = levels;
    }
    fn pack_rx(&mut self, n: usize, wr: usize, phase: u8, dur: u64, level: bool) {
        let idx = n * WORDS + wr;
        if idx >= self.mem.len() {
            return;
        }
        let d = dur.min(0x7fff) as u32;
        if phase == 0 {
            self.mem[idx] = d | ((level as u32) << 15);
        } else {
            self.mem[idx] |= (d << 16) | ((level as u32) << 31);
        }
    }
    /// Sample RX pins in bulk like the shared model: one level snapshot per tick call, so
    /// at most one edge per channel and O(channels) compares. Ends on idle_thres
    /// (CONF0 [23:8], rmt_reg.h:64-70; 0 disables) or a full block (RX_END + ERR +
    /// STATUS mem_full, rmt_reg.h:1015-1021). Classic has no RX_LIM.
    fn tick_rx(&mut self, ticks: u64) {
        for n in 0..CHANNELS {
            if !self.ch[n].rx_running {
                continue;
            }
            let Some(level) = self.rx_levels[n] else { continue };
            let conf0 = self.regs.read(0x20 + n as u32 * 8);
            let thres = ((conf0 >> 8) & 0xffff) as u64;
            let step = self.divider(n);
            let alloc = self.words(n).max(WORDS).min(self.mem.len() - n * WORDS);
            let whole = {
                let c = &mut self.ch[n];
                c.rx_acc += ticks;
                let w = c.rx_acc / step;
                c.rx_acc %= step;
                w
            };
            if whole == 0 {
                continue;
            }
            let c = &self.ch[n];
            let (mut cur, mut dur, mut idle, mut seen, mut phase, mut wr) =
                (c.rx_cur, c.rx_dur, c.rx_idle, c.rx_seen, c.rx_phase, c.rx_wr);
            let mut finished: Option<bool> = None; // Some(full)
            match cur {
                None => {
                    cur = Some(level);
                    dur = whole;
                    idle = whole;
                }
                Some(prev) if prev == level => {
                    dur += whole;
                    idle += whole;
                }
                Some(prev) => {
                    if seen {
                        self.pack_rx(n, wr, phase, dur, prev);
                        if phase == 1 {
                            phase = 0;
                            wr += 1;
                            if wr >= alloc {
                                finished = Some(true);
                            }
                        } else {
                            phase = 1;
                        }
                    }
                    if finished.is_none() {
                        seen = true;
                        cur = Some(level);
                        dur = whole;
                        idle = whole;
                    }
                }
            }
            if finished.is_none() && thres != 0 && idle >= thres {
                if seen {
                    self.pack_rx(n, wr, phase, dur, cur.unwrap());
                    if phase == 1 {
                        wr += 1;
                    }
                }
                finished = Some(false);
            }
            if let Some(full) = finished {
                self.raw |= 1 << (3 * n + 1); // RX_END (rmt_reg.h:1611-1617 pattern)
                if full {
                    self.raw |= 1 << (3 * n + 2);
                    self.ch[n].errors |= 1 << 28; // MEM_FULL (rmt_reg.h:1015-1021)
                }
                self.rx_count += 1;
                let off = 0x24 + n as u32 * 8;
                let v = self.regs.read(off);
                self.regs.write(off, v & !(1 << 1)); // RX_EN cleared at the end
            }
            let c = &mut self.ch[n];
            c.rx_cur = cur;
            c.rx_dur = dur;
            c.rx_idle = idle;
            c.rx_seen = seen;
            c.rx_phase = phase;
            c.rx_wr = wr;
            if let Some(full) = finished {
                c.rx_running = false;
                c.rx_full = full;
            }
        }
        self.rx_any = self.ch.iter().any(|c| c.rx_running);
    }
    fn level(&mut self, n: usize, level: bool) {
        if self.ch[n].level != level {
            self.edges.push((self.stamp, n, level));
            if self.edges.len() > 65536 { self.edges.drain(..self.edges.len() - 65536); }
        }
        self.ch[n].level = level;
        self.outputs.push((n, level));
    }
    fn idle(&mut self, n: usize) {
        let conf = self.conf1(n);
        if conf & IDLE_ENABLE != 0 {
            self.level(n, conf & IDLE_LEVEL != 0);
        }
    }
    fn error(&mut self, n: usize, status: u32) {
        self.ch[n].errors |= status;
        self.raw |= 1 << (3 * n + 2);
    }
    fn finish(&mut self, n: usize) {
        self.tx_count += 1;
        self.done.retain(|(channel, _)| *channel != n);
        let bits = std::mem::take(&mut self.ch[n].bits);
        if bits.len() <= MAX_FRAME_BITS { self.done.push((n, bits)); }
        self.idle(n);
        if self.conf1(n) & CONTINUOUS != 0 {
            self.ch[n].rd = 0;
            self.ch[n].phase = 0;
            self.ch[n].remaining = self.divider(n); // one idle tick between loops
        } else {
            self.ch[n].running = false;
            self.raw |= 1 << (3 * n);
        }
    }

    fn advance(&mut self, n: usize, mut ticks: u64) {
        let entry = ticks;
        let base = self.now;
        while self.ch[n].running {
            if ticks < self.ch[n].remaining {
                self.ch[n].remaining -= ticks;
                break;
            }
            ticks -= self.ch[n].remaining;
            self.ch[n].remaining = 0;
            if self.ch[n].phase == 2 {
                self.ch[n].phase = 0;
                self.ch[n].rd += 1;
                self.ch[n].since_threshold += 1;
                let limit = self.regs.read(0xd0 + n as u32 * 4) & 0x1ff;
                if limit != 0 && self.ch[n].since_threshold >= limit {
                    self.ch[n].since_threshold = 0;
                    self.raw |= 1 << (24 + n);
                }
            }
            if self.ch[n].phase == 0 {
                let words = self.words(n);
                if words == 0 || words > self.mem.len() {
                    self.error(n, 1 << 29);
                    self.ch[n].running = false;
                    self.stamp = base + (entry - ticks);
                    self.idle(n);
                    break;
                }
                if self.ch[n].rd >= words {
                    if self.regs.read(0xf0) & 2 != 0 {
                        self.ch[n].rd = 0;
                    } else {
                        self.error(n, 1 << 29);
                        self.ch[n].running = false;
                        self.stamp = base + (entry - ticks);
                        self.idle(n);
                        break;
                    }
                }
                self.ch[n].symbol = self.mem[(n * WORDS + self.ch[n].rd) % self.mem.len()];
                let sym = self.ch[n].symbol;
                if sym & 0x7fff != 0 && self.ch[n].bits.len() <= MAX_FRAME_BITS { self.ch[n].bits.push(esp_periph::rmt::symbol_bit(sym)); }
            }
            let half = (self.ch[n].symbol >> (16 * self.ch[n].phase)) as u16;
            self.ch[n].phase += 1;
            let duration = u64::from(half & 0x7fff) * self.divider(n);
            self.stamp = base + (entry - ticks);
            self.level(n, half & 0x8000 != 0);
            if duration == 0 {
                self.finish(n);
                continue;
            }
            self.ch[n].remaining = duration;
        }
    }


}

impl Device for ClassicRmt {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x60..=0x7c => {
                let n = ((off - 0x60) / 4) as usize;
                let c = &self.ch[n];
                if c.rx_mode {
                    // RX STATUS: waddr_ex [9:0] is the receiver cursor, raddr_ex [21:12]
                    // the APB cursor (rmt_reg.h:1036-1047); owner_err bit27 while the
                    // receiver runs without MEM_OWNER (rmt_reg.h:1022-1028).
                    let owner_err = if self.conf1(n) & (1 << 5) == 0 { 1 << 27 } else { 0 };
                    c.errors | owner_err
                        | (u32::from(c.rx_running) << 24)
                        | (((n * WORDS + c.rd) as u32 & 0x3ff) << 12)
                        | ((n * WORDS + c.rx_wr) as u32 & 0x3ff)
                } else {
                    c.errors
                        | (u32::from(c.running) << 24)
                        | (((n * WORDS + c.rd) as u32 & 0x3ff) << 12)
                        | (n * WORDS) as u32
                }
            }
            0x00..=0x1c | 0x80..=0x9c => 0,
            0xa0 => self.raw,
            0xa4 => self.raw & self.ena,
            0xa8 => self.ena,
            0xac => 0,
            0x800..=0xffc => self.mem[((off - 0x800) / 4) as usize],
            _ => self.regs.read(off),
        }
    }
    fn write(&mut self, off: u32, value: u32) -> WriteEffect {
        match off {
            0x00..=0x1c => {}
            0x24..=0x5c if off % 8 == 4 => {
                let n = ((off - 0x24) / 8) as usize;
                self.regs.write(off, value & 0xfffff & !0x1d & !(1 << 16));
                let c = &mut self.ch[n];
                if value & (1 << 3) != 0 {
                    c.rd = 0;
                    c.phase = 0;
                    c.remaining = 0;
                    c.errors &= !(1 << 29);
                }
                if value & (1 << 2) != 0 {
                    // MEM_WR_RST: receiver write cursor (rmt_reg.h:142-147)
                    c.rx_wr = 0;
                    c.rx_phase = 0;
                    c.rx_dur = 0;
                    c.rx_cur = None;
                    c.rx_seen = false;
                    c.rx_idle = 0;
                }
                if value & (1 << 4) != 0 {
                    // APB_MEM_RST (rmt_reg.h:130-135): both cursors
                    c.rd = 0;
                    c.rx_wr = 0;
                }
                if value & (1 << 1) != 0 && !c.rx_running {
                    // RX_EN (rmt_reg.h:148-153): start receiving fresh on this channel
                    c.rx_running = true;
                    c.rx_mode = true;
                    c.running = false;
                    c.rx_wr = 0;
                    c.rd = 0;
                    c.rx_phase = 0;
                    c.rx_dur = 0;
                    c.rx_cur = None;
                    c.rx_seen = false;
                    c.rx_idle = 0;
                    c.rx_acc = 0;
                    c.rx_full = false;
                } else if value & (1 << 1) == 0 && c.rx_running {
                    c.rx_running = false; // RX_EN cleared: stop without RX_END
                }
                if value & 1 != 0 {
                    c.running = true;
                    c.rx_running = false;
                    c.rx_mode = false;
                    c.phase = 0;
                    c.remaining = 0;
                    c.since_threshold = 0;
                    c.bits.clear();
                    // The pad sits at the configured idle level before the
                    // first segment (CONF1 IDLE_LEVEL when IDLE_ENABLE, else
                    // low). Preset it so a first segment at the opposite
                    // level records its edge: with the reset level (low) a
                    // DHT-style start pulse (idle high, first segment low)
                    // emitted only the rise, and host models that dedup by
                    // pin state never saw the pulse at all.
                    c.level = value & IDLE_ENABLE != 0 && value & IDLE_LEVEL != 0;
                }
                if !self.ch[n].running && !self.ch[n].rx_running {
                    self.idle(n);
                }
                if self.powered() {
                    self.advance(n, 0);
                }
            }
            0x60..=0xa4 => {}
            0xa8 => self.ena = value,
            0xac => self.raw &= !value,
            0xd0..=0xec => self.regs.write(off, value & 0x1ff),
            0xf0 => self.regs.write(off, value & 3),
            0x800..=0xffc => self.mem[((off - 0x800) / 4) as usize] = value,
            _ => self.regs.write(off, value),
        }
        self.rx_any = self.ch.iter().any(|c| c.rx_running);
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        u64::from(self.raw & self.ena != 0)
    }
    fn clock(&self) -> Option<ClockDomain> {
        (self.powered() && self.ch.iter().any(|c| c.running || c.rx_running)).then_some(ClockDomain::Apb)
    }
    fn tick(&mut self, ticks: u64) {
        #[cfg(test)] { self.tick_calls += 1; }
        self.stamp = self.now;
        if self.powered() {
            for n in 0..CHANNELS {
                self.advance(n, ticks);
            }
            if self.rx_any { self.tick_rx(ticks); }
        }
        self.now += ticks;
    }
    fn has_deadline(&self) -> bool {
        true
    }
    fn next_deadline(&self) -> Option<u64> {
        if !self.powered() {
            return None;
        }
        let tx = self.ch.iter().filter(|c| c.running).map(|c| c.remaining.max(1));
        // RX: APB ticks until the idle threshold ends reception (the next level the
        // bus must deliver is due by then at the latest).
        let rx = self.ch.iter().enumerate().filter(|(_, c)| c.rx_running).map(|(n, c)| {
            let thres = ((self.regs.read(0x20 + n as u32 * 8) >> 8) & 0xffff) as u64;
            if thres == 0 {
                1
            } else {
                (thres.saturating_sub(c.rx_idle).max(1) * self.divider(n)).saturating_sub(c.rx_acc).max(1)
            }
        });
        tx.chain(rx).min()
    }
}

#[cfg(test)]
mod tests {
    use super::ClassicRmt;
    use esp_periph::Device;

    const APB: u32 = 1 << 17;
    const OWNER: u32 = 1 << 5;
    const IDLE: u32 = 1 << 19;

    fn model() -> ClassicRmt {
        let mut r = ClassicRmt::new();
        r.clock_enabled = true;
        r.write(0xf0, 1);
        r
    }

    fn conf1(n: u32) -> u32 {
        0x24 + 8 * n
    }
    fn ram(word: u32) -> u32 {
        0x800 + 4 * word
    }
    fn item(high: u32, low: u32) -> u32 {
        high | (1 << 15) | (low << 16)
    }
    fn configure(r: &mut ClassicRmt, n: u32, blocks: u32, div: u32, apb: bool) {
        r.write(0x20 + 8 * n, (blocks << 24) | div);
        r.write(conf1(n), OWNER | IDLE | if apb { APB } else { 0 });
    }
    fn start(r: &mut ClassicRmt, n: u32) {
        let conf = r.read(conf1(n));
        r.write(conf1(n), conf | 1 | (1 << 3) | (1 << 4));
    }

    #[test]
    fn unending_stream_bounds_bits_and_does_not_publish_truncation() {
        let mut r = model();
        configure(&mut r, 0, 1, 1, true);
        r.write(0xf0, 3);
        for i in 0..64 { r.write(ram(i), item(1, 1)); }
        start(&mut r, 0);
        r.tick(2 * super::MAX_FRAME_BITS as u64 + 20_000);
        assert_eq!(r.ch[0].bits.len(), super::MAX_FRAME_BITS + 1);
        for i in 0..64 { r.write(ram(i), 0); }
        r.tick(128);
        assert!(r.done.is_empty());
        assert_eq!(r.read(0xa0) & 1, 1);
    }

    /// A 32×8 WS2812 matrix is 6144 symbols, sent through the 64-word block in wrap mode.
    #[test]
    fn a_wrapped_256_pixel_frame_is_published_whole() {
        let mut r = model();
        configure(&mut r, 0, 1, 1, true);
        r.write(0xf0, 3);
        for i in 0..64 { r.write(ram(i), item(1, 1)); }
        start(&mut r, 0);
        r.tick(2 * 6144 - 1);
        for i in 0..64 { r.write(ram(i), 0); }
        r.tick(128);
        assert_eq!(r.done.len(), 1);
        assert_eq!(r.done[0].1.len(), 6144);
        assert_eq!(r.tx_count, 1);
    }

    #[test]
    fn eight_channels_have_independent_ram_and_tx_interrupts() {
        let mut r = model();
        let ends = (0..8).fold(0, |bits, n| bits | (1 << (3 * n)));
        r.write(0xa8, ends);
        for n in 0..8 {
            configure(&mut r, n, 1, 1, true);
            r.write(ram(64 * n), item(n + 1, 2));
            r.write(ram(64 * n + 1), 0);
            start(&mut r, n);
        }
        assert_eq!(r.read(0xa0), 0);
        r.tick(3);
        assert_eq!(r.read(0xa4), 1);
        r.tick(7);
        assert_eq!(r.read(0xa4), ends);
        assert_eq!(r.irq_sources(), 1);
        for n in 0..8 {
            assert_eq!(r.done.iter().find(|(channel, _)| *channel == n as usize).unwrap().1, [n + 1 > 2]);
            assert_eq!(r.read(0x60 + 4 * n) & (7 << 24), 0);
            assert_eq!(r.read(conf1(n)) & (1 | (1 << 3) | (1 << 4)), 0);
        }
        r.write(0xac, ends);
        assert_eq!(r.read(0xa0), 0);
        assert_eq!(r.irq_sources(), 0);
    }

    #[test]
    fn borrowed_blocks_share_ram_and_wrap_after_word_511() {
        for n in [2, 7] {
            let mut r = model();
            configure(&mut r, n, 2, 1, true);
            for i in 0..65 {
                r.write(ram((64 * n + i) % 512), item(1, 1));
            }
            r.write(ram((64 * n + 65) % 512), 0);
            start(&mut r, n);
            r.tick(129);
            assert_eq!(r.read(0xa0) & (1 << (3 * n)), 0);
            r.tick(1);
            assert_eq!(r.read(0xa0), 1 << (3 * n));
        }
    }

    #[test]
    fn zero_divider_is_256_for_both_clock_sources() {
        for apb in [true, false] {
            let mut r = model();
            configure(&mut r, 0, 1, 0, apb);
            r.write(ram(0), item(1, 1));
            r.write(ram(1), 0);
            start(&mut r, 0);
            let half = if apb { 256 } else { 256 * 80 };
            assert_eq!(r.next_deadline(), Some(half));
            r.tick(half - 1);
            assert_eq!(r.read(0xa0), 0);
            assert_eq!(r.next_deadline(), Some(1));
            r.tick(1);
            assert_eq!(r.next_deadline(), Some(half));
            r.tick(half - 1);
            assert_eq!(r.read(0xa0), 0);
            r.tick(1);
            assert_eq!(r.read(0xa0), 1);
            assert_eq!(r.next_deadline(), None);
        }
    }

    #[test]
    fn zero_duration_ends_at_the_first_or_second_half_boundary() {
        for first in [0, 7] {
            let mut r = model();
            configure(&mut r, 0, 1, 3, true);
            let second = if first == 0 { 32767 } else { 0 };
            r.write(ram(0), item(first, second));
            start(&mut r, 0);
            if first != 0 {
                r.tick(20);
                assert_eq!(r.read(0xa0), 0);
                assert_eq!(r.next_deadline(), Some(1));
                r.tick(1);
            }
            assert_eq!(r.read(0xa0), 1);
            assert_eq!(r.read(0xa4), 0, "raw completion latches while masked");
            r.write(0xa8, 1);
            assert_eq!(r.read(0xa4), 1);
            assert_eq!(r.next_deadline(), None);
            r.write(0xac, 1);
            r.write(ram(0), item(2, 0));
            start(&mut r, 0);
            r.tick(5);
            assert_eq!(r.read(0xa0), 0);
            r.tick(1);
            assert_eq!(r.read(0xa0), 1, "a reset pointer starts the next frame");
        }
    }

    #[test]
    fn threshold_interrupts_allow_refilling_a_wrapped_96_word_stream() {
        let mut r = model();
        configure(&mut r, 0, 1, 1, true);
        r.write(0xf0, 3);
        r.write(0xd0, 32);
        r.write(0xa8, 1 | (1 << 24));
        for i in 0..64 {
            r.write(ram(i), item(4, 4));
        }
        start(&mut r, 0);
        r.tick(255);
        assert_eq!(r.read(0xa4), 0);
        r.tick(1);
        assert_eq!(r.read(0xa4), 1 << 24);
        r.write(0xac, 1 << 24);
        for i in 0..32 {
            r.write(ram(i), item(4, 4));
        }
        r.tick(256);
        assert_eq!(r.read(0xa4), 1 << 24);
        r.write(0xac, 1 << 24);
        r.write(ram(32), 0);
        r.tick(255);
        assert_eq!(r.read(0xa4), 0);
        r.tick(1);
        assert_eq!(r.read(0xa4), 1 | (1 << 24));
        assert_eq!(r.next_deadline(), None);
    }

    #[test]
    fn continuous_output_has_an_idle_tick_and_stops_after_eof() {
        let mut r = model();
        configure(&mut r, 0, 1, 1, true);
        r.write(conf1(0), APB | OWNER | IDLE | (1 << 6));
        r.write(0xd0, 0xffff_fe00);
        assert_eq!(r.read(0xd0), 0, "classic has no finite loop-count fields");
        r.write(ram(0), item(2, 3));
        r.write(ram(1), 0);
        start(&mut r, 0);
        r.tick(5);
        assert_eq!(r.read(0xa0), 0);
        assert_eq!(r.next_deadline(), Some(1), "one idle tick between laps");
        r.tick(1);
        assert_eq!(r.next_deadline(), Some(2));
        r.tick(4);
        assert_eq!(r.next_deadline(), Some(1));
        r.write(conf1(0), APB | OWNER | IDLE);
        for i in 0..64 {
            r.write(ram(i), 0);
        }
        assert_eq!(r.read(0xa0), 0);
        r.tick(1);
        assert_eq!(r.read(0xa0), 1);
        assert_eq!(r.next_deadline(), None);
    }

    #[test]
    fn no_wrap_exhaustion_and_a_shrunken_allocation_raise_memory_empty() {
        for shrink in [false, true] {
            let mut r = model();
            configure(&mut r, 0, if shrink { 2 } else { 1 }, 1, true);
            for i in 0..65 {
                r.write(ram(i), item(1, 1));
            }
            start(&mut r, 0);
            if shrink {
                r.tick(128);
                r.write(0x20, (1 << 24) | 1);
                r.tick(1);
            } else {
                r.tick(127);
            }
            assert_eq!(r.read(0xa0), 0);
            r.tick(1);
            assert_eq!(r.read(0xa0), 4, "exhaustion is an error, not TX_END");
            assert_ne!(r.read(0x60) & (1 << 29), 0);
            assert_eq!(r.next_deadline(), None);
        }
    }

    #[test]
    fn pointer_reset_discards_the_old_pulse_deadline() {
        let mut r = model();
        configure(&mut r, 0, 1, 1, true);
        r.write(ram(0), item(10, 0));
        start(&mut r, 0);
        r.tick(5);
        r.write(conf1(0), APB | OWNER | IDLE | (1 << 3));
        assert_eq!(r.next_deadline(), Some(10));
        r.tick(9);
        assert_eq!(r.read(0xa0), 0);
        r.tick(1);
        assert_eq!(r.read(0xa0), 1);
    }

    fn start_rx(r: &mut ClassicRmt, n: u32, thres: u32) {
        // CONF0: 1 block, idle_thres, div 1 (APB source below, so 1 APB tick per RMT tick).
        r.write(0x20 + 8 * n, (1 << 24) | (thres << 8) | 1);
        r.write(conf1(n), APB | OWNER | (1 << 1) | (1 << 2)); // RX_EN | MEM_WR_RST
        r.write(0xa8, 1 << (3 * n + 1));
    }
    fn feed_rx(r: &mut ClassicRmt, level: bool, ticks: u64) {
        let mut lv = [None; 8];
        lv[0] = Some(level);
        r.set_rx_levels(lv);
        r.tick(ticks);
    }

    #[test]
    fn rx_idle_high_low_high_idle_timeout_packs_symbol_and_raises_rx_end() {
        let mut r = model();
        start_rx(&mut r, 0, 10);
        assert_eq!(r.clock(), Some(emu_core::ClockDomain::Apb), "RX alone gates the APB clock on");
        feed_rx(&mut r, true, 2);
        feed_rx(&mut r, false, 3);
        feed_rx(&mut r, true, 2);
        assert_eq!(r.read(0xa0), 0);
        assert_eq!(r.next_deadline(), Some(8), "8 APB ticks to the idle threshold");
        feed_rx(&mut r, true, 8);
        assert_eq!(r.read(ram(0)), 3 | (10 << 16) | (1 << 31));
        assert_eq!(r.read(0xa0), 1 << 1, "RX_END ch0");
        assert_eq!(r.irq_sources(), 1);
        assert_eq!(r.rx_count, 1);
        assert_eq!(r.read(0x60) & 0x3ff, 1, "STATUS waddr past one word");
        assert_eq!(r.read(conf1(0)) & (1 << 1), 0, "RX_EN cleared at the end");
        assert_eq!(r.next_deadline(), None);
        feed_rx(&mut r, false, 5);
        assert_eq!(r.read(ram(1)), 0);
    }

    #[test]
    fn rx_idle_threshold_edge_stop_clears_and_unfed_levels_wait() {
        let mut r = model();
        start_rx(&mut r, 0, 5);
        r.tick(1000);
        assert!(r.rx_active() && r.read(0xa0) == 0, "no level fed: no spurious end");
        feed_rx(&mut r, true, 4);
        assert_eq!(r.read(0xa0), 0);
        feed_rx(&mut r, true, 1);
        assert_eq!(r.read(0xa0), 1 << 1, "the fifth idle tick ends reception");
        assert_eq!(r.read(ram(0)), 0, "no edge, no symbols");

        let mut r = model();
        start_rx(&mut r, 0, 1000);
        feed_rx(&mut r, true, 1);
        feed_rx(&mut r, false, 3);
        r.write(conf1(0), APB | OWNER); // RX_EN cleared
        assert!(!r.rx_active());
        feed_rx(&mut r, true, 9);
        assert_eq!(r.read(0xa0), 0, "stop raises no RX_END");
        assert_eq!(r.read(ram(0)), 0, "the open low half was never closed");
    }

    #[test]
    fn rx_full_block_ends_with_error_and_mem_full_status() {
        let mut r = model();
        start_rx(&mut r, 0, 0); // idle timeout disabled; the 64-word block is the limit
        feed_rx(&mut r, true, 1); // baseline
        let mut level = false;
        for _ in 0..200 {
            if r.rx_count == 1 {
                break;
            }
            feed_rx(&mut r, level, 1);
            level = !level;
        }
        assert_eq!(r.rx_count, 1);
        assert_eq!(r.read(ram(0)), 1 | (1 << 16) | (1 << 31), "low 1, high 1");
        assert_eq!(r.read(0xa0), (1 << 1) | (1 << 2), "RX_END and ERR");
        assert_ne!(r.read(0x60) & (1 << 28), 0, "MEM_FULL");
        assert_eq!(r.read(0x60) & 0x3ff, 64, "writer stopped at the block end");
    }
}
