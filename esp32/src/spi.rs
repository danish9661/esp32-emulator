//! Classic ESP32 SPI2/HSPI and SPI3/VSPI masters and a loopback fixture.
//! ESP-IDF v5.5.4 components/soc/esp32/register/soc/spi_reg.h:361-372 (MISO/MOSI bits 28/27), 1285-1334 (DMA links), 1414-1468 (DMA interrupt bits).
//! Transaction completion and timing behavior are inferred, not hardware-validated.
use esp_periph::{Device, RegRam, WriteEffect};
use esp_soc::{Board, BoardModel};

const USR: u32 = 1 << 18;
const USER_COMMAND: u32 = 1 << 31;
const USER_ADDR: u32 = 1 << 30;
const USER_MISO: u32 = 1 << 28;
const USER_MOSI: u32 = 1 << 27;

pub(crate) struct Transfer {
    pub tx: Vec<u8>,
    pub rx_len: usize,
    /// Bytes of the MOSI data phase inside `tx` (its trailing `data_len` bytes).
    pub data_len: usize,
    pub dma_tx_len: usize,
    pub dma_rx: bool,
    pub cs: Option<(usize, bool)>,
    pub keep_cs: bool,
}

/// The original ESP32 GP-SPI register block. Unlike later chips, its DMA link engine is part of
/// each SPI controller; the SoC bus walks those descriptors because it owns system memory.
pub struct ClassicGpSpi {
    regs: RegRam,
    w: [u32; 16],
    pending: Option<Transfer>,
    out_active: bool,
    in_active: bool,
    dma_int_ena: u32,
    dma_int_raw: u32,
    pub transfers: u64,
    log: bool,
    /// Guest armed a slave USR transaction (spi_slave_hal_user_start); cleared by its CS frame.
    slave_armed: bool,
    /// DMA-slave preset MISO bytes staged by the bus from the OUTLINK chain at USR arm
    /// (spi_slave_hal_hw_prepare_tx / spi_dma_ll_tx_start), plus its chain EOF descriptor.
    slave_dma_preset: Vec<u8>,
    slave_dma_out_eof: u32,
    slave_dma_prepared: bool,
    /// MOSI of a DMA-slave frame awaiting the bus INLINK write-back (spi_slave_hal_hw_prepare_rx).
    slave_dma_rx: Option<Vec<u8>>,
    /// Cached SPI_SLAVE (0x38) gate bits for the per-tick slave-DMA pump:
    /// SLAVE_MODE (bit 30) set and CMD_DEFINE (bit 27) clear. Refreshed at the
    /// end of every guest write and after the internal 0x38 latches (which
    /// preserve both bits) — their only inputs; mirrors the esp-periph
    /// `GpSpi` slave-DMA gate cache. `slave_dma_active()` stays live-computed
    /// for frame framing.
    slave_dma_cfg: bool,
}

impl Default for ClassicGpSpi {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassicGpSpi {
    pub fn new() -> Self {
        Self {
            regs: RegRam::new(),
            w: [0; 16],
            pending: None,
            out_active: false,
            in_active: false,
            dma_int_ena: 0,
            dma_int_raw: 0,
            transfers: 0,
            log: false,
            slave_armed: false,
            slave_dma_preset: Vec::new(),
            slave_dma_out_eof: 0,
            slave_dma_prepared: false,
            slave_dma_rx: None,
            slave_dma_cfg: false,
        }
    }

