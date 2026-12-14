use super::{DmaDesc, GdmaInCh};
use emu_core::{Bus, Fault};
pub const GDMA_DESCRIPTOR_STEP_BUDGET: usize = 4096;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DmaDescriptorWord {
    Control,
    Buffer,
    Next,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DmaDescriptorFault {
    Read { descriptor: u32, word: DmaDescriptorWord, fault: Fault },
    BufferRead { descriptor: u32, address: u32, fault: Fault },
    BufferWrite { descriptor: u32, address: u32, fault: Fault },
    Writeback { descriptor: u32, fault: Fault },
    NotOwned { descriptor: u32 },
    Cycle { descriptor: u32 },
    StepBudgetExceeded { budget: usize },
    PayloadTooShort { expected: usize, actual: usize },
    InvalidDescriptor { descriptor: u32 },
}

impl DmaDescriptorFault {
    /// (faulting address, wr) for an AHB response error: descriptor/buffer reads fault
    /// with wr=0, buffer writes and descriptor write-backs with wr=1 (the C5 v2 mapping
    /// in `GdmaAhb::note_resp_err`). Descriptor-logic faults (not-owned, invalid, cycle,
    /// budget, payload length) were never bus accesses and return None.
    pub fn resp_err_addr(&self) -> Option<(u32, bool)> {
        match self {
            Self::Read { descriptor, word, .. } => Some((descriptor.wrapping_add(match word {
                DmaDescriptorWord::Control => 0, DmaDescriptorWord::Buffer => 4, DmaDescriptorWord::Next => 8 }), false)),
            Self::BufferRead { address, .. } => Some((*address, false)),
            Self::BufferWrite { address, .. } => Some((*address, true)),
            Self::Writeback { descriptor, .. } => Some((*descriptor, true)),
            _ => None,
        }
    }
}

/// The one GDMA descriptor reader shared by every DMA user (I2S RX/TX, LCD_CAM, SPI2, crypto).
/// Bound work even when guest descriptors make no progress. Streaming rings are valid: the
/// bound applies to one pump call, not the lifetime of an I2S or LCD channel. Each read
/// charges one step; reads past `budget` fail with `StepBudgetExceeded` without touching memory.
pub struct DescriptorWalk { pub remaining: usize, budget: usize }
impl DescriptorWalk {
    pub fn new(budget: usize) -> Self { Self { remaining: budget, budget } }
    /// Read a descriptor through the guest bus (DMA accesses are unpriced).
    pub fn read(&mut self, bus: &mut impl Bus, addr: u32) -> Result<(u32, DmaDesc), DmaDescriptorFault> {
        if self.remaining == 0 { return Err(DmaDescriptorFault::StepBudgetExceeded { budget: self.budget }); }
        self.remaining -= 1;
        try_dma_desc(bus, addr)
    }
    /// Read a descriptor from any word source, for callers that hold DMA memory outside a `Bus`.
    /// Same budget, decoding and faults as `read`; returns DW0 unmodified for write-back.
    pub fn read_with(&mut self, addr: u32, mut word: impl FnMut(u32) -> Result<u32, Fault>) -> Result<(u32, DmaDesc), DmaDescriptorFault> {
        if self.remaining == 0 { return Err(DmaDescriptorFault::StepBudgetExceeded { budget: self.budget }); }
        self.remaining -= 1;
        let mut word = |offset, kind| word(addr.wrapping_add(offset))
            .map_err(|fault| DmaDescriptorFault::Read { descriptor: addr, word: kind, fault });
        let dw0 = word(0, DmaDescriptorWord::Control)?;
        let (buf, next) = (word(4, DmaDescriptorWord::Buffer)?, word(8, DmaDescriptorWord::Next)?);
        Ok((dw0, DmaDesc::decode(addr, dw0, buf, next)))
    }
}

/// Read a descriptor through the same decoder as the infallible host-memory API.
fn try_dma_desc(bus: &mut impl Bus, addr: u32) -> Result<(u32, DmaDesc), DmaDescriptorFault> {
    let mut word = |offset, word| bus.read32_unpriced(addr.wrapping_add(offset))
        .map_err(|fault| DmaDescriptorFault::Read { descriptor: addr, word, fault });
    let dw0 = word(0, DmaDescriptorWord::Control)?;
    let (buf, next) = (word(4, DmaDescriptorWord::Buffer)?, word(8, DmaDescriptorWord::Next)?);
    Ok((dw0, DmaDesc::decode(addr, dw0, buf, next)))
}

impl GdmaInCh {
    pub fn fail_receive(&mut self, irq_changed: &mut bool) {
        let before = self.int_raw;
        self.running = false;
        self.int_raw |= 1 << 3; // IN_DSCR_ERR
        *irq_changed |= self.int_raw != before;
    }

    /// Scatter input and publish both completion and descriptor-error interrupt changes.
    pub fn receive(&mut self, bus: &mut impl Bus, data: &[u8], eof_bytes: Option<u32>, finish: bool,
        is_periph: impl Fn(u32) -> bool, irq_changed: &mut bool) -> bool {
        self.receive_detailed(bus, data, eof_bytes, finish, is_periph, irq_changed).is_ok()
    }

    /// `receive` with the fault kept: a bus fault on a descriptor read, buffer write or
    /// write-back surfaces as the matching `DmaDescriptorFault` (see `resp_err_addr`) so a
    /// bus that records AHB response errors (C5 v2) can log addr/wr; the interrupt and
    /// channel-state effects are exactly `receive`'s.
    pub fn receive_detailed(&mut self, bus: &mut impl Bus, data: &[u8], eof_bytes: Option<u32>, finish: bool,
        is_periph: impl Fn(u32) -> bool, irq_changed: &mut bool) -> Result<(), DmaDescriptorFault> {
        let before = self.int_raw;
        let result = self.scatter_detailed(bus, data, eof_bytes, finish, is_periph);
        if result.is_err() { self.fail_receive(irq_changed); }
        *irq_changed |= self.int_raw != before;
        result
    }

    /// Streaming scatter for a continuous peripheral source (the APB SARADC DIGI FIFO): fill
    /// descriptors one by one, closing each full one with IN_DONE and, when that descriptor's
    /// own SUC_EOF bit is set, IN_SUC_EOF (the ADC driver's buffer-complete signal, set on the
    /// last descriptor of each group by `adc_hal_dma_desc` in IDF's adc_hal.c). A partially
    /// filled descriptor stays pending for the next service opportunity. Same owner, budget
    /// and MMIO-destination rules as `scatter`.
    pub fn receive_streaming(&mut self, bus: &mut impl Bus, data: &[u8],
        is_periph: impl Fn(u32) -> bool, irq_changed: &mut bool) -> bool {
        self.receive_streaming_detailed(bus, data, is_periph, irq_changed).is_ok()
    }

    /// `receive_streaming` with the fault kept (see `receive_detailed`).
    pub fn receive_streaming_detailed(&mut self, bus: &mut impl Bus, data: &[u8],
        is_periph: impl Fn(u32) -> bool, irq_changed: &mut bool) -> Result<(), DmaDescriptorFault> {
        let before = self.int_raw;
        let result = self.scatter_mode_detailed(bus, data, None, false, true, is_periph);
        if result.is_err() { self.fail_receive(irq_changed); }
        *irq_changed |= self.int_raw != before;
        result
    }

    /// ADC DIGI frame scatter: the frame boundary is the ADC controller's
    /// EOF_NUM count (`frame_bytes` already drained words), not a descriptor
    /// SUC_EOF bit -- IDF's `adc_hal_digi_dma_link` builds every descriptor
    /// with suc_eof=0 and the driver ISR keys on IN_SUC_EOF at each EOF_NUM
    /// frame. A descriptor that fills mid-frame closes with IN_DONE only;
    /// the descriptor (or partial descriptor) carried to the frame boundary
    /// closes with IN_DONE|IN_SUC_EOF and is reported as `eof_desc`. A
    /// descriptor carrying its own SUC_EOF bit still EOFs on completion
    /// (the two signals union in the streaming scatter). A zero frame
    /// (EOF_NUM unset) falls back to the streaming suc_eof-bit rule alone.
    pub fn receive_adc_frame(&mut self, bus: &mut impl Bus, data: &[u8], frame_bytes: u32,
        is_periph: impl Fn(u32) -> bool, irq_changed: &mut bool) -> bool {
        if frame_bytes == 0 { return self.receive_streaming(bus, data, is_periph, irq_changed); }
        let before = self.int_raw;
        let result = self.scatter_mode_detailed(bus, data, Some(frame_bytes), false, true, is_periph);
        if result.is_err() { self.fail_receive(irq_changed); }
        *irq_changed |= self.int_raw != before;
        result.is_ok()
    }

    /// Hand a filled or EOF-ended IN descriptor back to the CPU (its length, owner, SUC_EOF) and
    /// move the channel to the next one. False when the write-back faults.
    pub fn close(&mut self, bus: &mut impl Bus, dw0: u32, next: u32, eof: bool) -> bool {
        self.close_detailed(bus, dw0, next, eof).is_ok()
    }

    /// `close` with the fault kept: a faulting write-back is `Writeback { descriptor, .. }`.
    pub fn close_detailed(&mut self, bus: &mut impl Bus, dw0: u32, next: u32, eof: bool) -> Result<(), DmaDescriptorFault> {
        let v = (dw0 & !(0xfff << 12) & !(3 << 30)) | (self.buf_pos << 12) | if eof { 1 << 30 } else { 0 };
        bus.write32_unpriced(self.desc, v).map_err(|fault| DmaDescriptorFault::Writeback { descriptor: self.desc, fault })?;
        self.int_raw |= 1 << 0;                                                  // IN_DONE
        self.etm_fires[0] = self.etm_fires[0].saturating_add(1);
        if eof { self.int_raw |= 1 << 1; self.eof_desc = self.desc; self.rx_eof_pos = 0; self.etm_fires[1] = self.etm_fires[1].saturating_add(1); }                  // IN_SUC_EOF
        self.desc = next; self.buf_pos = 0;
        Ok(())
    }

    /// Shared camera/crypto receive path. A malformed destination never reports successful EOF.
    pub fn scatter(&mut self, bus: &mut impl Bus, data: &[u8], eof_bytes: Option<u32>, finish: bool, is_periph: impl Fn(u32) -> bool) -> bool {
        self.scatter_detailed(bus, data, eof_bytes, finish, is_periph).is_ok()
    }

    /// `scatter` with the fault kept (see `receive_detailed`).
    pub fn scatter_detailed(&mut self, bus: &mut impl Bus, data: &[u8], eof_bytes: Option<u32>, finish: bool, is_periph: impl Fn(u32) -> bool) -> Result<(), DmaDescriptorFault> {
        self.scatter_mode_detailed(bus, data, eof_bytes, finish, false, is_periph)
    }

    fn scatter_mode_detailed(&mut self, bus: &mut impl Bus, data: &[u8], eof_bytes: Option<u32>, finish: bool, suc_eof_flags: bool, is_periph: impl Fn(u32) -> bool) -> Result<(), DmaDescriptorFault> {
        let mut pos = 0usize;
        let mut walk = DescriptorWalk::new(GDMA_DESCRIPTOR_STEP_BUDGET);
        while pos < data.len() || (finish && self.rx_eof_pos != 0) {
            let mut r = *self;
            // IDF v5.5.4 soc/gdma_reg.h: IN_DSCR_EMPTY bit 4 means data remains
            // but there is no more inlink; CHECK_OWNER is bit 12.
            if r.desc == 0 {
                // Belt-and-braces: a live receive with no descriptor must still have data left.
                if pos < data.len() { self.int_raw |= 1 << 4; }
                return Err(DmaDescriptorFault::InvalidDescriptor { descriptor: 0 });
            }
            let (control, d) = walk.read(bus, r.desc)?;
            if r.conf1 & (1 << 12) != 0 && !d.owner_dma { return Err(DmaDescriptorFault::NotOwned { descriptor: r.desc }); }
            if d.size == 0 || r.buf_pos > d.size { return Err(DmaDescriptorFault::InvalidDescriptor { descriptor: r.desc }); }
            let Some(until_eof) = eof_bytes.unwrap_or(u32::MAX).checked_sub(r.rx_eof_pos).filter(|n| *n != 0) else {
                return Err(DmaDescriptorFault::PayloadTooShort { expected: eof_bytes.unwrap_or(u32::MAX) as usize, actual: r.rx_eof_pos as usize });
            };
            let n = (d.size - r.buf_pos).min(until_eof) as usize;
            let n = n.min(data.len() - pos);
            let Some(dest) = d.buf.checked_add(r.buf_pos) else { return Err(DmaDescriptorFault::InvalidDescriptor { descriptor: d.addr }); };
            let Some(end) = dest.checked_add(n as u32) else { return Err(DmaDescriptorFault::InvalidDescriptor { descriptor: d.addr }); };
            // DMA buffers are memory, never MMIO.
            if n != 0 && (is_periph(dest) || is_periph(end - 1)) { return Err(DmaDescriptorFault::InvalidDescriptor { descriptor: d.addr }); }
            let mut i = 0;
            while i < n && (dest + i as u32) & 3 != 0 {
                bus.write8_unpriced(dest + i as u32, data[pos + i])
                    .map_err(|fault| DmaDescriptorFault::BufferWrite { descriptor: d.addr, address: dest + i as u32, fault })?;
                i += 1;
            }
            while i + 4 <= n {
                let word = u32::from_le_bytes(data[pos + i..pos + i + 4].try_into().unwrap());
                bus.write32_unpriced(dest + i as u32, word)
                    .map_err(|fault| DmaDescriptorFault::BufferWrite { descriptor: d.addr, address: dest + i as u32, fault })?;
                i += 4;
            }
            while i < n {
                bus.write8_unpriced(dest + i as u32, data[pos + i])
                    .map_err(|fault| DmaDescriptorFault::BufferWrite { descriptor: d.addr, address: dest + i as u32, fault })?;
                i += 1;
            }
            pos += n;
            r.buf_pos += n as u32;
            r.rx_eof_pos = if suc_eof_flags { r.rx_eof_pos.wrapping_add(n as u32) } else { r.rx_eof_pos + n as u32 };
            // Streaming: a full descriptor closes at once, EOF iff its SUC_EOF bit is set
            // or the byte count reaches a caller frame boundary (`eof_bytes`, the ADC
            // EOF_NUM frame in `receive_adc_frame` -- both signals union here).
            let eof = if suc_eof_flags { (r.buf_pos == d.size && d.eof) || eof_bytes == Some(r.rx_eof_pos) } else { eof_bytes == Some(r.rx_eof_pos) || finish };
            // Keep a final full descriptor pending in VS_EOF mode until VSYNC marks it.
            if (suc_eof_flags && (r.buf_pos == d.size || eof))
                || (!suc_eof_flags && (eof || (r.buf_pos == d.size && (eof_bytes.is_some() || pos < data.len())))) {
                r.close_detailed(bus, control, d.next, eof)?;
            }
            if r.desc == 0 { r.running = false; }
            *self = r;
        }
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_reads_any_word_source_and_stops_at_budget() {
        // A self-linked descriptor: owner DMA, EOF, size 4, length 2.
        let mem = |a: u32| match a { 0x100 => Ok((1 << 31) | (1 << 30) | (2 << 12) | 4), 0x104 => Ok(0x200), 0x108 => Ok(0x100), _ => Err(Fault::Prohibited) };
        let mut walk = DescriptorWalk::new(2);
        let (dw0, d) = walk.read_with(0x100, mem).unwrap();
        assert_eq!((dw0 >> 30, d.size, d.length, d.buf, d.next, d.eof, d.owner_dma), (3, 4, 2, 0x200, 0x100, true, true));
        assert!(walk.read_with(0x100, mem).is_ok());
        assert_eq!(walk.read_with(0x100, mem).err(), Some(DmaDescriptorFault::StepBudgetExceeded { budget: 2 }));
        let mut walk = DescriptorWalk::new(1);
        assert_eq!(walk.read_with(0x104, mem).err(), Some(DmaDescriptorFault::Read { descriptor: 0x104, word: DmaDescriptorWord::Next, fault: Fault::Prohibited }));
    }

    /// A bus that faults word writes to one address (the write-back target), for the
    /// writeback-fault scatter test; everything else delegates to flat RAM.
    struct NoWriteAt { ram: emu_core::FlatRam, bad: u32 }
    impl Bus for NoWriteAt {
        fn read8(&mut self, a: u32) -> Result<u8, Fault> { self.ram.read8(a) }
        fn read16(&mut self, a: u32) -> Result<u16, Fault> { self.ram.read16(a) }
        fn read32(&mut self, a: u32) -> Result<u32, Fault> { self.ram.read32(a) }
        fn write8(&mut self, a: u32, v: u8) -> Result<(), Fault> { self.ram.write8(a, v) }
        fn write16(&mut self, a: u32, v: u16) -> Result<(), Fault> { self.ram.write16(a, v) }
        fn write32(&mut self, a: u32, v: u32) -> Result<(), Fault> {
            if a == self.bad { Err(Fault::Prohibited) } else { self.ram.write32(a, v) }
        }
        fn fetch(&mut self, pc: u32) -> Result<[u8; 4], Fault> { self.ram.fetch(pc) }
        fn note_code_page(&mut self, vidx: u32) { self.ram.note_code_page(vidx) }
    }

    #[test]
    fn scatter_detailed_reports_buffer_write_descriptor_read_and_writeback_faults() {
        // Buffer write: the destination leaves flat RAM at its first word.
        let mut ram = emu_core::FlatRam::new(0, 256);
        ram.write32(16, (1 << 31) | 4).unwrap(); ram.write32(20, 256).unwrap(); ram.write32(24, 0).unwrap();
        let mut ch = GdmaInCh { desc: 16, running: true, ..Default::default() };
        let fault = ch.scatter_detailed(&mut ram, &[1, 2, 3, 4], Some(4), false, |_| false).unwrap_err();
        assert_eq!(fault, DmaDescriptorFault::BufferWrite { descriptor: 16, address: 256, fault: Fault::Unmapped });
        assert_eq!(fault.resp_err_addr(), Some((256, true)), "a buffer write fault is a write response error");
        assert!(!ch.scatter(&mut ram, &[1, 2, 3, 4], Some(4), false, |_| false), "the bool API still reports failure");
        // Descriptor read: the descriptor itself is outside flat RAM, faulting on DW0.
        let mut ch = GdmaInCh { desc: 0x1000, running: true, ..Default::default() };
        let fault = ch.scatter_detailed(&mut ram, &[1], Some(1), false, |_| false).unwrap_err();
        assert_eq!(fault, DmaDescriptorFault::Read { descriptor: 0x1000, word: DmaDescriptorWord::Control, fault: Fault::Unmapped });
        assert_eq!(fault.resp_err_addr(), Some((0x1000, false)), "a descriptor read fault is a read response error");
        // Write-back: the buffer fills, then closing the descriptor faults on its DW0.
        let mut ram = emu_core::FlatRam::new(0, 256);
        ram.write32(16, (1 << 31) | 4).unwrap(); ram.write32(20, 128).unwrap(); ram.write32(24, 0).unwrap();
        let mut bus = NoWriteAt { ram, bad: 16 };
        let mut ch = GdmaInCh { desc: 16, running: true, ..Default::default() };
        let fault = ch.scatter_detailed(&mut bus, &[1, 2, 3, 4], Some(4), false, |_| false).unwrap_err();
        assert_eq!(fault, DmaDescriptorFault::Writeback { descriptor: 16, fault: Fault::Prohibited });
        assert_eq!(fault.resp_err_addr(), Some((16, true)), "a write-back fault is a write response error");
        let mut ch = GdmaInCh { desc: 16, running: true, ..Default::default() };
        assert_eq!(ch.close_detailed(&mut bus, (1 << 31) | 4, 0, true), Err(DmaDescriptorFault::Writeback { descriptor: 16, fault: Fault::Prohibited }));
        assert!(!ch.close(&mut bus, (1 << 31) | 4, 0, true), "the bool close still reports failure");
    }

    #[test]
    fn resp_err_addr_only_for_bus_faults() {
        assert_eq!(DmaDescriptorFault::BufferRead { descriptor: 16, address: 128, fault: Fault::Unmapped }.resp_err_addr(), Some((128, false)));
        assert_eq!(DmaDescriptorFault::Read { descriptor: 0x100, word: DmaDescriptorWord::Buffer, fault: Fault::Unmapped }.resp_err_addr(), Some((0x104, false)));
        for fault in [DmaDescriptorFault::NotOwned { descriptor: 16 }, DmaDescriptorFault::InvalidDescriptor { descriptor: 16 },
            DmaDescriptorFault::Cycle { descriptor: 16 }, DmaDescriptorFault::StepBudgetExceeded { budget: 1 },
            DmaDescriptorFault::PayloadTooShort { expected: 4, actual: 0 }] {
            assert_eq!(fault.resp_err_addr(), None, "{fault:?}: a logic fault was never a bus access");
        }
    }
}
