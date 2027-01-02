//! GP-SPI2/3 master, PIO full-duplex slave and HD slave command decode. The same register block on the S3, C3 and C6.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

/// Store `len` received bytes from `rx` in W registers `base..16`, padding absent input with
/// ones. A macro so the GP-SPI completion path keeps exactly this inline code.
#[macro_export]
macro_rules! fill_spi_w {
    ($w:expr, $base:expr, $len:expr, $rx:expr) => {{
        for k in $base..16 { $w[k] = 0xffff_ffff; }
        let capacity = (16 - $base) * 4;
        for i in 0..$len.min(capacity) {
            let b = $rx.get(i).copied().unwrap_or(0xff);
            let word = $base + i / 4;
            let shift = 8 * (i % 4);
            $w[word] = ($w[word] & !(0xff << shift)) | ((b as u32) << shift);
        }
    }};
}

/// One phase segment of a pin-level HD lane frame (see `GpSpi::slave_host_transfer_hd_lanes`):
/// `clocks` wire clocks on `lanes` data lines (1, 2 or 4), packed MSB-first clock-major into
/// `bytes`: packed bit `p` (bit 0 = the MSB of `bytes[0]`) is lane `p % lanes` of clock
/// `p / lanes`, lane 0 (IO0) carrying the earliest (most significant) bit of each clock group —
/// a QIO data clock is one nibble with IO0 in its MSB, a DIO clock one bit pair with IO0 first.
/// `bytes` must hold at least `ceil(clocks * lanes / 8)` entries; bits past `clocks * lanes` in
/// the final byte are segment-local padding and are ignored.
#[derive(Clone, Copy)]
pub struct HdLaneSegment<'a> { pub lanes: u8, pub clocks: u32, pub bytes: &'a [u8] }

/// A pin-level GP-SPI slave-HD CS frame as a host pin capture sees it: the command, address and
/// data phases, each tagged with its own lane count (the line mode in the command byte fixes
/// the address/data counts; the command phase is always 1-line). The dummy phase carries no
/// bits on either side (`spi_ll_get_slave_hd_dummy_bits`, IDF v5.5.4
/// hal/esp32s3/include/hal/spi_ll.h:1638-1641), so it has no segment: its length is derived
/// from the guest config exactly as on the logical seam.
#[derive(Clone, Copy)]
pub struct HdLaneFrame<'a> { pub cmd: HdLaneSegment<'a>, pub addr: HdLaneSegment<'a>, pub data: HdLaneSegment<'a> }

/// MSB-first bit field at `off` in `bytes` (callers bounds-check against the supplied frame,
/// so a guest-programmed bitlen can only ever read inside it).
fn hd_field(bytes: &[u8], off: usize, bits: usize) -> u32 {
    let mut v = 0u32;
    for i in 0..bits { v = (v << 1) | u32::from((bytes[(off + i) / 8] >> (7 - (off + i) % 8)) & 1); }
    v
}
/// The first `nbytes` MSB-first bytes at `off` in `bytes`.
fn hd_take_bytes(bytes: &[u8], off: usize, nbytes: usize) -> Vec<u8> {
    (0..nbytes).map(|i| hd_field(bytes, off + 8 * i, 8) as u8).collect()
}
/// Pack logical MSB-first bytes into a lane segment of `clocks` clocks on `data_lines` lines:
/// bit `p` of the segment is logical bit `p` (lane `p % data_lines`, clock-major as in
/// `HdLaneSegment`), zero past the logical bytes. The result is exactly
/// `ceil(clocks * data_lines / 8)` bytes.
fn hd_pack_lanes(logical: &[u8], data_lines: u8, clocks: u32) -> Vec<u8> {
    let total_bits = clocks as usize * usize::from(data_lines);
    let mut out = vec![0u8; total_bits.div_ceil(8)];
    for p in 0..total_bits.min(logical.len() * 8) {
        if (logical[p / 8] >> (7 - p % 8)) & 1 == 1 { out[p / 8] |= 1 << (7 - p % 8); }
    }
    out
}

/// One complete transfer waiting for the board attached to a GP-SPI host.
pub struct GpSpiTransfer {
    pub tx: Vec<u8>,
    pub rx_len: usize,
    /// Bytes of the MOSI data phase inside `tx` (the trailing `data_len` bytes).
    pub data_len: usize,
    rx_word_base: usize,
}

/// General-purpose SPI master as the Arduino HAL / IDF `spi_master` use it. The CPU fills
/// W0..W15 (or, with `DMA_CONF.DMA_TX_ENA`, points a GDMA out-channel at the data), sets the phase
/// enables and lengths, writes CMD.UPDATE then CMD.USR, and waits for the transfer. The chip bus
/// supplies any DMA data, asks its board for the MISO response, then finishes the transfer.
pub struct GpSpi { pub regs: RegRam, pub w: [u32; 16], pub int_raw: u32, pub int_ena: u32, pub transfers: u64, pub log: bool,
                   /// the controller's number in log lines: 2 (SPI2 / FSPI, the default) or 3 (the S3's SPI3 / HSPI)
                   pub host: u8,
                   /// bit length of a MOSI phase that DMA must supply, until the bus completes it
                   pub dma_tx_pending: Option<u32>, pending: Option<GpSpiTransfer>,
                   /// Guest armed a slave USR transaction (IDF `spi_slave_hal_user_start`); cleared by its CS frame.
                   slave_armed: bool,
                   /// Slave-DMA preset MISO staged by the chip bus from the GDMA OUT chain at USR arm.
                   slave_dma_preset: Vec<u8>, slave_dma_prepared: bool,
                   /// MOSI of a slave-DMA frame awaiting the bus GDMA IN scatter.
                   slave_dma_rx: Option<Vec<u8>>,
                   /// Cached `slave_dma_active()` + DMA_TX_ENA for the buses' per-tick
                   /// `slave_dma_busy` gate: refreshed at the end of `write` (every
                   /// register write) and after a host frame consumes the USR arm —
                   /// the only mutations of their inputs (DMA_CONF/SLAVE_MODE/USER
                   /// registers and `slave_armed`).
                   slave_dma_active_cached: bool, dma_tx_ena_cached: bool,
                   /// MISO bytes of a finished transfer with DMA_RX_ENA, `rx_len` of them (absent input
                   /// reads as ones, as in W0..W15): the bus scatters them through GDMA.
                   pub dma_rx: Option<Vec<u8>>,
                   /// The chip's bus collects `dma_rx` and scatters it through its GDMA (the S3, C3, C6
                   /// and S31). Off (the P4), MISO always lands in W0..W15, whatever DMA_RX_ENA says.
                   pub dma_rx_divert: bool,
                   /// INT_RAW (0x3c) takes software writes (the C3, which has no INT_SET).
                   pub int_raw_writable: bool }
impl Default for GpSpi { fn default() -> Self { Self::new() } }

impl GpSpi {
    pub fn new() -> Self { GpSpi { regs: RegRam::new(), w: [0; 16], int_raw: 0, int_ena: 0, transfers: 0, log: false, host: 2, dma_tx_pending: None, pending: None, slave_armed: false, slave_dma_preset: Vec::new(), slave_dma_prepared: false, slave_dma_rx: None, slave_dma_active_cached: false, dma_tx_ena_cached: false, dma_rx: None, dma_rx_divert: false, int_raw_writable: false } }
    /// The same block as GP-SPI `host` (2 or 3), for its log lines.
    pub fn with_host(host: u8) -> Self { GpSpi { host, ..Self::new() } }
    /// The bus collects DMA-received MISO (`dma_rx`) instead of W0..W15 (see `dma_rx_divert`).
    pub fn diverting_dma_rx(self) -> Self { GpSpi { dma_rx_divert: true, ..self } }
    /// The C3's INT_RAW: SPI_TRANS_DONE_INT_RAW is R/W/WTC/SS there (soc/esp32c3 spi_reg.h:953 in
    /// IDF v5.5.5 and v4.4.8; R/WTC/SS on the S3 and C6), and the C3 has no SPI_DMA_INT_SET_REG.
    /// Its `spi_ll_set_int_stat` raises TRANS_DONE with `hw->dma_int_raw.trans_done = 1`
    /// (hal/esp32c3/include/hal/spi_ll.h:1170-1173 in v5.5.5, :1056-1059 in v4.4.8), the kick the
    /// queued-transfer ISR needs (see 0x44 below). Bits 21-31 are reserved and read 0
    /// (SPI_APP1_INT_RAW, bit 20, is the highest: spi_reg.h:899-900 in v5.5.5 and v4.4.8).
    pub fn with_writable_int_raw(self) -> Self { GpSpi { int_raw_writable: true, ..self } }
    pub fn irq(&self) -> bool { self.int_raw & self.int_ena != 0 }
    pub fn read(&self, off: u32) -> u32 {
        match off {
            0x00 => (self.regs.read(0) & !((1 << 23) | (1 << 24)))
                | if self.pending.is_some() { 1 << 24 } else { 0 }, // USR stays busy until completion
            0x34 => self.int_ena, 0x3c => self.int_raw, 0x40 => self.int_raw & self.int_ena,
            0x98..=0xd4 => self.w[((off - 0x98) / 4) as usize],
            0xf0 => 0x2101_0100,
            _ => self.regs.read(off),
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x00 => { self.regs.write(0, v & !((1 << 23) | (1 << 24))); if v & (1 << 24) != 0 { if self.slave_mode() { self.slave_armed = true; } else if self.pending.is_none() { self.transfer(); } } }
            0xe0 => { self.regs.write(0xe0, v); if v & (1 << 26) == 0 { self.slave_armed = false; self.slave_dma_prepared = false; self.slave_dma_preset.clear(); self.slave_dma_rx = None; } } // SPI_SLAVE_MODE (bit 26): leaving slave mode drops a stale arm
            0x34 => self.int_ena = v, 0x38 => self.int_raw &= !v,
            0x3c if self.int_raw_writable => self.int_raw = v & 0x1f_ffff, // bits 0-20 only
            // SPI_DMA_INT_SET_REG (0x44, bit 12 SPI_TRANS_DONE_INT_SET: "the software set bit for
            // SPI_TRANS_DONE_INT"; components/soc/esp32s3/register/soc/spi_reg.h, IDF v5.5.2) raises
            // raw status. The IDF driver depends on it: spi_hal_init forces TRANS_DONE through
            // spi_ll_set_int_stat (components/hal/esp32s3/include/hal/spi_ll.h,
            // `hw->dma_int_set.trans_done_int_set = 1`) with the interrupt allocated disabled, and
            // spi_device_queue_trans only enqueues and lets the bus lock enable the interrupt; the ISR
            // then starts the transaction (spi_new_trans -> spi_hal_user_start,
            // components/esp_driver_spi/src/gpspi/spi_master.c, IDF v5.5.2). Without the set bit the
            // ISR never runs and the first queued transfer never starts; polling transfers
            // (spi_device_polling_transmit, Arduino's SPI) set USR themselves and never noticed.
            0x44 => self.int_raw |= v,
            0x98..=0xd4 => self.w[((off - 0x98) / 4) as usize] = v,
            _ => self.regs.write(off, v),
        }
        self.refresh_slave_dma_cache();
    }
    fn transfer(&mut self) {
        let user = self.regs.read(0x10); let user1 = self.regs.read(0x14); let user2 = self.regs.read(0x18);
        let data_bits = (self.regs.read(0x1c) & 0x3ffff) + 1;
        self.dma_tx_pending = None;
        let mut tx = Vec::new();
        if user & (1 << 31) != 0 {                                        // command phase, LSB byte first
            let n = (((user2 >> 28) & 0xf) + 1).div_ceil(8); let c = user2 & 0xffff;
            for i in 0..n { tx.push((c >> (8 * i)) as u8); }
        }
        if user & (1 << 30) != 0 {                                        // address phase, MSB first from the top of ADDR
            let bits = (user1 >> 27) + 1; let n = bits.div_ceil(8); let a = self.regs.read(0x04);
            for i in 0..n { tx.push((a >> (24 - 8 * i)) as u8); }
        }
        let mut data_len = 0;
        if user & (1 << 27) != 0 {                                        // MOSI data phase from W0.. (or W8.. with HIGHPART)
            let n = data_bits.div_ceil(8) as usize;
            data_len = n;
            if self.regs.read(0x30) & (1 << 28) != 0 {                    // DMA_TX_ENA: the bus fetches the data through GDMA
                self.dma_tx_pending = Some(data_bits);
                if self.log { eprintln!("[spi{}] transfer {} header bytes, {} data bits by DMA", self.host, tx.len(), data_bits); }
            } else {
                let base = if user & (1 << 25) != 0 { 8 } else { 0 };
                for i in 0..n.min((16 - base) * 4) { tx.push((self.w[base + i / 4] >> (8 * (i % 4))) as u8); }
            }
        }
        let rx_len = if user & (1 << 28) != 0 { data_bits.div_ceil(8) as usize } else { 0 };
        let rx_word_base = if user & (1 << 24) != 0 { 8 } else { 0 };
        self.pending = Some(GpSpiTransfer { tx, rx_len, data_len, rx_word_base });
    }