    fn refresh_slave_dma_cfg(&mut self) {
        let slave = self.regs.read(0x38);
        self.slave_dma_cfg = slave & (1 << 30) != 0 && slave & (1 << 27) == 0;
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x00 => (self.regs.read(0) & !USR) | if self.pending.is_some() { USR } else { 0 },
            0x80..=0xbc => self.w[((off - 0x80) / 4) as usize],
            0x10c => (self.out_active as u32) << 1 | self.in_active as u32,
            0x110 => self.dma_int_ena,
            0x114 => self.dma_int_raw,
            0x118 => self.dma_int_raw & self.dma_int_ena,
            _ => self.regs.read(off),
        }
    }

    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => {
                self.regs.write(0, v & !USR);
                if v & USR != 0 && self.regs.read(0x38) & (1 << 30) != 0 {
                    // Slave mode: USR arms the slave state machine for the host's next CS
                    // frame (hal/spi_slave_hal_iram.c, spi_slave_hal_user_start); it does
                    // not start a master transfer.
                    self.slave_armed = true;
                } else if v & USR != 0 && self.pending.is_none() {
                    self.start();
                }
            }
            0x80..=0xbc => self.w[((off - 0x80) / 4) as usize] = v,
            0x104 => {
                self.regs.write(off, v & 0x000f_ffff);
                if v & (1 << 28) != 0 {
                    self.out_active = false;
                }
                if v & ((1 << 29) | (1 << 30)) != 0 {
                    self.out_active = true;
                }
            }
            0x108 => {
                self.regs.write(off, v & 0x001f_ffff);
                if v & (1 << 28) != 0 {
                    self.in_active = false;
                }
                if v & ((1 << 29) | (1 << 30)) != 0 {
                    self.in_active = true;
                }
            }
            0x110 => self.dma_int_ena = v,
            0x11c => self.dma_int_raw &= !v,
            _ => self.regs.write(off, v),
        }
        self.refresh_slave_dma_cfg();
    }

    fn start(&mut self) {
        let user = self.regs.read(0x1c);
        let mut tx = Vec::new();
        if user & USER_COMMAND != 0 {
            let n = ((((self.regs.read(0x24) >> 28) & 15) + 1) as usize).div_ceil(8);
            let command = self.regs.read(0x24);
            for i in 0..n {
                tx.push((command >> (8 * i)) as u8);
            }
        }
        if user & USER_ADDR != 0 {
            let bits = ((self.regs.read(0x20) >> 26) & 63) + 1;
            let n = bits.div_ceil(8) as usize;
            let address = (u64::from(self.regs.read(0x04)) << 32) | u64::from(self.regs.read(0x30));
            for i in 0..n {
                tx.push((address >> (56 - 8 * i)) as u8);
            }
        }

        let mosi_len = if user & USER_MOSI != 0 {
            ((self.regs.read(0x28) & 0x00ff_ffff) + 1).div_ceil(8) as usize
        } else {
            0
        };
        let dma_tx_len = if self.out_active { mosi_len } else { 0 };
        if dma_tx_len == 0 {
            let base = if user & (1 << 25) != 0 { 8 } else { 0 };
            for i in 0..mosi_len.min((16 - base) * 4) {
                tx.push((self.w[base + i / 4] >> (8 * (i % 4))) as u8);
            }
        }
        let rx_len = if user & USER_MISO != 0 {
            ((self.regs.read(0x2c) & 0x00ff_ffff) + 1).div_ceil(8) as usize
        } else {
            0
        };
        let pin = self.regs.read(0x34);
        let cs = (0..3)
            .find(|cs| pin & (1 << cs) == 0)
            .map(|cs| (cs, pin & (1 << (6 + cs)) != 0));
        self.pending = Some(Transfer {
            tx,
            rx_len,
            data_len: mosi_len,
            dma_tx_len,
            dma_rx: self.in_active && rx_len != 0,
            cs,
            keep_cs: pin & (1 << 30) != 0,
        });
    }

    pub(crate) fn dma_links(&self) -> (u32, u32) {
        (
            0x3ff0_0000 | (self.regs.read(0x104) & 0x000f_ffff),
            0x3ff0_0000 | (self.regs.read(0x108) & 0x000f_ffff),
        )
    }

    pub(crate) fn pending(&self) -> Option<&Transfer> {
        self.pending.as_ref()
    }

    pub(crate) fn supply_dma_tx(&mut self, bytes: &[u8]) {
        if let Some(t) = self.pending.as_mut() {
            t.tx.extend_from_slice(&bytes[..bytes.len().min(t.dma_tx_len)]);
            t.dma_tx_len = 0;
        }
    }

    pub(crate) fn take_transfer(&mut self) -> Option<Transfer> {
        self.pending
            .as_ref()
            .is_some_and(|t| t.dma_tx_len == 0)
            .then(|| self.pending.take().unwrap())
    }

    pub(crate) fn idle_levels(&self, transfer: &Transfer) -> (bool, bool) {
        let clock = self.regs.read(0x34) & (1 << 29) != 0;
        let last = transfer.tx.last().copied().unwrap_or(0xff);
        let mosi = if self.regs.read(0x08) & (1 << 26) != 0 {
            last & 0x80 != 0
        } else {
            last & 1 != 0
        };
        (clock, mosi)
    }

    pub(crate) fn dma_fault(&mut self, tx: bool) {
        self.dma_int_raw |= if tx { 1 << 1 } else { 1 << 2 };
        if tx { self.out_active = false; } else { self.in_active = false; }
        self.pending = None;
    }

    pub(crate) fn finish(&mut self, transfer: Transfer, rx: &[u8], out_eof: u32, in_eof: u32) {
        if transfer.rx_len != 0 && !transfer.dma_rx {
            let base = if self.regs.read(0x1c) & (1 << 24) != 0 {
                8
            } else {
                0
            };
            esp_periph::fill_spi_w!(self.w, base, transfer.rx_len, rx);
        }
        if self.out_active {
            self.dma_int_raw |= (1 << 6) | (1 << 7) | (1 << 8);
            self.regs.write(0x134, out_eof);
            self.regs.write(0x138, out_eof);
        }
        if self.in_active {
            self.dma_int_raw |= (1 << 3) | (1 << 5);
            self.regs.write(0x124, in_eof);
        }
        self.out_active = false;
        self.in_active = false;
        self.regs.write(0x38, self.regs.read(0x38) | (1 << 4));
        self.refresh_slave_dma_cfg();
        self.transfers += 1;
        if self.log {
            eprintln!(
                "[spi] transfer tx={} rx={} dma_rx={}",
                transfer.tx.len(),
                transfer.rx_len,
                transfer.dma_rx
            );
        }
    }

    /// Slave DLEN register (0x48 WRBUF / 0x4c RDBUF, bitlen-1 in [23:0]) as a byte count
    /// capped at the 64-byte PIO window; an unprogrammed (0) register falls back to the
    /// frame length. IDF v5.5.4 soc/esp32/register/soc/spi_reg.h:836-852.
    fn slave_dlen(&self, off: u32, fallback: usize) -> usize {
        let v = self.regs.read(off) & 0x00ff_ffff;
        if v == 0 {
            fallback.min(64)
        } else {
            ((v as usize) + 1).div_ceil(8)
        }
        .min(64)
    }

    /// Uncapped slave DLEN for DMA mode (same 0x48/0x4c bitlen-1 regs as the PIO window,
    /// without the 64-byte cap; capped at 64 KiB so a guest word cannot force a huge stage).
    /// IDF v5.5.4 spi_reg.h DMA/slave sections; classic DMA enable is the INLINK/OUTLINK
    /// START bits, not a DMA_CONF ena bit (hal/esp32 spi_ll_dma_{rx,tx}_enable are no-ops
    /// on ESP32, spi_dma_ll_{rx,tx}_start set link addr+start).
    fn slave_dma_dlen(&self, off: u32, fallback: usize) -> usize {
        let v = self.regs.read(off) & 0x00ff_ffff;
        let n = if v == 0 { fallback } else { ((v as usize) + 1).div_ceil(8) };
        n.min(65_536)
    }

    /// DMA-slave preset length: WRBUF DLEN (0x48), falling back to RDBUF DLEN (0x4c).
    pub(crate) fn slave_dma_tx_len(&self) -> usize {
        let n = self.slave_dma_dlen(0x48, 0);
        if n == 0 { self.slave_dma_dlen(0x4c, 0) } else { n }
    }

    /// Honest DMA-mode gating: slave mode + USR-armed + CMD_DEFINE clear (the hal
    /// full-duplex form) + at least one DMA link started (OUTLINK/INLINK START writes set
    /// `out_active`/`in_active`). Without link starts the frame stays on the PIO window.
    pub(crate) fn slave_dma_active(&self) -> bool {
        let slave = self.regs.read(0x38);
        slave & (1 << 30) != 0 && slave & (1 << 27) == 0 && self.slave_armed && (self.out_active || self.in_active)
    }

    pub(crate) fn slave_dma_prepare_needed(&self) -> bool {
        self.slave_dma_cfg && self.slave_armed && self.out_active && !self.slave_dma_prepared
    }

    pub(crate) fn slave_dma_busy(&self) -> bool { self.slave_dma_rx.is_some() || self.slave_dma_prepare_needed() }

    pub(crate) fn stage_slave_dma_preset(&mut self, bytes: Vec<u8>, out_eof: u32) {
        self.slave_dma_preset = bytes;
        self.slave_dma_out_eof = out_eof;
        self.slave_dma_prepared = true;
    }

    pub(crate) fn mark_slave_dma_prepared(&mut self) { self.slave_dma_prepared = true; }

    pub(crate) fn take_slave_dma_rx(&mut self) -> Option<Vec<u8>> { self.slave_dma_rx.take() }

    pub(crate) fn slave_dma_out_eof(&self) -> u32 { self.slave_dma_out_eof }

    /// DMA completion bookkeeping mirroring master `finish`: DMA int bits + EOF descriptor
    /// regs (0x124 in-link, 0x134/0x138 out-link), then both links drop inactive.
    pub(crate) fn finish_slave_dma(&mut self, out_eof: u32, in_eof: u32) {
        if self.out_active {
            self.dma_int_raw |= (1 << 6) | (1 << 7) | (1 << 8);
            self.regs.write(0x134, out_eof);
            self.regs.write(0x138, out_eof);
        }
        if self.in_active {
            self.dma_int_raw |= (1 << 3) | (1 << 5);
            self.regs.write(0x124, in_eof);
        }
        self.out_active = false;
        self.in_active = false;
    }

    /// Latch slave completion in SPI_SLAVE (0x38): done bits [4:0] (RD_BUF, WR_BUF, RD_STA,
    /// WR_STA, TRANS), LAST_COMMAND [19:17] when nonzero, and TRANS_CNT [26:23] incremented
    /// (counter semantics inferred from its name). IDF v5.5.4 spi_reg.h:617-715,
    /// spi_struct.h:184-202.
    fn slave_done(&mut self, bits: u32, last_command: u32) {
        let mut s = self.regs.read(0x38) | bits;
        if last_command != 0 {
            s = (s & !(7 << 17)) | (last_command << 17);
        }
        s = (s & !(0xf << 23)) | ((((s >> 23) & 0xf) + 1) & 0xf) << 23;
        self.regs.write(0x38, s);
        self.refresh_slave_dma_cfg();
        self.transfers += 1;
    }

    /// Host seam for one guest-slave CS frame (PIO window over W0..15, 64 bytes; with DMA
    /// links started the CMD_DEFINE-clear form streams through guest DRAM descriptors via
    /// the bus pump, `SocBus::spi_slave_dma_step`). Returns the MISO bytes, or
    /// `None` when the guest is not in slave mode (SPI_SLAVE bit 30) / no command matches.
    /// Two shapes, per IDF v5.5.4 spi_reg.h:624-648: CMD_DEFINE set decodes the first MOSI
    /// byte against SPI_SLAVE3 (0x44: WRSTA/RDSTA/WRBUF/RDBUF command bytes at [31:24]/
    /// [23:16]/[15:8]/[7:0], :810-834) into the corresponding buffer/status operation; clear
    /// is the IDF spi_slave_hal full-duplex USR transfer (hal/spi_slave_hal_iram.c), which
    /// requires the guest's USR arm and simultaneously returns the preset W buffer while
    /// MOSI lands in it. The fixed 3-bit legacy commands (CMD_DEFINE clear hardware decode)
    /// are not modelled as a frame format. Atomic CS delivery is inferred.
    pub fn slave_host_transfer(&mut self, mosi: &[u8]) -> Option<Vec<u8>> {
        let slave = self.regs.read(0x38);
        if slave & (1 << 30) == 0 {
            return None;
        }
        if mosi.is_empty() {
            return Some(Vec::new());
        }
        let preset: Vec<u8> = self.w.iter().flat_map(|w| w.to_le_bytes()).collect();
        if slave & (1 << 27) != 0 {
            let s3 = self.regs.read(0x44);
            let payload = &mosi[1..];
            if mosi[0] == (s3 >> 8) as u8 {
                let n = payload.len().min(64);
                esp_periph::fill_spi_w!(self.w, 0, n, payload);
                self.slave_done((1 << 1) | (1 << 4), 2);
                return Some(vec![0; n]);
            }
            if mosi[0] == s3 as u8 {
                let n = self.slave_dlen(0x4c, payload.len());
                self.slave_done((1 << 0) | (1 << 4), 3);
                return Some(preset[..n].to_vec());
            }
            if mosi[0] == (s3 >> 24) as u8 {
                let mut v = 0u32;
                for (i, &b) in payload.iter().take(4).enumerate() {
                    v |= (b as u32) << (8 * i);
                }
                self.regs.write(0x30, v);
                self.slave_done((1 << 3) | (1 << 4), 1);
                return Some(vec![0; payload.len().min(64)]);
            }
            if mosi[0] == (s3 >> 16) as u8 {
                let all = self.regs.read(0x30).to_le_bytes();
                let n = self.slave_dlen(0x4c, payload.len()).min(4);
                self.slave_done((1 << 2) | (1 << 4), 4);
                return Some(all[..n].to_vec());
            }
            return None;
        }
        if !self.slave_armed {
            return None;
        }
        if self.slave_dma_active() {
            // DMA full-duplex (spi_slave_hal_prepare_data with use_dma): MISO is the preset
            // staged from the OUTLINK chain (or the W window when only INLINK runs), MOSI is
            // staged for the bus INLINK write-back. Lengths are the uncapped DLEN regs.
            self.slave_armed = false;
            let in_len = self.slave_dma_dlen(0x4c, mosi.len()).min(mosi.len());
            let out_len = self.slave_dma_dlen(0x48, mosi.len());
            let mut miso = if self.out_active { std::mem::take(&mut self.slave_dma_preset) } else { preset.clone() };
            self.slave_dma_prepared = false;
            miso.resize(out_len, 0xff);
            self.slave_done(1 << 4, 0); // TRANS_DONE
            if self.in_active {
                self.slave_dma_rx = Some(mosi[..in_len].to_vec());
            } else {
                self.finish_slave_dma(self.slave_dma_out_eof, 0);
            }
            return Some(miso);
        }
        self.slave_armed = false;
        let in_len = mosi.len().min(self.slave_dlen(0x4c, mosi.len()));
        let out_len = self.slave_dlen(0x48, mosi.len());
        esp_periph::fill_spi_w!(self.w, 0, in_len, mosi);
        let mut bits = 1 << 4;
        if in_len > 0 {
            bits |= 1 << 1;
        }
        if out_len > 0 {
            bits |= 1 << 0;
        }
        self.slave_done(bits, 0);
        Some(preset[..out_len].to_vec())
    }

    fn irq(&self) -> bool {
        let slave = self.regs.read(0x38);
        slave & 0x1f & (slave >> 5) != 0
    }

    fn dma_irq(&self) -> bool {
        self.dma_int_raw & self.dma_int_ena != 0
    }
}

