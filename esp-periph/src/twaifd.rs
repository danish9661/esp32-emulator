//! TWAI FD controllers: the CAN FD register model. Mounted on the ESP32-C5
//! (esp32c5, behind its PCR gates) and the ESP32-S31 (esp32s31 `TwaiS31`).
//!
//! Evidence is ESP32-C5, ESP-IDF v5.5.4 (the only ESP-IDF checkout on the reference
//! machine): `soc/esp32c5/register/soc/twaifd_reg.h` / `twaifd_struct.h` (register
//! offsets and bit positions; `_REG` defines at twaifd_reg.h:17,43,264,400,485,601,690,
//! 779,868,957,1002,1047,1091,1110,1129,1179,1194,1209,1224,1239,1254,1269,1285,1301,
//! 1446,1465,1486,1539,1555,1628,1731,1799,1874,1906,1918,1930,2057,2069,2081 and the
//! timer block at 2093..2258), `hal/esp32c5/include/hal/twaifd_ll.h` (what the HAL
//! programs), `hal/twai_hal_v2.c` (init/timing/filter/TX/RX/event decode the
//! esp_driver_twai FD path runs), `esp_driver_twai/esp_twai_onchip.c` (driver polls
//! `INT_STAT`, drains RX while RXFRC != 0 at :253ff, transmits on TXT buffer 0 at :197)
//! and `soc/esp32c5/include/soc/{soc_caps.h:522-530,reg_base.h:24,26,soc.h:26}`:
//! 2 controllers at DR_REG_TWAI0_BASE 0x6000B000 / TWAI1 0x6000D000 (stride 0x2000),
//! 3 mask filters + 1 range filter. The esp32c5 crate mounts this model at those
//! bases with interrupt sources ETS_TWAI{0,1}_INTR_SOURCE (soc/interrupts.h:68-71);
//! the timer-overflow sources (51/53) never fire (timer not modelled).
//!
//! ESP32-S31 is not mounted either, and no address is invented for it: this tree's S31
//! model follows IDF v6.1 (commit fff9895c82d744c7237be8847347bdd1b07c6643, see
//! esp32s31/src/*.rs headers), but no IDF v6.1 checkout or esp32s31 soc headers are on
//! this machine (only IDF v5.5.4, which has no esp32s31 soc tree), and the S31 tree
//! references no TWAI/CAN register, base or interrupt at all. When v6.1 headers land,
//! mounting is a `device_set!` entry plus the C5-verified register offsets above if
//! v6.1 agrees, verified against its own twaifd headers first.
//!
//! Behaviour, following twai_hal_v2.c + twaifd_ll.h: MODE_SETTINGS.ENA starts cleared
//! (the controller is deaf and TX commands are ignored); the HAL init sequence is
//! RST pulse, mode bits (STM/BMM+ROM+ACF/ILBP per listen-only/self-test/loopback,
//! AFM+FDE+RXBAM always set), INT_ENA from TWAI_LL_DRIVER_INTERRUPTS, BTR/BTR_FD
//! timing (brp stored as the divider, bitrate = clk / (brp * (1+prop+ph1+ph2)) per
//! esp_twai.c:61), mask/range filters, then ENA=1, which latches FCSI so the HAL's
//! `twaifd_ll_waiting_state_change` poll completes. TX is the TXT-buffer memory at
//! 0x100 (8 cells of 0x100, 20 used words each; only 4 exist on the C5 — TX_STATUS
//! defaults 0x8888 and TXT_BUFFER_COUNT reads 4, twaifd_struct.h TX_STATUS/TX_COMMAND
//! defaults) and a READY command in TX_COMMAND_TXTB_INFO (bit 8+idx): transmission
//! completes instantly (virtual bus ACKs, no bus time, as in twai.rs), latching
//! TXI|TXBHCI and leaving the buffer in TXT_TOK until EMPTY/ABORT/next READY.
//! ILBP loopback delivers the frame to our own RX (bypassing the filter, as SRR does
//! in twai.rs) and never to the wire; STM without ILBP completes silently off-wire;
//! otherwise the frame goes to `take_tx`. RX is a 128-word FIFO (RX_MEM_INFO
//! rx_buff_size default 128): RX_DATA reads auto-advance when RXBAM is set (the HAL
//! sets it), the format word's RWCNT field carries words-1 for the remaining reads
//! (twaifd_ll.h `twaifd_ll_get_rx_frame` consumes fields 1..=rwcnt), and a frame is
//! popped when its last word is read; COMMAND.RXRPMV advances one word manually,
//! RRB flushes the whole FIFO (twaifd_struct.h COMMAND.rrb). Acceptance follows
//! twai_hal_configure_filter: per-category enables in FILTER_CONTROL (basic/FD x
//! std/ext, FANB/FANE/FAFB/FAFE groups of 4) over 3 mask filters (std ids/masks
//! shifted <<18 into the identifier word, twaifd_ll_filter_set_id_mask) plus the
//! range filter (ran_low..=ran_high, shifted likewise); AFM=0 accepts everything,
//! FDRF drops remote frames. Error state is composed from ENA/TEC/REC against
//! EW_LIMIT (default 96) / ERP_LIMIT (default 128) with bus-off at TEC >= 256
//! (hal/twai_types.h twai_error_state_t); EWLI/FCSI latch on transitions, which is
//! what twai_hal_get_events decodes. CTR_PRES presets counters (PTX/PRX by field
//! name — the generated header prose under those defines swaps RX/TX; the HAL never
//! writes the register), COMMAND.ERCRST instantly clears TEC/REC out of bus-off
//! (the 128-recessive-bit wait is bus time, not modelled).
//!
//! Stubbed, deliberately: bus timing/ACK/arbitration (transmissions are instant),
//! RX/TX timestamps (frame words carry 0; the 0xfd4 timer block is plain storage and
//! its overflow interrupt never fires), ERR_NORM/ERR_FD counters (only CTR_PRES
//! erases them), protocol/parity status bits, TX priority arbitration between
//! buffers (each READY completes in write order), and the non-controller PCR clock
//! registers (a mounting SoC owns those, as on the other chips).
use crate::twai::{dlc2len_fd, CanFrame};
use crate::RegRam;
use std::collections::VecDeque;