    pub fn has_pending_transfer(&self) -> bool { self.pending.is_some() }

    /// S3 SPI_CLOCK, SPI_USER and SPI_CTRL wire clocks at the SPI source frequency.
    /// Normal SDR command/address/data phases only; this is a wire-time floor,
    /// without DMA setup, memory contention, CS setup/hold or source-clock changes.
    pub fn wire_source_cycles(&self) -> u64 {
        let user = self.regs.read(0x10);
        let ctrl = self.regs.read(0x08);
        let clock = self.regs.read(0x0c);
        let divider = if clock & (1 << 31) != 0 { 1 } else {
            (((clock >> 18) & 15) + 1) * (((clock >> 12) & 63) + 1)
        };
        let lanes = |oct, quad, dual| if oct { 8u64 } else if quad { 4 } else if dual { 2 } else { 1 };
        let mut clocks = 0;
        if user & (1 << 31) != 0 {
            clocks += u64::from(((self.regs.read(0x18) >> 28) & 15) + 1)
                .div_ceil(lanes(ctrl & (1 << 10) != 0, ctrl & (1 << 9) != 0, ctrl & (1 << 8) != 0));
        }
        if user & (1 << 30) != 0 {
            clocks += u64::from((self.regs.read(0x14) >> 27) + 1)
                .div_ceil(lanes(ctrl & (1 << 7) != 0, ctrl & (1 << 6) != 0, ctrl & (1 << 5) != 0));
        }
        if user & (1 << 29) != 0 { clocks += u64::from((self.regs.read(0x14) & 255) + 1); }
        let data_bits = u64::from((self.regs.read(0x1c) & 0x3ffff) + 1);
        let mosi = if user & (1 << 27) != 0 {
            data_bits.div_ceil(lanes(user & (1 << 14) != 0, user & (1 << 13) != 0, user & (1 << 12) != 0))
        } else { 0 };
        let miso = if user & (1 << 28) != 0 {
            data_bits.div_ceil(lanes(ctrl & (1 << 16) != 0, ctrl & (1 << 15) != 0, ctrl & (1 << 14) != 0))
        } else { 0 };
        // DOUTDIN overlaps the data phases; otherwise MOSI precedes MISO.
        clocks += if user & 1 != 0 { mosi.max(miso) } else { mosi + miso };
        (clocks * u64::from(divider)).max(1)
    }

    pub fn take_transfer(&mut self) -> Option<GpSpiTransfer> {
        if self.dma_tx_pending.is_some() {
            return None;
        }
        self.pending.take()
    }

    /// Cancel a transfer that the chip bus could not complete.
    pub fn abort_transfer(&mut self) {
        self.dma_tx_pending = None;
        self.pending = None;
    }

    /// Finish a transaction whose DMA source faulted. Hardware still completes the SPI command,
    /// allowing the driver to observe both TRANS_DONE and the GDMA descriptor error.
    pub fn fail_dma_tx(&mut self) {
        self.abort_transfer();
        self.int_raw |= 1 << 12;
    }

    /// The bus delivered the DMA data phase.
    pub fn complete_dma_tx(&mut self, data: &[u8]) {
        self.dma_tx_pending = None;
        if let Some(transfer) = self.pending.as_mut() {
            transfer.tx.extend_from_slice(&data[..data.len().min(transfer.data_len)]);
        }
        if self.log { eprintln!("[spi{}] dma data {} bytes: {:02x?}", self.host, data.len(), &data[..data.len().min(16)]); }
    }

    /// Complete a transfer with the board's MISO response.
    pub fn finish_transfer(&mut self, transfer: GpSpiTransfer, rx: &[u8]) {
        if transfer.rx_len != 0 {
            // DMA_CONF (0x30) bit 27 DMA_RX_ENA: MISO goes to the GDMA IN channel, not W0..W15.
            if self.dma_rx_divert && self.regs.read(0x30) & (1 << 27) != 0 {
                let mut data = rx[..transfer.rx_len.min(rx.len())].to_vec();
                data.resize(transfer.rx_len, 0xff);
                self.dma_rx = Some(data);
            }
            else { fill_spi_w!(self.w, transfer.rx_word_base, transfer.rx_len, rx); }
        }
        if self.log { eprintln!("[spi{}] transfer tx={} rx={}: {:02x?} (dma_conf {:#x}, user {:#x})", self.host, transfer.tx.len(), transfer.rx_len, &transfer.tx[..transfer.tx.len().min(16)], self.regs.read(0x30), self.regs.read(0x10)); }
        self.transfers += 1;
        self.int_raw |= 1 << 12;                                          // TRANS_DONE
    }

    /// SPI_SLAVE_MODE: SPI_SLAVE (0xe0) bit 26 on the S3/C3/C6 (IDF v5.5.4
    /// soc/esp32s3/register/soc/spi_reg.h:1615,1632; soc/esp32c3/.../spi_reg.h:1301,1318;
    /// soc/esp32c6/.../spi_reg.h:1943,2011). Unlike the classic ESP32 (bit 30 at 0x38) these
    /// chips have no CMD_DEFINE/SLAVE3 registers; their WRBUF/RDBUF-equivalent decode is the
    /// fixed HD command set in `slave_host_transfer_hd` below.
    pub fn slave_mode(&self) -> bool { self.regs.read(0xe0) & (1 << 26) != 0 }
    /// Slave HD gate: slave mode + USER (0x10) DOUTDIN bit 0 clear (half duplex: FD init sets
    /// it 1, `spi_ll_slave_init`, HD init sets it 0, `spi_ll_slave_hd_init` — IDF v5.5.4
    /// hal/esp32s3/include/hal/spi_ll.h:217,245; esp32c3:208,236; esp32c6:199,227) + USR_COMMAND
    /// bit 31 set (the HD init path always programs a command phase:
    /// `spi_ll_set_command_bitlen` sets `usr_command`, spi_slave_hd_hal.c:34). DOUTDIN is
    /// SPI_DOUTDIN (S3 spi_reg.h:339-346; C3:304-311; C6:236-242; USER bits 31/30/29 at
    /// S3:198-219, C3:177-198, C6:381-399). The IDF HD driver additionally sets
    /// DMA_SLV_SEG_TRANS_EN (DMA_CONF 0x30 bit 18; S3 spi_reg.h:802-807, C3:630-635,
    /// C6:894-900) via `spi_ll_slave_set_seg_mode` (spi_slave_hd_hal.c:70), but that bit gates
    /// DMA segment framing, not the BUF command decode, so it is not part of this predicate.
    pub fn slave_hd_mode(&self) -> bool {
        let user = self.regs.read(0x10);
        self.slave_mode() && user & 1 == 0 && user & (1 << 31) != 0
    }
    /// Latch SPI_SLAVE1 (0xe4): SLV_LAST_ADDR [31:26], SLV_LAST_COMMAND [25:18] (the wire
    /// command byte), SLV_DATA_BITLEN [17:0] (S3 spi_reg.h:1693-1711; C3:1379-1397;
    /// C6:2041-2065; the hal reads last_addr/data_bitlen back for HD segments,
    /// `spi_ll_slave_hd_get_last_addr`/`spi_ll_slave_get_rx_byte_len`, spi_ll.h).
    fn slave1_latch(&mut self, cmd: u32, addr: Option<u32>, data_bits: Option<u32>) {
        let mut s1 = self.regs.read(0xe4);
        s1 = (s1 & !(0xff << 18)) | ((cmd & 0xff) << 18);
        if let Some(a) = addr { s1 = (s1 & !(0x3f << 26)) | ((a & 0x3f) << 26); }
        if let Some(b) = data_bits { s1 = (s1 & !0x3_ffff) | (b & 0x3_ffff); }
        self.regs.write(0xe4, s1);
    }
    /// Slave window bytes from word `base`..16 (the FD preset direction or its reverse).
    fn slave_window(&self, base: usize) -> Vec<u8> { self.w[base..].iter().flat_map(|w| w.to_le_bytes()).collect() }
    /// Store a full window snapshot (from `slave_window`) back into W `base`..16.
    fn put_slave_window(&mut self, base: usize, bytes: &[u8]) {
        for (i, word) in self.w[base..].iter_mut().enumerate() {
            let mut b = [0xff; 4];
            for (k, slot) in b.iter_mut().enumerate() { if let Some(&v) = bytes.get(i * 4 + k) { *slot = v; } }
            *word = u32::from_le_bytes(b);
        }
    }
    /// Whether the guest has armed the next slave frame with USR (`spi_slave_hal_user_start`).
    pub fn slave_armed(&self) -> bool { self.slave_armed }
    /// Slave DMA length in bytes from MS_DLEN (0x1c) [17:0] (bitlen-1, ceil to bytes; an
    /// unprogrammed 0 falls back to `fallback`). The header calls MS_DATA_BITLEN also "the
    /// configured bit length in slave mode DMA RX controlled transfer" (IDF v5.5.4
    /// esp32s3 spi_reg.h:408-417, esp32c3:373-382, esp32c6:478-490); the TX preset length is
    /// the same clock count in a full-duplex frame (inferred, atomic CS delivery). Capped at
    /// 64 KiB so a guest word cannot force a huge stage, as on the classic model.
    fn slave_dma_dlen(&self, fallback: usize) -> usize {
        let v = self.regs.read(0x1c) & 0x3_ffff;
        let n = if v == 0 { fallback } else { ((v as usize) + 1).div_ceil(8) };
        n.min(65_536)
    }
    /// Preset bytes the bus should gather from the GDMA OUT chain for the armed frame.
    pub fn slave_dma_tx_len(&self) -> usize { self.slave_dma_dlen(0) }
    /// Honest slave-DMA gating, mirroring the classic model minus CMD_DEFINE (absent on the
    /// S3/C3/C6): slave mode, DMA_CONF (0x30) DMA_TX_ENA (28) and/or DMA_RX_ENA (27) set
    /// (IDF v5.5.4 esp32s3 spi_reg.h:745,767-778; esp32c3:573,595-606; esp32c6:874-877,927-940),
    /// and USR-armed for FD or `slave_hd_mode` for HD (the HD guest never arms USR per frame;
    /// it preloads GDMA links, which the bus pump gathers at link start through this same gate).
    /// GDMA link starts live in the chip bus's GDMA channels, so the bus step additionally
    /// requires a running channel before staging or draining. Without any DMA_ENA bit the
    /// frame stays on the PIO window, exactly as before.
    pub fn slave_dma_active(&self) -> bool {
        let dma = self.regs.read(0x30);
        self.slave_mode() && (self.slave_armed || self.slave_hd_mode()) && dma & ((1 << 28) | (1 << 27)) != 0
    }
    /// Refresh the cached slave-DMA gate bits from the live registers/arm state.
    fn refresh_slave_dma_cache(&mut self) {
        self.slave_dma_active_cached = self.slave_dma_active();
        self.dma_tx_ena_cached = self.regs.read(0x30) & (1 << 28) != 0;
    }
    /// The bus must stage the OUT preset for this armed frame (DMA_TX_ENA, not yet staged).
    pub fn slave_dma_prepare_needed(&self) -> bool {
        self.slave_dma_active() && self.regs.read(0x30) & (1 << 28) != 0 && !self.slave_dma_prepared
    }
    /// Bus work pending: an OUT preset to stage or staged MOSI to scatter.
    /// The cached gate bits keep the per-tick poll to field loads; they are
    /// refreshed on every register write and arm consumption (see the fields).
    pub fn slave_dma_busy(&self) -> bool {
        self.slave_dma_rx.is_some() || (self.slave_dma_active_cached && self.dma_tx_ena_cached && !self.slave_dma_prepared)
    }
    /// Bus hook: hand the gathered OUT preset to the model (seam choice: the shared model
    /// has no guest-memory DMA seam — GDMA channels and the OutMemory/InCh memory traits
    /// live in each chip bus — so staging/scattering happens at the bus level through the
    /// model's buffer APIs here, mirroring classic `spi_slave_dma_step`).
    pub fn stage_slave_dma_preset(&mut self, bytes: Vec<u8>) { self.slave_dma_preset = bytes; self.slave_dma_prepared = true; }
    /// Bus hook: mark the preset staged with no bytes (zero-length or faulted gather).
    pub fn mark_slave_dma_prepared(&mut self) { self.slave_dma_prepared = true; }
    /// Bus hook: take MOSI staged by a DMA frame for the GDMA IN scatter.
    pub fn take_slave_dma_rx(&mut self) -> Option<Vec<u8>> { self.slave_dma_rx.take() }
    /// Bus hook: put MOSI back when no GDMA IN channel runs yet (link not started).
    pub fn stage_slave_dma_rx(&mut self, bytes: Vec<u8>) { self.slave_dma_rx = Some(bytes); }

