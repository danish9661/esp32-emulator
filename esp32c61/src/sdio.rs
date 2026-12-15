//! The ESP32-C61 SDIO slave: a thin wrapper over the shared core (`esp_periph::sdio`), keeping
//! the C61's bus glue: its SRAM slice is what the SLC DMA walks, and the SLC0 line is re-derived
//! before the C61's next instruction (`sdio_settle`). The register block, descriptor/FIFO logic
//! and the host-side I/O card live in the shared core; every name this module exported before
//! the extraction is re-exported here, so call sites and tests are unchanged.
//!
//! C61 sourcing: `SOC_SDIO_SLAVE_SUPPORTED` (IDF v5.5.4 soc_caps.h:62); HINF/SLC/HOST bases
//! `reg_base.h:25-27`; SLC0/SLC1 sources 56/57 (`interrupts.h`). The guest CIS_CONF
//! word-to-address mapping follows ESP32-C61 TRM v1.0 Register 31.4 ("HINF_CIS_CONF_Wn
//! Configures SDIO CIS address …"), the same citation the classic crate's SDIO code uses
//! (`esp32/src/periph.rs` CIS_CONF handling); the C6-cloned core serves the hardware CIS
//! prefix and guest words through that mapping.
use emu_core::Fault;
pub use esp_periph::sdmmc::{SdCmdError, SdDataError, SdResponse};
pub use esp_periph::sdio::{
    host, hint, slc, sint, CardState, DmaMem, SdioSlave, SdioStats, BRIDGE_MAX_FRAME, BRIDGE_QUEUE_CAP, CARD_CAP, CFG_DATA0_RESET,
    CFG_DATA1_RESET, CIS_ADDR, CIS_TAIL, FIFO_END, FIFO_START, HIGHSPEED_ENABLE, HINF, HOST, IOREADY1, IO_OCR, IO_FUNCTIONS,
    SDIO_INT_MASK, SLC,
};
#[cfg(test)]
use esp_periph::Device;

/// A slice of memory at a base address, and the code versions of its pages (`bus::bump_code`).
pub struct Sram<'a> { pub base: u32, pub bytes: &'a mut [u8], pub ver: &'a mut [u32] }
impl Sram<'_> {
    fn span(&self, addr: u32, len: usize) -> Option<std::ops::Range<usize>> {
        let o = addr.checked_sub(self.base)? as usize;
        let end = o.checked_add(len)?;
        (end <= self.bytes.len()).then_some(o..end)
    }
}
impl DmaMem for Sram<'_> {
    fn read(&mut self, addr: u32, buf: &mut [u8]) -> Result<(), Fault> {
        let r = self.span(addr, buf.len()).ok_or(Fault::Unmapped)?;
        buf.copy_from_slice(&self.bytes[r]);
        Ok(())
    }
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fault> {
        let r = self.span(addr, data.len()).ok_or(Fault::Unmapped)?;
        self.bytes[r].copy_from_slice(data);
        crate::bus::bump_code(self.ver, self.base, addr, data.len());
        Ok(())
    }
}