/// ESP32-C5 TWAI0 base (IDF v5.5.4 soc/esp32c5/register/soc/reg_base.h:24),
/// mounted by the esp32c5 crate.
pub const C5_TWAI0_BASE: u32 = 0x6000_B000;
/// ESP32-C5 TWAI1 base (reg_base.h:26; soc.h:26 REG_TWAI_BASE stride 0x2000).
pub const C5_TWAI1_BASE: u32 = 0x6000_D000;
/// TXT buffers synthesized on the C5 (TX_STATUS/TXT_BUFFER_COUNT defaults).
pub const TX_BUFFER_COUNT: usize = 4;
/// RX buffer size in 32-bit words (RX_MEM_INFO.rx_buff_size default 128).
pub const RX_BUFFER_WORDS: usize = 128;

// MODE_SETTINGS (0x04) bits, twaifd_reg.h:43ff.
const M_RST: u32 = 1 << 0;
const M_BMM: u32 = 1 << 1;
const M_STM: u32 = 1 << 2;
const M_AFM: u32 = 1 << 3;
const M_FDE: u32 = 1 << 4;
const M_RXBAM: u32 = 1 << 9;
const M_ILBP: u32 = 1 << 21;
const M_ENA: u32 = 1 << 22;
const M_FDRF: u32 = 1 << 26;
/// Writable MODE_SETTINGS bits (RST is a self-clearing pulse, reserved bits dropped):
/// bits 1..=10 and 16..=27.
const MODE_MASK: u32 = 0x0fff_07fe;
// STATUS (0x08) bits 0..=11,16..=18, twaifd_reg.h:264ff.
const ST_RXNE: u32 = 1 << 0;
const ST_DOR: u32 = 1 << 1;
const ST_TXNF: u32 = 1 << 2;
const ST_EWL: u32 = 1 << 6;
const ST_IDLE: u32 = 1 << 7;
const ST_CAPS: u32 = 0x7 << 16; // STCNT|STRGS|SPRT all present.
// COMMAND (0x0c) bits, twaifd_reg.h:400ff.
const C_RXRPMV: u32 = 1 << 1;
const C_RRB: u32 = 1 << 2;
const C_CDO: u32 = 1 << 3;
const C_ERCRST: u32 = 1 << 4;
const C_RXFCRST: u32 = 1 << 5;
const C_TXFCRST: u32 = 1 << 6;
// INT_STAT (0x10) bits 0..=11, twaifd_reg.h:485ff. Driver enables (TWAI_LL_DRIVER_INTERRUPTS,
// twaifd_ll.h): TXBHCI|RBNEI|RXFI|EWLI|BEI|FCSI|ALI|DOI.
const I_RXI: u32 = 1 << 0;
const I_TXI: u32 = 1 << 1;
const I_EWLI: u32 = 1 << 2;
const I_DOI: u32 = 1 << 3;
const I_FCSI: u32 = 1 << 4;
const I_RXFI: u32 = 1 << 8;
const I_RBNEI: u32 = 1 << 10;
const I_TXBHCI: u32 = 1 << 11;
const INT_MASK12: u32 = 0xfff;
// TXT buffer states (TX_STATUS nibbles, twaifd_struct.h:795ff).
const TXT_NOT_EXIST: u32 = 0;
const TXT_TOK: u32 = 4;
const TXT_ERR: u32 = 6;
const TXT_ABT: u32 = 7;
const TXT_ETY: u32 = 8;
// Fault-confinement encoding for EWL_ERP_FAULT_STATE era/erp/bof.
const FAULT_ACTIVE: u8 = 0;
const FAULT_PASSIVE: u8 = 1;
const FAULT_BUS_OFF: u8 = 2;

pub struct TwaiFd {
    mode: u32,
    int_latched: u32,
    int_ena: u32,
    int_mask: u32,
    btr: u32,
    btr_fd: u32,
    ew_limit: u8,
    erp_limit: u8,
    rec: u16,
    tec: u16,
    err_norm: u16,
    err_fd: u16,
    prev_fault: u8,
    prev_ewl: bool,
    filter_mask: [u32; 3],
    filter_val: [u32; 3],
    ran_low: u32,
    ran_high: u32,
    filter_control: u32,
    rtsop: bool,
    dor: bool,
    rx: VecDeque<CanFrame>,
    rx_word_idx: usize,
    rx_used_words: usize,
    rx_wr_words: u32,
    rx_rd_words: u32,
    txt_words: [[u32; 20]; 8],
    txt_state: [u32; 8],
    tx_priority: u32,
    ssp_cfg: u32,
    rx_fr_ctr: u32,
    tx_fr_ctr: u32,
    tx_out: VecDeque<CanFrame>,
    /// Registers with no semantics here (DEBUG, YOLO, timestamps, the timer block).
    ram: RegRam,
}

impl Default for TwaiFd {
    fn default() -> Self {
        Self::new()
    }
}

