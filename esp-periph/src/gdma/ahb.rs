//! The AHB GDMA register layout of the C3, the C6 and the P4's AHB-DMA, translated onto the
//! shared (S3) channel model. Each channel block starts at 0x70 + 0xC0 * n and orders its
//! registers conf0, conf1, fifo status, pop/push, link, state, suc_eof, err_eof, dscr, bf0,
//! bf1, pri, peri_sel (IN), with OUT the same at +0x60. The interrupt registers sit in front
//! of the channel blocks and are where the chips differ. The C5's AHB-GDMA v2 keeps those
//! offsets but moves the LINK control bits low and the descriptor address to LINK_ADDR
//! registers (see `AhbLayout::C5`).
use super::{Gdma, GDMA_CHANNELS};
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AhbLayout {
    /// One interrupt block per channel at 0x10 * n with IN and OUT bits interleaved (`IN`/`OUT`
    /// below), MISC_CONF at 0x44 (IDF v5.5.4 soc/esp32c3/register/soc/gdma_reg.h)
    C3,
    /// IN interrupts at 0x10 * n, OUT at 0x30 + 0x10 * n, each in the shared bit order,
    /// MISC_CONF at 0x64 (soc/esp32c6/register/soc/gdma_reg.h; the P4 AHB-DMA the same)
    C6,
    /// AHB-GDMA version 2, as on the ESP32-C5 (`SOC_AHB_GDMA_VERSION 2`, IDF v5.5.4
    /// soc/esp32c5/include/soc/soc_caps.h:193; register map in register/soc/ahb_dma_reg.h).
    /// Every register the C6 has sits at the same offset with the same fields except: LINK
    /// holds only control bits — IN AUTO_RET 0 / STOP 1 / START 2 / RESTART 3 / PARK 4,
    /// OUT STOP 0 / START 1 / RESTART 2 / PARK 3 (ahb_dma_reg.h:1627-1663,1973-2000) — and
    /// the descriptor address is a whole word in IN_LINK_ADDR/OUT_LINK_ADDR at
    /// 0x3ac/0x3b8 + 4 * n (:3637-3697; written by `ahb_dma_ll_rx_set_desc_addr`,
    /// components/hal/esp32c5/include/hal/ahb_dma_ll.h:287). CONF0's burst-enable bit
    /// became DATA_BURST_MODE_SEL (IN [7:6] :1501-1511, OUT [9:8] :1856-1866; the LL maps
    /// burst sizes 4/16/32/64 to modes 0..3, ahb_dma_ll.h:212-232,465-485) — the shared
    /// model stores CONF0 verbatim and never acts on either field, so storage carries
    /// over. FIFO CNT moved [7:2] -> [14:8] (:1549-1555,1904-1910 vs C6 gdma_reg.h CNT
    /// [7:2]); the shared status word always reports a zero count, which reads 0 at
    /// either shift, and the C5 read composes the v2 REMAIN_UNDER_1..4B bits [23:26]
    /// at their header defaults of 1 (ahb_dma_struct.h:484-502,796-814). New v2 registers
    /// (arb weights 0x2dc.., INTR_MEM_* 0x3c4/0x3c8, ARB_TIMEOUT 0x3dc, WEIGHT_EN 0x400,
    /// MODULE_CLK_EN 0x404) are plain storage in the adapter RAM, with the sourced reset
    /// defaults seeded in `new`. The IN/OUT AHBINF_RESP_ERR interrupt bits (IN bit 7
    /// ahb_dma_reg.h:67-73, OUT bit 6 :792-798) assert through `note_resp_err` when the
    /// SoC bus reports an AHB bus fault (descriptor/buffer access), recording addr/id in
    /// RESP_ERR_STATUS0/1 (+0x408/+0x40c, :3824-3839; struct :1204-1238). DONE_DES_ADDR
    /// (+0x410..0x424, :3863-3933) reads the shared channel's EOF descriptor — the last
    /// descriptor the engines publish on completion; per-descriptor DONE pulses on
    /// non-EOF descriptors are not tracked by the shared engine (named residual).
    C5,
    /// AHB-GDMA version 2 as on the ESP32-C61 (`SOC_AHB_GDMA_VERSION 2U`, IDF v5.5.4
    /// soc/esp32c61/include/soc/soc_caps.h:151; register map in
    /// soc/esp32c61/register/soc/ahb_dma_reg.h), verified register-by-register against
    /// the C5 header. Every modelled register sits at its C5 offset with the same
    /// fields (LINK control bits, LINK_ADDR at 0x3ac/0x3b8 + 4n, FIFO status, CONF0,
    /// interrupts including the resp-err bits IN 7 / OUT 6, the v2 storage block from
    /// 0x3c4 with the same reset defaults) except: only two channel pairs exist
    /// (`SOC_GDMA_PAIRS_PER_GROUP_MAX 2`, soc_caps.h:153 — no CH2 registers), and
    /// DONE_DES_ADDR sits inside each channel block at IN +0x40 / OUT +0x40
    /// (IN_CH0 0xb0, OUT_CH0 0x110, ahb_dma_reg.h) rather than at the C5's
    /// 0x410 + 4 * (2n + out). The C61 header also splits two combined C5 storage
    /// registers (WEIGHT_EN_TX/RX, ARB_TIMEOUT_TX/RX at 0x3cc..0x3d8) and renames
    /// IN_PRI to IN_PERI at the same +0x2c offset with the same RX_PRI field;
    /// both are plain storage in the adapter RAM.
    C61,
}