    /// `spi_ll_get_slave_hd_command` (spi_ll.h:1608-1631) modifier validation shared by the
    /// logical and lanes HD seams: (base, addr_lines, data_lines), or `None` with SLV_CMD_ERR
    /// latched on an unknown id/modifier or a modifier on SEG_END/EN_QPI.
    fn hd_cmd_lanes(&mut self, cmd: u8) -> Option<(u8, u8, u8)> {
        let (base, line_mod) = (cmd & 0xf, cmd & 0xf0);
        let (addr_lines, data_lines) = match line_mod { 0x00 => (1, 1), 0x10 => (1, 2), 0x50 => (2, 2), 0x20 => (1, 4), 0xa0 => (4, 4), _ => (0, 0) };
        if data_lines == 0 || (matches!(base, 5 | 6) && line_mod != 0) || !(1..=0x0a).contains(&base) { self.int_raw |= 1 << 16; return None; }
        Some((base, addr_lines, data_lines))
    }
    /// Control commands 5-10 completion (shared HD core: SLAVE1 latch + INT_RAW + transfers).
    fn hd_control(&mut self, cmd: u8, base: u8) {
        let mut bits = 1 << 12; // TRANS_DONE
        bits |= match base { 5 => 1 << 13, 6 => 1 << 3, 7 => 1 << 4, 8 => 1 << 5, 9 => 1 << 6, _ => 1 << 7 };
        self.slave1_latch(u32::from(cmd), None, None);
        self.int_raw |= bits; self.transfers += 1;
        if self.log { eprintln!("[spi{}] slave HD control cmd {:#04x}", self.host, cmd); }
    }
    /// Data commands 1-4 on decoded logical payload (shared HD core): WRBUF/WRDMA return zero
    /// clocks, RDBUF/RDDMA return the logical MISO bytes the seams then pack as they see fit.
    fn hd_data_frame(&mut self, cmd: u8, base: u8, addr_lines: u8, data_lines: u8, addr: u32, payload: &[u8]) -> Vec<u8> {
        let user = self.regs.read(0x10);
        let out_base = if user & (1 << 24) != 0 { 8 } else { 0 }; // USR_MISO_HIGHPART
        let in_base = if user & (1 << 25) != 0 { 8 } else { 0 };  // USR_MOSI_HIGHPART
        let mut bits = 1 << 12; // TRANS_DONE
        let addr_err = addr >= 64; // SLV_BUF_ADDR_ERR past the 64-byte shared buffer
        let miso = match base {
            1 => { // WRBUF: master writes the shared buffer, zero clocks back (classic CMD_DEFINE shape)
                let mut stored = 0;
                if addr_err { bits |= 1 << 15; } else {
                    let mut win = self.slave_window(in_base);
                    let at = addr as usize; // window-relative (the HD init clears *_HIGHPART)
                    if at < win.len() { let n = payload.len().min(win.len() - at); win[at..at + n].copy_from_slice(&payload[..n]); stored = n; self.put_slave_window(in_base, &win); }
                }
                if stored > 0 { bits |= 1 << 11; } // SLV_WR_BUF_DONE
                self.slave1_latch(u32::from(cmd), Some(addr), Some((stored * 8) as u32));
                vec![0; payload.len()]
            }
            2 => { // RDBUF: master clocks out the shared buffer at the byte address
                let win = self.slave_window(out_base);
                let mut out = Vec::new();
                if addr_err { bits |= 1 << 15; } else {
                    let at = addr as usize; // window-relative, as above
                    if at < win.len() { out = win[at..(at + payload.len()).min(win.len())].to_vec(); }
                }
                if !out.is_empty() { bits |= 1 << 10; } // SLV_RD_BUF_DONE
                self.slave1_latch(u32::from(cmd), Some(addr), Some((out.len() * 8) as u32));
                out
            }
            3 => { // WRDMA: payload streams to the guest through the bus GDMA IN scatter
                if !payload.is_empty() { self.slave_dma_rx = Some(payload.to_vec()); bits |= 1 << 9; } // SLV_WR_DMA_DONE
                self.slave1_latch(u32::from(cmd), Some(addr), Some((payload.len() * 8) as u32));
                vec![0; payload.len()]
            }
            _ => { // RDDMA: preset the bus staged from GDMA OUT (else the W window), clock-count length
                let mut out = if self.slave_dma_prepared { std::mem::take(&mut self.slave_dma_preset) } else { self.slave_window(out_base) };
                self.slave_dma_prepared = false;
                out.resize(payload.len(), 0xff); out.truncate(payload.len());
                if !out.is_empty() { bits |= 1 << 8; } // SLV_RD_DMA_DONE
                self.slave1_latch(u32::from(cmd), Some(addr), Some((out.len() * 8) as u32));
                out
            }
        };
        self.int_raw |= bits; self.transfers += 1;
        if self.log { eprintln!("[spi{}] slave HD frame cmd {:#04x} addr {} ({} addr lanes) data {} ({} data lanes)", self.host, cmd, addr, addr_lines, payload.len(), data_lines); }
        miso
    }