impl TwaiFd {
    /// Power-on state (twaifd_struct.h defaults): disabled, FD+RXBAM+TBFBO set,
    /// EWL 96 / ERP 128, bus-off fault state, filter A accepting every category
    /// with zero mask (accept-all until the HAL reprograms filters).
    pub fn new() -> Self {
        TwaiFd {
            mode: M_FDE | M_RXBAM | (1 << 25),
            int_latched: 0, int_ena: 0, int_mask: 0,
            btr: 0, btr_fd: 0, ew_limit: 96, erp_limit: 128,
            rec: 0, tec: 0, err_norm: 0, err_fd: 0,
            prev_fault: FAULT_BUS_OFF, prev_ewl: false,
            filter_mask: [0; 3], filter_val: [0; 3], ran_low: 0, ran_high: 0,
            filter_control: 0x000f, rtsop: false, dor: false,
            rx: VecDeque::new(), rx_word_idx: 0, rx_used_words: 0,
            rx_wr_words: 0, rx_rd_words: 0,
            txt_words: [[0; 20]; 8],
            txt_state: [TXT_ETY, TXT_ETY, TXT_ETY, TXT_ETY, TXT_NOT_EXIST, TXT_NOT_EXIST, TXT_NOT_EXIST, TXT_NOT_EXIST],
            tx_priority: 1, ssp_cfg: 0, rx_fr_ctr: 0, tx_fr_ctr: 0,
            tx_out: VecDeque::new(), ram: RegRam::new(),
        }
    }
    /// Always true; mirrors `Twai::fd_capable` so the host CAN ABI can treat both
    /// controller types alike once a chip mounts this one.
    pub fn fd_capable(&self) -> bool { true }
    fn enabled(&self) -> bool { self.mode & M_ENA != 0 }
    fn listen_only(&self) -> bool { self.mode & M_BMM != 0 }
    fn fault(&self) -> u8 {
        if !self.enabled() || self.tec >= 256 { FAULT_BUS_OFF }
        else if self.tec >= u16::from(self.erp_limit) || self.rec >= u16::from(self.erp_limit) { FAULT_PASSIVE }
        else { FAULT_ACTIVE }
    }
    fn ewl_reached(&self) -> bool { self.tec >= u16::from(self.ew_limit) || self.rec >= u16::from(self.ew_limit) }
    /// Latch FCSI/EWLI on fault-state and error-warning transitions (the struct
    /// defines both interrupts exactly on those edges).
    fn refresh_errors(&mut self) {
        let (fault, ewl) = (self.fault(), self.ewl_reached());
        if fault != self.prev_fault { self.int_latched |= I_FCSI | I_EWLI; }
        if ewl != self.prev_ewl { self.int_latched |= I_EWLI; }
        (self.prev_fault, self.prev_ewl) = (fault, ewl);
    }
    fn int_now(&self) -> u32 {
        // RBNEI is level-like: reading it with frames still queued re-asserts it.
        self.int_latched | if self.rx.is_empty() { 0 } else { I_RBNEI }
    }

    fn identifier_word(f: &CanFrame) -> u32 {
        if f.ext { f.id & 0x1fff_ffff } else { (f.id & 0x7ff) << 18 }
    }
    /// Category index into a filter group's enable nibble: basic-std 0, basic-ext 1,
    /// FD-std 2, FD-ext 3 (FANB/FANE/FAFB/FAFE order, twaifd_reg.h:1305ff).
    fn category(f: &CanFrame) -> u32 { (f.fd as u32) * 2 + f.ext as u32 }
    fn passes_filter(&self, f: &CanFrame) -> bool {
        if self.mode & M_AFM == 0 { return true; }
        let (cat, fw) = (Self::category(f), Self::identifier_word(f));
        for i in 0..3 {
            if self.filter_control >> (4 * i as u32 + cat) & 1 != 0 && (fw ^ self.filter_val[i]) & self.filter_mask[i] == 0 {
                return true;
            }
        }
        self.filter_control >> (12 + cat) & 1 != 0 && fw >= self.ran_low && fw <= self.ran_high
    }
    fn representable(&self, f: &CanFrame) -> bool {
        f.len <= 64 && (f.fd || f.len <= 8) && (!f.fd || self.mode & M_FDE != 0)
            && !(self.mode & M_FDRF != 0 && f.rtr) && self.enabled() && self.passes_filter(f)
    }
    fn frame_words_total(f: &CanFrame) -> usize {
        let data_len = if f.rtr { 0 } else if f.fd { usize::from(dlc2len_fd(f.dlc())) } else { usize::from(f.len.min(8)) };
        4 + data_len.div_ceil(4)
    }
    fn frame_word(f: &CanFrame, i: usize) -> u32 {
        match i {
            0 => {
                let dlc = if f.fd { f.dlc() } else { f.len.min(15) };
                u32::from(dlc) | (f.rtr as u32) << 5 | (f.ext as u32) << 6 | (f.fd as u32) << 7 | (f.brs as u32) << 9
                    | ((Self::frame_words_total(f) as u32 - 1) << 11)
            }
            1 => Self::identifier_word(f),
            2 | 3 => 0, // timestamps: timer not modelled
            _ => {
                let at = 4 * (i - 4);
                u32::from_le_bytes([f.data[at], f.data[at + 1], f.data[at + 2], f.data[at + 3]])
            }
        }
    }
    fn push_rx(&mut self, f: CanFrame) -> bool {
        let need = Self::frame_words_total(&f);
        if self.rx_used_words + need > RX_BUFFER_WORDS {
            self.dor = true;
            self.int_latched |= I_DOI;
            return false;
        }
        self.rx_used_words += need;
        self.rx_wr_words = self.rx_wr_words.wrapping_add(need as u32);
        self.rx.push_back(f);
        self.int_latched |= I_RXI;
        self.rx_fr_ctr = self.rx_fr_ctr.wrapping_add(1);
        if self.rx_used_words >= RX_BUFFER_WORDS { self.int_latched |= I_RXFI; }
        true
    }
    /// Put one frame on this controller's bus, as another node (or the host) transmitted
    /// it. False when disabled, FD mode off for an FD frame, filtered out (incl. FDRF
    /// remote-frame drop), or the 128-word RX FIFO cannot hold it (sets DOR/DOI).
    pub fn receive(&mut self, f: &CanFrame) -> bool {
        self.representable(f) && self.push_rx(*f)
    }
    /// Whether a frame injected now would be heard — for ABI result codes.
    pub fn would_receive(&self, f: &CanFrame) -> bool {
        self.representable(f) && self.rx_used_words + Self::frame_words_total(f) <= RX_BUFFER_WORDS
    }
    /// Drain the frames this controller transmitted onto the bus since the last call
    /// (loopback/self-test frames never appear here).
    pub fn take_tx(&mut self) -> Vec<CanFrame> { self.tx_out.drain(..).collect() }