/// The host's access to the slave through the C61's bus: the DMA reaches SRAM, and the SLC0 line
/// is re-derived before the C61's next instruction.
impl crate::bus::SocBus {
    pub fn sdio_command(&mut self, cmd: u8, arg: u32) -> Result<SdResponse, SdCmdError> {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        let r = self.periph.optional.sdio.command(cmd, arg, &mut mem);
        self.sdio_settle();
        r
    }
    /// The next card-to-host bytes. `done` is the machine cycle the bus finishes carrying them:
    /// the DMA's hand-back to the C61 waits for it when it is still to come.
    pub fn sdio_read_data(&mut self, buf: &mut [u8], done: u64) -> Result<(), SdDataError> {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        let sdio = &mut self.periph.optional.sdio;
        sdio.defer_to((done > self.cycles).then_some(done));
        let r = sdio.read_data(buf, &mut mem);
        sdio.defer_to(None);
        self.sdio_settle();
        r
    }
    /// The next host-to-card bytes, `done` as for `sdio_read_data`.
    pub fn sdio_write_data(&mut self, data: &[u8], done: u64) -> Result<(), SdDataError> {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        let sdio = &mut self.periph.optional.sdio;
        sdio.defer_to((done > self.cycles).then_some(done));
        let r = sdio.write_data(data, &mut mem);
        sdio.defer_to(None);
        self.sdio_settle();
        r
    }
    /// The machine cycle a queued hand-back is due.
    pub fn sdio_next_due(&self) -> Option<u64> { self.periph.optional.sdio.next_due() }
    /// Carry out every queued hand-back, as if the time had passed (a co-processor whose CPU has
    /// stopped while its DMA goes on).
    #[cold]
    #[inline(never)]
    pub fn sdio_apply_all(&mut self) {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        if self.periph.optional.sdio.apply_due(u64::MAX, &mut mem) { self.sdio_settle(); }
    }
    /// Carry out the hand-backs that have come due.
    #[cold]
    #[inline(never)]
    pub fn sdio_apply_due(&mut self) {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        if self.periph.optional.sdio.apply_due(self.cycles, &mut mem) { self.sdio_settle(); }
    }
    /// DAT1 as the slave drives it: low (true) while function 1 interrupts the host.
    pub fn sdio_interrupt(&self) -> bool { self.periph.optional.sdio.host_interrupt() }
    pub fn sdio_bus_width(&self) -> u8 { self.periph.optional.sdio.bus_width() }

    /// Host-bridge SLC seam (`esp32sim_bridge_slc_*`, mirroring the classic bus arm):
    /// queue one host->guest packet for the receive (TX) link, then step so owned
    /// descriptors fill now. False when the queue refuses it (empty, over the frame
    /// cap, or 64 already queued) — the bridge reports that as its 1.
    pub fn slc_host_push(&mut self, data: &[u8]) -> bool {
        if !self.periph.optional.sdio.slave_host_push(data) { return false; }
        self.slc_bridge_step();
        true
    }
    /// Oldest completed guest->host packet's length, if any (steps first, so a packet
    /// the guest finished since the last SLC write is visible).
    pub fn slc_host_peek_len(&mut self) -> Option<usize> {
        self.slc_bridge_step();
        self.periph.optional.sdio.host_peek_len()
    }
    /// Pop the oldest completed guest->host packet, if any (steps first, as above).
    pub fn slc_take_host_packet(&mut self) -> Option<Vec<u8>> {
        self.slc_bridge_step();
        self.periph.optional.sdio.take_host_packet()
    }
    #[cold]
    #[inline(never)]
    fn slc_bridge_step(&mut self) {
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        self.periph.optional.sdio.bridge_step(&mut mem);
        self.sdio_settle();
    }

    /// After a write to SLC: the DMA reads the descriptor a link START pointed it at,
    /// and queued host-bridge packets cross any link the write started.
    #[cold]
    #[inline(never)]
    pub(crate) fn sdio_slc_write(&mut self) {
        if !self.periph.optional.sdio.dma_pending() { return; }
        let mut mem = Sram { base: crate::bus::SRAM_LOW, bytes: &mut self.sram, ver: &mut self.code_ver[..crate::bus::SRAM_PAGES] };
        self.periph.optional.sdio.run_dma(&mut mem);
        self.periph.optional.sdio.bridge_step(&mut mem);
        self.sdio_settle();
    }

    fn sdio_settle(&mut self) {
        esp_periph::Dispatch::refresh_optional(&mut self.periph, SLC_BLOCK);
        self.irq_dirty = true;
    }
}

/// The SLC block's number: its table entry carries the SLC0 source.
pub const SLC_BLOCK: u32 = 0x17;

#[cfg(test)]
mod tests;