    /// Host seam for one guest-slave HD CS frame (separate entry; `slave_host_transfer`
    /// dispatches here when `slave_hd_mode()` holds, the FD API otherwise unchanged). The
    /// hardware command set is fixed (no CMD_DEFINE on S3/C3/C6): base ids 0x01 WRBUF /
    /// 0x02 RDBUF / 0x03 WRDMA / 0x04 RDDMA / 0x05 SEG_END / 0x06 EN_QPI / 0x07 WR_END /
    /// 0x08 INT0 / 0x09 INT1 / 0x0A INT2 (IDF v5.5.4 hal/esp32s3/include/hal/spi_ll.h:83-92;
    /// esp32c3:81-90; esp32c6:79-88), the low nibble of the command byte, optionally ORed
    /// with a line-mode modifier in the high nibble (0x00 1-line, 0x10/0x50 DIO,
    /// 0x20/0xA0 QIO; `spi_ll_get_slave_hd_command`, spi_ll.h:1608-1631 on S3, same
    /// table on C3/C6) decoding to (addr_lines, data_lines) = 0x00:(1,1), 0x10:(1,2),
    /// 0x50:(2,2), 0x20:(1,4), 0xA0:(4,4) (SEG_END/EN_QPI carry no modifier). This seam
    /// is logical, like the FD/master paths whose TX/RX are whole bytes: the host
    /// presents fields and payload as concatenated MSB-first logical bits, so lane
    /// widening is transparent in the byte layout -- the address field is still
    /// `addr_bits` logical bits, the dummy phase is still USER1 1-line cycles
    /// (`spi_ll_get_slave_hd_dummy_bits`, spi_ll.h:1638-1641), the data phase moves
    /// logical bytes, and SLAVE1 DATA_BITLEN counts logical bits. Pin-level per-lane
    /// captures (IO0..3 interleaving, fewer wire clocks) are not expressible on this
    /// MOSI-only `&[u8]` seam; they enter through `slave_host_transfer_hd_lanes`, which
    /// shares this decoder's core below, so latches and interrupts are identical.
    /// Frame layout per the guest's phase config, decoded as one MSB-first bit stream
    /// (the master shifts the address field out MSB-first, `spi_ll_set_address`:
    /// `addr << (32 - addrlen)`, IDF v5.5.4 hal/esp32s3/include/hal/spi_ll.h:1010-1028):
    /// command (USER2 0x18 USR_COMMAND_BITLEN [31:28]+1 bits, 1..16, S3 spi_reg.h:386-392;
    /// `spi_ll_set_command_bitlen`, spi_ll.h:979-983), then for the data commands 1-4 the
    /// address (USER1 0x14 USR_ADDR_BITLEN [31:27]+1 bits, 1..32, S3:348-354;
    /// `spi_ll_set_addr_bitlen`, spi_ll.h:994-998 — there is no combined CMD_ADDR_BITLEN
    /// field) and dummy (USR_DUMMY_CYCLELEN [7:0]+1 cycles, S3:377-383) phases, then the
    /// data clocks the master sends. The IDF driver structs document command/address/
    /// dummy fields as multiples of 8, at least 8 (esp_driver_spi spi_slave_hd.h:81-83;
    /// hal spi_slave_hd_hal.h:91-93), but the hardware fields above source any programmed
    /// bitlen, so sub-byte and non-byte-multiple phase sums (e.g. an 8-bit command with a
    /// 12-bit address) are decoded bit-exactly here: each field is accumulated MSB-first,
    /// the dummy bits are skipped, and the payload is the remaining whole bytes re-packed
    /// MSB-first after the header bits (a trailing partial byte is dropped). The command
    /// byte is the low 8 bits of the command field — the whole field at <=8 bits (a 4-bit
    /// field carries only the base id, no line modifier), the last byte at >8 bits, as
    /// before — matching the 8-bit SLAVE1 LAST_COMMAND latch. No USR arm is required or
    /// consumed: HD hardware is always listening once the guest preloads its
    /// buffers/links. WRBUF splices the payload into the shared W buffer at the byte
    /// address (the `spi_slave_hd_write_buffer` random-access file, 64 bytes:
    /// SOC_SPI_MAXIMUM_BUFFER_SIZE 64 on S3/C3/C6 soc_caps.h) and returns zero clocks;
    /// RDBUF returns the window bytes at that address for as many clocks as the master
    /// sends; WRDMA stages the payload for the bus GDMA IN scatter and RDDMA returns the
    /// bus-staged GDMA OUT preset (else the W window), both through the same staging the
    /// FD DMA path uses (`stage_slave_dma_preset`/`take_slave_dma_rx`); neither is capped
    /// by MS_DLEN (segment length is the master's clock count; the OUT preset gather is
    /// sized by the pump's `slave_dma_tx_len`). Control commands 5-10 move no data.
    /// Completion latches SLAVE1 LAST_COMMAND/LAST_ADDR/DATA_BITLEN (DATA_BITLEN stays
    /// payload bytes*8) plus TRANS_DONE (12) and the command's INT_RAW bit — WR_BUF (11),
    /// RD_BUF (10), WR_DMA (9), RD_DMA (8), DMA_SEG_TRANS_DONE (13) for SEG_END, EN_QPI
    /// (3), CMD7 (4) for WR_END, CMD8 (5) for INT0, CMD9 (6) for INT1, CMDA (7) for INT2
    /// (S3 spi_reg.h:1079-1208; C3:893-1021; C6:1270-1410), direction bits only when bytes
    /// actually moved, as on the FD path. An unsupported command byte (unknown id or line
    /// modifier), a frame shorter than the command field, or shorter than command+address
    /// latches SLV_CMD_ERR (16) and returns `None`; a buffer address above 63 latches
    /// SLV_BUF_ADDR_ERR (15) and moves no bytes (S3 spi_reg.h:1108-1122, C3:922-936,
    /// C6:1396-1412).
    pub fn slave_host_transfer_hd(&mut self, mosi: &[u8]) -> Option<Vec<u8>> {
        if !self.slave_hd_mode() { return None; }
        if mosi.is_empty() { return Some(Vec::new()); }
        let user = self.regs.read(0x10); let user1 = self.regs.read(0x14);
        let total_bits = mosi.len() * 8;
        let cmd_bits = (((self.regs.read(0x18) >> 28) & 0xf) + 1) as usize; // USER2 USR_COMMAND_BITLEN+1
        if total_bits < cmd_bits { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: truncated command
        let cmd = (hd_field(mosi, 0, cmd_bits) & 0xff) as u8;
        let (base, addr_lines, data_lines) = self.hd_cmd_lanes(cmd)?;
        if !(1..=4).contains(&base) { self.hd_control(cmd, base); return Some(Vec::new()); } // control: no addr/dummy/data phase
        let addr_bits = if user & (1 << 30) != 0 { ((user1 >> 27) & 0x1f) + 1 } else { 0 } as usize; // USR_ADDR
        let dummy_bits = if user & (1 << 29) != 0 { (user1 & 0xff) + 1 } else { 0 } as usize; // USR_DUMMY
        if total_bits < cmd_bits + addr_bits { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: truncated address
        let addr = hd_field(mosi, cmd_bits, addr_bits);
        let data_at = cmd_bits + addr_bits + dummy_bits;
        let payload = hd_take_bytes(mosi, data_at, total_bits.saturating_sub(data_at) / 8);
        Some(self.hd_data_frame(cmd, base, addr_lines, data_lines, addr, &payload))
    }

    /// Pin-level host seam for one guest-slave HD CS frame: the lanes-aware sibling of
    /// `slave_host_transfer_hd` for hosts that capture the IO0..IO3 pins per wire clock
    /// (the shape an S3-class bus pump feeds it; see `esp32s3` `gpspi_slave_hd_lanes_transfer`).
    /// Each phase (`HdLaneFrame.cmd/addr/data`) states its lane count and wire-clock count with
    /// bits packed MSB-first clock-major (see `HdLaneSegment`); the decoder validates those
    /// counts against the guest config and the command's line modifier
    /// (`spi_ll_get_slave_hd_command`, IDF v5.5.4 hal/esp32s3/include/hal/spi_ll.h:1608-1631:
    /// 0x00:(1,1) 0x10:(1,2) 0x50:(2,2) 0x20:(1,4) 0xA0:(4,4) addr/data lanes), reassembles the
    /// logical MSB-first address/payload bits the logical seam decodes (segment-local padding
    /// past a phase's last clock is dropped, never shifted into the next phase), and runs the
    /// same shared core (`hd_data_frame`/`hd_control`), so SLAVE1 latches, INT_RAW bits and
    /// DMA staging are identical to the logical seam for the equivalent frame. The dummy phase
    /// is derived from USER1 as on the logical seam and has no segment (it carries no bits).
    /// Returns the MISO segment for the master's data clocks, packed on the command's data
    /// lanes (`ceil(data.clocks * data_lines / 8)` bytes, zero bits past the logical return —
    /// e.g. a short RDBUF window): zero clocks for WRBUF/WRDMA, empty for control commands
    /// (whose addr/data segments are ignored, as trailing logical bytes are). An empty command
    /// segment mirrors the logical seam's empty frame (`Some(vec![])`). SLV_CMD_ERR (16) +
    /// `None` on: command segment not 1-line, any segment shorter in clocks or packed bytes
    /// than the guest phase config needs, an addr/data lane count mismatching the modifier
    /// (a present segment, clocks > 0), or the logical seam's command/modifier errors. The
    /// wasm host-visible form is `esp32sim_bridge_spi_slave_transfer_hd_lanes` (S3 only; see
    /// the S3 bus method doc).
    pub fn slave_host_transfer_hd_lanes(&mut self, frame: HdLaneFrame) -> Option<Vec<u8>> {
        if !self.slave_hd_mode() { return None; }
        if frame.cmd.clocks == 0 && frame.cmd.bytes.is_empty() { return Some(Vec::new()); }
        let user = self.regs.read(0x10); let user1 = self.regs.read(0x14);
        let cmd_bits = (((self.regs.read(0x18) >> 28) & 0xf) + 1) as usize; // USER2 USR_COMMAND_BITLEN+1
        let cmd_seg_bits = frame.cmd.clocks as usize * usize::from(frame.cmd.lanes);
        if frame.cmd.lanes != 1 || cmd_seg_bits < cmd_bits || frame.cmd.bytes.len() * 8 < cmd_seg_bits { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: bad/truncated command segment
        let cmd = (hd_field(frame.cmd.bytes, 0, cmd_bits) & 0xff) as u8;
        let (base, addr_lines, data_lines) = self.hd_cmd_lanes(cmd)?;
        if !(1..=4).contains(&base) { self.hd_control(cmd, base); return Some(Vec::new()); }
        let addr_bits = if user & (1 << 30) != 0 { ((user1 >> 27) & 0x1f) + 1 } else { 0 } as usize; // USR_ADDR
        let addr_lines_us = usize::from(addr_lines);
        let addr_clocks = addr_bits.div_ceil(addr_lines_us);
        if frame.addr.clocks > 0 && frame.addr.lanes != addr_lines { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: addr lanes != modifier
        if (frame.addr.clocks as usize) < addr_clocks || frame.addr.bytes.len() * 8 < addr_clocks * addr_lines_us { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: truncated address segment
        let addr = hd_field(frame.addr.bytes, 0, addr_bits);
        let data_lines_us = usize::from(data_lines);
        let data_seg_bits = frame.data.clocks as usize * data_lines_us;
        if frame.data.clocks > 0 && (frame.data.lanes != data_lines || frame.data.bytes.len() * 8 < data_seg_bits) { self.int_raw |= 1 << 16; return None; } // SLV_CMD_ERR: data lanes/bytes != modifier/clocks
        let payload = hd_take_bytes(frame.data.bytes, 0, data_seg_bits / 8);
        let miso = self.hd_data_frame(cmd, base, addr_lines, data_lines, addr, &payload);
        Some(hd_pack_lanes(&miso, data_lines, frame.data.clocks))
    }

    /// Host seam for one guest-slave CS frame, mirroring classic `ClassicGpSpi::slave_host_transfer`
    /// (esp32/src/spi.rs) in its full-duplex USR form: the preset W buffer clocks out as MISO
    /// while MOSI lands in W (PIO window W0..W15, or W8..W15 with the *_HIGHPART USER bits
    /// 24/25; IDF slave init clears both, spi_ll.h usr_{miso,mosi}_highpart). Returns `None`
    /// (zero work: no W/INT/SLAVE1 change, no master `pending`) when not in slave mode or the
    /// guest has not armed USR. On completion latches INT_RAW TRANS_DONE (bit 12) plus
    /// SLV_WR_BUF_DONE (11, MOSI landed) / SLV_RD_BUF_DONE (10, preset read out) when those
    /// directions moved bytes (IDF v5.5.4 esp32s3 spi_reg.h:1142,1149,1156; esp32c3:956,963,970;
    /// esp32c6:1374,1366,1358) and SLAVE1 (0xe4) SLV_DATA_BITLEN [17:0] = modelled MOSI bits
    /// clocked (esp32s3:1693-1711, esp32c3:1379-1397, esp32c6:2044-2065; the hal
    /// `spi_slave_hal_store_result` reads this back as the received bit length — inferred,
    /// atomic CS delivery, not hardware-validated). With slave DMA enabled (see
    /// `slave_dma_active`) the frame is uncapped: MISO is the preset the bus staged from the
    /// GDMA OUT chain (the W window when DMA_TX_ENA is clear or staging never ran), MOSI is
    /// staged for the bus GDMA IN scatter (dropped past the modelled length when DMA_RX_ENA
    /// is clear), lengths come from MS_DLEN, and INT_RAW latches SLV_WR_DMA_DONE (9, MOSI
    /// master-write) / SLV_RD_DMA_DONE (8, MISO master-read) instead of the *_BUF_DONE bits
    /// (IDF v5.5.4 esp32s3 spi_reg.h:1160-1173; esp32c3:974-987; esp32c6:1338-1351). Seam
    /// choice: streaming is bus-level (this model holds only the staged buffers; the chip
    /// buses gather/scatter through their GDMA channels, as classic `spi_slave_dma_step`
    /// does through its INLINK/OUTLINK chains). When `slave_hd_mode()` holds the frame is
    /// HD-framed instead (see `slave_host_transfer_hd`); the FD form above is untouched
    /// (FD init sets DOUTDIN=1, so the HD gate cannot hold in a configured FD guest).
    pub fn slave_host_transfer(&mut self, mosi: &[u8]) -> Option<Vec<u8>> {
        if !self.slave_mode() { return None; }
        if mosi.is_empty() { return Some(Vec::new()); }
        if self.slave_hd_mode() { return self.slave_host_transfer_hd(mosi); } // HD framing: no USR arm
        if !self.slave_armed { return None; }
        let dma_frame = self.slave_dma_active(); // captures the arm before it is consumed below
        self.slave_armed = false;
        self.refresh_slave_dma_cache();
        let user = self.regs.read(0x10);
        let out_base = if user & (1 << 24) != 0 { 8 } else { 0 }; // USR_MISO_HIGHPART
        let in_base = if user & (1 << 25) != 0 { 8 } else { 0 };  // USR_MOSI_HIGHPART
        if dma_frame {
            // DMA full-duplex (spi_slave_hal_prepare_data with use_dma): MISO is the preset
            // staged from the GDMA OUT chain (or the W window when only the RX side runs),
            // MOSI is staged for the bus IN scatter. Lengths are the MS_DLEN clock count.
            let dma = self.regs.read(0x30);
            let tx_ena = dma & (1 << 28) != 0; let rx_ena = dma & (1 << 27) != 0;
            let in_len = self.slave_dma_dlen(mosi.len()).min(mosi.len());
            let out_len = self.slave_dma_dlen(mosi.len());
            let mut miso = if tx_ena && self.slave_dma_prepared { std::mem::take(&mut self.slave_dma_preset) }
                else { self.w[out_base..].iter().flat_map(|w| w.to_le_bytes()).collect() };
            self.slave_dma_prepared = false;
            miso.resize(out_len, 0xff);
            if rx_ena { self.slave_dma_rx = Some(mosi[..in_len].to_vec()); }
            let s1 = self.regs.read(0xe4);
            self.regs.write(0xe4, (s1 & !0x3_ffff) | ((in_len as u32 * 8) & 0x3_ffff)); // SLV_DATA_BITLEN
            let mut bits = 1 << 12; // TRANS_DONE
            if rx_ena && in_len > 0 { bits |= 1 << 9; } // SLV_WR_DMA_DONE (master writes to slave)
            if tx_ena && out_len > 0 { bits |= 1 << 8; } // SLV_RD_DMA_DONE (master reads from slave)
            self.int_raw |= bits;
            self.transfers += 1;
            if self.log { eprintln!("[spi{}] slave DMA frame mosi={} miso={}", self.host, in_len, out_len); }
            return Some(miso);
        }
        let preset: Vec<u8> = self.w[out_base..].iter().flat_map(|w| w.to_le_bytes()).collect();
        let out_len = mosi.len().min(preset.len());
        let in_len = mosi.len().min((16 - in_base) * 4);
        fill_spi_w!(self.w, in_base, in_len, mosi);
        let s1 = self.regs.read(0xe4);
        self.regs.write(0xe4, (s1 & !0x3_ffff) | ((in_len as u32 * 8) & 0x3_ffff)); // SLV_DATA_BITLEN
        let mut bits = 1 << 12; // TRANS_DONE
        if in_len > 0 { bits |= 1 << 11; } // SLV_WR_BUF_DONE
        if out_len > 0 { bits |= 1 << 10; } // SLV_RD_BUF_DONE
        self.int_raw |= bits;
        self.transfers += 1;
        if self.log { eprintln!("[spi{}] slave frame mosi={} miso={}", self.host, in_len, out_len); }
        Some(preset[..out_len].to_vec())
    }
}

impl Device for GpSpi {
    fn read(&mut self, off: u32) -> u32 { GpSpi::read(self, off) }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { GpSpi::write(self, off, v); WriteEffect::NONE }
    fn irq_sources(&self) -> u64 { self.irq() as u64 }
    fn debug(&mut self, on: bool) { self.log = on; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_time_uses_read_lanes_and_duplex_phase_order() {
        let mut spi = GpSpi::new();
        spi.write(0x0c, 1 << 31);
        spi.write(0x1c, 31);
        for (user, ctrl, expected) in [
            ((1 << 28) | (1 << 13), 0, 32), // FWRITE must not shorten MISO
            (1 << 28, 1 << 15, 8),
            (1 << 28, 1 << 14, 16),
            ((1 << 27) | (1 << 28), 0, 64), // sequential half duplex
            ((1 << 27) | (1 << 28) | 1, 0, 32), // concurrent full duplex
            ((1 << 27) | (1 << 28) | (1 << 13), 1 << 14, 24),
        ] {
            spi.write(0x10, user);
            spi.write(0x08, ctrl);
            assert_eq!(spi.wire_source_cycles(), expected, "USER={user:#x} CTRL={ctrl:#x}");
        }
    }

    #[test]
    fn wire_time_uses_divider_and_quad_data_lanes() {
        let mut spi = GpSpi::new();
        spi.write(0x0c, 1 << 12); // 80 MHz / 2
        spi.write(0x10, (1 << 31) | (1 << 30) | (1 << 27) | (1 << 13));
        spi.write(0x18, 7 << 28); // eight command bits
        spi.write(0x14, 23 << 27); // 24 address bits, still single lane
        spi.write(0x1c, 32768 * 8 - 1);
        assert_eq!(spi.wire_source_cycles(), (8 + 24 + 32768 * 2) * 2);
        spi.write(0x00, 1 << 24);
        assert_ne!(spi.read(0) & (1 << 24), 0);
        let transfer = spi.take_transfer().unwrap();
        spi.finish_transfer(transfer, &[]);
        assert_eq!(spi.read(0) & (1 << 24), 0);
    }

    #[test]
    fn splits_phases_and_writes_the_board_response_to_miso_words() {
        let mut spi = GpSpi::new();
        let user = (1 << 31) | (1 << 30) | (1 << 28) | (1 << 27) | (1 << 24);
        spi.write(0x10, user);
        spi.write(0x14, 23 << 27);
        spi.write(0x18, (7 << 28) | 0x02);
        spi.write(0x04, 0x0400_0000);
        spi.write(0x1c, 23);
        spi.write(0x20, 0x3e);
        spi.write(0x98, 0x4433_2211);

        spi.write(0x00, 1 << 24);
        let transfer = spi.take_transfer().expect("USR must issue one board transaction");
        assert_eq!(transfer.tx, [0x02, 0x04, 0x00, 0x00, 0x11, 0x22, 0x33]);
        assert_eq!(transfer.rx_len, 3);
        assert_eq!(spi.transfers, 0);

        spi.finish_transfer(transfer, &[0xa5, 0x5a]);
        assert_eq!(spi.w[8], 0xffff_5aa5);
        assert_ne!(spi.int_raw & (1 << 12), 0);
        assert_eq!(spi.transfers, 1);
    }

    #[test]
    fn dma_transfer_is_not_visible_until_the_bus_supplies_its_data() {
        let mut spi = GpSpi::new();
        spi.write(0x30, 1 << 28);
        spi.write(0x10, 1 << 27);
        spi.write(0x1c, 15);
        spi.write(0x00, 1 << 24);

        assert!(spi.take_transfer().is_none());
        spi.complete_dma_tx(&[0x12, 0x34]);
        let transfer = spi.take_transfer().expect("DMA completion makes the transfer visible");
        assert_eq!(transfer.tx, [0x12, 0x34]);
        spi.finish_transfer(transfer, &[]);
        assert_eq!(spi.transfers, 1);
    }

    #[test]
    fn cpu_transfer_requires_aborting_an_active_dma_wait() {
        let mut spi = GpSpi::new();
        spi.write(0x30, 1 << 28);
        spi.write(0x10, 1 << 27);
        spi.write(0x1c, 7);
        spi.write(0x00, 1 << 24);
        assert!(spi.take_transfer().is_none());

        spi.abort_transfer();
        spi.write(0x30, 0);
        spi.write(0x98, 0x5a);
        spi.write(0x00, 1 << 24);

        let transfer = spi.take_transfer().expect("CPU transaction may start after abort");
        assert_eq!(transfer.tx, [0x5a]);
    }
    /// SPI_DMA_INT_SET_REG (0x44): the ISR kick ESP-IDF's spi_master relies on. The driver sets
    /// TRANS_DONE here at init while its interrupt is disabled, so enabling the interrupt later
    /// enters the ISR that starts the first queued transaction.
    #[test]
    fn dma_int_set_raises_raw_status_and_the_interrupt() {
        let mut spi = GpSpi::new();
        spi.write(0x34, 1 << 12);
        assert_eq!(spi.read(0x3c), 0);
        assert!(!spi.irq());
        spi.write(0x44, 1 << 12);
        assert_eq!(spi.read(0x3c) & (1 << 12), 1 << 12, "INT_RAW shows the set bit");
        assert_eq!(spi.read(0x40) & (1 << 12), 1 << 12, "INT_ST shows it while enabled");
        assert!(spi.irq());
        spi.write(0x38, 1 << 12);
        assert_eq!(spi.read(0x3c), 0, "INT_CLR clears it again");
        assert!(!spi.irq());
    }
    /// The C3's INT_RAW takes the driver's read-modify-write; elsewhere a write leaves it alone.
    #[test]
    fn int_raw_write_raises_trans_done_only_where_it_is_writable() {
        for writable in [false, true] {
            let mut spi = if writable { GpSpi::new().with_writable_int_raw() } else { GpSpi::new() };
            spi.write(0x34, 1 << 12);
            spi.write(0x3c, spi.read(0x3c) | (1 << 12));
            assert_eq!(spi.irq(), writable);
            assert_eq!(spi.read(0x3c), if writable { 1 << 12 } else { 0 });
            spi.write(0x3c, u32::MAX);
            assert_eq!(spi.read(0x3c), if writable { 0x1f_ffff } else { 0 }, "reserved bits read 0");
        }
    }
    #[test]
    fn slave_idle_is_a_noop_until_the_guest_arms_usr() {
        let mut spi = GpSpi::new();
        spi.write(0x98, 0x4433_2211);
        assert_eq!(spi.slave_host_transfer(&[1, 2]), None, "not a slave yet");
        spi.write(0xe0, 1 << 26); // SPI_SLAVE_MODE
        assert_eq!(spi.slave_host_transfer(&[0xa5]), None, "guest has not armed USR");
        assert_eq!(spi.slave_host_transfer(&[]), Some(Vec::new()), "empty frame mirrors the classic seam");
        assert_eq!(spi.w[0], 0x4433_2211, "idle frames touch nothing");
        assert_eq!((spi.transfers, spi.int_raw), (0, 0));
        assert!(!spi.has_pending_transfer() && !spi.slave_armed());
        spi.write(0x00, 1 << 24); // USR arm
        assert!(spi.slave_armed() && !spi.has_pending_transfer(), "slave USR must not start a master transfer");
        assert_eq!(spi.slave_host_transfer(&[0xa5]).unwrap(), [0x11]);
        assert_eq!(spi.slave_host_transfer(&[0xa5]), None, "the arm is consumed by its frame");
    }
    #[test]
    fn slave_full_duplex_frame_returns_preset_and_lands_mosi() {
        let mut spi = GpSpi::new();
        spi.write(0x98, 0x4433_2211);
        spi.write(0xe0, 1 << 26);
        spi.write(0x34, (1 << 12) | (1 << 11) | (1 << 10)); // TRANS_DONE|WR_BUF|RD_BUF inten
        spi.write(0x00, 1 << 24);
        let miso = spi.slave_host_transfer(&[0xa5, 0x5a, 0x3c, 0x99]).unwrap();
        assert_eq!(miso, [0x11, 0x22, 0x33, 0x44], "preset W clocks out as MISO");
        assert_eq!(spi.read(0x98), 0x993c_5aa5, "MOSI lands in W0");
        assert_eq!(spi.w[1], 0xffff_ffff, "the rest of the window pads with ones");
        assert_eq!(spi.int_raw & ((1 << 12) | (1 << 11) | (1 << 10)), (1 << 12) | (1 << 11) | (1 << 10));
        assert!(spi.irq());
        assert_eq!(spi.read(0xe4) & 0x3_ffff, 32, "SLV_DATA_BITLEN: four bytes clocked");
        assert_eq!(spi.transfers, 1);
        spi.write(0x38, spi.read(0x3c)); // INT_CLR
        assert!(!spi.irq());
    }
    #[test]
    fn slave_highpart_and_window_cap_and_mode_clear() {
        let mut spi = GpSpi::new();
        spi.write(0x10, (1 << 24) | (1 << 25)); // MISO/MOSI highpart: W8..W15 only
        spi.write(0xe0, 1 << 26);
        spi.write(0xb8, 0x4433_2211); // W8 (0x98 + 8*4)
        spi.write(0x00, 1 << 24);
        let miso = spi.slave_host_transfer(&[0xa5, 0x5a, 0x3c, 0x99]).unwrap();
        assert_eq!(miso, [0x11, 0x22, 0x33, 0x44]);
        assert_eq!(spi.read(0xb8), 0x993c_5aa5);
        assert_eq!(spi.w[0], 0, "low half untouched in highpart mode");
        spi.write(0x10, 0);
        spi.write(0x00, 1 << 24);
        let mosi: Vec<u8> = (0..100).map(|i| i as u8).collect();
        let miso = spi.slave_host_transfer(&mosi).unwrap();
        assert_eq!(miso.len(), 64, "PIO window caps the frame with DMA disabled");
        assert_eq!(spi.read(0xe4) & 0x3_ffff, 64 * 8);
        spi.write(0x00, 1 << 24); // re-arm, then drop slave mode
        spi.write(0xe0, 0);
        assert!(!spi.slave_armed() && spi.slave_host_transfer(&[1]).is_none(), "leaving slave mode drops the arm");
    }
    #[test]
    fn slave_dma_frame_streams_beyond_the_pio_window() {
        let mut spi = GpSpi::new();
        spi.write(0xe0, 1 << 26); // SPI_SLAVE_MODE
        spi.write(0x30, (1 << 28) | (1 << 27)); // DMA_CONF: DMA_TX_ENA|DMA_RX_ENA
        spi.write(0x1c, 256 * 8 - 1); // MS_DLEN: 256 bytes clocked
        spi.write(0x34, (1 << 12) | (1 << 9) | (1 << 8)); // TRANS_DONE|WR_DMA|RD_DMA inten
        spi.write(0x00, 1 << 24); // USR arm
        assert!(spi.slave_dma_active() && spi.slave_dma_prepare_needed(), "DMA slave armed, preset unstaged");
        let preset: Vec<u8> = (0..256).map(|i| (i as u8) ^ 0x5a).collect();
        let mosi: Vec<u8> = (0..256).map(|i| (i as u8).wrapping_mul(7).wrapping_add(1)).collect();
        spi.stage_slave_dma_preset(preset.clone()); // as the bus GDMA OUT gather hands it over
        assert!(!spi.slave_dma_prepare_needed() && spi.slave_host_transfer(&mosi).unwrap() == preset, "preset MISO verbatim");
        assert_eq!(spi.int_raw & ((1 << 12) | (1 << 11) | (1 << 10) | (1 << 9) | (1 << 8)), (1 << 12) | (1 << 9) | (1 << 8), "TRANS_DONE|WR_DMA|RD_DMA, no *_BUF bits");
        assert!(spi.irq());
        assert_eq!(spi.read(0xe4) & 0x3_ffff, 256 * 8, "SLAVE1 data bitlen uncapped");
        assert_eq!(spi.take_slave_dma_rx().as_deref(), Some(&mosi[..]), "MOSI staged for the bus IN scatter");
        assert_eq!(spi.transfers, 1);
        assert!(!spi.slave_armed(), "the arm is consumed by its frame");
    }
    /// HD guest config as `spi_slave_hd_hal_init` leaves it: slave mode, DOUTDIN=0,
    /// command/address/dummy phases 8 bits each (USER/USR_COMMAND|ADDR|DUMMY, USER1
    /// addr-bitlen-1|dummy-cyclelen, USER2 command-bitlen-1), DMA seg-trans enabled.
    fn hd_spi() -> GpSpi {
        let mut spi = GpSpi::new();
        spi.write(0x98, 0x4433_2211); spi.write(0x9c, 0x8877_6655); // W0/W1 preset bytes
        spi.write(0xe0, 1 << 26); // SLAVE_MODE
        spi.write(0x10, (1 << 31) | (1 << 30) | (1 << 29)); // USR_COMMAND|ADDR|DUMMY, DOUTDIN=0
        spi.write(0x14, (7 << 27) | 7); // 8-bit address, 8 dummy clocks
        spi.write(0x18, 7 << 28); // 8-bit command
        spi.write(0x30, 1 << 18); // DMA_SLV_SEG_TRANS_EN
        spi.write(0x34, (1 << 12) | (1 << 11) | (1 << 10) | (1 << 9) | (1 << 8) | (1 << 6));
        spi
    }
    #[test]
    fn slave_hd_wrbuf_rdbuf_at_byte_addr_with_last_latches() {
        let mut spi = hd_spi();
        assert!(spi.slave_hd_mode() && !spi.slave_armed(), "HD listening, no USR arm needed");
        // WRBUF 0x01, addr 2, dummy, payload: splices into W0/W1 at byte 2, zero clocks back.
        let miso = spi.slave_host_transfer(&[0x01, 0x02, 0x00, 0xde, 0xad, 0xbe, 0xef]).unwrap();
        assert_eq!(miso, [0, 0, 0, 0]);
        assert_eq!(spi.read(0x98), 0xadde_2211, "payload landed at byte addr 2");
        assert_eq!(spi.read(0x9c), 0x8877_efbe);
        let s1 = spi.read(0xe4);
        assert_eq!((s1 >> 18) & 0xff, 0x01, "LAST_COMMAND=WRBUF");
        assert_eq!((s1 >> 26) & 0x3f, 2, "LAST_ADDR=2");
        assert_eq!(s1 & 0x3_ffff, 32, "DATA_BITLEN: 4 payload bytes");
        assert_eq!(spi.int_raw & ((1 << 12) | (1 << 11) | (1 << 10)), (1 << 12) | (1 << 11), "TRANS|WR_BUF");
        assert!(spi.irq());
        spi.write(0x38, spi.read(0x3c)); // INT_CLR
        // RDBUF 0x02 through the FD seam dispatch: preset at addr 2 clocks back out.
        let miso = spi.slave_host_transfer(&[0x02, 0x02, 0x00, 0, 0, 0, 0]).unwrap();
        assert_eq!(miso, [0xde, 0xad, 0xbe, 0xef]);
        let s1 = spi.read(0xe4);
        assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x02, 2, 32));
        assert_ne!(spi.int_raw & (1 << 10), 0, "RD_BUF_DONE");
        spi.write(0x38, spi.read(0x3c));
        // Short read via the explicit HD entry: only the clocks the master sends come back.
        let miso = spi.slave_host_transfer_hd(&[0x02, 0x00, 0x00, 0, 0, 0]).unwrap();
        assert_eq!(miso, [0x11, 0x22, 0xde]);
        assert_eq!(spi.read(0xe4) & 0x3_ffff, 24);
        assert_eq!(spi.transfers, 3);
    }
    #[test]
    fn slave_hd_dma_staging_control_ints_and_errors() {
        let mut spi = hd_spi();
        spi.write(0x30, (1 << 18) | (1 << 28) | (1 << 27)); // seg + DMA_TX/RX_ENA
        assert!(spi.slave_dma_active(), "HD gate alone activates slave DMA (pump staging)");
        spi.stage_slave_dma_preset((0..8).map(|i| 0xa0 + i).collect()); // as the bus GDMA OUT gather hands it over
        let miso = spi.slave_host_transfer_hd(&[0x04, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap(); // RDDMA + 8 clocks
        assert_eq!(miso, (0..8).map(|i| 0xa0 + i).collect::<Vec<_>>(), "staged preset verbatim");
        assert_ne!(spi.int_raw & (1 << 8), 0, "RD_DMA_DONE");
        spi.write(0x38, spi.read(0x3c));
        let miso = spi.slave_host_transfer_hd(&[0x03, 0x00, 0x00, 1, 2, 3, 4]).unwrap(); // WRDMA
        assert_eq!(miso, [0, 0, 0, 0]);
        assert_eq!(spi.take_slave_dma_rx().as_deref(), Some(&[1, 2, 3, 4][..]), "payload staged for GDMA IN");
        assert_ne!(spi.int_raw & (1 << 9), 0, "WR_DMA_DONE");
        spi.write(0x38, spi.read(0x3c));
        assert_eq!(spi.slave_host_transfer_hd(&[0x09]).unwrap(), Vec::<u8>::new(), "INT1 control cmd");
        assert_ne!(spi.int_raw & (1 << 6), 0, "CMD9_INT");
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 0x09, "LAST_COMMAND=INT1");
        let done = spi.transfers;
        assert_eq!(spi.slave_host_transfer_hd(&[0x7f, 0x00]), None, "unknown command id");
        assert_ne!(spi.int_raw & (1 << 16), 0, "SLV_CMD_ERR");
        assert_eq!(spi.transfers, done, "error frame moves nothing");
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 0x09, "LAST_COMMAND survives the error");
        spi.write(0x38, spi.read(0x3c));
        let before = spi.read(0x98);
        assert_eq!(spi.slave_host_transfer_hd(&[0x01, 64, 0x00, 0xaa]).unwrap(), [0], "BUF addr 64 past the buffer");
        assert_ne!(spi.int_raw & (1 << 15), 0, "SLV_BUF_ADDR_ERR");
        assert_eq!(spi.read(0x98), before, "nothing landed");
        spi.write(0x10, (1 << 31) | (1 << 30) | (1 << 29) | 1); // DOUTDIN=1: FD init shape
        assert!(!spi.slave_hd_mode() && spi.slave_host_transfer_hd(&[0x01, 0, 0, 9]).is_none(), "HD entry refuses a non-HD guest");
    }
    /// HD guest with programmed phase bitlens (USER2 cmd_bits-1, USER1 addr_bits-1 /
    /// dummy_bits-1 cycles; dummy_bits=0 clears USR_DUMMY), on the `hd_spi` presets.
    fn hd_spi_bits(cmd_bits: u32, addr_bits: u32, dummy_bits: u32) -> GpSpi {
        let mut spi = hd_spi();
        spi.write(0x10, (1 << 31) | (1 << 30) | if dummy_bits > 0 { 1 << 29 } else { 0 });
        spi.write(0x14, ((addr_bits - 1) << 27) | if dummy_bits > 0 { dummy_bits - 1 } else { 0 });
        spi.write(0x18, (cmd_bits - 1) << 28);
        spi
    }
    /// Pack MSB-first bit fields `(value, bits)` followed by tail bytes into frame bytes,
    /// padding the final byte's unused low bits with zeros (the seam's bit-stream shape).
    fn hd_pack(fields: &[(u32, usize)], tail: &[u8]) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        for &(v, n) in fields { for i in (0..n).rev() { bits.push((v >> i) & 1 == 1); } }
        for &b in tail { for i in (0..8).rev() { bits.push((b >> i) & 1 == 1); } }
        while !bits.len().is_multiple_of(8) { bits.push(false); }
        bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | u8::from(b))).collect()
    }
    #[test]
    fn slave_hd_subbyte_addr12_lands_and_reads_payload_for_all_data_cmds() {
        let mut spi = hd_spi_bits(8, 12, 8); // cmd8 + addr12 + dummy8 = 28 header bits
        // WRBUF 0x01 addr 2: payload re-packs across the nibble boundary after bit 28.
        let frame = hd_pack(&[(0x01, 8), (2, 12), (0, 8)], &[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(spi.slave_host_transfer(&frame).unwrap(), [0, 0, 0, 0], "WRBUF zero clocks back");
        assert_eq!(spi.read(0x98), 0xadde_2211, "payload spliced at byte addr 2");
        assert_eq!(spi.read(0x9c), 0x8877_efbe);
        let s1 = spi.read(0xe4);
        assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x01, 2, 32), "LAST_COMMAND/ADDR/DATA_BITLEN");
        spi.write(0x38, spi.read(0x3c));
        // RDBUF 0x02 addr 2: the same sub-byte header clocks the payload back out.
        let frame = hd_pack(&[(0x02, 8), (2, 12), (0, 8)], &[0, 0, 0, 0]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0xde, 0xad, 0xbe, 0xef]);
        let s1 = spi.read(0xe4);
        assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x02, 2, 32));
        assert_ne!(spi.int_raw & (1 << 10), 0, "SLV_RD_BUF_DONE");
        spi.write(0x38, spi.read(0x3c));
        // WRDMA 0x03 addr 5: payload after the 28-bit header stages for GDMA IN.
        let frame = hd_pack(&[(0x03, 8), (5, 12), (0, 8)], &[1, 2, 3]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0, 0, 0]);
        assert_eq!(spi.take_slave_dma_rx().as_deref(), Some(&[1, 2, 3][..]), "payload staged for GDMA IN");
        assert_ne!(spi.int_raw & (1 << 9), 0, "SLV_WR_DMA_DONE");
        assert_eq!(((spi.read(0xe4) >> 18) & 0xff, (spi.read(0xe4) >> 26) & 0x3f, spi.read(0xe4) & 0x3_ffff), (0x03, 5, 24));
        spi.write(0x38, spi.read(0x3c));
        // RDDMA 0x04 addr 5: the staged preset clocks out in the re-packed payload length.
        spi.stage_slave_dma_preset(vec![0xa0, 0xa1, 0xa2]);
        let frame = hd_pack(&[(0x04, 8), (5, 12), (0, 8)], &[0, 0, 0]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0xa0, 0xa1, 0xa2]);
        assert_ne!(spi.int_raw & (1 << 8), 0, "SLV_RD_DMA_DONE");
        assert_eq!(((spi.read(0xe4) >> 18) & 0xff, (spi.read(0xe4) >> 26) & 0x3f, spi.read(0xe4) & 0x3_ffff), (0x04, 5, 24));
    }
    #[test]
    fn slave_hd_subbyte_cmd_field_variants_decode_base_id() {
        // 4-bit command field: only the base id is on the wire (no line modifier).
        let mut spi = hd_spi_bits(4, 8, 8); // header = 4+8+8 = 20 bits
        let frame = hd_pack(&[(0x01, 4), (3, 8), (0, 8)], &[0xa5, 0x5a]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0, 0]);
        assert_eq!(spi.read(0x98), 0xa533_2211, "payload at byte addr 3");
        assert_eq!(spi.read(0x9c), 0x8877_665a);
        let s1 = spi.read(0xe4);
        assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (0x01, 3, 16));
        // 4-bit control command INT1 (9): in the high nibble of the single frame byte.
        let frame = hd_pack(&[(9, 4)], &[]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), Vec::<u8>::new());
        assert_ne!(spi.int_raw & (1 << 6), 0, "CMD9_INT");
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 9, "LAST_COMMAND=INT1");
        // 16-bit command field (byte-aligned regression): the low byte is the command.
        let mut spi = hd_spi_bits(16, 8, 8);
        let frame = hd_pack(&[(0x0001, 16), (0, 8), (0, 8)], &[0x7e]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0]);
        assert_eq!(spi.read(0x98), 0x4433_227e, "payload at byte addr 0");
        // 12-bit command field carrying RDBUF (2) in its low byte, addr 1 reads preset out.
        let mut spi = hd_spi_bits(12, 8, 8); // header = 12+8+8 = 28 bits
        let frame = hd_pack(&[(0x002, 12), (1, 8), (0, 8)], &[0, 0]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0x22, 0x33]);
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 0x02, "LAST_COMMAND=RDBUF");
        // Sub-byte dummy (4 cycles): header = 8+8+4 = 20 bits, payload still byte-accurate.
        let mut spi = hd_spi_bits(8, 8, 4);
        let frame = hd_pack(&[(0x01, 8), (2, 8), (0, 4)], &[0x99]);
        assert_eq!(spi.slave_host_transfer_hd(&frame).unwrap(), [0]);
        assert_eq!(spi.read(0x98), 0x4499_2211, "payload nibble-shifted to byte addr 2");
    }
    #[test]
    fn slave_hd_subbyte_truncated_command_and_address_are_cmd_err() {
        let mut spi = hd_spi_bits(8, 12, 8); // needs 8 cmd bits, then 12 addr bits
        let w0 = spi.read(0x98);
        for frame in [hd_pack(&[(0x01, 8)], &[]), hd_pack(&[(0x01, 8), (0, 8)], &[])] {
            assert_eq!(spi.slave_host_transfer_hd(&frame), None, "frame shorter than cmd+addr");
        }
        assert_ne!(spi.int_raw & (1 << 16), 0, "SLV_CMD_ERR");
        assert_eq!(spi.transfers, 0, "error frames move nothing");
        assert_eq!(spi.read(0x98), w0, "nothing landed");
        let mut spi = hd_spi_bits(16, 8, 8); // a single byte cannot hold the 16-bit field
        assert_eq!(spi.slave_host_transfer_hd(&[0x01]), None, "truncated command field");
        assert_ne!(spi.int_raw & (1 << 16), 0, "SLV_CMD_ERR");
    }
    /// DIO/QIO line modifiers (spi_ll.h:1608-1631 table): on this logical-byte seam the
    /// frame layout is unchanged (addr_bits logical address bits, dummy cycles, logical
    /// payload bytes, DATA_BITLEN in logical bits) and LAST_COMMAND carries the modifier.
    #[test]
    fn slave_hd_dio_qio_modifiers_move_logical_payload_for_data_cmds() {
        for mod_bits in [0x10u8, 0x50, 0x20, 0xa0] {
            let mut spi = hd_spi();
            let wr = 0x01 | mod_bits;
            assert_eq!(spi.slave_host_transfer_hd(&[wr, 2, 0, 0xde, 0xad]).unwrap(), [0, 0], "WRBUF modifier {mod_bits:#04x}");
            assert_eq!(spi.read(0x98), 0xadde_2211, "payload landed, modifier {mod_bits:#04x}");
            let s1 = spi.read(0xe4);
            assert_eq!(((s1 >> 18) & 0xff, (s1 >> 26) & 0x3f, s1 & 0x3_ffff), (u32::from(wr), 2, 16), "LAST_COMMAND carries modifier {mod_bits:#04x}");
            assert_ne!(spi.int_raw & (1 << 11), 0, "SLV_WR_BUF_DONE");
            spi.write(0x38, spi.read(0x3c));
            let rd = 0x02 | mod_bits;
            assert_eq!(spi.slave_host_transfer_hd(&[rd, 2, 0, 0, 0]).unwrap(), [0xde, 0xad], "RDBUF modifier {mod_bits:#04x}");
            assert_ne!(spi.int_raw & (1 << 10), 0, "SLV_RD_BUF_DONE");
            assert_eq!((spi.read(0xe4) >> 18) & 0xff, u32::from(rd));
        }
        let mut spi = hd_spi();
        spi.write(0x30, (1 << 18) | (1 << 28) | (1 << 27)); // seg + DMA on
        // WRDMA in QIO addr+data (0xA3): payload stages logical bytes for the GDMA IN scatter.
        assert_eq!(spi.slave_host_transfer_hd(&[0xa3, 5, 0, 1, 2, 3]).unwrap(), [0, 0, 0]);
        assert_eq!(spi.take_slave_dma_rx().as_deref(), Some(&[1, 2, 3][..]));
        assert_eq!(((spi.read(0xe4) >> 18) & 0xff, (spi.read(0xe4) >> 26) & 0x3f, spi.read(0xe4) & 0x3_ffff), (0xa3, 5, 24));
        spi.write(0x38, spi.read(0x3c));
        // RDDMA in DIO addr+data (0x54): the staged preset clocks out logical bytes.
        spi.stage_slave_dma_preset(vec![0xb0, 0xb1]);
        assert_eq!(spi.slave_host_transfer_hd(&[0x54, 5, 0, 0, 0]).unwrap(), [0xb0, 0xb1]);
        assert_ne!(spi.int_raw & (1 << 8), 0, "SLV_RD_DMA_DONE");
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 0x54);
        spi.write(0x38, spi.read(0x3c));
        // Control INT1 with a QIO data modifier (0x29): the driver ORs the modifier in
        // (spi_ll.h:1613-1625; only SEG_END/EN_QPI are forced modifier-free).
        assert_eq!(spi.slave_host_transfer_hd(&[0x29]).unwrap(), Vec::<u8>::new());
        assert_ne!(spi.int_raw & (1 << 6), 0, "CMD9_INT");
        assert_eq!((spi.read(0xe4) >> 18) & 0xff, 0x29, "LAST_COMMAND=INT1|QIO-data");
        // SEG_END/EN_QPI with any modifier, and unknown modifiers, are command errors.
        let done = spi.transfers;
        for bad in [0x15u8, 0x26, 0x31, 0x71] {
            assert_eq!(spi.slave_host_transfer_hd(&[bad]), None, "cmd {bad:#04x} must be rejected");
        }
        assert_ne!(spi.int_raw & (1 << 16), 0, "SLV_CMD_ERR");
        assert_eq!(spi.transfers, done, "error frames move nothing");
    }
    /// Pack per-clock lane groups MSB-first clock-major (the `HdLaneSegment` wire shape):
    /// `(value, lanes)` per clock, lane0 in the group's highest bit, final byte zero-padded.
    fn hd_lane_pack(groups: &[(u32, usize)]) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        for &(v, n) in groups { for i in (0..n).rev() { bits.push((v >> i) & 1 == 1); } }
        while !bits.len().is_multiple_of(8) { bits.push(false); }
        bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | u8::from(b))).collect()
    }
    /// Extract lane `lane` of clock `clock` from a packed segment stream (MSB-first).
    fn hd_lane_bit(packed: &[u8], clock: usize, lanes: usize, lane: usize) -> u32 {
        let p = clock * lanes + lane;
        u32::from((packed[p / 8] >> (7 - p % 8)) & 1)
    }
    #[test]
    fn slave_hd_lanes_qio_write_matches_logical_seam_and_read_returns_packed_nibbles() {
        // Logical-seam reference: WRBUF|QIO-data (0x20 -> cmd 0x21) addr 2, payload DE AD.
        let mut reference = hd_spi();
        assert_eq!(reference.slave_host_transfer_hd(&[0x21, 2, 0, 0xde, 0xad]).unwrap(), [0, 0]);
        // Lanes frame: cmd 1-lane, addr 1-lane, data 4-lane as packed nibble clocks D E A D.
        let cmd = hd_lane_pack(&[(0x21, 8)]);
        let addr = hd_lane_pack(&[(2, 8)]);
        let addr4 = hd_lane_pack(&[(0, 4), (2, 4)]); // the same addr on 4 lanes (0xA0 below)
        let data = hd_lane_pack(&[(0xd, 4), (0xe, 4), (0xa, 4), (0xd, 4)]);
        assert_eq!(data, [0xde, 0xad], "packed nibbles byte-pack the logical payload");
        let mut spi = hd_spi();
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr },
            data: HdLaneSegment { lanes: 4, clocks: 4, bytes: &data },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame).unwrap(), [0, 0], "WRBUF zero clocks back, lane-packed");
        assert_eq!(spi.w, reference.w, "identical guest buffer contents as the logical seam");
        assert_eq!(spi.read(0xe4), reference.read(0xe4), "identical SLAVE1 latches");
        assert_eq!(spi.int_raw, reference.int_raw, "identical interrupts");
        assert_eq!(spi.transfers, 1);
        spi.write(0x38, spi.read(0x3c));
        // RDBUF|QIO addr+data (0xA0 -> 0xA2, addr on 4 lanes): DE AD returns as packed nibbles.
        let cmd = hd_lane_pack(&[(0xa2, 8)]);
        let data = hd_lane_pack(&[(0, 4), (0, 4), (0, 4), (0, 4)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 4, clocks: 2, bytes: &addr4 },
            data: HdLaneSegment { lanes: 4, clocks: 4, bytes: &data },
        };
        let ret = spi.slave_host_transfer_hd_lanes(frame).unwrap();
        assert_eq!(ret, [0xde, 0xad], "lane-packed read segment");
        // Clock 0 lanes IO0..IO3 = 1,1,0,1 (0xD); clock 1 = 1,1,1,0 (0xE); clock 2 = 1,0,1,0 (0xA).
        for (clock, lanes4) in [(0usize, [1, 1, 0, 1]), (1, [1, 1, 1, 0]), (2, [1, 0, 1, 0]), (3, [1, 1, 0, 1])] {
            for (lane, &want) in lanes4.iter().enumerate() { assert_eq!(hd_lane_bit(&ret, clock, 4, lane), want, "clock {clock} lane {lane}"); }
        }
        assert_ne!(spi.int_raw & (1 << 10), 0, "SLV_RD_BUF_DONE");
        spi.write(0x38, spi.read(0x3c));
        // WRDMA|QIO-data (0x23): nibble payload stages logical bytes for the GDMA IN scatter.
        let cmd = hd_lane_pack(&[(0x23, 8)]);
        let addr5 = hd_lane_pack(&[(5, 8)]);
        let data = hd_lane_pack(&[(0, 4), (1, 4), (0, 4), (2, 4), (0, 4), (3, 4)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr5 },
            data: HdLaneSegment { lanes: 4, clocks: 6, bytes: &data },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame).unwrap(), [0, 0, 0]);
        assert_eq!(spi.take_slave_dma_rx().as_deref(), Some(&[1, 2, 3][..]), "payload staged for GDMA IN");
        assert_eq!(((spi.read(0xe4) >> 18) & 0xff, (spi.read(0xe4) >> 26) & 0x3f, spi.read(0xe4) & 0x3_ffff), (0x23, 5, 24));
    }
    #[test]
    fn slave_hd_lanes_dio_addr_segment_padding_and_read_interleave() {
        let mut spi = hd_spi_bits(8, 12, 8); // cmd8 + addr12 (+dummy) on the guest config
        // WRBUF|DIO addr+data (0x50): cmd 0x51, 12-bit addr 2 on 2 lanes = 6 clocks whose
        // packed segment pads to a whole byte locally (never shifting the data segment).
        let cmd = hd_lane_pack(&[(0x51, 8)]);
        let addr = hd_lane_pack(&[(0, 2), (0, 2), (0, 2), (0, 2), (0, 2), (2, 2)]);
        assert_eq!(addr, [0x00, 0x20], "12 addr bits in 6 DIO clocks, segment-local padding");
        let data = hd_lane_pack(&[(3, 2), (1, 2), (3, 2), (2, 2), (2, 2), (2, 2), (3, 2), (1, 2)]); // DE AD as bit pairs
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 2, clocks: 6, bytes: &addr },
            data: HdLaneSegment { lanes: 2, clocks: 8, bytes: &data },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame).unwrap(), [0, 0]);
        assert_eq!(spi.read(0x98), 0xadde_2211, "payload spliced at byte addr 2");
        assert_eq!(((spi.read(0xe4) >> 18) & 0xff, (spi.read(0xe4) >> 26) & 0x3f, spi.read(0xe4) & 0x3_ffff), (0x51, 2, 16));
        spi.write(0x38, spi.read(0x3c));
        // RDBUF|DIO (0x52): DE AD returns interleaved as DIO clocks; verify lanes per clock.
        let cmd = hd_lane_pack(&[(0x52, 8)]);
        let data0 = hd_lane_pack(&[(0, 2), (0, 2), (0, 2), (0, 2), (0, 2), (0, 2), (0, 2), (0, 2)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 2, clocks: 6, bytes: &addr },
            data: HdLaneSegment { lanes: 2, clocks: 8, bytes: &data0 },
        };
        let ret = spi.slave_host_transfer_hd_lanes(frame).unwrap();
        assert_eq!(ret, [0xde, 0xad], "lane-packed read segment");
        for (clock, pair) in [(0usize, [1, 1]), (1, [0, 1]), (2, [1, 1]), (3, [1, 0]), (4, [1, 0]), (5, [1, 0]), (6, [1, 1]), (7, [0, 1])] {
            for (lane, &want) in pair.iter().enumerate() { assert_eq!(hd_lane_bit(&ret, clock, 2, lane), want, "clock {clock} lane {lane}"); }
        }
        assert_ne!(spi.int_raw & (1 << 10), 0, "SLV_RD_BUF_DONE");
        spi.write(0x38, spi.read(0x3c));
        // DIO data-only (0x10 -> WRBUF 0x11, addr still 1-lane): 0x7E lands at byte addr 0.
        let mut spi2 = hd_spi();
        let cmd = hd_lane_pack(&[(0x11, 8)]);
        let addr0 = hd_lane_pack(&[(0, 8)]);
        let data = hd_lane_pack(&[(1, 2), (3, 2), (3, 2), (2, 2)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr0 },
            data: HdLaneSegment { lanes: 2, clocks: 4, bytes: &data },
        };
        assert_eq!(spi2.slave_host_transfer_hd_lanes(frame).unwrap(), [0]);
        assert_eq!(spi2.read(0x98), 0x4433_227e, "DIO payload at byte addr 0");
        assert_eq!((spi2.read(0xe4) >> 18) & 0xff, 0x11);
    }
    #[test]
    fn slave_hd_lanes_mismatch_truncation_and_modifier_rejection() {
        let mut spi = hd_spi();
        let w0 = spi.read(0x98);
        let empty = HdLaneSegment { lanes: 1, clocks: 0, bytes: &[] };
        // Mixed/unknown modifiers reject exactly as on the logical seam (SEG_END/EN_QPI with a
        // modifier, unknown modifier): SLV_CMD_ERR, nothing moves.
        for bad in [0x15u8, 0x26, 0x31, 0x71] {
            let cmd = hd_lane_pack(&[(0x01, 8)]); // replaced per iteration below
            let cmd = { let mut c = cmd; c[0] = bad; c };
            let frame = HdLaneFrame { cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd }, addr: empty, data: empty };
            assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "cmd {bad:#04x} must be rejected");
        }
        // Command segment on 2 lanes, and a 4-clock command segment for an 8-bit field.
        let cmd = hd_lane_pack(&[(0xa1, 8)]);
        let frame = HdLaneFrame { cmd: HdLaneSegment { lanes: 2, clocks: 4, bytes: &cmd }, addr: empty, data: empty };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "command phase is 1-line");
        let cmd4 = hd_lane_pack(&[(0xa, 4)]);
        let frame = HdLaneFrame { cmd: HdLaneSegment { lanes: 1, clocks: 4, bytes: &cmd4 }, addr: empty, data: empty };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "truncated command segment");
        // QIO (0xA1) with a 1-lane address segment, a short address segment, DIO data lanes
        // where the modifier says 4, and packed bytes short of the stated clocks: all CMD_ERR.
        let cmd = hd_lane_pack(&[(0xa1, 8)]);
        let addr1 = hd_lane_pack(&[(2, 8)]);
        let data4 = hd_lane_pack(&[(0xd, 4), (0xe, 4)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr1 },
            data: HdLaneSegment { lanes: 4, clocks: 2, bytes: &data4 },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "addr lanes != modifier (4)");
        let addr_short = hd_lane_pack(&[(0, 4)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 4, clocks: 1, bytes: &addr_short },
            data: HdLaneSegment { lanes: 4, clocks: 2, bytes: &data4 },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "truncated address segment");
        let addr4 = hd_lane_pack(&[(0, 4), (2, 4)]);
        let data2lanes = hd_lane_pack(&[(3, 2), (1, 2), (3, 2), (2, 2)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 4, clocks: 2, bytes: &addr4 },
            data: HdLaneSegment { lanes: 2, clocks: 4, bytes: &data2lanes },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "data lanes != modifier (4)");
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 4, clocks: 2, bytes: &addr4 },
            data: HdLaneSegment { lanes: 4, clocks: 4, bytes: &data4[..1] },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "data bytes short of stated clocks");
        assert_ne!(spi.int_raw & (1 << 16), 0, "SLV_CMD_ERR");
        assert_eq!(spi.transfers, 0, "error frames move nothing");
        assert_eq!(spi.read(0x98), w0, "nothing landed");
        // A valid frame still lands afterwards (no latch damage from the rejections)...
        let cmd = hd_lane_pack(&[(0x21, 8)]); // WRBUF, QIO data-only modifier 0x20
        let addr0 = hd_lane_pack(&[(0, 8)]);
        let data = hd_lane_pack(&[(7, 4), (0xe, 4)]);
        let frame = HdLaneFrame {
            cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd },
            addr: HdLaneSegment { lanes: 1, clocks: 8, bytes: &addr0 },
            data: HdLaneSegment { lanes: 4, clocks: 2, bytes: &data },
        };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame).unwrap(), [0]);
        assert_eq!(spi.read(0x98), 0x4433_227e, "valid QIO-data payload lands after rejections");
        assert_eq!(spi.transfers, 1);
        // Empty command segment mirrors the logical seam; a non-HD guest refuses outright.
        let mut spi = hd_spi();
        let frame = HdLaneFrame { cmd: empty, addr: empty, data: empty };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), Some(Vec::new()));
        assert_eq!(spi.transfers, 0);
        spi.write(0x10, (1 << 31) | (1 << 30) | (1 << 29) | 1); // DOUTDIN=1: FD init shape
        let cmd = hd_lane_pack(&[(0x21, 8)]);
        let frame = HdLaneFrame { cmd: HdLaneSegment { lanes: 1, clocks: 8, bytes: &cmd }, addr: empty, data: empty };
        assert_eq!(spi.slave_host_transfer_hd_lanes(frame), None, "lanes entry refuses a non-HD guest");
    }
}