/// The shared model behind one of the AHB layouts. Registers the model does not hold read
/// back what was written.
pub struct GdmaAhb { pub gdma: Gdma, layout: AhbLayout, ram: RegRam,
    /// C5 v2 whole-word descriptor addresses (IN, OUT) from LINK_ADDR; unused by C3/C6.
    link_addr: [[u32; GDMA_CHANNELS]; 2],
    /// C5 v2 INLINK_AUTO_RET (bit 0) per channel, default 1 (ahb_dma_reg.h:1627).
    link_auto_ret: [u32; GDMA_CHANNELS] }

/// The C3's interrupt bit of each shared IN and OUT interrupt bit
const IN: [u32; 7] = [0, 1, 2, 5, 7, 9, 10];
const OUT: [u32; 6] = [3, 4, 6, 8, 11, 12];
fn pack(value: u32, bits: &[u32]) -> u32 {
    bits.iter().enumerate().fold(0, |out, (i, bit)| out | (((value >> i) & 1) << bit))
}
fn unpack(value: u32, bits: &[u32]) -> u32 {
    bits.iter().enumerate().fold(0, |out, (i, bit)| out | (((value >> bit) & 1) << i))
}

impl GdmaAhb {
    /// `addr_base` supplies the high bits of descriptor addresses the LINK registers carry 20 of.
    pub fn new(layout: AhbLayout, addr_base: u32) -> Self {
        let mut gdma = Gdma::new();
        gdma.addr_base = addr_base;
        let mut g = GdmaAhb { gdma, layout, ram: RegRam::new(), link_addr: [[0; GDMA_CHANNELS]; 2], link_auto_ret: [1; GDMA_CHANNELS] };
        if matches!(layout, AhbLayout::C5 | AhbLayout::C61) {
            // Sourced v2 reset defaults (ahb_dma_reg.h): INTR_MEM_END_ADDR defaults to
            // 0xffff_ffff (:3728) and MODULE_CLK_EN's five clock-enable fields default to
            // 7 each (:3768-3822), i.e. 0x7fff. The LL writes INTR_MEM_* itself
            // (ahb_dma_ll_set_default_memory_range, ahb_dma_ll.h:139-140).
            g.ram.write(0x3c8, 0xffff_ffff);
            g.ram.write(0x404, 0x7fff);
            g.ram.write(0x40c, 15 << 1); // RESP_ERR_STATUS1 reset: id field default 15 (ahb_dma_struct.h:1226-1229)
        }
        g
    }
    /// The shared model's offset of a channel-block register (three channels).
    pub fn channel(off: u32) -> Option<u32> {
        // the shared (S3) layout per channel: IN conf0 0x00, conf1 0x04, [int 0x08..0x14], fifo 0x18, pop 0x1c,
        // link 0x20, state 0x24, suc_eof 0x28, err_eof 0x2c, dscr 0x30, bf0 0x34, bf1 0x38, pri 0x44, peri_sel 0x48;
        // OUT the same at +0x60
        const T: [u32; 13] = [0x00, 0x04, 0x18, 0x1c, 0x20, 0x24, 0x28, 0x2c, 0x30, 0x34, 0x38, 0x44, 0x48];
        if !(0x70..0x70 + 3 * 0xc0).contains(&off) { return None; }
        let rel = off - 0x70; let (n, k) = (rel / 0xc0, rel % 0xc0);
        if k <= 0x30 { return Some(n * 0xc0 + T[(k / 4) as usize]); }
        if (0x60..=0x90).contains(&k) { return Some(n * 0xc0 + 0x60 + T[((k - 0x60) / 4) as usize]); }
        None
    }
    /// The shared model's offset of a C6-layout register (the P4 AHB-DMA's too); None for the
    /// registers the model does not hold.
    pub fn map_c6(off: u32) -> Option<u32> {
        if off < 0x30 { return Some((off / 0x10) * 0xc0 + 0x08 + off % 0x10); }
        if off < 0x60 { let o = off - 0x30; return Some((o / 0x10) * 0xc0 + 0x68 + o % 0x10); }
        if off == 0x64 { return Some(0x3c8); }
        Self::channel(off)
    }
    /// Channel pairs of this layout: the C61 has two (`SOC_GDMA_PAIRS_PER_GROUP_MAX 2`),
    /// the rest three. Offsets of a pair the layout does not have fall to plain storage.
    fn channels(&self) -> usize { if self.layout == AhbLayout::C61 { 2 } else { 3 } }
    /// The C3's interrupt block is handled by `read`/`write` before this.
    fn map(&self, off: u32) -> Option<u32> {
        match self.layout {
            AhbLayout::C3 => if off == 0x44 { Some(0x3c8) } else { Self::channel(off) },
            // C5 v2: every C6-mapped register keeps its offset (verified register-by-register
            // against ahb_dma_reg.h — no C6 register moved or vanished); LINK/LINK_ADDR are
            // intercepted in read/write before this map is consulted.
            AhbLayout::C6 | AhbLayout::C5 => Self::map_c6(off),
            // C61 v2: the C6/C5 offsets of pairs 0 and 1, nothing of pair 2 (no CH2
            // registers in the C61 header); MISC_CONF at 0x64 carries over as on the C5.
            AhbLayout::C61 => {
                let n = if off < 0x30 { off / 0x10 } else if (0x30..0x60).contains(&off) { (off - 0x30) / 0x10 }
                    else if off >= 0x70 { (off - 0x70) / 0xc0 } else { 0 };
                if (n as usize) < self.channels() { Self::map_c6(off) } else { None }
            }
        }
    }
    /// (out, channel) of a v2 LINK register: IN_LINK at 0x80 + 0xc0 * n, OUT_LINK at
    /// 0xe0 + 0xc0 * n (C5 ahb_dma_reg.h:1616,1964; C61's header the same offsets).
    fn c5_link(&self, off: u32) -> Option<(bool, usize)> {
        if !(0x80..0x80 + 3 * 0xc0).contains(&off) { return None; }
        let rel = off - 0x80; let (n, k) = ((rel / 0xc0) as usize, rel % 0xc0);
        match k { 0x00 if n < self.channels() => Some((false, n)), 0x60 if n < self.channels() => Some((true, n)), _ => None }
    }
    /// (out, channel) of a DONE_DES_ADDR register: on the C5 at 0x410 + 4 * (2n + out)
    /// (ahb_dma_reg.h:3863-3933, IN_CH0 0x410, OUT_CH0 0x414, IN_CH1 0x418, ...); on
    /// the C61 inside each channel block at IN +0x40 / OUT +0x40 (IN_CH0 0xb0,
    /// OUT_CH0 0x110, IN_CH1 0x170, OUT_CH1 0x1d0).
    fn c5_done_des(&self, off: u32) -> Option<(bool, usize)> {
        if self.layout == AhbLayout::C61 {
            for out in [false, true] {
                let base = if out { 0x110 } else { 0xb0 };
                if (base..base + self.channels() as u32 * 0xc0).contains(&off) && (off - base).is_multiple_of(0xc0) {
                    return Some((out, ((off - base) / 0xc0) as usize));
                }
            }
            return None;
        }
        if (0x410..0x428).contains(&off) && off.is_multiple_of(4) { let i = ((off - 0x410) / 4) as usize; Some((i % 2 == 1, i / 2)) } else { None }
    }
    /// (out, channel) of a v2 FIFO_STATUS register: IN at 0x78 + 0xc0 * n, OUT at 0xd8 + 0xc0 * n
    /// (C5 ahb_dma_reg.h:1527-1530,1882-1885; C61's header the same offsets).
    fn c5_fifo_status(&self, off: u32) -> Option<(bool, usize)> {
        for out in [false, true] {
            let base = if out { 0xd8 } else { 0x78 };
            if (base..base + 3 * 0xc0).contains(&off) && (off - base).is_multiple_of(0xc0) {
                let n = ((off - base) / 0xc0) as usize;
                if n < self.channels() { return Some((out, n)); }
            }
        }
        None
    }
    /// Record an AHB response error (C5 v2): RESP_ERR_STATUS0 = faulting address,
    /// STATUS1 = wr/id/ch_id (ahb_dma_struct.h:1209-1234; ch_id bit 2 set = TX channel),
    /// and the channel's resp-err raw bit at its C5 position (IN bit 7, OUT bit 6 —
    /// which are also the shared model's next free int_raw bits, so the C6-offset
    /// int block mapping exposes them verbatim). Called by the SoC bus on a detected
    /// bus fault; logic faults (cycle, not-owned, length) never reach here.
    pub fn note_resp_err(&mut self, out: bool, wr: bool, ch: usize, addr: u32) {
        if !matches!(self.layout, AhbLayout::C5 | AhbLayout::C61) || ch >= self.channels() { return; }
        self.ram.write(0x408, addr);
        // STATUS1 bit0 is WR ("error is a write request", ahb_dma_reg.h:3824+) —
        // descriptor/buffer reads fault with wr=0, writeback faults with wr=1.
        self.ram.write(0x40c, u32::from(wr) | (15 << 1) | (((ch as u32) | u32::from(out) << 2) << 5));
        if out { self.gdma.out[ch].int_raw |= 1 << 6; } else { self.gdma.inp[ch].int_raw |= 1 << 7; }
    }
    /// (out, channel) of a v2 LINK_ADDR register: IN at 0x3ac + 4 * n, OUT at 0x3b8 + 4 * n
    /// (C5 ahb_dma_reg.h:3637-3697; on the C61 only n < 2 exist).
    fn c5_link_addr(&self, off: u32) -> Option<(bool, usize)> {
        if (0x3ac..0x3b8).contains(&off) && off.is_multiple_of(4) { let n = ((off - 0x3ac) / 4) as usize; if n < self.channels() { return Some((false, n)); } }
        else if (0x3b8..0x3c4).contains(&off) && off.is_multiple_of(4) { let n = ((off - 0x3b8) / 4) as usize; if n < self.channels() { return Some((true, n)); } }
        None
    }
}