    /// Nominal/arbitration bitrate from BTR: clk / (brp * (1 + prop + ph1 + ph2)),
    /// brp stored as the divider itself (esp_twai.c:61, twaifd_ll brp 1..=255).
    pub fn bitrate_hz(&self, clk_hz: u64) -> u64 { Self::btr_rate(self.btr, clk_hz, false) }
    /// Data-phase bitrate from BTR_FD, same formula over the FD fields.
    pub fn data_bitrate_hz(&self, clk_hz: u64) -> u64 { Self::btr_rate(self.btr_fd, clk_hz, true) }
    fn btr_rate(btr: u32, clk_hz: u64, fd: bool) -> u64 {
        let (prop, ph1, ph2) = if fd {
            (btr & 0x3f, (btr >> 7) & 0x1f, (btr >> 13) & 0x1f)
        } else {
            (btr & 0x7f, (btr >> 7) & 0x3f, (btr >> 13) & 0x3f)
        };
        let (brp, tq) = (u64::from((btr >> 19) & 0xff), u64::from(prop + ph1 + ph2 + 1));
        if brp == 0 || tq == 0 { 0 } else { clk_hz / (brp * tq) }
    }

    fn parse_txt(&self, idx: usize) -> CanFrame {
        let w = &self.txt_words[idx];
        let (ext, rtr, fd, brs, dlc) = (w[0] >> 6 & 1 != 0, w[0] >> 5 & 1 != 0, w[0] >> 7 & 1 != 0, w[0] >> 9 & 1 != 0, (w[0] & 0xf) as u8);
        let id = if ext { w[1] & 0x1fff_ffff } else { (w[1] >> 18) & 0x7ff };
        let len = if rtr { 0 } else if fd { dlc2len_fd(dlc) } else { dlc.min(8) };
        let mut f = CanFrame { id, ext, rtr, fd, brs, len, data: [0; 64] };
        for i in 0..usize::from(len) {
            f.data[i] = (w[4 + i / 4] >> (8 * (i % 4))) as u8;
        }
        f
    }
    fn advance_rx_word(&mut self) {
        let Some(head) = self.rx.front() else { return };
        let total = Self::frame_words_total(head);
        self.rx_word_idx += 1;
        self.rx_rd_words = self.rx_rd_words.wrapping_add(1);
        if self.rx_word_idx >= total {
            self.rx.pop_front();
            self.rx_used_words -= total;
            self.rx_word_idx = 0;
        }
    }
    fn command(&mut self, v: u32) {
        if v & C_RXRPMV != 0 { self.advance_rx_word(); }
        if v & C_RRB != 0 {
            self.rx.clear();
            self.rx_word_idx = 0;
            self.rx_used_words = 0;
            self.rx_wr_words = 0;
            self.rx_rd_words = 0;
            self.dor = false;
        }
        if v & C_CDO != 0 { self.dor = false; }
        if v & C_ERCRST != 0 && self.fault() == FAULT_BUS_OFF && self.enabled() {
            self.tec = 0;
            self.rec = 0;
            self.refresh_errors();
        }
        if v & C_RXFCRST != 0 { self.rx_fr_ctr = 0; }
        if v & C_TXFCRST != 0 { self.tx_fr_ctr = 0; }
    }
    fn tx_command(&mut self, v: u32) {
        for idx in 0..8 {
            if v >> (8 + idx) & 1 == 0 || idx >= TX_BUFFER_COUNT { continue; }
            if v & 1 != 0 { self.txt_state[idx] = TXT_ETY; } // TXCE
            if v & 4 != 0 { self.txt_state[idx] = TXT_ABT; self.int_latched |= I_TXBHCI; } // TXCA
            if v & 2 == 0 { continue; } // TXCR below
            if !self.enabled() || self.listen_only() { continue; } // READY ignored while off/listen-only
            let f = self.parse_txt(idx);
            if f.fd && self.mode & M_FDE == 0 {
                self.txt_state[idx] = TXT_ERR;
                self.int_latched |= I_TXBHCI;
                continue;
            }
            self.txt_state[idx] = TXT_TOK;
            self.int_latched |= I_TXI | I_TXBHCI;
            self.tx_fr_ctr = self.tx_fr_ctr.wrapping_add(1);
            if self.mode & M_ILBP != 0 {
                self.push_rx(f); // loopback: heard by ourselves, never on the wire
            } else if self.mode & M_STM == 0 {
                self.tx_out.push_back(f);
            } // STM plain: completes silently
        }
    }
    fn status(&self) -> u32 {
        let mut s = ST_IDLE | ST_CAPS;
        if !self.rx.is_empty() { s |= ST_RXNE; }
        if self.dor { s |= ST_DOR; }
        if self.txt_state[..TX_BUFFER_COUNT].contains(&TXT_ETY) { s |= ST_TXNF; }
        if self.ewl_reached() { s |= ST_EWL; }
        s
    }
}