#[cfg(test)]
mod busy_rewrite_tests {
    use super::*;
    #[test]
    fn command_read_modify_write_preserves_pending_transfer() {
        let mut spi = GpSpi::new();
        spi.write(0x10, 1 << 27);
        spi.write(0x1c, 7);
        spi.write(0x98, 0x42);
        spi.write(0, 1 << 24);
        spi.write(0x98, 0x99);
        spi.write(0, spi.read(0));
        assert_eq!(spi.take_transfer().unwrap().tx, [0x42]);
    }
}

#[cfg(test)]
mod octal_timing_tests {
    use super::*;
    #[test]
    fn octal_data_uses_eight_lanes() {
        for read in [false, true] {
            let mut spi = GpSpi::new();
            spi.write(0x0c, 1 << 31);
            spi.write(0x10, if read { 1 << 28 } else { (1 << 27) | (1 << 14) });
            spi.write(0x08, if read { 1 << 16 } else { 0 });
            spi.write(0x1c, 64 - 1);
            assert_eq!(spi.wire_source_cycles(), 8);
        }
    }
    #[test]
    fn dma_rx_ena_keeps_miso_in_the_buffer_unless_the_bus_diverts_it() {
        // The P4's bus does not collect `dma_rx`: its MISO must stay in W0..W15.
        for divert in [false, true] {
            let mut spi = GpSpi { dma_rx_divert: divert, ..GpSpi::new() };
            spi.write(0x30, 1 << 27);                                     // DMA_RX_ENA
            let t = GpSpiTransfer { tx: vec![0x9f], rx_len: 2, data_len: 0, rx_word_base: 0 };
            spi.finish_transfer(t, &[0x12, 0x34]);
            if divert { assert_eq!(spi.dma_rx.as_deref(), Some(&[0x12, 0x34][..])); }
            else { assert_eq!(spi.dma_rx, None); assert_eq!(spi.read(0x98) & 0xffff, 0x3412); }
        }
    }
    #[test]
    fn dma_rx_is_the_transfer_length_with_absent_input_as_ones() {
        for (rx, expected) in [(&[0x12][..], &[0x12, 0xff, 0xff][..]), (&[1, 2, 3, 4][..], &[1, 2, 3][..])] {
            let mut spi = GpSpi::new().diverting_dma_rx();
            spi.write(0x30, 1 << 27);
            spi.finish_transfer(GpSpiTransfer { tx: vec![], rx_len: 3, data_len: 0, rx_word_base: 0 }, rx);
            assert_eq!(spi.dma_rx.as_deref(), Some(expected));
            assert_eq!(spi.w, [0; 16], "W0..W15 keep their contents");
        }
    }

}
