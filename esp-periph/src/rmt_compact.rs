use crate::{Device, RegRam, Rmt, WriteEffect};
use emu_core::ClockDomain;

/// The C3/C6 RMT: the S3's transmitter IP with two TX and two RX channels (hardware 2/3) on a
/// compacted register map. The TX channels' CONF0 bits and the interrupt bits the model raises
/// (TX_END n, TX_THR 8+n) are the same, so this only maps offsets onto the shared model.
/// RX differences translated here: mem_size sits at [25:23] not [27:24]
/// (esp32c3/register/soc/rmt_reg.h:219-224, esp32c6/register/soc/rmt_reg.h:321-327);
/// STATUS waddr/raddr are 9-bit fields based at the channel's own 48-word block
/// (esp32c3 rmt_reg.h:489-505, esp32c6 rmt_reg.h:662-698); the 192-word RAM window holds
/// RX blocks at words 96/144, under the shared model's 192/240; and the interrupt bank
/// packs RX_END at bits 2/3 and RX_THR at 10/11 (esp32c3 rmt_reg.h:559-627,
/// esp32c6 rmt_reg.h:760-860) where the shared model uses 16+n / 24+n.
pub struct RmtCompact {
    pub rmt: Rmt,
    ram: RegRam,
}
impl RmtCompact {
    pub fn new(cpu_hz: u64) -> Self {
        RmtCompact {
            rmt: Rmt::new(cpu_hz),
            ram: RegRam::new(),
        }
    }
    /// As `new`, with the chip's APB clock (see `Rmt::new_with_clock`).
    pub fn new_with_clock(cpu_hz: u64, apb_hz: u64) -> Self {
        RmtCompact {
            rmt: Rmt::new_with_clock(cpu_hz, apb_hz),
            ram: RegRam::new(),
        }
    }
    /// Feed routed-pin levels per RX channel (index 0 = hardware channel 2). The C3/C6 buses
    /// do not call this yet, so compact RX stays register-level there (see crate report).
    pub fn set_rx_levels(&mut self, levels: [Option<bool>; 4]) {
        self.rmt.set_rx_levels(levels)
    }
    fn map(off: u32) -> Option<u32> {
        Some(match off {
            0x00 | 0x04 => off,                 // CH0/1 DATA (TX)
            0x08 | 0x0c => 0x10 + (off - 0x08), // CH2/3 DATA (RX, read-only in the shared model)
            0x10 | 0x14 => 0x20 + (off - 0x10), // CH0/1 CONF0 (TX)
            0x18 | 0x20 => 0x30 + (off - 0x18), // CH2/3 CONF0 (RX; mem_size translated in read/write)
            0x1c | 0x24 => 0x34 + (off - 0x1c), // CH2/3 CONF1 (RX)
            0x28 | 0x2c => 0x50 + (off - 0x28), // CH0/1 STATUS
            0x30 | 0x34 => 0x60 + (off - 0x30), // CH2/3 STATUS (pointers translated in read)
            0x38 => 0x70,
            0x3c => 0x74,
            0x40 => 0x78,
            0x44 => 0x7c,                       // INT_RAW / ST / ENA / CLR (bits translated)
            0x48 | 0x4c => 0x80 + (off - 0x48), // CH0/1 CARRIER_DUTY
            0x50 | 0x54 => 0x90 + (off - 0x50), // CH2/3 RX_CARRIER_RM
            0x58 | 0x5c => 0xa0 + (off - 0x58), // CH0/1 TX_LIM
            0x60 | 0x64 => 0xb0 + (off - 0x60), // CH2/3 RX_LIM (esp32c3 rmt_reg.h:998-1012)
            0x68 => 0xc0,
            0x6c => 0xc4,
            0x70 => 0xc8, // SYS_CONF, TX_SIM, REF_CNT_RST
            // Symbol memory, 48 words per channel: compact RX blocks (words 96+) ride on the
            // shared model's RX half (words 192+), so the window is piecewise.
            0x400..=0x6fc => { let w = (off - 0x400) / 4; 0x800 + (w + if w >= 96 { 96 } else { 0 }) * 4 },
            _ => return None,
        })
    }
    fn rx_conf0_to_shared(v: u32) -> u32 {
        (v & !(0x7 << 23) & !(0xf << 24)) | (((v >> 23) & 7) << 24)
    }
    fn rx_conf0_to_compact(v: u32) -> u32 {
        (v & !(0x7 << 23) & !(0xf << 24)) | (((v >> 24) & 7) << 23)
    }
    fn rx_status_to_compact(v: u32) -> u32 {
        let waddr = v & 0x3ff;
        let raddr = (v >> 11) & 0x3ff;
        (v & !(0x3ff | (0x3ff << 11))) | ((raddr.saturating_sub(96) & 0x1ff) << 12) | (waddr.saturating_sub(96) & 0x1ff)
    }
    fn int_to_compact(v: u32) -> u32 {
        (v & ((1 << 0) | (1 << 1) | (0x3f << 4) | (3 << 8) | (3 << 12))) | (((v >> 16) & 3) << 2) | (((v >> 24) & 3) << 10)
    }
    fn int_to_shared(v: u32) -> u32 {
        (v & ((1 << 0) | (1 << 1) | (0x3f << 4) | (3 << 8) | (3 << 12))) | (((v >> 2) & 3) << 16) | (((v >> 10) & 3) << 24)
    }
}
impl Device for RmtCompact {
    fn read(&mut self, off: u32) -> u32 {
        if matches!(off, 0x18 | 0x20) {
            return Self::rx_conf0_to_compact(self.rmt.read(Self::map(off).unwrap()));
        }
        if matches!(off, 0x30 | 0x34) {
            return Self::rx_status_to_compact(self.rmt.read(Self::map(off).unwrap()));
        }
        if matches!(off, 0x38 | 0x3c | 0x40) {
            return Self::int_to_compact(self.rmt.read(Self::map(off).unwrap()));
        }
        match Self::map(off) {
            Some(o) => self.rmt.read(o),
            None => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if matches!(off, 0x18 | 0x20) {
            self.rmt.write(Self::map(off).unwrap(), Self::rx_conf0_to_shared(v));
        } else if matches!(off, 0x40 | 0x44) {
            self.rmt.write(Self::map(off).unwrap(), Self::int_to_shared(v));
        } else {
            match Self::map(off) {
                Some(o) => self.rmt.write(o, v),
                None => self.ram.write(off, v),
            }
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        self.rmt.irq() as u64
    }
    fn clock(&self) -> Option<ClockDomain> {
        Some(ClockDomain::Cpu)
    }
    fn tick(&mut self, cycles: u64) {
        self.rmt.tick(cycles)
    }
    /// A channel mid-transmission raises TX_END/TX_THR from its own symbol clock: while one
    /// runs, time may only be skipped one symbol at a time (the shortest WS2812 symbol is
    /// 0.4 µs; 32 cycles is under that at any RMT divider the led_strip driver uses).
    fn has_deadline(&self) -> bool {
        true
    }
    fn next_deadline(&self) -> Option<u64> {
        Some(if self.rmt.is_running() {
            32
        } else {
            u64::MAX
        })
    }
}

#[cfg(test)]
mod rx_tests {
    use super::*;
    #[test]
    fn compact_rx_registers_status_and_memory_match_the_shared_model() {
        let mut c = RmtCompact::new(160_000_000); // 2 CPU cycles per APB/RMT tick at div 1
        // CH2: mem_size 1 at compact [25:23], idle_thres 10 at [22:8], div 1 (esp32c3 rmt_reg.h:206-236).
        Device::write(&mut c, 0x18, (1 << 23) | (10 << 8) | 1);
        assert_eq!(Device::read(&mut c, 0x18), (1 << 23) | (10 << 8) | 1, "mem_size round-trips at the compact shift");
        Device::write(&mut c, 0x1c, (1 << 3) | 1); // MEM_OWNER=HW, RX_EN
        Device::write(&mut c, 0x40, 1 << 2);       // compact RX_END ch2 enable (bit 2)
        let feed = |c: &mut RmtCompact, level: bool, ticks: u64| {
            c.set_rx_levels([Some(level), None, None, None]);
            Device::tick(c, ticks * 2);
        };
        feed(&mut c, true, 2);
        feed(&mut c, false, 3);
        feed(&mut c, true, 10); // high half closes at the edge; idle from that edge reaches 10 in this same feed's tail? no: see below
        // The 10-tick high feed is one snapshot: the edge to high closed the low half (3),
        // then idle counted 10 from the edge and timed out, packing high=10.
        assert_eq!(Device::read(&mut c, 0x580), 3 | (10 << 16) | (1 << 31), "compact word 96 = shared RX word 192");
        assert_eq!(Device::read(&mut c, 0x38) & (1 << 2), 1 << 2, "compact RX_END bit 2");
        assert_eq!(Device::read(&mut c, 0x30) & 0x1ff, 97, "compact waddr = 96 + 1 word");
        assert_eq!(Device::read(&mut c, 0x3c) & (1 << 2), 1 << 2, "masked status follows the enable");
        assert_eq!(c.irq_sources(), 1);
        Device::write(&mut c, 0x44, 1 << 2);
        assert_eq!(Device::read(&mut c, 0x38), 0, "compact CLR reaches the shared bit");
    }
}