impl crate::Device for TwaiFd {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => 0x0204_cafd, // DEVICE_ID 51965 (0xCAFD), ver_minor 4, ver_major 2
            0x04 => self.mode,
            0x08 => self.status(),
            0x0c => 0,
            0x10 => self.int_now() & self.int_ena & INT_MASK12,
            0x14 => self.int_ena,
            0x18 => 0,
            0x1c => self.int_mask,
            0x20 => 0,
            0x24 => self.btr,
            0x28 => self.btr_fd,
            0x2c => u32::from(self.ew_limit) | (u32::from(self.erp_limit) << 8)
                | ((self.fault() == FAULT_ACTIVE) as u32 * (1 << 16))
                | ((self.fault() == FAULT_PASSIVE) as u32 * (1 << 17))
                | ((self.fault() == FAULT_BUS_OFF) as u32 * (1 << 18)),
            0x30 => u32::from(self.rec) | u32::from(self.tec) << 16,
            0x34 => u32::from(self.err_norm) | u32::from(self.err_fd) << 16,
            0x38 => 0,
            0x3c | 0x44 | 0x4c => self.filter_mask[((off - 0x3c) / 8) as usize],
            0x40 | 0x48 | 0x50 => self.filter_val[((off - 0x40) / 8) as usize],
            0x54 => self.ran_low,
            0x58 => self.ran_high,
            0x5c => self.filter_control | 0xf << 16, // SFA..SFR: all four filters present
            0x60 => (RX_BUFFER_WORDS as u32) | ((RX_BUFFER_WORDS - self.rx_used_words) as u32) << 16,
            0x64 => (self.rx_wr_words % 128) | (self.rx_rd_words % 128) << 16,
            0x68 => (self.rx.is_empty() as u32) | ((self.rx_used_words >= RX_BUFFER_WORDS) as u32 * 2)
                | (((self.rx_word_idx > 0) as u32) * 4) | (((self.rx.len() as u32) & 0x7ff) << 4)
                | (self.rtsop as u32 * (1 << 16)),
            0x6c => match self.rx.front() {
                None => 0,
                Some(head) => {
                    let v = Self::frame_word(head, self.rx_word_idx);
                    if self.mode & M_RXBAM != 0 { self.advance_rx_word(); }
                    v
                }
            },
            0x70 => self.txt_state.iter().enumerate().fold(0, |acc, (i, s)| acc | s << (4 * i)),
            0x74 => (TX_BUFFER_COUNT as u32) << 16,
            0x78 => self.tx_priority,
            0x7c => 31, // ERR_POS=OTHER (default), no error captured
            0x80 => self.ssp_cfg,
            0x84 => self.rx_fr_ctr,
            0x88 => self.tx_fr_ctr,
            _ if (0x100..0x900).contains(&off) && (off - 0x100) % 0x100 < 80 => {
                self.txt_words[((off - 0x100) / 0x100) as usize][(((off - 0x100) % 0x100) / 4) as usize]
            }
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> crate::WriteEffect {
        match off {
            0x04 => {
                if v & M_RST != 0 { *self = Self::new(); }
                else {
                    self.mode = v & MODE_MASK;
                    self.refresh_errors();
                }
            }
            0x0c => self.command(v),
            0x10 => self.int_latched &= !(v & INT_MASK12), // W1C
            0x14 => self.int_ena |= v & INT_MASK12,
            0x18 => self.int_ena &= !(v & INT_MASK12),
            0x1c => self.int_mask |= v & INT_MASK12,
            0x20 => self.int_mask &= !(v & INT_MASK12),
            0x24 => self.btr = v,
            0x28 => self.btr_fd = v & !((1 << 6) | (1 << 12) | (1 << 18)),
            0x2c => { self.ew_limit = v as u8; self.erp_limit = (v >> 8) as u8; self.refresh_errors(); }
            0x38 => {
                // CTR_PRES: PTX presets TEC, PRX presets REC (by field name; the
                // generated header prose swaps the two descriptions).
                if v >> 9 & 1 != 0 { self.tec = (v & 0x1ff) as u16; }
                if v >> 10 & 1 != 0 { self.rec = (v & 0x1ff) as u16; }
                if v >> 11 & 1 != 0 { self.err_norm = 0; }
                if v >> 12 & 1 != 0 { self.err_fd = 0; }
                self.refresh_errors();
            }
            0x3c | 0x44 | 0x4c => self.filter_mask[((off - 0x3c) / 8) as usize] = v & 0x1fff_ffff,
            0x40 | 0x48 | 0x50 => self.filter_val[((off - 0x40) / 8) as usize] = v & 0x1fff_ffff,
            0x54 => self.ran_low = v & 0x1fff_ffff,
            0x58 => self.ran_high = v & 0x1fff_ffff,
            0x5c => self.filter_control = v & 0xffff,
            0x68 => self.rtsop = v >> 16 & 1 != 0,
            0x74 => self.tx_command(v),
            0x78 => self.tx_priority = v,
            0x80 => self.ssp_cfg = v & 0x03ff_007f,
            _ if (0x100..0x900).contains(&off) && (off - 0x100) % 0x100 < 80 => {
                let cell = ((off - 0x100) / 0x100) as usize;
                self.txt_words[cell][(((off - 0x100) % 0x100) / 4) as usize] = v;
            }
            _ => self.ram.write(off, v),
        }
        crate::WriteEffect::NONE
    }
    /// Source 0: the controller interrupt (INT_STAT & ENA, minus INT_MASK bits — the
    /// mask registers gate the line, not the status readback). Source 1: the timer
    /// overflow interrupt, never asserted (timer not modelled).
    fn irq_sources(&self) -> u64 {
        ((self.int_now() & self.int_ena & !self.int_mask & INT_MASK12) != 0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::twai::{Twai, FLAG_BRS, FLAG_FD};
    use crate::Device as _;

    const DRIVER_INTS: u32 = I_TXBHCI | I_RBNEI | I_RXFI | I_EWLI | (1 << 6) | I_FCSI | (1 << 5) | I_DOI;

    fn pack_btr(brp: u32, prop: u32, ph1: u32, ph2: u32, sjw: u32) -> u32 {
        prop | ph1 << 7 | ph2 << 13 | brp << 19 | sjw << 27
    }
    /// The twai_hal_v2.c init+start sequence: RST pulse, mode (listen/self-test/loopback
    /// params), driver interrupt enables, BTR 1 Mbit and BTR_FD 4 Mbit from 80 MHz,
    /// then ENA. Filters keep their power-on accept-all programming.
    fn started(listen_only: bool, self_test: bool, loopback: bool) -> TwaiFd {
        let mut t = TwaiFd::new();
        t.write(0x04, M_RST);
        let mut mode = M_AFM | M_FDE | M_RXBAM | (1 << 25);
        if listen_only { mode |= M_BMM | (1 << 6) | (1 << 7); } // ROM|ACF, per twaifd_ll_set_mode
        if self_test { mode |= M_STM; }
        if loopback { mode |= M_ILBP; }
        t.write(0x04, mode);
        t.write(0x14, DRIVER_INTS);
        t.write(0x18, !DRIVER_INTS);
        t.write(0x24, pack_btr(5, 3, 8, 4, 2)); // 80M / (5 * 16) = 1 Mbit nominal
        t.write(0x28, pack_btr(5, 1, 1, 1, 1)); // 80M / (5 * 4) = 4 Mbit data
        t.write(0x04, mode | M_ENA);
        t
    }
    fn set_ena(t: &mut TwaiFd, on: bool) {
        let mode = t.read(0x04);
        t.write(0x04, if on { mode | M_ENA } else { mode & !M_ENA });
    }
    /// Mount a formatted frame in TXT buffer `idx` and issue READY, as
    /// twai_hal_set_tx_buffer_and_transmit does.
    fn transmit(t: &mut TwaiFd, idx: usize, f: &CanFrame) {
        let dlc = if f.fd { f.dlc() } else { f.len.min(15) };
        let format = u32::from(dlc) | (f.rtr as u32) << 5 | (f.ext as u32) << 6 | (f.fd as u32) << 7 | (f.brs as u32) << 9;
        let base = 0x100 + 0x100 * idx as u32;
        t.write(base, format);
        t.write(base + 4, TwaiFd::identifier_word(f));
        if !f.rtr {
            let n = if f.fd { usize::from(dlc2len_fd(dlc)) } else { usize::from(f.len.min(8)) };
            for i in 0..n.div_ceil(4) {
                t.write(base + 16 + 4 * i as u32, u32::from_le_bytes(f.data[4 * i..4 * i + 4].try_into().unwrap()));
            }
        }
        t.write(0x74, 2 | 1 << (8 + idx)); // TXCR | TXB(idx+1)
    }
    /// Read one RX frame word-by-word from RX_DATA, as twaifd_ll_get_rx_frame does,
    /// and parse it back: used to assert the guest-visible layout end to end.
    fn read_rx(t: &mut TwaiFd) -> CanFrame {
        let w0 = t.read(0x6c);
        let mut words = vec![w0];
        for _ in 0..((w0 >> 11) & 0x1f) { words.push(t.read(0x6c)); }
        let (dlc, ext, rtr, fd, brs) = (w0 as u8 & 0xf, w0 >> 6 & 1 != 0, w0 >> 5 & 1 != 0, w0 >> 7 & 1 != 0, w0 >> 9 & 1 != 0);
        let len = if rtr { 0 } else if fd { dlc2len_fd(dlc) } else { dlc.min(8) };
        let mut f = CanFrame { id: if ext { words[1] & 0x1fff_ffff } else { words[1] >> 18 & 0x7ff }, ext, rtr, fd, brs, len, data: [0; 64] };
        for i in 0..usize::from(len) {
            f.data[i] = (words[4 + i / 4] >> (8 * (i % 4))) as u8;
        }
        f
    }

    #[test]
    fn power_on_defaults_match_struct() {
        let mut t = TwaiFd::new();
        assert_eq!(t.read(0x00), 0x0204_cafd, "DEVICE_ID 51965, ver 2.4");
        assert_eq!(t.read(0x04) & (M_FDE | M_RXBAM | (1 << 25)), M_FDE | M_RXBAM | (1 << 25));
        assert_eq!(t.read(0x04) & M_ENA, 0, "disabled at power-on");
        assert_eq!(t.read(0x08) & (ST_TXNF | ST_IDLE | ST_CAPS), ST_TXNF | ST_IDLE | ST_CAPS);
        assert_eq!(t.read(0x2c), 96 | 128 << 8 | 1 << 18, "EWL 96, ERP 128, bus-off while disabled");
        assert_eq!(t.read(0x5c), 0xf000f, "filter A all categories + SFA..SFR");
        assert_eq!(t.read(0x70), 0x8888, "TXT buffers 1-4 empty, 5-8 not present");
        assert_eq!(t.read(0x74), 4 << 16, "TXT_BUFFER_COUNT");
        assert_eq!(t.read(0x60), 128 | 128 << 16, "RX buffer 128 words, all free");
        assert_eq!(t.irq_sources(), 0);
    }

    #[test]
    fn hal_start_latches_fcsi_for_waiting_state_change() {
        let mut t = started(false, false, false);
        assert_eq!(t.bitrate_hz(80_000_000), 1_000_000);
        assert_eq!(t.data_bitrate_hz(80_000_000), 4_000_000);
        assert_ne!(t.read(0x10) & I_FCSI, 0, "bus-off->active on ENA is visible to the HAL poll");
        let stat = t.read(0x10);
        t.write(0x10, stat); // twai_hal_get_events clears what it read
        assert_eq!(t.read(0x10) & I_FCSI, 0);
        assert_ne!(t.read(0x2c) & (1 << 16), 0, "ERA set once enabled");
    }

    #[test]
    fn fd_loopback_round_trips_64_byte_brs_frame() {
        let mut t = started(false, true, true);
        t.write(0x14, 0xfff); // enable every status bit for the asserts below
        let mut data = [0u8; 64];
        for (i, b) in data.iter_mut().enumerate() { *b = (i * 7 + 1) as u8; }
        let f = CanFrame { id: 0x123, ext: false, rtr: false, fd: true, brs: true, len: 64, data };
        transmit(&mut t, 0, &f);
        assert!(t.take_tx().is_empty(), "loopback never reaches the wire");
        assert_eq!((t.read(0x68) >> 4) & 0x7ff, 1, "RXFRC counts the looped frame");
        let stat = t.read(0x10);
        assert_ne!(stat & I_RXI, 0);
        assert_ne!(stat & I_RBNEI, 0);
        assert_ne!(stat & I_TXI, 0);
        assert_ne!(stat & I_TXBHCI, 0);
        assert_eq!(t.irq_sources() & 1, 1);
        assert_eq!(read_rx(&mut t), f, "format/identifier/data words parse back identically");
        assert_eq!((t.read(0x68) >> 4) & 0x7ff, 0);
        assert_ne!(t.read(0x68) & 1, 0, "RXE: empty again");
        assert_eq!(t.read(0x88), 1, "TX frame counter");
        assert_eq!(t.read(0x84), 1, "RX traffic counter");
    }

    #[test]
    fn normal_tx_goes_on_the_bus_classic_and_fd() {
        let mut t = started(false, false, false);
        let mut fd_data = [0u8; 64];
        fd_data[..32].fill(9);
        let fd = CanFrame { id: 0x100, ext: false, rtr: false, fd: true, brs: true, len: 32, data: fd_data };
        let classic = CanFrame::new(0x18da_f110, true, &[0x55, 0xaa, 1, 2, 3, 4, 5, 6]);
        transmit(&mut t, 0, &fd);
        transmit(&mut t, 1, &classic);
        assert_eq!(t.take_tx(), vec![fd, classic]);
        assert_eq!(t.read(0x88), 2);
        assert_eq!(t.read(0x70) & 0xff, TXT_TOK | TXT_TOK << 4, "buffers 0,1 hold TX-OK state");
        t.write(0x74, 1 | 1 << 8); // TXCE buffer 0
        assert_eq!(t.read(0x70) & 0xf, TXT_ETY);
        t.write(0x74, 4 | 1 << 9); // TXCA buffer 1
        assert_eq!(t.read(0x70) >> 4 & 0xf, TXT_ABT);
    }

    #[test]
    fn host_injected_fd_frame_reads_back_through_rx_data() {
        let mut t = started(false, false, false);
        let mut fdata = [0u8; 64];
        fdata[..20].fill(3);
        let f = CanFrame { id: 0x1abc, ext: true, rtr: false, fd: true, brs: false, len: 20, data: fdata };
        assert!(t.receive(&f));
        let got = read_rx(&mut t);
        assert_eq!(got, f);
        assert_eq!(got.dlc(), 11, "20 bytes is FD DLC 11 on the format word");
        let classic = CanFrame::new(0x77, false, &[1, 2, 3]);
        assert!(t.receive(&classic));
        assert_eq!(read_rx(&mut t), classic);
    }

    #[test]
    fn mask_filter_categories_and_range_filter() {
        let mut t = started(false, false, false);
        set_ena(&mut t, false);
        // HAL filter 0, classic-std only, exact id 0x100 (mask form, std <<18).
        t.write(0x5c, 0x1); // FANB
        t.write(0x3c, 0x7ff << 18);
        t.write(0x40, 0x100 << 18);
        set_ena(&mut t, true);
        let std = |id: u32, fd: bool| CanFrame { id, ext: false, rtr: false, fd, brs: false, len: if fd { 12 } else { 1 }, data: [1; 64] };
        assert!(t.receive(&std(0x100, false)));
        t.write(0x0c, C_RRB);
        assert!(!t.receive(&std(0x101, false)), "mask rejects other ids");
        assert!(!t.receive(&std(0x100, true)), "FD-std category not enabled on filter A");
        assert!(!t.receive(&CanFrame::new(0x100, true, &[1])), "ext category not enabled");
        // Range filter 0x0A..=0x15 classic-std (the IDF range-filter test bounds), mask off.
        set_ena(&mut t, false);
        t.write(0x5c, 0x1 << 12); // FRNB
        t.write(0x54, 0x0a << 18);
        t.write(0x58, 0x15 << 18);
        set_ena(&mut t, true);
        assert!(t.receive(&std(0x0a, false)));
        assert!(t.receive(&std(0x15, false)));
        t.write(0x0c, C_RRB);
        assert!(!t.receive(&std(0x16, false)));
        assert!(!t.receive(&std(0x09, false)));
        // Inverted range (low=1<<18, high=0) disables it, as the IDF test relies on.
        set_ena(&mut t, false);
        t.write(0x54, 1 << 18);
        t.write(0x58, 0);
        set_ena(&mut t, true);
        assert!(!t.receive(&std(0x0a, false)));
    }

    #[test]
    fn error_counters_drive_fault_state_and_recovery() {
        let mut t = started(false, false, false);
        t.write(0x14, 0xfff);
        let _ = t.read(0x10);
        t.write(0x38, 96 | 1 << 9); // CTPV=96, PTX -> TEC
        assert_eq!(t.read(0x30), 96 << 16);
        assert_ne!(t.read(0x08) & ST_EWL, 0, "EWL status at the limit");
        assert_ne!(t.read(0x10) & I_EWLI, 0, "EWLI latches on the crossing");
        t.write(0x38, 200 | 1 << 9);
        assert_ne!(t.read(0x2c) & (1 << 17), 0, "ERP past 128");
        t.write(0x38, 300 | 1 << 9);
        assert_ne!(t.read(0x2c) & (1 << 18), 0, "BOF at TEC >= 256");
        t.write(0x0c, C_ERCRST);
        assert_eq!(t.read(0x30), 0, "ERCRST erases counters out of bus-off");
        assert_ne!(t.read(0x2c) & (1 << 16), 0, "back to error-active");
        t.write(0x38, 42 | 1 << 10); // PRX -> REC
        assert_eq!(t.read(0x30) & 0x1ff, 42);
    }

    #[test]
    fn rx_fifo_word_capacity_overrun_and_flush() {
        let mut t = started(false, false, false);
        let f = CanFrame { id: 1, ext: false, rtr: false, fd: true, brs: false, len: 64, data: [0; 64] };
        for _ in 0..6 { assert!(t.receive(&f)); } // 6 * 20 words = 120 of 128
        assert!(!t.receive(&f), "a seventh 20-word frame does not fit");
        assert_ne!(t.read(0x08) & ST_DOR, 0);
        assert_ne!(t.read(0x10) & I_DOI, 0);
        t.write(0x0c, C_CDO);
        assert_eq!(t.read(0x08) & ST_DOR, 0);
        assert!(!t.receive(&f), "CDO clears the flag, not the occupancy");
        assert_eq!(read_rx(&mut t), f, "draining one frame frees its 20 words");
        assert!(t.receive(&f));
        t.write(0x0c, C_RRB);
        assert_eq!((t.read(0x68) >> 4) & 0x7ff, 0, "RRB flushes the FIFO");
        assert_eq!(t.read(0x60) >> 16 & 0x1fff, 128, "all words free again");
    }

    #[test]
    fn disabled_and_listen_only_gate_rx_and_tx() {
        let mut t = TwaiFd::new();
        let f = CanFrame::new(0x100, false, &[1]);
        assert!(!t.receive(&f), "disabled at power-on");
        let mut t = started(true, false, false);
        assert!(t.receive(&f), "listen-only hears");
        t.write(0x0c, C_RRB);
        transmit(&mut t, 0, &f);
        assert!(t.take_tx().is_empty(), "listen-only never transmits");
        assert_eq!(t.read(0x88), 0);
    }

    #[test]
    fn rx_data_partial_read_sets_rxmof_until_frame_done() {
        let mut t = started(false, false, false);
        let f = CanFrame::new(0x55, false, &[9, 8, 7]);
        assert!(t.receive(&f));
        let w0 = t.read(0x6c);
        assert_eq!((t.read(0x68) >> 4) & 0x7ff, 1, "frame still queued mid-read");
        assert_ne!(t.read(0x68) & 4, 0, "RXMOF mid-frame");
        for _ in 0..((w0 >> 11) & 0x1f) { t.read(0x6c); }
        assert_eq!(t.read(0x68) & 4, 0);
        assert_eq!((t.read(0x64) >> 16) & 0xfff, 5, "read pointer advanced 5 words (4 hdr + 1 data)");
    }

    #[test]
    fn ssp_config_storage() {
        let mut t = TwaiFd::new();
        t.write(0x80, 7 | 60 << 16 | 2 << 24); // trv_delay | ssp_offset | SSP_SRC_MEAS_OFFSET
        assert_eq!(t.read(0x80), 7 | 60 << 16 | 2 << 24);
        t.write(0x80, u32::MAX);
        assert_eq!(t.read(0x80), 0x03ff_007f, "reserved bits dropped");
    }

    /// The host CAN ABI path (wasm/src/can.rs): flags 4|8 build an FD frame, a
    /// classic controller refuses it (ABI rc 2) and this FD controller takes it.
    #[test]
    fn can_abi_fd_flags_accepted_here_refused_on_classic() {
        let mut data = [0u8; 64];
        data[..32].copy_from_slice(&[7u8; 32]);
        let frame = CanFrame { id: 0x100, ext: false, rtr: false, fd: FLAG_FD != 0, brs: FLAG_BRS != 0, len: 32, data };
        assert_eq!(frame.flags(), FLAG_FD | FLAG_BRS);
        let mut classic = Twai::new(false);
        assert!(!classic.fd_capable());
        assert!(!classic.receive(&frame), "classic side of the ABI: rc 2-class refusal");
        let mut t = started(false, false, false);
        assert!(t.fd_capable());
        assert!(t.would_receive(&frame));
        assert!(t.receive(&frame), "FD side of the ABI: frame taken (rc 0-class)");
        assert_eq!(read_rx(&mut t), frame);
    }
}