impl Device for GdmaAhb {
    fn read(&mut self, off: u32) -> u32 {
        if matches!(self.layout, AhbLayout::C5 | AhbLayout::C61) {
            if let Some((out, ch)) = self.c5_link_addr(off) { return self.link_addr[out as usize][ch]; }
            if let Some((out, ch)) = self.c5_link(off) {
                // LINK reads back AUTO_RET (IN only) and PARK = channel idle (the WT
                // STOP/START/RESTART bits read 0); same PARK convention as AhbDmaV2.
                let running = if out { self.gdma.out[ch].running } else { self.gdma.inp[ch].running };
                return if out { u32::from(!running) << 3 } else { self.link_auto_ret[ch] | (u32::from(!running) << 4) };
            }
            if let Some((out, ch)) = self.c5_done_des(off) {
                // Last completed (EOF) descriptor, published by the shared engines.
                return if out { self.gdma.out[ch].eof_desc } else { self.gdma.inp[ch].eof_desc };
            }
            if let Some((out, ch)) = self.c5_fifo_status(off) {
                // V2 FIFO status: FULL 0 (the modelled count is 0), EMPTY follows the
                // shared model (IN always empty; OUT empty unless a channel holds a
                // descriptor), CNT [14:8] = 0, REMAIN_UNDER_1..4B [23:26] at their
                // header defaults of 1 (ahb_dma_struct.h:461-502,782-814).
                let empty = if out { !(self.gdma.out[ch].running && self.gdma.out[ch].desc != 0) } else { true };
                return (u32::from(empty) << 1) | (0xf << 23);
            }
        }
        if self.layout == AhbLayout::C3 && off < 0x30 {
            let (inp, out) = (&self.gdma.inp[(off / 0x10) as usize], &self.gdma.out[(off / 0x10) as usize]);
            let raw = pack(inp.int_raw, &IN) | pack(out.int_raw, &OUT);
            let ena = pack(inp.int_ena, &IN) | pack(out.int_ena, &OUT);
            return match off % 0x10 { 0 => raw, 4 => raw & ena, 8 => ena, _ => 0 };
        }
        match self.map(off) { Some(o) => self.gdma.read(o), None => self.ram.read(off) }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        if matches!(self.layout, AhbLayout::C5 | AhbLayout::C61) {
            if let Some((out, ch)) = self.c5_link_addr(off) { self.link_addr[out as usize][ch] = v; return WriteEffect::NONE; }
            if let Some((out, ch)) = self.c5_link(off) {
                // v2 control bits (IN: AUTO_RET 0, STOP 1, START 2, RESTART 3; OUT: STOP 0,
                // START 1, RESTART 2) over the LINK_ADDR word, translated to the shared
                // model's high-bit LINK (the AhbDmaV2 translation, at C6/C5 offsets).
                let addr = self.link_addr[out as usize][ch];
                // Legacy fallback: the cross-chip DMA tests (tests/aes_dma.rs,
                // tests/sha_dma.rs, included by the C5 wrappers) still program LINK
                // C6-style (IN START bit 22, OUT bit 21, address in [19:0]). Accept that
                // only when no LINK_ADDR was written — real C5 firmware always writes
                // LINK_ADDR first (ahb_dma_ll_rx_set_desc_addr) — so it never fires for it.
                let legacy = addr == 0 && if out { v & (3 << 21) != 0 } else { v & (3 << 22) != 0 };
                let (stop, start, restart) = if legacy {
                    if out { (0, (v >> 21) & 1, (v >> 22) & 1) } else { (0, (v >> 22) & 1, (v >> 23) & 1) }
                } else if out { (v & 1, (v >> 1) & 1, (v >> 2) & 1) } else { (v >> 1 & 1, v >> 2 & 1, v >> 3 & 1) };
                let addr = if legacy { self.gdma.addr_base | (v & 0xf_ffff) } else { addr };
                self.link_auto_ret[ch] = v & 1;
                if legacy {
                    let s = if out { 20 } else { 21 };
                    let shared = ch as u32 * 0xc0 + if out { 0x80 } else { 0x20 };
                    self.gdma.write(shared, (addr & 0xf_ffff) | stop << s | start << (s + 1) | restart << (s + 2));
                } else if out {
                    let c = &mut self.gdma.out[ch];
                    c.link = addr & 0xf_ffff;
                    if start != 0 || restart != 0 { c.desc = addr; c.buf_pos = 0; c.running = true; }
                    if stop != 0 { c.running = false; }
                } else {
                    {
                        let r = &mut self.gdma.inp[ch];
                        r.link = addr & 0xf_ffff;
                        if start != 0 || restart != 0 { r.desc = addr; r.buf_pos = 0; r.rx_eof_pos = 0; r.running = true; }
                        if stop != 0 { r.running = false; }
                    }
                    self.gdma.refresh_adc_in_armed();
                }
                return WriteEffect::NONE;
            }
        }
        if self.layout == AhbLayout::C3 && off < 0x30 {
            let n = (off / 0x10) as usize;
            let (input, output) = (unpack(v, &IN), unpack(v, &OUT));
            let g = &mut self.gdma;
            match off % 0x10 {
                8 => { g.inp[n].int_ena = input; g.out[n].int_ena = output; }
                0 | 12 => { g.inp[n].int_raw &= !input; g.out[n].int_raw &= !output; }
                _ => {}
            }
            return WriteEffect::NONE;
        }
        match self.map(off) { Some(o) => self.gdma.write(o, v), None => self.ram.write(off, v) }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { Device::irq_sources(&self.gdma) }
    fn debug(&mut self, on: bool) { self.gdma.dbg = on; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c3_packs_interrupts_and_c6_splits_them() {
        let mut c3 = GdmaAhb::new(AhbLayout::C3, 0x3fc0_0000);
        c3.write(0x18, (1 << 1) | (1 << 4));                   // INT_ENA_CH1: IN_SUC_EOF, OUT_EOF
        assert_eq!((c3.gdma.inp[1].int_ena, c3.gdma.out[1].int_ena), (1 << 1, 1 << 1));
        c3.gdma.out[1].int_raw = 1 << 1;
        assert_eq!((c3.read(0x10), c3.read(0x14)), (1 << 4, 1 << 4));
        c3.write(0x1c, 1 << 4);                                 // INT_CLR_CH1
        assert_eq!(c3.gdma.out[1].int_raw, 0);
        c3.write(0x44, 7);                                      // MISC_CONF
        assert_eq!(c3.gdma.misc, 7);

        let mut c6 = GdmaAhb::new(AhbLayout::C6, 0x4080_0000);
        c6.write(0x18, 1 << 1);                                 // IN_INT_ENA_CH1
        c6.write(0x48, 1 << 1);                                 // OUT_INT_ENA_CH1
        assert_eq!((c6.gdma.inp[1].int_ena, c6.gdma.out[1].int_ena), (1 << 1, 1 << 1));
        c6.write(0x64, 7);                                      // MISC_CONF
        assert_eq!(c6.gdma.misc, 7);
        // OUT_LINK_CH2 START: the descriptor address takes the layout's high bits
        c6.write(0x70 + 2 * 0xc0 + 0x70, (1 << 21) | 0x1_2340);
        assert_eq!((c6.gdma.out[2].running, c6.gdma.out[2].desc), (true, 0x4081_2340));
    }

    /// C5 v2: LINK_ADDR carries the whole descriptor word, LINK only the low control bits;
    /// the C6 offsets/registers around them are unchanged, and a never-written LINK_ADDR
    /// still accepts the legacy C6 LINK programming the cross-chip tests use.
    #[test]
    fn c5_v2_link_addr_and_control_bits() {
        let mut g = GdmaAhb::new(AhbLayout::C5, 0x4080_0000);
        assert_eq!(g.read(0x80), (1 << 4) | 1, "IN_LINK reset: AUTO_RET + PARK");
        g.write(0x3ac, 0x4081_2340);                            // IN_LINK_ADDR_CH0
        assert_eq!(g.read(0x3ac), 0x4081_2340);
        g.write(0x80, (1 << 2) | 1);                            // IN_LINK: START (AUTO_RET kept, as the LL's RMW does)
        assert_eq!((g.gdma.inp[0].running, g.gdma.inp[0].desc), (true, 0x4081_2340));
        assert_eq!(g.read(0x80), 1, "running: AUTO_RET stored, PARK clear");
        g.write(0x80, 1 << 1);                                  // STOP
        assert!(!g.gdma.inp[0].running);
        g.write(0x3b8, 0x4080_4000);                            // OUT_LINK_ADDR_CH0
        g.write(0xe0, 1 << 1);                                  // OUT_LINK: START
        assert_eq!((g.gdma.out[0].running, g.gdma.out[0].desc), (true, 0x4080_4000));
        assert_eq!(g.read(0xe0), 0, "OUT running: PARK clear");
        g.write(0xe0, 1);                                       // OUT STOP
        assert!(!g.gdma.out[0].running);
        assert_eq!(g.read(0xe0), 1 << 3, "OUT parked");
        // CONF0 burst-mode-select is plain storage (IN [7:6], OUT [9:8] of CONF0).
        g.write(0x70, 3 << 6); g.write(0xd0, 2 << 8);
        assert_eq!((g.read(0x70) >> 6) & 3, 3);
        assert_eq!((g.read(0xd0) >> 8) & 3, 2);
        // FIFO CNT reads 0 at the v2 shift [14:8] (shared status word; see enum doc).
        assert_eq!((g.read(0x78) >> 8) & 0x7f, 0);
        assert_eq!((g.read(0xd8) >> 8) & 0x7f, 0);
        // New v2 storage registers + seeded defaults.
        assert_eq!(g.read(0x404), 0x7fff, "MODULE_CLK_EN reset");
        assert_eq!(g.read(0x3c8), 0xffff_ffff, "INTR_MEM_END_ADDR reset");
        g.write(0x2dc, 9); g.write(0x400, 1); g.write(0x3dc, 0x1234);
        assert_eq!((g.read(0x2dc), g.read(0x400), g.read(0x3dc)), (9, 1, 0x1234));
        // Legacy C6-style LINK (cross-chip tests) with LINK_ADDR never written.
        let mut g = GdmaAhb::new(AhbLayout::C5, 0x4080_0000);
        g.write(0xe0, (1 << 21) | 0x1_2340);
        assert_eq!((g.gdma.out[0].running, g.gdma.out[0].desc), (true, 0x4081_2340));
    }

    /// C61 v2: LINK_ADDR/LINK/FIFO at the C5 offsets, but only two channel pairs and
    /// DONE_DES_ADDR inside each channel block (IN +0x40 / OUT +0x40); pair-2 offsets
    /// are plain storage and never start a channel.
    #[test]
    fn c61_v2_two_pairs_done_des_in_block() {
        let mut g = GdmaAhb::new(AhbLayout::C61, 0x4080_0000);
        assert_eq!(g.read(0x80), (1 << 4) | 1, "IN_LINK reset: AUTO_RET + PARK");
        g.write(0x3ac, 0x4081_2340);                            // IN_LINK_ADDR_CH0
        g.write(0x80, (1 << 2) | 1);                            // IN_LINK START
        assert_eq!((g.gdma.inp[0].running, g.gdma.inp[0].desc), (true, 0x4081_2340));
        g.write(0x3b8 + 4, 0x4080_4000);                        // OUT_LINK_ADDR_CH1
        g.write(0xe0 + 0xc0, 1 << 1);                           // OUT_LINK_CH1 START
        assert_eq!((g.gdma.out[1].running, g.gdma.out[1].desc), (true, 0x4080_4000));
        // DONE_DES_ADDR: C61 block offsets read the EOF descriptor; the C5's
        // 0x410 block is plain storage here.
        g.gdma.inp[0].eof_desc = 0x4081_1000; g.gdma.out[1].eof_desc = 0x4080_2000;
        assert_eq!((g.read(0xb0), g.read(0x110 + 0xc0)), (0x4081_1000, 0x4080_2000));
        g.write(0x410, 0xdead_beef);
        assert_eq!(g.read(0x410), 0xdead_beef);
        // No pair 2: CH2 LINK_ADDR/LINK writes are storage, channel 2 stays idle.
        g.write(0x3ac + 8, 0x4080_9000);
        g.write(0x80 + 2 * 0xc0, (1 << 2) | 1);
        assert!(!g.gdma.inp[2].running);
        g.write(0x70 + 2 * 0xc0, 1 << 2);                       // IN_CONF0_CH2 storage
        assert_eq!(g.read(0x70 + 2 * 0xc0), 1 << 2);
        assert_eq!(g.gdma.inp[2].conf0, 0);
        assert_eq!(g.read(0x404), 0x7fff, "MODULE_CLK_EN reset");
    }

    /// A register outside the model reads back on its own: before the shared adapter the C3
    /// kept it in the model's spare storage, where it aliased IN_DSCR_BF0_CH0.
    #[test]
    fn unmapped_registers_do_not_alias_channel_registers() {
        for layout in [AhbLayout::C3, AhbLayout::C6] {
            let mut g = GdmaAhb::new(layout, 0);
            g.write(0x34, 0xdead_beef);
            g.write(0x6c, 0x1234_5678);
            assert_eq!(g.read(0x94), 0, "IN_DSCR_BF0_CH0");
            assert_eq!(g.read(0x6c), 0x1234_5678);
            if layout == AhbLayout::C3 { assert_eq!(g.read(0x34), 0xdead_beef); }
        }
    }
}