impl Device for ClassicGpSpi {
    fn read(&mut self, off: u32) -> u32 {
        ClassicGpSpi::read(self, off)
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        ClassicGpSpi::write(self, off, v);
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 {
        self.irq() as u64 | (self.dma_irq() as u64) << 1
    }
    fn debug(&mut self, on: bool) {
        self.log = on;
    }
}

impl crate::bus::SocBus {
    /// GP-SPI slave DMA pump (bus hook, flagged): at USR arm stage the OUTLINK preset into
    /// the device, and after a DMA frame write the staged MOSI through the INLINK chain
    /// (the same `dma_read_chain`/`dma_write_chain` the master path walks in `run_gp_spi`).
    /// Called from `run_gp_spi` (every peripheral write) and gated from `Bus::tick`; also
    /// called by the wasm bridge after a slave transfer. No-ops when no slave DMA is armed.
    pub fn spi_slave_dma_step(&mut self) {
        for index in 0..2 {
            if self.periph.spi[index].slave_dma_prepare_needed() {
                let want = self.periph.spi[index].slave_dma_tx_len();
                if want == 0 {
                    self.periph.spi[index].mark_slave_dma_prepared();
                } else {
                    let (out_link, _) = self.periph.spi[index].dma_links();
                    match self.dma_read_chain(out_link, want) {
                        Some((bytes, last)) => self.periph.spi[index].stage_slave_dma_preset(bytes, last),
                        None => {
                            self.periph.spi[index].mark_slave_dma_prepared();
                            self.periph.spi[index].dma_fault(true);
                        }
                    }
                }
            }
            if let Some(rx) = self.periph.spi[index].take_slave_dma_rx() {
                let out_eof = self.periph.spi[index].slave_dma_out_eof();
                let (_, in_link) = self.periph.spi[index].dma_links();
                match self.dma_write_chain(in_link, &rx) {
                    Some(last) => self.periph.spi[index].finish_slave_dma(out_eof, last),
                    None => self.periph.spi[index].dma_fault(false),
                }
            }
        }
    }
}

pub(crate) fn signals(host: usize) -> (usize, usize, usize, [usize; 3]) {
    match host {
        2 => (8, 10, 9, [11, 61, 62]),
        3 => (63, 65, 64, [68, 69, 70]),
        _ => unreachable!(),
    }
}

pub fn make_board(name: &str) -> Option<Board> {
    match name {
        "esp32dev-loopback" | "loopback" => Some(Box::new(SpiLoopback)),
        _ => None,
    }
}

struct SpiLoopback;
impl BoardModel for SpiLoopback {
    fn name(&self) -> &'static str {
        "esp32dev-loopback"
    }
    fn spi_transfer(&mut self, _host: u8, tx: &[u8], rx_len: usize) -> Vec<u8> {
        (0..rx_len)
            .map(|i| tx.get(i).copied().unwrap_or(0xff))
            .collect()
    }
    fn report(&self) -> String {
        "[emu] esp32dev SPI loopback: MOSI connected to MISO".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_transfer_keeps_modes_cs_and_response_words() {
        let mut spi = ClassicGpSpi::new();
        spi.write(0x08, (1 << 26) | (1 << 25));
        spi.write(0x1c, USER_MOSI | USER_MISO | 1 | (1 << 7));
        spi.write(0x28, 23);
        spi.write(0x2c, 23);
        spi.write(0x34, (1 << 1) | (1 << 2));
        spi.write(0x80, 0x4433_2211);
        spi.write(0, USR);
        let transfer = spi.take_transfer().unwrap();
        assert_eq!(transfer.tx, [0x11, 0x22, 0x33]);
        assert_eq!((transfer.rx_len, transfer.cs), (3, Some((0, false))));
        spi.finish(transfer, &[0xa5, 0x5a, 0x3c], 0, 0);
        assert_eq!(spi.read(0x80), 0xff3c_5aa5);
        assert_eq!(spi.read(0) & USR, 0);
        assert_eq!(spi.read(0x08), (1 << 26) | (1 << 25));
        assert_eq!(spi.read(0x1c) & 0x81, 0x81);
    }

    #[test]
    fn command_address_and_dma_state_form_one_transaction() {
        let mut spi = ClassicGpSpi::new();
        spi.write(0x1c, USER_COMMAND | USER_ADDR | USER_MOSI);
        spi.write(0x20, 23 << 26);
        spi.write(0x24, (7 << 28) | 0x2c);
        spi.write(0x04, 0x1234_5600);
        spi.write(0x28, 15);
        spi.write(0x104, (1 << 29) | 0xabc);
        spi.write(0, USR);
        assert_eq!(spi.pending().unwrap().dma_tx_len, 2);
        spi.supply_dma_tx(&[0xde, 0xad]);
        let transfer = spi.take_transfer().unwrap();
        assert_eq!(transfer.tx, [0x2c, 0x12, 0x34, 0x56, 0xde, 0xad]);
        spi.finish(transfer, &[], 0x3ff0_0abc, 0);
        assert_eq!(spi.read(0x114) & 0x1c0, 0x1c0);
    }

    #[test]
    fn transaction_and_dma_interrupts_are_independent() {
        let mut spi = ClassicGpSpi::new();
        spi.write(0x38, 1 << 9);
        spi.write(0x110, 1 << 8);
        spi.write(0x1c, USER_MOSI);
        spi.write(0x28, 7);
        spi.write(0x104, 1 << 29);
        spi.write(0, USR);
        spi.supply_dma_tx(&[1]);
        let transfer = spi.take_transfer().unwrap();
        spi.finish(transfer, &[], 1, 0);
        assert_eq!(spi.irq_sources(), 3);
        spi.write(0x38, spi.read(0x38) & !(1 << 4));
        assert_eq!(spi.irq_sources(), 2);
        spi.write(0x11c, 1 << 8);
        assert_eq!(spi.irq_sources(), 0);
    }

    #[test]
    fn slave_full_duplex_frame_returns_preset_and_lands_mosi() {
        let mut spi = ClassicGpSpi::new();
        assert_eq!(spi.slave_host_transfer(&[1, 2]), None, "not a slave yet");
        spi.write(0x80, 0x4433_2211);
        // SPI_SLAVE: slave_mode + wr_rd_buf_en + trans/wr_buf/rd_buf inten.
        spi.write(0x38, (1 << 30) | (1 << 29) | (1 << 9) | (1 << 6) | (1 << 5));
        spi.write(0x48, 31);
        spi.write(0x4c, 31);
        assert_eq!(spi.slave_host_transfer(&[0xa5]), None, "guest has not armed USR");
        spi.write(0, USR);
        assert!(spi.pending().is_none(), "slave USR must not start a master transfer");
        let miso = spi.slave_host_transfer(&[0xa5, 0x5a, 0x3c, 0x99]).unwrap();
        assert_eq!(miso, [0x11, 0x22, 0x33, 0x44]);
        assert_eq!(spi.read(0x80), 0x993c_5aa5);
        let slv = spi.read(0x38);
        assert_eq!(slv & 0x1f, 0x13, "RD_BUF|WR_BUF|TRANS done");
        assert_eq!(spi.irq_sources() & 1, 1, "slave interrupt");
        spi.write(0x38, slv & !0x1f);
        assert_eq!(spi.irq_sources(), 0);
    }

    #[test]
    fn slave_cmd_define_wrbuf_rdbuf_and_status() {
        let mut spi = ClassicGpSpi::new();
        spi.write(0x44, (0x02 << 8) | 0x03); // WRBUF cmd 0x02, RDBUF cmd 0x03
        spi.write(0x38, (1 << 30) | (1 << 29) | (1 << 27) | (1 << 28));
        assert_eq!(spi.slave_host_transfer(&[0x7f, 1]), None, "unknown command");
        assert_eq!(spi.slave_host_transfer(&[0x02, 0xde, 0xad]), Some(vec![0, 0]));
        assert_eq!(spi.read(0x80), 0xffff_adde);
        assert_eq!(spi.read(0x38) & 0x1f, (1 << 1) | (1 << 4));
        assert_eq!((spi.read(0x38) >> 17) & 7, 2, "LAST_COMMAND=write-buffer");
        spi.write(0x38, spi.read(0x38) & !0x1f);
        assert_eq!(spi.slave_host_transfer(&[0x03, 0, 0]), Some(vec![0xde, 0xad]));
        assert_eq!(spi.read(0x38) & 0x1f, (1 << 0) | (1 << 4));
        spi.write(0x44, (0x01 << 24) | (0x02 << 8) | 0x03);
        spi.slave_host_transfer(&[0x01, 0x78, 0x56]).unwrap();
        assert_eq!(spi.read(0x30), 0x5678, "SLV_WR_STATUS");
        assert_ne!(spi.read(0x38) & (1 << 3), 0, "WR_STA_DONE");
    }

    #[test]
    fn slave_without_link_starts_stays_on_the_64_byte_pio_window() {
        // DMA gating is honest: slave mode + USR arm without OUTLINK/INLINK START keeps
        // the PIO cap (no DMA bits faked), and an unarmed frame still refuses.
        let mut spi = ClassicGpSpi::new();
        spi.write(0x38, (1 << 30) | (1 << 29) | (1 << 9));
        spi.write(0, USR);
        assert!(!spi.slave_dma_active(), "no DMA link started: not DMA mode");
        let mosi: Vec<u8> = (0..100).map(|i| i as u8).collect();
        let miso = spi.slave_host_transfer(&mosi).unwrap();
        assert_eq!(miso.len(), 64, "PIO window caps the frame at 64 bytes");
        assert_eq!(spi.read(0x80), u32::from_le_bytes([0, 1, 2, 3]), "first MOSI word landed in W0");
    }

    #[test]
    fn slave_dma_frame_streams_256_bytes_through_descriptors() {
        use crate::bus::SocBus;
        use xtensa_lx7::bus::Bus as _;
        let mut b = SocBus::new(0, [0; 6]);
        let base = 0x3ff6_4000u32; // SPI2 (spi[0])
        let (txd, rxd, txb, rxb) = (0x3ffb_0100u32, 0x3ffb_0140, 0x3ffb_1000, 0x3ffb_2000);
        let preset: Vec<u8> = (0..256).map(|i| (i as u8) ^ 0x5a).collect();
        let mosi: Vec<u8> = (0..256).map(|i| (i as u8).wrapping_mul(7).wrapping_add(1)).collect();
        for (i, &x) in preset.iter().enumerate() { b.write8(txb + i as u32, x).unwrap(); }
        let desc = |len: u32, size: u32| (1 << 31) | (1 << 30) | len << 12 | size; // owner+eof (lldesc)
        b.write32(txd, desc(256, 256)).unwrap();
        b.write32(txd + 4, txb).unwrap();
        b.write32(txd + 8, 0).unwrap();
        b.write32(rxd, desc(0, 256)).unwrap();
        b.write32(rxd + 4, rxb).unwrap();
        b.write32(rxd + 8, 0).unwrap();
        b.write32(base + 0x104, (1 << 29) | (txd & 0xf_ffff)).unwrap(); // OUTLINK START
        b.write32(base + 0x108, (1 << 29) | (rxd & 0xf_ffff)).unwrap(); // INLINK START
        // SPI_SLAVE: slave_mode + wr_rd_buf_en + trans inten.
        b.write32(base + 0x38, (1 << 30) | (1 << 29) | (1 << 9)).unwrap();
        b.write32(base + 0x48, 256 * 8 - 1).unwrap(); // WRBUF DLEN: 256 bytes out
        b.write32(base + 0x4c, 256 * 8 - 1).unwrap(); // RDBUF DLEN: 256 bytes in
        b.write32(base, USR).unwrap(); // USR arm: bus hook stages the OUTLINK preset now
        assert!(b.periph.spi[0].slave_dma_active() || b.periph.spi[0].slave_dma_busy(), "DMA slave armed");
        assert_eq!(b.periph.spi[0].slave_dma_preset.len(), 256, "preset staged from OUTLINK chain");
        let miso = b.periph.spi[0].slave_host_transfer(&mosi).unwrap();
        assert_eq!(miso, preset, "preset MISO returned verbatim");
        assert_ne!(b.read32(base + 0x38).unwrap() & (1 << 4), 0, "TRANS_DONE latched");
        b.tick(64); // bus drains staged MOSI through INLINK
        let got: Vec<u8> = (0..256).map(|i| b.read8(rxb + i as u32).unwrap()).collect();
        assert_eq!(got, mosi, "MOSI streamed into the guest DMA buffer");
        let rxw0 = b.dma_read_word(rxd).unwrap();
        assert_eq!(rxw0 >> 31, 0, "INLINK descriptor handed back");
        assert_eq!((rxw0 >> 12) & 0xfff, 256, "INLINK length writeback");
        assert_ne!(b.read32(base + 0x114).unwrap() & (1 << 5), 0, "DMA in-EOF interrupt bit");
    }
}
