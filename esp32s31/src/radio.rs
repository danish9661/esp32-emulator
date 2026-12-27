//! The IEEE 802.15.4 MAC (`IEEE802154_REG_BASE` 0x2010_3000, S31
//! `components/soc/esp32s31/register/soc/reg_base.h:145` at IDF v6.1 rev
//! fff9895c82d744c7237be8847347bdd1b07c6643; the block ends where the Wi-Fi MAC
//! begins at `MODEM_BASE + 0x4000`, `include/modem/reg_base.h:13`), as ESP-IDF's
//! `esp_ieee802154` driver drives it: the register layout of that same rev's
//! `soc/ieee802154_struct.h` (checked against the C6's, which this file carries
//! over — the layouts agree offset for offset, the version word aside), the
//! command byte at 0x00, the
//! event register pair at 0x60/0x64, the DMA addresses the driver points at its TX and RX
//! buffers, and the TX/RX state machine with the timing of the air (32 µs per byte, 6 bytes of
//! PHY overhead around the PSDU): frames leave and arrive, the hardware acknowledges what is
//! addressed to it and waits for the acknowledgement of what it sent, filters addresses and
//! assesses the channel before a CCA transmit.
//!
//! Zigbee and Thread sit above this MAC in guest firmware, as on the C6:
//! NWK/APS/ZCL and the Thread stack are theirs; this file is the radio the
//! IDF 802.15.4 driver (and OpenThread's port of it) programs.
//!
//! What the driver (`esp_ieee802154_dev.c`, IDF 5.5) actually does, read from its source and
//! confirmed with register traces of Contiki-NG's radio on this model:
//!
//! - **transmit**: `STOP`, `TIMER0_STOP`, `TIMER1_STOP`, read + clear events (the previous
//!   operation is torn down), then (if the PIB changed) freq/power/ED/conf writes, then
//!   `DMA_TX_ADDR` = the frame buffer (`buf[0]` = PSDU length *including* the 2-byte FCS,
//!   `buf[1..]` the MAC frame without FCS — hardware appends the CRC). For a frame with the AR
//!   bit the driver also points `DMA_RX_ADDR` at a free buffer (`set_next_rx_buffer`): that is
//!   where the acknowledgement lands. Then `TX_START` (or `CCA_TX_START`). The ISR expects
//!   `TX_SFD_DONE` and `TX_DONE`; for an AR frame with `CONF.auto_ack_rx` it then moves to
//!   `RX_ACK`, arms TIMER0 for 200 ms with a NO_ACK callback, and waits for `ACK_RX_DONE`, on
//!   which it reads the ACK from the RX buffer (`[len incl. FCS][frame][RSSI][LQI]`, as any
//!   frame) and reports `transmit_done(frame, ack, ack_info)`. Hardware has its own
//!   `ACK_TIMEOUT` register (0x5c, units of 16 µs, `TX_ABORT` reason `RX_ACK_TIMEOUT`), which the
//!   driver never programs; see [`ACK_TIMEOUT_IDF_DEFAULT`].
//! - **receive**: the same teardown, `DMA_RX_ADDR` = a free 129-byte buffer, `RX_START`. A
//!   frame that passes the address filter raises `RX_SFD_DONE` and then `RX_DONE`; one that
//!   does not is dropped by hardware (`RX_ABORT` reason `FILTER_FAIL`, an event the driver does
//!   not enable). For a frame with the AR bit (frame version 0/1, `CONF.auto_ack_tx`) hardware
//!   sends the acknowledgement itself after the 12-symbol turnaround and raises `ACK_TX_DONE`;
//!   the driver moves to `TX_ACK` on `RX_DONE` and only hands the frame up and re-arms RX on
//!   `ACK_TX_DONE`. Without a filter, a frame *not* addressed to us with the AR bit left the
//!   driver in `TX_ACK` for good: every later transmit was refused before touching hardware
//!   (`TX_ERR_ABORT`) and RX never re-armed — the stage-1 failure in an RPL network.
//!   Before a TX the driver reads `RX_STATUS.rx_state`: `> 1` means "a frame is coming in".
//!   For a version-2 AR frame the driver does *not* use that hardware acknowledgement: with
//!   `CONF.auto_enhack` set (the PIB default, `esp_ieee802154_pib_init`) its `RX_DONE` ISR
//!   calls the registered enh-ack generator, a weak `ESP_FAIL` stub unless the upper layer
//!   supplies one (OpenThread's `esp_ieee802154_enh_ack_generator` builds the frame with
//!   `otMacFrameGenerateEnhAck`), then points `DMA_TX_ADDR` at the generated frame, writes
//!   `ENHACK_GENERATE_DONE_NOTIFY` (0x7c) and hardware sends it in its `TX_ENH_ACK` state.
//!   Here that notify write — in `TxAck` for a version-2 frame, before the turnaround has
//!   run out — asks the bus to fetch the guest's frame at `DMA_TX_ADDR` exactly as
//!   `TX_START` does, and that frame is the ACK sent when the turnaround expires: IEs,
//!   pending bit and security as the guest programmed them. If no notify arrives by then
//!   the synthesised enhanced ACK (below) goes out instead — a deviation from IDF, where a
//!   failed or absent generator sends nothing and the received frame is handed up without
//!   an ACK — so a guest that never generates one keeps the behaviour this model has
//!   always had, with one narrowing: for a *secured* version-2 request the fallback goes
//!   out secured only when the programmed TX security still stands at the turnaround and
//!   fits the synthesised frame (`synth_secured_ack`), and otherwise sends nothing at
//!   all, which is exactly IDF's generator-failure path. A notify after the ACK has
//!   started fetches nothing: exactly one ACK goes on the air per received AR frame.
//! - **stop** during a frame raises `RX_ABORT` (reason `RX_STOP`); during a TX, `TX_ABORT`
//!   (reason `TX_STOP`) — abort events fire only for the reasons the driver enabled in
//!   `RX_ABORT_EVENT_EN` / `TX_ABORT_EVENT_EN` (it enables `TX_ACK_TIMEOUT`, `TX_ACK_COEX_BREAK`
//!   and `RX_ACK_TIMEOUT`, `TX_COEX_BREAK`, `TX_SECURITY_ERROR`, `CCA_FAILED`, `CCA_BUSY`).
//! - **CCA**: `CCA_TX_START` transmits unless the channel is busy; busy is `TX_ABORT` reason
//!   `CCA_BUSY`, and the driver reports `TX_ERR_CCA_BUSY`. `ED_CFG` (0x54) carries the mode
//!   (`cca_mode`, bits 14-15) and `cca_threshold` (an int8 dBm in bits 0-7): carrier only, ED
//!   only, carrier-or-ED or carrier-and-ED (`ieee802154_ll_cca_mode_t`,
//!   `hal/ieee802154_common_ll.h`, IDF 5.5; the driver's Kconfig defaults are ED at -75 dBm).
//!   Carrier means a frame is being received here; ED means the synthetic scene's level on
//!   the current channel exceeds the threshold. With the register at its reset value (mode
//!   carrier) the behaviour is exactly the carrier-only model this file started with.
//!
//! Timing: the acknowledgement starts 192 µs (12 symbols) after the end of the acknowledged
//! frame and occupies 11 bytes of air (6 of PHY overhead, 3 of MAC, 2 of FCS), 352 µs. It goes
//! out through the same host path as a data frame — `tx_started` at its first cycle — so a
//! lock-stepped medium sees it in time for the sender's ACK wait.
//!
//! Modelled beyond the plain ACK: enhanced ACKs for AR version-2 frames (FCF version 2,
//! sequence number echoed, frame-pending bit from the shadow pending table, IE-present bit
//! mirroring the received frame with a header-termination IE appended), energy-based CCA against
//! the synthetic scene, and the TX security offload the driver programs: when `tx_security_en`
//! is set at the DMA fetch, the frame is AES-CCM*-processed here exactly as the hardware
//! does it on the way out (nonce address from `SECURITY_ADDR1/0` big-endian — the reverse
//! of the LL-packed byte array, see `apply_tx_security` — + the auxiliary header's frame
//! counter + security level, key from `SECURITY_KEY0..3`, payload at `security_offset`,
//! MIC written over the footer's reserved bytes), the enable is cleared on TX done /
//! ACK TX done / abort / stop as `ieee802154_sec_clear` does, and a frame the hardware
//! would refuse raises `TX_ABORT` reason `TX_SECURITY_ERROR` (or, for a guest enhanced
//! ACK, `RX_ABORT` reason `ENHACK_SECURITY_ERROR`) with the sub-reason in
//! `TX_STATUS.tx_security_error`. RX decryption is *not* modelled, because neither the
//! hardware nor the driver does it: there are no RX security registers, OpenThread's ESP32
//! port advertises only `OT_RADIO_CAPS_TRANSMIT_SEC`, and OT core decrypts in software
//! (`RxFrame::ProcessReceiveAesCcm`) — a received secured frame reaches the guest buffer
//! byte-for-byte as it arrived on the air. When the guest generates its own
//! enhanced ACK and writes `ENHACK_GENERATE_DONE_NOTIFY`, its frame replaces the synthesised
//! one (above), secured or not; the synthesised ACK is only the fallback, and what it does not reproduce
//! from a real OpenThread generator is the destination addressing and the CSL/link-metric
//! header IEs. Its security is the narrow case above: a secured request (level 5, key-id
//! mode 1, nonzero key id — `GenerateEnhAck`'s and `enh_ack_set_security_addr_and_key`'s
//! own preconditions) with TX security still programmed for a frame of this shape gets a
//! secured fallback (counter: last observed secured-TX counter + 1, because OT's
//! `s_mac_frame_counter` is guest SRAM the model cannot read; see `synth_secured_ack`),
//! and any other secured request gets no fallback ACK at all. Received header IEs are not echoed in the synthesised ACK: IDF's generator
//! callback builds fresh IEs rather than copying the request's, timestamp IE included. The timing lines above are the plain ACK's;
//! an enhanced ACK with header IEs is longer by the termination IE and takes that much
//! longer on the air — a guest frame by its own length.
//!
//! The DMA side is the bus's: the device cannot see SRAM, so it leaves a `tx_request` (fetch
//! the frame at this address) and an `rx_write` (store this buffer there) for `SocBus` to
//! carry out, which it does right after the register write and right after the device tick.
//!
//! The energy-detect scan (`ED_START`/`ED_DONE`) keeps the synthetic 2.4 GHz scene from before
//! this file existed: a quiet floor with the three non-overlapping WiFi channels on top of it,
//! moving deterministically from one xorshift (the energy-scan golden pins it).
use crate::periph::CPU_HZ;
use emu_core::ClockDomain;
use esp_periph::{Device, RegRam, WriteEffect};
use std::collections::HashSet;

/// `IEEE802154_REG_BASE` (S31 `reg_base.h:145`); the next modem block is the
/// Wi-Fi MAC at `MODEM_BASE + 0x4000` (`include/modem/reg_base.h:13`).
pub const RADIO_BASE: u32 = 0x2010_3000;
pub const RADIO_END: u32 = 0x2010_4000;
/// `ETS_MODEM_ZB_MAC_INTR_SOURCE`: enum index 131 in the pinned
/// `soc/interrupts.h:151`, source 132 with the +1 every S31 source here uses.
pub const ZB_MAC_SOURCE: usize = 132;

pub const CMD_TX_START: u32 = 0x41;
pub const CMD_RX_START: u32 = 0x42;
pub const CMD_CCA_TX_START: u32 = 0x43;
pub const CMD_ED_START: u32 = 0x44;
pub const CMD_STOP: u32 = 0x45;
pub const CMD_TIMER0_START: u32 = 0x4c;
pub const CMD_TIMER0_STOP: u32 = 0x4d;
pub const CMD_TIMER1_START: u32 = 0x4e;
pub const CMD_TIMER1_STOP: u32 = 0x4f;

pub const EVENT_TX_DONE: u32 = 1 << 0;
pub const EVENT_RX_DONE: u32 = 1 << 1;
pub const EVENT_ACK_TX_DONE: u32 = 1 << 2;
pub const EVENT_ACK_RX_DONE: u32 = 1 << 3;
pub const EVENT_RX_ABORT: u32 = 1 << 4;
pub const EVENT_TX_ABORT: u32 = 1 << 5;
pub const EVENT_ED_DONE: u32 = 1 << 6;
pub const EVENT_TIMER0_OVERFLOW: u32 = 1 << 8;
pub const EVENT_TIMER1_OVERFLOW: u32 = 1 << 9;
pub const EVENT_TX_SFD_DONE: u32 = 1 << 11;
pub const EVENT_RX_SFD_DONE: u32 = 1 << 12;

pub const RX_ABORT_BY_RX_STOP: u32 = 1;
pub const RX_ABORT_BY_FILTER_FAIL: u32 = 5;
pub const RX_ABORT_BY_UNEXPECTED_ACK: u32 = 8;
pub const TX_ABORT_BY_RX_ACK_TIMEOUT: u32 = 16;
pub const TX_ABORT_BY_TX_STOP: u32 = 17;
pub const TX_ABORT_BY_CCA_BUSY: u32 = 25;

/// `CONF` (0x04) bits the model reads (`soc/ieee802154_struct.h`, IDF 5.5.4: `auto_ack_tx`
/// bit 0, `auto_enhack` bit 1, `auto_ack_rx` bit 3, `coordinator` bit 6, `promiscuous` bit 7,
/// `pending_enhance` bit 12).
pub const CONF_AUTO_ACK_TX: u32 = 1 << 0;
pub const CONF_AUTO_ENHACK: u32 = 1 << 1;
pub const CONF_AUTO_ACK_RX: u32 = 1 << 3;
pub const CONF_COORDINATOR: u32 = 1 << 6;
pub const CONF_PROMISCUOUS: u32 = 1 << 7;
pub const CONF_PENDING_ENHANCE: u32 = 1 << 12;

/// `ENHACK_GENERATE_DONE_NOTIFY` (0x7c, `soc/ieee802154_struct.h`, IDF 5.5.4): the RX_DONE
/// ISR writes it after pointing `DMA_TX_ADDR` at the generated enhanced ACK
/// (`ieee802154_ll_enhack_generate_done_notify`, `hal/ieee802154_common_ll.h`, IDF 5.5.4;
/// written in `esp_ieee802154_dev.c`'s `isr_handle_rx_done`), and hardware sends that
/// frame in `TX_ENH_ACK`.
pub const ENHACK_GENERATE_DONE_NOTIFY: u32 = 0x7c;

/// `ED_CFG.cca_mode` (0x54 bits 14-15): carrier only, ED only, carrier-or-ED, carrier-and-ED
/// (`ieee802154_ll_cca_mode_t` in `hal/ieee802154_common_ll.h`, IDF 5.5; the same numbering
/// as `esp_ieee802154_cca_mode_t` in `esp_ieee802154_types.h`).
pub const CCA_MODE_CARRIER: u32 = 0;
pub const CCA_MODE_ED: u32 = 1;
pub const CCA_MODE_CARRIER_OR_ED: u32 = 2;
pub const CCA_MODE_CARRIER_AND_ED: u32 = 3;

/// The TX-security register block (`soc/ieee802154_struct.h`, IDF 5.5.4): `SECURITY_CTRL`
/// (0x128, `tx_security_en` bit 0 and `security_offset` bits 8-14), `SECURITY_ADDR0/1`
/// (0x12c/0x130) and `SECURITY_KEY0..3` (0x134..0x140). The driver's setters are in
/// `ieee802154_common_ll.h` (`ieee802154_ll_set_transmit_security` and friends:
/// `ieee802154_ll_set_security_addr` packs the 8 address bytes little-endian into
/// the two address words — the nonce the engine builds reads them back big-endian,
/// ADDR1 first, which is *not* the packed array in order; see `apply_tx_security`.
/// `ieee802154_ll_set_security_key` likewise packs the 16 key bytes little-endian,
/// and those the engine does read back in packed order);
/// `ieee802154_transmit_security_config` (`esp_ieee802154_sec.c`, IDF 5.5.4) programs
/// address, key, the payload offset from `ieee802154_frame_get_security_payload_offset`
/// and then the enable, and `ieee802154_sec_clear` clears only the enable bit. See
/// `apply_tx_security` for the transform those registers drive.
pub const SECURITY_CTRL: u32 = 0x128;
pub const SECURITY_ADDR0: u32 = 0x12c;
pub const SECURITY_ADDR1: u32 = 0x130;
pub const SECURITY_KEY0: u32 = 0x134;
pub const SECURITY_KEY1: u32 = 0x138;
pub const SECURITY_KEY2: u32 = 0x13c;
pub const SECURITY_KEY3: u32 = 0x140;
/// `TX_SEC_SCHEDULE_STATE` (0x8c): read-only hardware schedule state. Nothing in IDF
/// 5.5.4's driver or OpenThread port reads it (no getter exists in
/// `ieee802154_common_ll.h`), so it reads 0 here, as at reset.
pub const TX_SEC_SCHEDULE_STATE: u32 = 0x8c;
/// `DEBUG_TX_SECURITY_ERROR_CNT` (0x178): hardware counter of security aborts.
pub const DEBUG_TX_SECURITY_ERROR_CNT: u32 = 0x178;

/// `TX_ABORT` reason `TX_SECURITY_ERROR` (`ieee802154_ll_tx_abort_reason_t`,
/// `hal/ieee802154_common_ll.h`, IDF 5.5.4): the driver enabled it at init and reports
/// `ESP_IEEE802154_TX_ERR_SECURITY` for it (`isr_handle_tx_abort` in
/// `esp_ieee802154_dev.c`).
pub const TX_ABORT_BY_TX_SECURITY_ERROR: u32 = 19;
/// `RX_ABORT` reason `ENHACK_SECURITY_ERROR` (same header): a secured enhanced ACK the
/// hardware refused; the driver's TxAck-phase handler hands the received frame up and
/// sends no ACK.
pub const RX_ABORT_BY_ENHACK_SECURITY_ERROR: u32 = 19;

/// `TX_STATUS.tx_security_error` (0x84 bits 16-19) sub-reasons
/// (`ieee802154_ll_tx_security_failed_reason_t`, `hal/ieee802154_common_ll.h`, IDF 5.5.4).
pub const TX_SEC_ERR_FRAME_CTRL_NOT_SET: u32 = 1;
pub const TX_SEC_ERR_RESERVED_SEC_LEVEL: u32 = 2;
pub const TX_SEC_ERR_HEADER_PARSE: u32 = 3;
pub const TX_SEC_ERR_PAYLOAD_ERROR: u32 = 4;
pub const TX_SEC_ERR_FRAME_COUNTER_SUPPRESSED: u32 = 5;

/// Header Termination 2 IE on the air: element id 0x7f in bits 7-14 of the little-endian
/// header-IE word (`IEEE802154_IE_TYPE_HT2` = 0x3f80, `esp_ieee802154_frame.h`, IDF 5.5),
/// zero-length content. An ACK with the IE-present bit set and an empty payload needs the
/// termination (or a real IE) for a parser such as OpenThread's to accept the frame.
pub const HEADER_TERMINATION_2: [u8; 2] = [0x80, 0x3f];

/// `ACK_TIMEOUT` out of reset, in units of 16 µs: 1728 µs, the default that IDF v5.5.4 documents
/// for `esp_ieee802154_set_ack_timeout` (`components/ieee802154/include/esp_ieee802154.h:204`).
/// Nothing in IDF's 802.15.4 driver or its OpenThread port calls that setter, so a frame nobody
/// acknowledges waits for whatever the register holds. With zero, the wait is the driver's 200 ms
/// TIMER0 fallback. The esp-rs PAC (`esp32c6` 0.24.0) lists a raw reset value of 0 and silicon's
/// raw value is unverified, so the model takes the documented effective default as its reset value.
pub const ACK_TIMEOUT_IDF_DEFAULT: u32 = 108;

/// 802.15.4 O-QPSK at 2.4 GHz: 250 kbit/s, 32 µs per byte.
pub const NS_PER_BYTE: u64 = 32_000;
/// Bytes on the air around the PSDU: 4 preamble + SFD + PHY length.
pub const PHY_OVERHEAD_BYTES: u64 = 6;
/// Preamble + SFD: what precedes the length byte, so where `*_SFD_DONE` lands after a start.
pub const SFD_BYTES: u64 = 5;
/// The acknowledgement follows the acknowledged frame after 12 symbols (aTurnaroundTime).
pub const ACK_TURNAROUND_NS: u64 = 192_000;
/// An immediate ACK: FCF, sequence number (+ 2 FCS on the air).
pub const ACK_MAC_BYTES: u64 = 3;
/// `IEEE802154_MAC_DATE_VERSION`, S31 `ieee802154_reg.h:611` at `+0x1a0`
/// (`IEEE802154_MAC_DATE_REG`, ibid. :608) — the C6's date/version word sits
/// at +0x184; on the S31 that offset is `debug_sel_cfg0`.
pub const MAC_DATE: u32 = 0x0250_8180;

/// CPU cycles (the S31's `periph::CPU_HZ`) that `bytes` occupy on the air.
pub const fn air_cycles(bytes: u64) -> u64 { bytes * NS_PER_BYTE * (CPU_HZ / 1_000_000) / 1000 }
const fn ns_cycles(ns: u64) -> u64 { ns * (CPU_HZ / 1_000_000) / 1000 }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RadioState {
    /// nothing armed (after `STOP`, after a completed TX/RX, at reset)
    Idle,
    /// `RX_START`: listening
    Rx,
    /// a frame is coming in (energy on the air from its first preamble byte, so CCA sees it;
    /// `RX_SFD_DONE` and then `RX_DONE` still pending)
    RxFrame,
    /// `TX_START` / `CCA_TX_START`: a frame is going out
    Tx,
    /// our AR frame is out: waiting for its acknowledgement (`ACK_RX_DONE`)
    RxAck,
    /// a received AR frame is being acknowledged: turnaround, then the ACK on the air (`ACK_TX_DONE`)
    TxAck,
    /// `ED_START`: an energy scan is sampling
    Ed,
}

/// A countdown in CPU cycles. One armed from a register write is not decremented by the tick
/// that ends the round the write sat in (the round's cycles precede the write), so it starts
/// counting from the instruction after the write; one armed between rounds (a frame injected
/// by the host at an exact cycle) counts from the very next tick; one armed at another
/// countdown's expiry, inside a tick, starts at that expiry: `chain` takes the cycles the
/// expiring tick overshot by, and the rest of that tick is skipped.
#[derive(Clone, Copy, Debug, Default)]
struct Countdown { left: Option<u64>, fresh: bool }
impl Countdown {
    fn arm(&mut self, cycles: u64, from_write: bool) { self.left = Some(cycles); self.fresh = from_write; }
    fn chain(&mut self, cycles: u64, overshoot: u64) { self.left = Some(cycles.saturating_sub(overshoot).max(1)); self.fresh = true; }
    fn clear(&mut self) { self.left = None; self.fresh = false; }
    fn armed(&self) -> bool { self.left.is_some() }
    /// Advance; `Some(overshoot)` if the countdown expired in this tick, with the cycles of the
    /// tick that came after the expiry.
    fn tick(&mut self, cycles: u64) -> Option<u64> {
        let left = self.left?;
        if self.fresh { self.fresh = false; return None; }
        if cycles >= left { self.left = None; Some(cycles - left) } else { self.left = Some(left - cycles); None }
    }
    fn remaining(&self) -> u64 { self.left.unwrap_or(u64::MAX) }
}

/// A frame received from the medium, waiting for its `RX_DONE`.
#[derive(Clone, Debug)]
pub struct RxFrame { pub frame: Vec<u8>, pub rssi: i8, pub lqi: u8 }

/// Radio timer 0/1: microsecond counters (the driver programs thresholds in µs) that raise
/// `TIMERn_OVERFLOW` at the threshold.
#[derive(Clone, Copy, Debug, Default)]
struct RadioTimer { running: bool, threshold: u32, cycles: u64 }
impl RadioTimer {
    const CYCLES_PER_US: u64 = CPU_HZ / 1_000_000;
    fn value(&self) -> u32 { (self.cycles / Self::CYCLES_PER_US) as u32 }
    fn start(&mut self) { self.running = true; self.cycles = 0; }
    fn stop(&mut self) { self.running = false; }
    /// Advance; true if the threshold was reached in this tick (the timer then stops).
    fn tick(&mut self, cycles: u64) -> bool {
        if !self.running { return false; }
        self.cycles += cycles;
        if self.value() >= self.threshold { self.running = false; true } else { false }
    }
    fn deadline(&self) -> Option<u64> {
        if !self.running { return None; }
        Some(((self.threshold as u64) * Self::CYCLES_PER_US).saturating_sub(self.cycles).max(1))
    }
}

/// The addressing fields of a MAC header, as far as the filter needs them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MacHeader {
    pub frame_type: u8, pub ack_request: bool, pub security_enabled: bool, pub ie_present: bool,
    pub version: u8, pub seq: u8,
    pub dst_pan: Option<u16>, pub dst_short: Option<u16>, pub dst_ext: Option<[u8; 8]>,
    pub src_pan: Option<u16>, pub src_short: Option<u16>, pub src_ext: Option<[u8; 8]>,
    /// Auxiliary security header, when `security_enabled` and it parses: security level
    /// (aux bits 0-2), key-id mode (bits 3-4) and, for mode 1, the key-id byte after the
    /// frame counter. `sec_ok` is false when the header does not parse that far (the
    /// header itself still parsed; only the security fields are absent). The synthesised
    /// fallback ACK reads these to decide whether a secured ACK is required and buildable
    /// (see `synth_secured_ack`); nothing else consumes them.
    pub sec_ok: bool, pub sec_level: u8, pub sec_key_id_mode: u8, pub sec_key_id: u8,
}

/// Parse the frame control field and the addresses (on-air byte order, least significant
/// first). `None` if the frame is shorter than its header says. Version 0/1 keeps the exact
/// layout this model has always used; version 2 takes the 2015 rules from the IDF 5.5
/// driver (`esp_ieee802154_frame.c`): the DSN may be suppressed (FCF bit 8, so no sequence
/// byte), and which PAN ids are on the air depends on the address modes and the PAN-id
/// compression bit (bits 6) exactly as in `is_dst_panid_present`/`is_src_panid_present`
/// there. Header IEs sit after the addresses (and any security auxiliary header) and are
/// reported only through `ie_present` (FCF bit 9); their contents are not walked.
pub fn parse_header(f: &[u8]) -> Option<MacHeader> {
    if f.len() < 3 { return None; }
    let fcf = u16::from_le_bytes([f[0], f[1]]);
    let version = ((fcf >> 12) & 3) as u8;
    let dsn_present = version != 2 || fcf & 0x100 == 0;
    let mut h = MacHeader {
        frame_type: (fcf & 7) as u8, ack_request: fcf & 0x20 != 0, security_enabled: fcf & 0x08 != 0,
        ie_present: fcf & 0x200 != 0, version, seq: if dsn_present { f[2] } else { 0 }, ..Default::default()
    };
    let pan_comp = fcf & 0x40 != 0;
    let (dst_mode, src_mode) = ((fcf >> 10) & 3, (fcf >> 14) & 3);
    let mut i = if dsn_present { 3 } else { 2 };
    let take = |i: &mut usize, n: usize| -> Option<&[u8]> { let s = f.get(*i..*i + n)?; *i += n; Some(s) };
    if version == 2 {
        // `is_dst_panid_present` / `is_src_panid_present` in IDF 5.5's esp_ieee802154_frame.c.
        let dst_pan = if dst_mode != 0 {
            !(src_mode == 0 && pan_comp || dst_mode == 3 && src_mode == 3 && pan_comp)
        } else { src_mode == 0 && pan_comp };
        let src_pan = src_mode != 0 && !(dst_mode == 3 && src_mode == 3 && !pan_comp) && !pan_comp;
        if dst_pan { let p = take(&mut i, 2)?; h.dst_pan = Some(u16::from_le_bytes([p[0], p[1]])); }
        match dst_mode {
            0 => {},
            2 => { let a = take(&mut i, 2)?; h.dst_short = Some(u16::from_le_bytes([a[0], a[1]])); }
            3 => { let a = take(&mut i, 8)?; h.dst_ext = Some(a.try_into().unwrap()); }
            _ => return None,
        }
        if src_mode != 0 {
            if src_pan { let p = take(&mut i, 2)?; h.src_pan = Some(u16::from_le_bytes([p[0], p[1]])); }
            match src_mode {
                2 => { let a = take(&mut i, 2)?; h.src_short = Some(u16::from_le_bytes([a[0], a[1]])); }
                3 => { let a = take(&mut i, 8)?; h.src_ext = Some(a.try_into().unwrap()); }
                _ => {}
            }
        }
        if h.src_pan.is_none() { h.src_pan = h.dst_pan; }
        fill_sec_fields(&mut h, f, i);
        return Some(h);
    }
    if dst_mode != 0 {
        let p = take(&mut i, 2)?; h.dst_pan = Some(u16::from_le_bytes([p[0], p[1]]));
        match dst_mode { 2 => { let a = take(&mut i, 2)?; h.dst_short = Some(u16::from_le_bytes([a[0], a[1]])); } 3 => { let a = take(&mut i, 8)?; h.dst_ext = Some(a.try_into().unwrap()); } _ => return None }
    }
    if src_mode != 0 {
        if !pan_comp { let p = take(&mut i, 2)?; h.src_pan = Some(u16::from_le_bytes([p[0], p[1]])); } else { h.src_pan = h.dst_pan; }
        match src_mode {
            2 => { let a = take(&mut i, 2)?; h.src_short = Some(u16::from_le_bytes([a[0], a[1]])); }
            3 => { let a = take(&mut i, 8)?; h.src_ext = Some(a.try_into().unwrap()); }
            _ => {}
        }
    }
    fill_sec_fields(&mut h, f, i);
    Some(h)
}

/// The auxiliary security header at `at` (just past the addresses), if a secured frame
/// carries one there: level/key-id mode from the security-control byte and, for key-id
/// mode 1, the key-id byte after the (possibly suppressed) frame counter.
fn fill_sec_fields(h: &mut MacHeader, f: &[u8], at: usize) {
    if !h.security_enabled { return; }
    let Some(&aux) = f.get(at) else { return };
    h.sec_level = aux & 0x07;
    h.sec_key_id_mode = (aux >> 3) & 0x03;
    h.sec_ok = true;
    if h.sec_key_id_mode == 1 {
        let kid_at = at + 1 + if aux & 0x20 != 0 { 0 } else { 4 };
        match f.get(kid_at) { Some(&kid) => h.sec_key_id = kid, None => h.sec_ok = false }
    }
}

/// What the TX security engine needs from a frame: where its payload starts, the
/// security level and MIC length from the auxiliary security header, and the frame
/// counter for the nonce.
struct TxSecInfo { level: u8, mic_len: usize, encrypt: bool, payload_offset: usize, counter: u32 }

/// Parse a secured frame for the TX security engine, mirroring
/// `ieee802154_frame_security_header_offset`, `ieee802154_frame_get_security_field_len`,
/// `ieee802154_frame_get_mic_len` and `ieee802154_frame_get_ie_field_len` in
/// `esp_ieee802154_frame.c` (IDF 5.5.4) — in PSDU coordinates, where their length-
/// prefixed frame reads one byte later. `Err` is the `TX_SEC_ERR_*` sub-reason;
/// `apply_tx_security` documents the check order.
fn parse_tx_security(frame: &[u8]) -> Result<TxSecInfo, u32> {
    if frame.len() < 2 || frame[0] & 0x08 == 0 { return Err(TX_SEC_ERR_FRAME_CTRL_NOT_SET); }
    let fcf = u16::from_le_bytes([frame[0], frame[1]]);
    let version = ((fcf >> 12) & 3) as u8;
    let dsn_present = version != 2 || fcf & 0x100 == 0;
    let (dst_mode, src_mode) = ((fcf >> 10) & 3, (fcf >> 14) & 3);
    let pan_comp = fcf & 0x40 != 0;
    let (dst_pan, src_pan) = if version == 2 {
        let dst = if dst_mode != 0 {
            !(src_mode == 0 && pan_comp || dst_mode == 3 && src_mode == 3 && pan_comp)
        } else { src_mode == 0 && pan_comp };
        let src = src_mode != 0 && !(dst_mode == 3 && src_mode == 3 && !pan_comp) && !pan_comp;
        (dst, src)
    } else {
        (dst_mode != 0, src_mode != 0 && !pan_comp)
    };
    let addr_len = |mode: u16| match mode { 0 => Some(0), 2 => Some(2), 3 => Some(8), _ => None };
    let mut offset = 2 + if dsn_present { 1 } else { 0 };
    offset += if dst_pan { 2 } else { 0 };
    offset += addr_len(dst_mode).ok_or(TX_SEC_ERR_HEADER_PARSE)?;
    offset += if src_pan { 2 } else { 0 };
    offset += addr_len(src_mode).ok_or(TX_SEC_ERR_HEADER_PARSE)?;
    let aux = *frame.get(offset).ok_or(TX_SEC_ERR_HEADER_PARSE)?;
    let level = aux & 0x07;
    let (mic_len, encrypt) = match level {
        1 => (4, false), 2 => (8, false), 3 => (16, false),
        5 => (4, true), 6 => (8, true), 7 => (16, true),
        _ => return Err(TX_SEC_ERR_RESERVED_SEC_LEVEL),
    };
    let suppressed = aux & 0x20 != 0;
    let key_id_len = [0usize, 1, 5, 9][((aux >> 3) & 3) as usize];
    let sec_hdr = offset;
    offset += 1 + if suppressed { 0 } else { 4 } + key_id_len;
    if version == 2 && fcf & 0x200 != 0 {
        // `ieee802154_frame_get_ie_field_len`: walk header IEs until the HT2 or the
        // frame's end (payload + MIC + FCS accounted for, in PSDU coordinates).
        let ie_start = offset;
        let mut ie_len = 0usize;
        while frame.len() > ie_start + ie_len + mic_len + 1 {
            let at = ie_start + ie_len;
            let hdr = frame.get(at..at + 2).ok_or(TX_SEC_ERR_HEADER_PARSE)?;
            let hdr = u16::from_le_bytes([hdr[0], hdr[1]]);
            ie_len += 2;
            if hdr & 0x3f80 == 0x3f80 { break; }
            ie_len += (hdr & 0x7f) as usize;
        }
        offset += ie_len;
    }
    if (version == 0 || version == 1) && fcf & 0x07 == 3 { offset += 1; }   // command id byte
    if offset > frame.len() { return Err(TX_SEC_ERR_HEADER_PARSE); }
    if frame.len() - offset < mic_len { return Err(TX_SEC_ERR_PAYLOAD_ERROR); }
    if suppressed { return Err(TX_SEC_ERR_FRAME_COUNTER_SUPPRESSED); }
    let counter = u32::from_le_bytes(frame[sec_hdr + 1..sec_hdr + 5].try_into().unwrap());
    Ok(TxSecInfo { level, mic_len, encrypt, payload_offset: offset, counter })
}

pub struct Ieee802154 {
    ram: RegRam,
    pub state: RadioState,
    pub events: u32, pub event_en: u32,
    pub freq: u32, pub txpower: u32, pub duration: u32,
    pub dma_tx_addr: u32, pub dma_rx_addr: u32,
    pub rx_length: u32,
    rx_abort_reason: u32, tx_abort_reason: u32,
    // ---- TX
    /// `TX_START` was written: the bus fetches the frame at this address and calls `tx_loaded`
    pub tx_request: Option<u32>,
    /// the MAC frame (no length byte, no FCS) going out, kept until `TX_DONE`; the ACK while one is out
    pub tx_frame: Vec<u8>,
    tx_sfd: Countdown, tx_done: Countdown,
    /// a transmission (a frame or an ACK) started at the instruction that just executed: the host must see it now
    pub tx_started: bool,
    pub tx_count: u64,
    /// `TX_STATUS.tx_security_error`: the last TX-security refusal's sub-reason (0 = none
    /// since the last TX_START), read by the driver via
    /// `ieee802154_ll_get_tx_security_failed_reason`
    tx_sec_error: u32,
    /// `DEBUG_TX_SECURITY_ERROR_CNT` (0x178): security aborts since reset
    pub tx_sec_error_count: u32,
    // ---- the ACK we wait for
    /// the sequence number of our AR frame, while in `RxAck`
    ack_wait_seq: u8,
    /// `ACK_TIMEOUT` (0x5c) running, in `RxAck`
    ack_timeout: Countdown,
    pub ack_rx_count: u64,
    // ---- the ACK we send
    ack_turnaround: Countdown, ack_done: Countdown,
    /// the frame being acknowledged with: 3 bytes plain, plus a termination IE when an
    /// enhanced ACK carries the IE-present bit — or the guest's own generated frame, fetched
    /// on `ENHACK_GENERATE_DONE_NOTIFY`, when it arrived in time
    ack_frame: Vec<u8>,
    pub ack_tx_count: u64,
    /// a guest enhanced-ACK fetch is owed to the bus: `ENHACK_GENERATE_DONE_NOTIFY` was
    /// written in `TxAck` for a version-2 frame, so the bus fetches the frame at
    /// `dma_tx_addr` and calls `enhack_loaded` with it (the `tx_request` shape, for the ACK)
    pub enhack_request: Option<u32>,
    /// `TxAck` for a version-2 AR frame whose ACK has not started yet: a guest notify in
    /// this window replaces the synthesised `ack_frame`; after the start, or for a
    /// version 0/1 frame, a notify is only round-tripped
    enhack_pending: bool,
    /// `ack_frame` holds the guest's generated frame, not the synthesised ACK
    enhack_guest: bool,
    /// The frame being acknowledged was a secured version-2 frame, so a synthesised
    /// fallback ACK must be secured or not sent at all (see `synth_secured_ack`): an
    /// unsecured fallback would be a frame IDF's generator never builds for such a
    /// request. Set in `finish_rx`, cleared when the ACK starts, is withheld, or the
    /// operation is torn down; a guest frame (`enhack_guest`) ignores it entirely.
    ack_sec_needed: bool,
    /// That frame's auxiliary security header (`parse_header`'s `sec_*` fields): the
    /// level/key-id mode/key id a secured fallback ACK would copy, exactly as
    /// `TxFrame::GenerateEnhAck` copies them from the received frame (OT mac_frame.cpp).
    ack_sec_ok: bool, ack_sec_level: u8, ack_sec_key_id_mode: u8, ack_sec_key_id: u8,
    /// Frame counter of the last secured frame this radio fetches for transmission
    /// (`tx_loaded`/`enhack_loaded`, software-processed or offloaded alike): the only
    /// counter the model can observe, because OT's `s_mac_frame_counter` is guest SRAM
    /// (`esp_openthread_radio.c`: incremented in `otPlatRadioTransmit` and in the enh-ack
    /// generator, set only at OT instance init to 0 and by the guest-side
    /// `otPlatRadioSetMacFrameCounter` setters the model never sees). A secured
    /// synthesised ACK takes `last + 1` (0 before any secured TX is observed, the OT
    /// init value); see `synth_secured_ack` for what an unseen jump does to it.
    sec_counter_last: Option<u32>,
    // ---- the frame-pending (source-match) table, shadowed in the device
    /// short source addresses with data pending. In a real guest this table is driver
    /// memory, not a hardware register (IDF's `esp_ieee802154_ack.c`, sized by
    /// `CONFIG_IEEE802154_PENDING_TABLE_SIZE`, default 20); here the host drives it through
    /// `set_frame_pending` and the enhanced-ACK generation consumes it. Empty at reset, so
    /// the pending bit stays 0 exactly as before this table existed.
    pending_short: HashSet<u16>,
    /// extended source addresses (on-air order) with data pending; see `pending_short`
    pending_ext: HashSet<[u8; 8]>,
    // ---- RX
    rx_in_flight: Option<RxFrame>,
    rx_sfd: Countdown, rx_done: Countdown,
    /// the completed frame's buffer, for the bus to store at `.0`
    pub rx_write: Option<(u32, Vec<u8>)>,
    pub rx_count: u64,
    /// frames the medium offered while the radio was not listening (or mid-frame)
    pub rx_dropped: u64,
    /// frames the address filter rejected
    pub rx_filtered: u64,
    timer: [RadioTimer; 2],
    // ---- energy detect (the synthetic scene)
    pub ed_rss: i8, pub ed_left: Option<u64>, pub scans: u64,
    /// dBm per 802.15.4 channel 11..26, before noise
    pub level_dbm: [i8; 16],
    /// where each channel is drifting to, 1 dB per 100 ms
    pub target_dbm: [i8; 16],
    noise: u32, scene_acc: u64, scene_ticks: u64,
    /// Something besides the scene may be due: an energy scan, a countdown or a radio timer.
    /// Every entry that can arm one (a register write, `receive`, `tx_loaded`) sets it; the tick
    /// clears it once nothing is armed, so an idle radio's tick is the scene alone.
    live: bool,
    // ---- diagnostics
    /// `--debug ieee802154`: narrate commands, events and DMA
    pub dbg: bool,
    /// `--log-periph`: report the first touch of an offset the model does not interpret
    pub log_unknown: bool,
    seen: HashSet<(u32, bool)>,
}
impl Default for Ieee802154 { fn default() -> Self { Self::new() } }

impl Ieee802154 {
    pub fn new() -> Self {
        // WiFi channels 1, 6 and 11 overlap 802.15.4 channels 11-14, 16-19 and 21-24.
        // The default scene is a quiet room: the three WiFi humps sit at -86..-78 dBm
        // (peaks on channels 12, 17 and 22) over the -93 floor, so every level stays
        // at or below -76 dBm and energy-detect CCA at IDF's default -75 dBm threshold
        // (`CONFIG_IEEE802154_CCA_THRESHOLD`, the chip-independent ieee802154 Kconfig
        // default) clears on all sixteen channels. Before this, peaks at -45..-68 dBm
        // made ED CCA permanently busy on most channels (on the C6 this repeated
        // OpenThread ChannelAccessFailure while forming); a host that wants a loud
        // channel sets it with `set_channel_dbm`.
        let mut level_dbm = [-93i8; 16];
        for (i, l) in [(0, -86), (1, -80), (2, -82), (3, -89), (5, -85), (6, -79), (7, -81), (8, -88), (10, -88), (11, -82), (12, -84), (13, -91), (15, -90)] { level_dbm[i] = l; }
        let mut r = Ieee802154 {
            ram: RegRam::new(), state: RadioState::Idle, events: 0, event_en: 0, freq: 3, txpower: 0, duration: 0,
            dma_tx_addr: 0, dma_rx_addr: 0, rx_length: 0, rx_abort_reason: 0, tx_abort_reason: 0,
            tx_request: None, tx_frame: Vec::new(), tx_sfd: Countdown::default(), tx_done: Countdown::default(), tx_started: false, tx_count: 0, tx_sec_error: 0, tx_sec_error_count: 0,
            ack_wait_seq: 0, ack_timeout: Countdown::default(), ack_rx_count: 0,
            ack_turnaround: Countdown::default(), ack_done: Countdown::default(), ack_frame: Vec::new(), ack_tx_count: 0,
            enhack_request: None, enhack_pending: false, enhack_guest: false,
            ack_sec_needed: false, ack_sec_ok: false, ack_sec_level: 0, ack_sec_key_id_mode: 0, ack_sec_key_id: 0,
            sec_counter_last: None,
            pending_short: HashSet::new(), pending_ext: HashSet::new(),
            rx_in_flight: None, rx_sfd: Countdown::default(), rx_done: Countdown::default(), rx_write: None, rx_count: 0, rx_dropped: 0, rx_filtered: 0,
            timer: [RadioTimer::default(); 2],
            ed_rss: -92, ed_left: None, scans: 0, level_dbm, target_dbm: level_dbm, noise: 0x9e37_79b9, scene_acc: 0, scene_ticks: 0, live: false,
            dbg: false, log_unknown: false, seen: HashSet::new(),
        };
        r.ram.write(0x5c, ACK_TIMEOUT_IDF_DEFAULT);
        r
    }

    /// the channel the frequency register selects: freq = 3 + 5 * (channel - 11)
    pub fn channel(&self) -> u8 { (11 + ((self.freq.saturating_sub(3)) / 5) as u8).clamp(11, 26) }
    fn conf(&self, bit: u32) -> bool { self.ram.read(0x04) & bit != 0 }
    /// `CONF.promiscuous`
    pub fn promiscuous(&self) -> bool { self.conf(CONF_PROMISCUOUS) }
    /// Listening (for anything, or for an ACK), or receiving a frame.
    pub fn listening(&self) -> bool { matches!(self.state, RadioState::Rx | RadioState::RxFrame | RadioState::RxAck) }
    /// Waste no host time ticking an idle radio (the S31 bus gates its tick
    /// on this, as the C6's device set gates it by clock domain): the scene
    /// alone ticks while nothing is armed, and every arming entry reopens
    /// the full tick (see `tick`).
    pub fn is_live(&self) -> bool { self.live || self.ed_left.is_some() }
    pub fn transmitting(&self) -> bool { matches!(self.state, RadioState::Tx | RadioState::TxAck) }

    /// The multipan entries `CONF.multipan_mask` enables: (PAN id, short address, extended
    /// address in on-air order — least significant byte first, which is how the driver's
    /// `set_extended_address` takes it and how Contiki's port writes it).
    fn addresses(&self) -> Vec<(u16, u16, [u8; 8])> {
        let mask = (self.ram.read(0x04) >> 28) & 0xf;
        (0..4).filter(|i| mask & (1 << i) != 0).map(|i| {
            let base = 0x08 + 0x10 * i;
            let (short, pan, e0, e1) = (self.ram.read(base) as u16, self.ram.read(base + 4) as u16, self.ram.read(base + 8), self.ram.read(base + 12));
            let mut ext = [0u8; 8]; ext[..4].copy_from_slice(&e0.to_le_bytes()); ext[4..].copy_from_slice(&e1.to_le_bytes());
            (pan, short, ext)
        }).collect()
    }

    /// Third-level filtering, as the standard has it and as hardware must for the driver's
    /// state machine to hold: a destination PAN of ours or 0xffff, a destination address of
    /// ours or the short broadcast; a frame without a destination only for a coordinator on its
    /// PAN, a beacon on its source PAN. Promiscuous takes everything with a header.
    pub fn accepts(&self, h: &MacHeader) -> bool {
        if self.promiscuous() { return true; }
        if h.frame_type == 2 { return false; }                       // an ACK we are not waiting for
        let mine = self.addresses();
        // The PAN and destination address must match the same enabled multipan entry.
        let pan_ok = |pan: u16, own_pan: u16| pan == 0xffff || own_pan == pan || own_pan == 0xffff;
        match (h.dst_pan, h.dst_short, h.dst_ext) {
            (Some(pan), Some(0xffff), _) => pan == 0xffff || mine.iter().any(|m| pan_ok(pan, m.0)),
            (Some(pan), Some(short), _) => mine.iter().any(|m| pan_ok(pan, m.0) && m.1 == short),
            (Some(pan), _, Some(ext)) => mine.iter().any(|m| pan_ok(pan, m.0) && m.2 == ext),
            _ => match h.src_pan {
                Some(pan) if h.frame_type == 0 => pan == 0xffff || mine.iter().any(|m| pan_ok(pan, m.0)),
                Some(pan) => self.conf(CONF_COORDINATOR) && (pan == 0xffff || mine.iter().any(|m| pan_ok(pan, m.0))),
                None => false,
            },
        }
    }

    // ------------------------------------------------------------------ frame-pending table
    /// Record that a short-addressed source has (or no longer has) data pending for it: the
    /// pending bit of the enhanced ACK answering its frame. This mirrors the driver's own
    /// pending table (`esp_ieee802154_add_pending_addr`/`clear_pending_addr`,
    /// `esp_ieee802154_ack.c`, IDF 5.5) and OpenThread's source-match entries
    /// (`otPlatRadioAddSrcMatchShortEntry`); here it is host-side, consulted by the
    /// synthesised fallback ACK (a guest-generated ACK carries the bit the guest set).
    /// Default: no pending anywhere.
    pub fn set_frame_pending(&mut self, short_addr: u16, pending: bool) {
        if pending { self.pending_short.insert(short_addr); } else { self.pending_short.remove(&short_addr); }
    }
    /// Extended-address form of `set_frame_pending` (on-air byte order).
    pub fn set_frame_pending_ext(&mut self, ext_addr: [u8; 8], pending: bool) {
        if pending { self.pending_ext.insert(ext_addr); } else { self.pending_ext.remove(&ext_addr); }
    }
    /// Remove a short address from the pending table.
    pub fn clear_frame_pending(&mut self, short_addr: u16) { self.pending_short.remove(&short_addr); }
    /// Remove an extended address from the pending table.
    pub fn clear_frame_pending_ext(&mut self, ext_addr: [u8; 8]) { self.pending_ext.remove(&ext_addr); }
    /// Empty both pending tables (`esp_ieee802154_reset_pending_table` in the driver).
    pub fn reset_frame_pending(&mut self) { self.pending_short.clear(); self.pending_ext.clear(); }
    /// Whether a short address currently has data pending.
    pub fn has_frame_pending(&self, short_addr: u16) -> bool { self.pending_short.contains(&short_addr) }
    /// Whether an extended address (on-air order) currently has data pending.
    pub fn has_frame_pending_ext(&self, ext_addr: [u8; 8]) -> bool { self.pending_ext.contains(&ext_addr) }
    /// The pending bit for an acknowledgement of `h`: its *source* address is in the table.
    /// This is the `IEEE802154_AUTO_PENDING_ENHANCED` behaviour (pending bit in all ACKs when
    /// the source matches, `esp_ieee802154_types.h`, IDF 5.5), which is what OpenThread
    /// selects with `otPlatRadioEnableSrcMatch` on Thread 1.2+; the `CONF.pending_enhance`
    /// bit the driver programs for that mode is round-tripped but the lookup here is
    /// unconditional, matching the model's plain-ACK behaviour of not gating on it either.
    fn pending_for(&self, h: &MacHeader) -> bool {
        if let Some(short) = h.src_short { self.pending_short.contains(&short) }
        else if let Some(ext) = h.src_ext { self.pending_ext.contains(&ext) }
        else { false }
    }

    /// The acknowledgement frame for a received AR frame `h` (no FCS, hardware appends it).
    /// Version 0/1: the plain ACK this model has always sent, pending bit 0. Version 2: an
    /// enhanced ACK — FCF type ACK with the pending bit (bit 4) from the pending table and
    /// version 2 (bits 12-13), the IE-present bit (bit 9) mirroring the received frame, the
    /// received sequence number, and a header-termination IE when that bit is set so the
    /// frame parses. Received header IEs are not echoed: IDF's generator callback builds
    /// fresh IEs (OpenThread's CSL and link-metric probing IEs) rather than copying the
    /// request's, timestamp IE included, so there is no content to echo here. This is the
    /// fallback ACK: a guest frame fetched on `ENHACK_GENERATE_DONE_NOTIFY` before the
    /// turnaround expires replaces it wholesale (`enhack_loaded`); for a secured version-2
    /// request this plain form is only the placeholder the turnaround transforms or
    /// withholds (`synth_secured_ack`), because the guest's security programming happens
    /// in its RX_DONE ISR, after this is built.
    fn ack_for(&self, h: &MacHeader) -> Vec<u8> {
        if h.version == 2 {
            let mut ack = vec![0x02 | ((self.pending_for(h) as u8) << 4), 0x20 | ((h.ie_present as u8) << 1), h.seq];
            if h.ie_present { ack.extend_from_slice(&HEADER_TERMINATION_2); }
            ack
        } else {
            vec![0x02, (h.version << 4), h.seq]
        }
    }

    /// Whether `CCA_TX_START` must refuse: the `ED_CFG` (0x54) mode selects carrier sense
    /// (a frame is being received), energy detect (the synthetic level on the current
    /// channel exceeds the int8 `cca_threshold`), either, or both; see the module docs.
    /// At the reset value (carrier mode) this is exactly the original carrier-only check.
    pub fn cca_busy(&self) -> bool {
        let cfg = self.ram.read(0x54);
        let carrier = self.state == RadioState::RxFrame;
        let ed = self.level_dbm[(self.channel() - 11) as usize] > (cfg as u8 as i8);
        match (cfg >> 14) & 3 {
            CCA_MODE_ED => ed,
            CCA_MODE_CARRIER_OR_ED => carrier || ed,
            CCA_MODE_CARRIER_AND_ED => carrier && ed,
            _ => carrier,
        }
    }

    // ------------------------------------------------------------------ energy scan scene
    pub fn set_channel_dbm(&mut self, channel: u8, dbm: i8) { if (11..=26).contains(&channel) { let i = (channel - 11) as usize; self.level_dbm[i] = dbm; self.target_dbm[i] = dbm; } }
    fn rand(&mut self) -> u32 { self.noise ^= self.noise << 13; self.noise ^= self.noise >> 17; self.noise ^= self.noise << 5; self.noise }
    /// One 100 ms step of the scene: levels drift toward their targets; every 2.5 s something
    /// happens — a WiFi network moves (channel 1, 6 or 11: 802.15.4 channels 11-14, 16-19, 21-24)
    /// or a burst lands on one channel and is left to fade back to the floor.
    fn scene_step(&mut self) {
        self.scene_ticks += 1;
        if self.scene_ticks.is_multiple_of(25) {
            let r = self.rand();
            if r.is_multiple_of(4) {
                let ch = (self.rand() % 16) as usize; self.target_dbm[ch] = self.target_dbm[ch].max(-76 - (self.rand() % 12) as i8); self.level_dbm[ch] = self.target_dbm[ch];
            } else {
                let base = [0usize, 5, 10][(r / 4 % 3) as usize];
                let peak = -76 - (self.rand() % 14) as i8;
                for (k, drop) in [(0, 6), (1, 0), (2, 2), (3, 9)] { self.target_dbm[base + k] = (peak - drop).max(-93); }
            }
        }
        for i in 0..16 {
            let wifi = matches!(i, 0..=3 | 5..=8 | 10..=13);
            if !wifi && self.target_dbm[i] > -93 && self.scene_ticks.is_multiple_of(5) { self.target_dbm[i] -= 1; }   // a burst fades
            let (l, t) = (self.level_dbm[i], self.target_dbm[i]);
            self.level_dbm[i] = if l < t { l + 1 } else if l > t { l - 1 } else { l };
        }
    }
    fn sample(&mut self) -> i8 {
        let jitter = (self.rand() % 7) as i8 - 3;
        (self.level_dbm[(self.channel() - 11) as usize] as i16 + jitter as i16).clamp(-127, 0) as i8
    }

    // ------------------------------------------------------------------ the medium's side
    /// A frame (MAC header + payload, no FCS) from the medium. `started_ago` = `Some(cycles)`:
    /// the frame started on the air that many cycles ago (0: now), first preamble byte first —
    /// `RX_SFD_DONE` follows `SFD_BYTES` into it and `RX_DONE` when the whole PPDU is up, either
    /// at once if it already is; `None`: the frame is complete now, SFD and `RX_DONE` together.
    /// Listening: the address filter decides. Waiting
    /// for an ACK: only the ACK with our sequence number counts. Anything else is dropped, and
    /// counted. Returns whether the frame was taken.
    pub fn receive(&mut self, frame: &[u8], rssi: i8, lqi: u8, started_ago: Option<u64>) -> bool {
        self.live = true;
        let header = parse_header(frame);
        let taken = match (self.state, header) {
            (RadioState::Rx, Some(h)) if frame.len() <= 125 => {
                if self.accepts(&h) { true } else {
                    self.rx_filtered += 1;
                    self.rx_abort(RX_ABORT_BY_FILTER_FAIL);
                    if self.dbg { eprintln!("[802.15.4] rx of {} bytes filtered: type {} dst {:?}/{:?}", frame.len(), h.frame_type, h.dst_pan, h.dst_short); }
                    return false;
                }
            }
            // a plain ACK is 3 bytes; an enhanced ACK (version 2) carries addressing and
            // possibly header IEs after the sequence number, so length alone must not refuse it
            (RadioState::RxAck, Some(h)) => h.frame_type == 2 && h.seq == self.ack_wait_seq && (frame.len() == 3 || h.version == 2),
            _ => false,
        };
        if !taken {
            self.rx_dropped += 1;
            if self.dbg { eprintln!("[802.15.4] rx of {} bytes dropped: state {:?}", frame.len(), self.state); }
            return false;
        }
        if self.state == RadioState::Rx { self.state = RadioState::RxFrame; }
        self.rx_in_flight = Some(RxFrame { frame: frame.to_vec(), rssi, lqi });
        // `started_ago` is measured from the frame's FIRST PREAMBLE BYTE, not from the SFD:
        // that is what the host's `rx.t` names, and the frame handed over has both the 6-byte
        // PHY header and the 2-byte FCS stripped.  So what is left is the whole thing on the
        // air -- preamble + SFD + length + PSDU + FCS -- minus what has already gone by.
        // Counting from the SFD instead lands RX_DONE five byte times (160 us) early, and with
        // it every acknowledgement timed off RX_DONE.
        //
        // The SFD itself lands `SFD_BYTES` into the frame, exactly as the transmitter raises
        // `TX_SFD_DONE`: the preamble is on the air first. IDF timestamps a frame by reading
        // esp_timer in the `RX_SFD_DONE` handler, so this cycle is the received timestamp.
        let sfd_in = started_ago.map_or(0, |ago| air_cycles(SFD_BYTES).saturating_sub(ago));
        if sfd_in > 0 {
            self.rx_sfd.arm(sfd_in, false);
        } else {
            self.events |= EVENT_RX_SFD_DONE;
        }
        let left = started_ago.map(|ago| air_cycles(PHY_OVERHEAD_BYTES + frame.len() as u64 + 2).saturating_sub(ago));
        if let Some(left) = left.filter(|&l| l > 0) {
            self.rx_done.arm(left, false);
            if self.dbg { eprintln!("[802.15.4] rx {} bytes rssi {} lqi {}: SFD in {} cycles, RX_DONE in {} cycles", frame.len(), rssi, lqi, sfd_in, left); }
        } else {
            if self.dbg { eprintln!("[802.15.4] rx {} bytes rssi {} lqi {}: complete now", frame.len(), rssi, lqi); }
            self.finish_rx(None);
        }
        true
    }

    /// The frame in flight is complete: lay it out as the driver reads it and raise `RX_DONE`
    /// — or `ACK_RX_DONE` for the acknowledgement we were waiting for. A frame with the AR bit
    /// (frame version 0 or 1, `CONF.auto_ack_tx`) is acknowledged from here: the turnaround
    /// starts now — `overshoot` is how far the tick that completed the frame ran past its end.
    fn finish_rx(&mut self, overshoot: Option<u64>) {
        let Some(rx) = self.rx_in_flight.take() else { if self.state == RadioState::RxFrame { self.state = RadioState::Idle; } return };
        let mut buf = Vec::with_capacity(rx.frame.len() + 3);
        buf.push((rx.frame.len() + 2) as u8);
        buf.extend_from_slice(&rx.frame);
        buf.push(rx.rssi as u8);
        buf.push(rx.lqi);
        self.rx_length = (rx.frame.len() + 2) as u32;
        self.rx_write = Some((self.dma_rx_addr, buf));
        if self.state == RadioState::RxAck {
            self.ack_timeout.clear();
            self.enhack_pending = false; self.enhack_guest = false; self.enhack_request = None;
            self.ack_sec_needed = false;
            self.ack_rx_count += 1;
            self.events |= EVENT_ACK_RX_DONE;
            self.state = RadioState::Idle;
            if self.dbg { eprintln!("[802.15.4] ACK_RX_DONE: seq {} to {:#010x}", rx.frame[2], self.dma_rx_addr); }
            return;
        }
        self.rx_count += 1;
        self.events |= EVENT_RX_DONE;
        if self.dbg { eprintln!("[802.15.4] RX_DONE: {} bytes to {:#010x}", rx.frame.len(), self.dma_rx_addr); }
        let h = parse_header(&rx.frame).unwrap_or_default();
        // version 0/1: the hardware plain ACK, gated on `CONF.auto_ack_tx` as always.
        // version 2: the enhanced ACK. In the driver that path needs `CONF.auto_enhack`
        // (and not `auto_ack_tx`), but the PIB defaults turn both on together and a guest
        // that never programs either gets no ACK either way, so either bit enables it here.
        let want_ack = h.ack_request && match h.version {
            0 | 1 => self.conf(CONF_AUTO_ACK_TX),
            2 => self.conf(CONF_AUTO_ACK_TX) || self.conf(CONF_AUTO_ENHACK),
            _ => false,
        };
        if want_ack {
            self.state = RadioState::TxAck;
            self.ack_frame = self.ack_for(&h);
            // a version-2 frame may still be replaced by the guest's own generated ACK,
            // fetched on ENHACK_GENERATE_DONE_NOTIFY before the turnaround expires
            self.enhack_pending = h.version == 2;
            self.enhack_guest = false;
            self.enhack_request = None;
            // only a version-2 secured request needs a secured ACK (the version 0/1
            // hardware ACK is plain whatever the request's security, as on silicon)
            self.ack_sec_needed = h.version == 2 && h.security_enabled;
            self.ack_sec_ok = h.sec_ok; self.ack_sec_level = h.sec_level;
            self.ack_sec_key_id_mode = h.sec_key_id_mode; self.ack_sec_key_id = h.sec_key_id;
            match overshoot { Some(o) => self.ack_turnaround.chain(ns_cycles(ACK_TURNAROUND_NS), o), None => self.ack_turnaround.arm(ns_cycles(ACK_TURNAROUND_NS), false) }
            if self.dbg { eprintln!("[802.15.4] acknowledging seq {} in {} cycles", h.seq, self.ack_turnaround.remaining()); }
        } else {
            self.enhack_pending = false; self.enhack_guest = false; self.enhack_request = None;
            self.ack_sec_needed = false;
            self.state = RadioState::Idle;
        }
    }

    // ------------------------------------------------------------------ TX security offload
    /// `ieee802154_sec_clear` (`esp_ieee802154_sec.c`, IDF 5.5.4): clear only the
    /// `tx_security_en` bit of `SECURITY_CTRL`; address, key and offset stay programmed.
    fn sec_clear(&mut self) {
        let c = self.ram.read(SECURITY_CTRL);
        if c & 1 != 0 { self.ram.write(SECURITY_CTRL, c & !1); }
    }
    fn tx_security_en(&self) -> bool { self.ram.read(SECURITY_CTRL) & 1 != 0 }

    /// Observe a fetched TX frame's frame counter (see `sec_counter_last`): a secured
    /// frame the engine can parse pins the counter, whether the guest offloaded it
    /// here or processed it in software (the fetched bytes carry it either way).
    fn note_sec_counter(&mut self, frame: &[u8]) {
        if let Ok(info) = parse_tx_security(frame) { self.sec_counter_last = Some(info.counter); }
    }

    /// The secured form of the synthesised fallback enhanced ACK, decided at the
    /// turnaround (not at `finish_rx`: a guest generator programs TX security in its
    /// RX_DONE ISR, inside that window, exactly as OpenThread's does). Returns `None`
    /// — withhold the ACK, send nothing — unless every parameter a real generator
    /// needs is observable here:
    ///
    /// - the received frame was version 2 and security-enabled (the caller gates on
    ///   `ack_sec_needed`), and its auxiliary header parsed to level 5 (ENC-MIC-32),
    ///   key-id mode 1 and a nonzero key id — the three checks
    ///   `TxFrame::GenerateEnhAck` (level/key-id mode copied from the request,
    ///   `mac_frame.cpp`) and `enh_ack_set_security_addr_and_key`
    ///   (`esp_openthread_radio.c`: mode 1 and key id != 0, key selected prev/current/
    ///   next against the guest's `s_key_id`) make before building anything. A
    ///   request failing them gets no ACK from IDF either (the generator returns
    ///   `ESP_FAIL`, `esp_ieee802154_dev.c` stops and hands the frame up);
    /// - `tx_security_en` is set *now*, so the key/nonce address in `SECURITY_*` are
    ///   the ones a guest programmed for an ACK and no TX done/abort/stop has cleared
    ///   them since (`ieee802154_sec_clear`); and the programmed `security_offset`
    ///   agrees with the frame built here — the same check `apply_tx_security` makes
    ///   for a guest frame, where a mismatch is a security refusal, not a silent pass;
    /// - the frame counter: guest SRAM (`s_mac_frame_counter`, `esp_openthread_radio.c`)
    ///   incremented by the generator itself for this ACK. The model cannot read it;
    ///   it uses the last counter it observed on a secured TX/enh-ACK fetch + 1 (0
    ///   before any, OT's init value from `Radio`'s constructor). That is the
    ///   generator's own next value when every secured frame went through this fetch
    ///   — the deviating case is a guest-side counter jump the model never sees
    ///   (`otLinkRawSetMacFrameCounter`, an MLE restore ahead of the last TX): the
    ///   synthesised counter then lags the guest's. OpenThread's sender accepts a
    ///   secured ACK whose counter is >= its stored ack counter
    ///   (`Mac::ProcessEnhAckSecurity`), so a lagging-but-MIC-valid ACK still passes
    ///   where a replayed one would not; a guest that *does* generate (the normal OT
    ///   case) never reaches this fallback at all.
    ///
    /// The frame built is the plain synth ACK (no destination addressing, the
    /// pre-existing fallback deviation) with the security bit set, an auxiliary
    /// header copied from the request (level 5, mode 1, its key id, the counter
    /// above) and the MIC-32 space the engine fills. `apply_tx_security` encrypts
    /// it (empty payload: only the tag appears), so the on-air bytes verify under
    /// the programmed key exactly as a guest ACK's do.
    fn synth_secured_ack(&mut self) -> Option<Vec<u8>> {
        if !self.tx_security_en() || self.enhack_guest { return None; }
        if !self.ack_sec_ok || self.ack_sec_level != 5 || self.ack_sec_key_id_mode != 1 || self.ack_sec_key_id == 0 { return None; }
        let (pending, ie, seq) = (self.ack_frame.first().copied()? >> 4 & 1, self.ack_frame.get(1).copied()? >> 1 & 1, *self.ack_frame.get(2)?);
        let counter = self.sec_counter_last.map_or(0, |c| c.wrapping_add(1));
        let mut frame = vec![0x02 | 0x08 | (pending << 4), 0x20 | (ie << 1), seq, 0x0d];
        frame.extend_from_slice(&counter.to_le_bytes());
        frame.push(self.ack_sec_key_id);
        if ie != 0 { frame.extend_from_slice(&HEADER_TERMINATION_2); }
        frame.resize(frame.len() + 4, 0);   // MIC-32 space for the engine to fill
        let on_air = self.apply_tx_security(&frame).ok()?;
        self.sec_counter_last = Some(counter);
        Some(on_air)
    }

    /// The frame as the hardware's TX security engine sees it: parse the auxiliary
    /// security header the way `esp_ieee802154_frame.c` (IDF 5.5.4) locates it —
    /// `ieee802154_frame_get_security_payload_offset` is the same walk plus the
    /// security field, the version-2 header IEs and the version 0/1 command id — then
    /// run AES-CCM* over `frame[payload_offset..len - mic]` with the header
    /// (`frame[..payload_offset]`, the programmed `security_offset`) as associated
    /// data, the nonce `SECURITY_ADDR1/0` words big-endian (the reverse of the
    /// byte array `ieee802154_ll_set_security_addr` packed LSB-first — see the
    /// reconstruction below) ++ frame counter (big-endian) ++ security level
    /// (802.15.4 §7.6.2), and the key from `SECURITY_KEY0..3`. Levels 5/6/7
    /// encrypt; 1/2/3 authenticate only; the MIC is written over the reserved footer
    /// bytes. The guest's own buffer is untouched (the DMA source on silicon stays
    /// plaintext; only the air sees ciphertext), which is why this transforms the
    /// fetched copy in the bus/radio fetch path, not SRAM.
    ///
    /// Returns the frame to put on the air, or the `TX_SEC_ERR_*` sub-reason the
    /// hardware would abort with (`hal/ieee802154_common_ll.h`, IDF 5.5.4) — checked
    /// in header-then-tail order: security bit clear, header unparseable (bad address
    /// mode, auxiliary header or IEs running off the frame, or the programmed
    /// `security_offset` disagreeing with the frame the driver computed it from),
    /// reserved level (0 or 4), no room for the MIC, frame counter suppressed (the
    /// nonce cannot be built). With `tx_security_en` clear the frame passes through
    /// unchanged, as does an empty fetch (the bus already reports that driver bug).
    fn apply_tx_security(&self, frame: &[u8]) -> Result<Vec<u8>, u32> {
        if !self.tx_security_en() || frame.is_empty() { return Ok(frame.to_vec()); }
        let info = parse_tx_security(frame)?;
        let ctrl = self.ram.read(SECURITY_CTRL);
        if (ctrl >> 8) & 0x7f != info.payload_offset as u32 { return Err(TX_SEC_ERR_HEADER_PARSE); }
        // The nonce address is the two security-address words big-endian, ADDR1
        // first — the full reverse of the byte array the LL setters packed
        // LSB-first (`ieee802154_ll_set_security_addr` puts `addr[0]` in
        // SECURITY_ADDR0's LSB). That is the order OpenThread's receiver
        // builds its nonce from (its `ExtAddress` for the sender, parsed from
        // the on-air source with `kReverseByteOrder`, `Frame::GetSrcAddr`):
        // the ESP port programs these registers from the multipan extended
        // address, which OT core hands the platform already reversed
        // (`Radio::SetExtendedAddress`, `radio.cpp`), so the byte array the
        // driver packs is the on-air source order and the nonce OT expects
        // is its reverse. Reading the words little-endian in ADDR0,ADDR1
        // order (the mistake this replaced) encrypts modes the hardware
        // frames use (key-id mode 1) under the reversed address and every
        // OT-software receiver drops them at the MIC check — the
        // commissioned Child ID Response in `matter-ot-commission-proof`.
        let mut addr = [0u8; 8];
        addr[..4].copy_from_slice(&self.ram.read(SECURITY_ADDR1).to_be_bytes());
        addr[4..].copy_from_slice(&self.ram.read(SECURITY_ADDR0).to_be_bytes());
        let mut key = [0u8; 16];
        for i in 0..4 { key[4 * i..4 * i + 4].copy_from_slice(&self.ram.read(SECURITY_KEY0 + 4 * i as u32).to_le_bytes()); }
        let mut nonce = [0u8; 13];
        nonce[..8].copy_from_slice(&addr);
        nonce[8..12].copy_from_slice(&info.counter.to_be_bytes());
        nonce[12] = info.level;
        let (aad, rest) = frame.split_at(info.payload_offset);
        let payload = &rest[..rest.len() - info.mic_len];
        let (ct, tag) = esp_periph::crypto::aes_ccm_encrypt(&key, &nonce, aad, payload, info.mic_len);
        let mut out = Vec::with_capacity(frame.len());
        out.extend_from_slice(aad);
        if info.encrypt { out.extend_from_slice(&ct); } else { out.extend_from_slice(payload); }
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Refuse a frame the TX security engine rejects: record the sub-reason, count it,
    /// clear the enable (`ieee802154_sec_clear` runs on every abort path in
    /// `esp_ieee802154_dev.c`) and raise the abort the driver enabled for it.
    fn tx_security_refuse(&mut self, reason: u32) {
        self.tx_sec_error = reason;
        self.tx_sec_error_count = self.tx_sec_error_count.wrapping_add(1);
        self.sec_clear();
        self.tx_sfd.clear(); self.tx_done.clear();
        self.tx_frame.clear();
        self.state = RadioState::Idle;
        self.tx_abort(TX_ABORT_BY_TX_SECURITY_ERROR);
        if self.dbg { eprintln!("[802.15.4] TX security error {}: TX_ABORT TX_SECURITY_ERROR", reason); }
    }

    /// The bus fetched the frame `TX_START` pointed at: `psdu` is the MAC frame without its
    /// length byte and without the FCS (the hardware appends the CRC). With
    /// `tx_security_en` programmed the frame is AES-CCM*-processed first (see
    /// `apply_tx_security`); a refusal raises `TX_SECURITY_ERROR` and starts nothing.
    /// Otherwise starts the air-time clock and flags the start for the host; `tx_frame`
    /// then holds the frame on the air, which is what the bus queues for the host.
    pub fn tx_loaded(&mut self, psdu: Vec<u8>) {
        self.live = true;
        self.note_sec_counter(&psdu);
        let on_air = match self.apply_tx_security(&psdu) {
            Ok(f) => f,
            Err(reason) => { self.tx_security_refuse(reason); return; }
        };
        self.tx_sfd.arm(air_cycles(SFD_BYTES), true);
        self.tx_done.arm(air_cycles(PHY_OVERHEAD_BYTES + on_air.len() as u64 + 2), true);
        if self.dbg { eprintln!("[802.15.4] tx {} bytes on channel {}: TX_DONE in {} cycles", on_air.len(), self.channel(), self.tx_done.remaining()); }
        self.tx_frame = on_air;
        self.tx_started = true;
        self.tx_count += 1;
    }

    /// The bus fetched the frame the guest's generator pointed `DMA_TX_ADDR` at when it
    /// wrote `ENHACK_GENERATE_DONE_NOTIFY`: it replaces the synthesised ACK, to go out
    /// when the turnaround expires. Unlike `tx_loaded` this arms nothing and flags no
    /// start — an enhanced ACK is not a `TX_START` (IDF raises `ACK_TX_DONE` for it,
    /// never `TX_DONE`) — and its air start is still the turnaround's, through the same
    /// `tx_started`/`ack_tx_count` path as the synthesised ACK, so exactly one ACK starts
    /// per AR frame. Outside that window, or empty (an unmapped buffer), it changes
    /// nothing and the synthesised ACK stands.
    pub fn enhack_loaded(&mut self, psdu: Vec<u8>) {
        self.live = true;
        if self.state != RadioState::TxAck || !self.enhack_pending || psdu.is_empty() { return; }
        // A secured guest enhanced ACK (OpenThread's generator programs TX security
        // for it exactly as for a data frame, `enh_ack_set_security_addr_and_key` in
        // IDF 5.5.4's `esp_openthread_radio.c`) is encrypted by the same engine on
        // its way out in `TX_ENH_ACK`. A refusal is `RX_ABORT` reason
        // `ENHACK_SECURITY_ERROR`: the driver clears security, hands the received
        // frame up (already in the RX buffer here) and sends no ACK — notably it
        // does not fall back to a synthesised ACK, so neither does this.
        self.note_sec_counter(&psdu);
        let on_air = match self.apply_tx_security(&psdu) {
            Ok(f) => f,
            Err(reason) => {
                self.tx_sec_error = reason;
                self.tx_sec_error_count = self.tx_sec_error_count.wrapping_add(1);
                self.sec_clear();
                self.rx_abort(RX_ABORT_BY_ENHACK_SECURITY_ERROR);
                self.ack_turnaround.clear(); self.ack_done.clear();
                self.enhack_pending = false; self.enhack_guest = false; self.enhack_request = None;
                self.ack_sec_needed = false;
                self.ack_frame.clear();
                self.state = RadioState::Idle;
                if self.dbg { eprintln!("[802.15.4] enhanced ACK security error {}: no ACK sent", reason); }
                return;
            }
        };
        if self.dbg { eprintln!("[802.15.4] guest enhanced ACK of {} bytes replaces the synthesised one", on_air.len()); }
        self.ack_frame = on_air;
        self.enhack_guest = true;
    }

    /// `ENHACK_GENERATE_DONE_NOTIFY` in `TxAck` for a version-2 AR frame, before the ACK
    /// started: owe the bus a fetch of the frame at `DMA_TX_ADDR` (the guest filled the
    /// buffer and pointed the register at it first, as IDF's RX_DONE ISR does). Anywhere
    /// else — version 0/1, outside `TxAck`, after the ACK started — the write is only
    /// round-tripped, as it always was, and fetches nothing.
    fn enhack_notify(&mut self) {
        if self.state == RadioState::TxAck && self.enhack_pending {
            self.enhack_request = Some(self.dma_tx_addr);
            if self.dbg { eprintln!("[802.15.4] ENHACK_GENERATE_DONE_NOTIFY: guest frame at {:#010x} to fetch", self.dma_tx_addr); }
        }
    }

    /// The host's yield flag: a transmission began at the instruction (or the device tick)
    /// that just ran.
    pub fn take_tx_started(&mut self) -> bool { std::mem::take(&mut self.tx_started) }

    // ------------------------------------------------------------------ commands
    fn command(&mut self, cmd: u32) {
        if self.dbg { eprintln!("[802.15.4] cmd {:#04x} in state {:?}", cmd, self.state); }
        match cmd {
            CMD_CCA_TX_START if self.cca_busy() => {
                // busy under the ED_CFG mode (a frame coming in, synthetic energy over the
                // threshold, or both): refuse, and whatever was going on goes on
                self.tx_abort(TX_ABORT_BY_CCA_BUSY);
                if self.dbg { eprintln!("[802.15.4] CCA busy: carrier {} energy {} dBm (threshold {})",
                    self.state == RadioState::RxFrame, self.level_dbm[(self.channel() - 11) as usize], self.ram.read(0x54) as u8 as i8); }
            }
            CMD_TX_START | CMD_CCA_TX_START => {
                // `stop_current_operation` in `tx_init` clears security when it tears
                // down a TxAck/TX_ENH_ACK; the other states' stop paths do not.
                if self.state == RadioState::TxAck { self.sec_clear(); }
                self.tx_sec_error = 0;
                self.abort_rx_silently();
                self.state = RadioState::Tx;
                self.tx_request = Some(self.dma_tx_addr);
            }
            CMD_RX_START => {
                if self.state == RadioState::TxAck { self.sec_clear(); }
                self.abort_rx_silently(); self.state = RadioState::Rx;
            }
            CMD_ED_START => {
                self.state = RadioState::Ed;
                self.ed_left = Some((self.duration.max(1) as u64) * 16 * (CPU_HZ / 1_000_000));   // symbols of 16 µs
            }
            CMD_STOP => {
                if self.state == RadioState::RxFrame { self.rx_abort(RX_ABORT_BY_RX_STOP); }
                if self.state == RadioState::Tx && self.tx_done.armed() { self.tx_abort(TX_ABORT_BY_TX_STOP); }
                // `stop_tx` / `stop_tx_ack` in the driver clear security with the STOP
                if matches!(self.state, RadioState::Tx | RadioState::TxAck) { self.sec_clear(); }
                self.abort_rx_silently();
                self.tx_sfd.clear(); self.tx_done.clear();
                self.ed_left = None;
                self.state = RadioState::Idle;
            }
            CMD_TIMER0_START => { self.timer[0].start(); }
            CMD_TIMER0_STOP => { self.timer[0].stop(); }
            CMD_TIMER1_START => { self.timer[1].start(); }
            CMD_TIMER1_STOP => { self.timer[1].stop(); }
            _ => { if self.dbg || self.log_unknown { eprintln!("[802.15.4] unsupported command {:#04x}", cmd); } }
        }
    }
    /// Leave `Rx`/`RxFrame`/`RxAck`/`TxAck` for another operation: whatever was in flight is lost.
    fn abort_rx_silently(&mut self) {
        if self.rx_in_flight.take().is_some() { self.rx_dropped += 1; }
        self.rx_sfd.clear(); self.rx_done.clear(); self.ack_timeout.clear(); self.ack_turnaround.clear(); self.ack_done.clear();
        // a pending guest enhack dies with the operation (STOP, a new TX/RX): no ACK after it
        self.enhack_pending = false; self.enhack_guest = false; self.enhack_request = None;
        self.ack_sec_needed = false;
    }
    /// `RX_ABORT` with a reason, if the driver enabled that reason (`RX_ABORT_EVENT_EN`, bit reason-1).
    fn rx_abort(&mut self, reason: u32) {
        self.rx_abort_reason = reason;
        if self.ram.read(0x68) & (1 << (reason - 1)) != 0 { self.events |= EVENT_RX_ABORT; }
    }
    /// `TX_ABORT` with a reason, if the driver enabled that reason (`TX_ABORT_EVENT_EN`, bit reason-1).
    /// `isr_handle_tx_abort` clears TX security first, whatever the reason.
    fn tx_abort(&mut self, reason: u32) {
        self.sec_clear();
        self.tx_abort_reason = reason;
        if self.ram.read(0x78) & (1 << (reason - 1)) != 0 { self.events |= EVENT_TX_ABORT; }
    }

    fn note_unknown(&mut self, off: u32, write: bool, v: u32) {
        if !(self.dbg || self.log_unknown) { return; }
        if self.seen.insert((off, write)) {
            eprintln!("[802.15.4] {} unmodelled register +0x{:03x}{}", if write { "W" } else { "R" }, off, if write { format!(" = {:#x}", v) } else { String::new() });
        }
    }

    fn rx_status(&self) -> u32 {
        let rx_state = match self.state { RadioState::Rx | RadioState::RxAck => 1, RadioState::RxFrame => 2, _ => 0 };
        let sync = if self.state == RadioState::RxFrame { (1 << 20) | (1 << 21) } else { 0 };
        (self.rx_abort_reason & 0x1f) << 4 | rx_state << 16 | sync
    }
    fn tx_status(&self) -> u32 {
        let tx_state = if self.transmitting() { 1 } else { 0 };
        // `tx_security_error` (bits 16-19): the last refusal's sub-reason, 0 until one happens
        tx_state | (self.tx_abort_reason & 0x1f) << 4 | (self.tx_sec_error & 0xf) << 16
    }
    fn txrx_status(&self) -> u32 {
        let (tx, rx, ed) = (self.transmitting(), self.listening(), self.state == RadioState::Ed);
        (tx as u32) << 8 | (rx as u32) << 9 | (ed as u32) << 10
    }
}

impl Device for Ieee802154 {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => 0,
            0x48 => self.freq, 0x4c => self.txpower, 0x50 => self.duration,
            0x54 => (self.ram.read(off) & !0x00ff_0000 & !(1 << 24)) | ((self.ed_rss as u8 as u32) << 16) | ((self.cca_busy() as u32) << 24),   // ED_CFG: ED_RSS and CCA_BUSY are read-only
            0x60 => self.event_en, 0x64 => self.events,
            0x80 => self.rx_status(), 0x84 => self.tx_status(), 0x88 => self.txrx_status(),
            0xa4 => self.rx_length,
            0xa8 => self.timer[0].threshold, 0xac => self.timer[0].value(),
            0xb0 => self.timer[1].threshold, 0xb4 => self.timer[1].value(),
            0xd0 => self.dma_tx_addr, 0xe0 => self.dma_rx_addr,
            0x1a0 => MAC_DATE, // S31: i154_version (ieee802154_struct.h //0x1a0)
            // TX security (IDF 5.5.4, `esp_ieee802154_sec.c` + `ieee802154_common_ll.h`):
            // the driver programs hardware TX security — `ieee802154_transmit_security_config`
            // writes the nonce address (0x12c/0x130), the 16-byte key (0x134..0x140), the
            // payload offset and `tx_security_en` (all in `SECURITY_CTRL` 0x128) — and
            // `apply_tx_security` runs AES-CCM* at the TX/enhack fetch, clearing the enable
            // on done/abort/stop (`ieee802154_sec_clear`). There is no matching RX
            // register programming anywhere in the header/driver/port: decryption is
            // software above the MAC (OpenThread core's `ProcessReceiveAesCcm`; its ESP32
            // port advertises `OT_RADIO_CAPS_TRANSMIT_SEC` only, and with that cap its
            // SubMac leaves TX security to this hardware), so received frames are
            // delivered encrypted, untouched. `TX_SEC_SCHEDULE_STATE` (0x8c) reads 0:
            // no IDF 5.5.4 driver or port code reads it. The security block itself
            // round-trips through the register RAM below exactly as written.
            0x8c => 0,                                                                          // TX_SEC_SCHEDULE_STATE
            0x178 => self.tx_sec_error_count,                                                   // DEBUG_TX_SECURITY_ERROR_CNT
            // configuration the driver writes and reads back: CONF, the multipan addresses, IFS,
            // ACK timeout, abort enables, pending (0x6c: `pending` bit 0, written by the driver
            // for plain ACKs via `ieee802154_ll_set_pending_bit`), PTI, DMA config, the delay
            // table, the security block above (0x128..=0x140)
            0x04 | 0x08..=0x44 | 0x58 | 0x5c | 0x68 | 0x6c | 0x70 | 0x78 | 0x7c | 0x90 | 0xb8 | 0xbc | 0xc0..=0xcc | 0xd4 | 0xd8 | 0xe4 | 0xe8 | 0xf0 | 0xf4 | 0x100..=0x120 | 0x128..=0x140 => self.ram.read(off),
            0x144..=0x180 => 0,                                                                  // debug counters
            _ => { self.note_unknown(off, false, 0); self.ram.read(off) }
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        self.live = true;
        match off {
            0x00 => self.command(v & 0xff),
            0x48 => self.freq = v & 0x7f, 0x4c => self.txpower = v & 0x1f, 0x50 => self.duration = v & 0xff_ffff,
            0x54 => self.ram.write(off, v & 0x0000_ffff),                                         // ED_RSS / CCA_BUSY are read-only
            0x60 => self.event_en = v & 0x1fff, 0x64 => self.events &= !v,                          // EVENT_STATUS: write 1 to clear
            0xa8 => self.timer[0].threshold = v, 0xb0 => self.timer[1].threshold = v,
            0xd0 => self.dma_tx_addr = v, 0xe0 => self.dma_rx_addr = v,
            // ENHACK_GENERATE_DONE_NOTIFY: round-tripped, and in TxAck for a version-2 frame
            // it owes the bus the guest's generated ACK at DMA_TX_ADDR (see `enhack_notify`)
            0x7c => { self.ram.write(off, v); self.enhack_notify(); }
            0x04 | 0x08..=0x44 | 0x58 | 0x5c | 0x68 | 0x6c | 0x70 | 0x78 | 0x8c | 0x90 | 0xb8 | 0xbc | 0xc0..=0xcc | 0xd4 | 0xd8 | 0xe4 | 0xe8 | 0xf0 | 0xf4 | 0x100..=0x120 | 0x128..=0x140 | 0x180 => self.ram.write(off, v),
            _ => { self.note_unknown(off, true, v); self.ram.write(off, v) }
        }
        WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { (self.events & self.event_en != 0) as u64 }
    fn clock(&self) -> Option<ClockDomain> { Some(ClockDomain::Cpu) }
    fn tick(&mut self, cycles: u64) {
        self.scene_acc += cycles;
        while self.scene_acc >= CPU_HZ / 10 { self.scene_acc -= CPU_HZ / 10; self.scene_step(); }
        // ed_left is public and may be armed directly without setting live.
        if !self.live && self.ed_left.is_none() { return; }
        if let Some(left) = self.ed_left {
            if cycles >= left { self.ed_left = None; self.ed_rss = self.sample(); self.scans += 1; self.events |= EVENT_ED_DONE; if self.state == RadioState::Ed { self.state = RadioState::Idle; } } else { self.ed_left = Some(left - cycles); }
        }
        if self.tx_sfd.tick(cycles).is_some() { self.events |= EVENT_TX_SFD_DONE; }
        if self.rx_sfd.tick(cycles).is_some() { self.events |= EVENT_RX_SFD_DONE; }
        if let Some(over) = self.tx_done.tick(cycles) {
            self.sec_clear();   // `isr_handle_tx_done`: first thing, even on the way to RxAck
            self.events |= EVENT_TX_DONE;
            if self.state == RadioState::Tx {
                let h = parse_header(&self.tx_frame).unwrap_or_default();
                if h.ack_request && self.conf(CONF_AUTO_ACK_RX) {
                    // wait for the acknowledgement; hardware's own timeout unless ACK_TIMEOUT is zero
                    self.state = RadioState::RxAck;
                    self.ack_wait_seq = h.seq;
                    let timeout = self.ram.read(0x5c) & 0xffff;
                    if timeout != 0 { self.ack_timeout.chain(ns_cycles(timeout as u64 * 16_000), over); }
                    if self.dbg { eprintln!("[802.15.4] TX_DONE: waiting for the ACK of seq {}{}", h.seq, if timeout != 0 { format!(", {} µs", timeout * 16) } else { String::new() }); }
                } else {
                    self.state = RadioState::Idle;
                    if self.dbg { eprintln!("[802.15.4] TX_DONE"); }
                }
            }
        }
        if self.ack_timeout.tick(cycles).is_some() && self.state == RadioState::RxAck {
            // The driver has given up. An acknowledgement still on the air is no longer ours to
            // deliver: leaving it armed would let `finish_rx` run a moment later with the state
            // already back to `Idle`, take the data-frame branch, and report the ACK as a
            // received frame. Since the whole PPDU is charged, `RX_DONE` for an ACK lands
            // 352 µs after its first preamble byte, so this is reachable whenever the medium
            // delivers one more than 512 µs after `TX_DONE`.
            self.abort_rx_silently();
            self.tx_abort(TX_ABORT_BY_RX_ACK_TIMEOUT);
            self.state = RadioState::Idle;
            if self.dbg { eprintln!("[802.15.4] no ACK for seq {}: RX_ACK_TIMEOUT", self.ack_wait_seq); }
        }
        if let Some(over) = self.rx_done.tick(cycles) { self.finish_rx(Some(over)); }
        if let Some(over) = self.ack_turnaround.tick(cycles).filter(|_| self.state == RadioState::TxAck) {
            // the acknowledgement goes on the air now: the host sees it as a transmission.
            // A guest frame fetched on ENHACK_GENERATE_DONE_NOTIFY is in `ack_frame` by
            // now; from here a late notify fetches nothing — exactly one ACK per AR frame.
            self.enhack_pending = false;
            self.enhack_request = None;
            // A synthesised ACK for a secured version-2 request goes out secured or
            // not at all (`synth_secured_ack`): withholding is IDF's generator-failure
            // path (STOP, frame handed up, no ACK_TX_DONE), and the enable clears with
            // the teardown as `stop_tx_ack` clears it. A guest frame is never
            // re-decided here — it already went through the security engine at its fetch.
            if self.ack_sec_needed && !self.enhack_guest {
                self.ack_sec_needed = false;
                match self.synth_secured_ack() {
                    Some(frame) => self.ack_frame = frame,
                    None => {
                        self.sec_clear();
                        self.ack_frame.clear();
                        self.state = RadioState::Idle;
                        if self.dbg { eprintln!("[802.15.4] secured request, no guest enhack and no programmed TX security for a synthesised ACK: no ACK sent"); }
                    }
                }
            }
            if self.state != RadioState::TxAck { /* withheld above */ } else {
            // Version 0/1 plain ACK: the frame-pending bit is the hardware's
            // `PENDING_CFG.pending` (0x6c bit 0), which the driver's RX_DONE ISR
            // programs inside the turnaround via `ieee802154_ack_config_pending_bit`
            // (`esp_ieee802154_ack.c`, IDF 5.5.4). Apply it at ACK start, after the
            // ISR has had its window; version 2's ACK (fallback or guest-generated)
            // carries its own pending bit and never consults this register.
            if !self.enhack_guest && self.ack_frame.len() >= 3
                && self.ack_frame[0] & 0x07 == 0x02 && (self.ack_frame[1] >> 4) & 0x03 <= 1 {
                let pending = (self.ram.read(0x6c) & 1) as u8;
                self.ack_frame[0] = (self.ack_frame[0] & !0x10) | (pending << 4);
            }
            self.tx_frame = self.ack_frame.to_vec();
            self.tx_started = true;
            self.ack_tx_count += 1;
            self.ack_done.chain(air_cycles(PHY_OVERHEAD_BYTES + self.ack_frame.len() as u64 + 2), over);
            if self.dbg { eprintln!("[802.15.4] {} ACK seq {} on the air, ACK_TX_DONE in {} cycles", if self.enhack_guest { "guest enhanced" } else { "synthesised" }, self.ack_frame.get(2).copied().unwrap_or_default(), self.ack_done.remaining()); }
            }
        }
        if self.ack_done.tick(cycles).is_some() && self.state == RadioState::TxAck {
            self.sec_clear();   // `isr_handle_ack_tx_done` (a secured guest enhanced ACK)
            self.events |= EVENT_ACK_TX_DONE;
            self.enhack_guest = false;
            self.ack_sec_needed = false;
            self.state = RadioState::Idle;
            if self.dbg { eprintln!("[802.15.4] ACK_TX_DONE"); }
        }
        if self.timer[0].tick(cycles) { self.events |= EVENT_TIMER0_OVERFLOW; }
        if self.timer[1].tick(cycles) { self.events |= EVENT_TIMER1_OVERFLOW; }
        self.live = self.ed_left.is_some() || self.timer.iter().any(|t| t.running)
            || [&self.tx_sfd, &self.tx_done, &self.rx_sfd, &self.rx_done, &self.ack_timeout, &self.ack_turnaround, &self.ack_done].iter().any(|c| c.armed());
    }
    fn has_deadline(&self) -> bool { true }
    /// The scene only matters to a scan in progress, so it is not a deadline on its own: an idle
    /// radio must not wake the machine every 100 ms.
    fn next_deadline(&self) -> Option<u64> {
        let mut best = u64::MAX;
        if let Some(l) = self.ed_left { best = best.min(l).min(CPU_HZ / 10 - self.scene_acc); }
        for c in [&self.tx_sfd, &self.tx_done, &self.rx_sfd, &self.rx_done, &self.ack_timeout, &self.ack_turnaround, &self.ack_done] { best = best.min(c.remaining()); }
        for t in &self.timer { if let Some(d) = t.deadline() { best = best.min(d); } }
        Some(best)
    }
    fn debug(&mut self, on: bool) { self.dbg = on; }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PAN 0xabcd, short 0x0002, the extended address Contiki's port writes for node 2
    /// (on-air order), auto-ACK both ways, every event and every abort reason enabled.
    fn configured() -> Ieee802154 {
        let mut r = Ieee802154::new();
        r.write(0x04, CONF_AUTO_ACK_TX | CONF_AUTO_ACK_RX | 1 << 28);
        r.write(0x08, 0x0002); r.write(0x0c, 0xabcd);
        r.write(0x10, u32::from_le_bytes([0x02, 0x00, 0x00, 0xfe])); r.write(0x14, u32::from_le_bytes([0xff, 0x00, 0x00, 0x02]));
        r.write(0x60, 0x1fff); r.write(0x68, 0x7fff_ffff); r.write(0x78, 0x7fff_ffff);
        r.write(0xe0, 0x4081_0000);
        r
    }
    fn armed_rx() -> Ieee802154 { let mut r = configured(); r.write(0x00, CMD_RX_START); r }

    /// A data frame, PAN compression, short broadcast destination, extended source.
    const BROADCAST: [u8; 19] = [0x41, 0xd8, 0x01, 0xcd, 0xab, 0xff, 0xff, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0x07, 0, 0, 0];
    /// A data frame with AR, PAN compression, to short 0x0002 on PAN 0xabcd, from an extended address.
    const UNICAST_AR: [u8; 17] = [0x61, 0xd8, 0x2d, 0xcd, 0xab, 0x02, 0x00, 0x01, 0x01, 0x01, 0x00, 0x01, 0x74, 0x12, 0x00, 0xaa, 0xbb];

    #[test]
    fn header_parse_reads_the_addresses() {
        let h = parse_header(&UNICAST_AR).unwrap();
        assert_eq!((h.frame_type, h.ack_request, h.version, h.seq), (1, true, 1, 0x2d));
        assert_eq!((h.dst_pan, h.dst_short, h.dst_ext, h.src_pan), (Some(0xabcd), Some(0x0002), None, Some(0xabcd)));
        let h = parse_header(&BROADCAST).unwrap();
        assert_eq!((h.ack_request, h.dst_short), (false, Some(0xffff)));
        assert!(parse_header(&[0x41, 0xd8, 0x01, 0xcd]).is_none(), "shorter than its header");
    }

    /// The same frame must occupy the air for the same time whether this radio sends it or
    /// receives it, and its SFD must sit at the same offset either way. Charging RX only one
    /// byte of PHY overhead made a receiver's `RX_DONE` beat the sender's `TX_DONE` by the five
    /// preamble-and-SFD bytes, which no medium can deliver.
    #[test]
    fn rx_and_tx_agree_on_the_air_time() {
        let mac = BROADCAST.to_vec();   // a frame the filter admits, so both paths see the same one

        let mut tx = Ieee802154::new();
        tx.write(0x60, 0x1fff); tx.write(0xd0, 0x4081_6150); tx.write(0x00, CMD_TX_START);
        tx.tx_request.take();
        tx.tx_loaded(mac.clone());
        tx.tick(40);
        let (tx_air, tx_sfd) = (tx.tx_done.remaining(), tx.tx_sfd.remaining());

        let mut rx = armed_rx();
        assert!(rx.receive(&mac, -60, 200, Some(0)));
        let (rx_air, rx_sfd) = (rx.rx_done.remaining(), rx.rx_sfd.remaining());

        assert_eq!(rx_air, tx_air, "a received frame is on the air as long as a sent one");
        assert_eq!(rx_sfd, tx_sfd, "the SFD sits at the same offset either way");
        assert_eq!(tx_air, air_cycles(PHY_OVERHEAD_BYTES + BROADCAST.len() as u64 + 2));
        assert_eq!(tx_sfd, air_cycles(SFD_BYTES));
    }

    /// A frame offered while listening: the preamble is on the air first, so `RX_SFD_DONE`
    /// lands `SFD_BYTES` in and `RX_DONE` at the end of the whole PPDU, with the buffer laid
    /// out as the driver reads it (length incl. FCS, frame, RSSI, LQI).
    #[test]
    fn rx_lands_after_its_air_time() {
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -60, 200, Some(0)));
        assert_eq!(r.events & EVENT_RX_SFD_DONE, 0, "the SFD is still behind the preamble");
        assert_eq!(r.read(0x80) >> 16 & 7, 2, "rx_state says a frame is coming in");
        let sfd = air_cycles(SFD_BYTES);
        r.tick(sfd - 1);
        assert_eq!(r.events & EVENT_RX_SFD_DONE, 0);
        r.tick(1);
        assert_eq!(r.events & EVENT_RX_SFD_DONE, EVENT_RX_SFD_DONE, "SFD after the preamble");
        let air = air_cycles(6 + 19 + 2);
        r.tick(air - sfd - 1);
        assert_eq!(r.events & EVENT_RX_DONE, 0);
        r.tick(1);
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        let (addr, buf) = r.rx_write.take().unwrap();
        assert_eq!(addr, 0x4081_0000);
        assert_eq!(buf.len(), 1 + 19 + 2);
        assert_eq!((buf[0], &buf[1..20], buf[20], buf[21]), (21, &BROADCAST[..], (-60i8) as u8, 200));
        assert_eq!(r.read(0xa4), 21);
        assert_eq!(r.state, RadioState::Idle, "no AR: the driver re-arms RX itself");
    }

    /// A frame the medium reports at its end (Cooja-NG's delivery): SFD and RX_DONE together,
    /// the buffer ready at once, nothing left to count down.
    #[test]
    fn rx_reported_at_its_end_completes_at_once() {
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -50, 255, None));
        assert_eq!(r.events & (EVENT_RX_SFD_DONE | EVENT_RX_DONE), EVENT_RX_SFD_DONE | EVENT_RX_DONE);
        assert_eq!(r.rx_write.take().unwrap().1[0], 21);
        assert_eq!(r.state, RadioState::Idle);
        assert_eq!(r.next_deadline(), Some(u64::MAX));
    }

    /// A frame the medium reports late (its start is in the past): RX_DONE lands at the true end
    /// of its air time, or at once if that is past too.
    #[test]
    fn rx_started_in_the_past_completes_at_its_true_end() {
        let air = air_cycles(6 + 19 + 2);
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -60, 200, Some(air - 1000)));
        assert_eq!(r.next_deadline(), Some(1000));
        r.tick(1000);
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -60, 200, Some(air + 5)));
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE, "already over: complete now");
    }

    /// Not listening: the frame is dropped and counted, nothing is raised.
    #[test]
    fn rx_while_idle_is_dropped() {
        let mut r = configured();
        assert!(!r.receive(&BROADCAST, -60, 200, Some(0)));
        assert_eq!((r.rx_dropped, r.events), (1, 0));
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -60, 200, Some(0)));
        assert!(!r.receive(&BROADCAST, -60, 200, Some(0)), "a second frame collides with the one in flight");
        assert_eq!(r.rx_dropped, 1);
    }

    /// The address filter: ours, broadcast and the coordinator's PAN pass; another PAN, another
    /// short address, another extended address and a stray ACK are refused with FILTER_FAIL
    /// (and no RX_DONE); promiscuous takes everything.
    #[test]
    fn filter_admits_only_what_is_addressed_to_us() {
        let ours_ext: [u8; 25] = { let mut f = [0u8; 25]; f[..3].copy_from_slice(&[0x61, 0xdc, 0x10]); f[3..5].copy_from_slice(&[0xcd, 0xab]); f[5..13].copy_from_slice(&[0x02, 0x00, 0x00, 0xfe, 0xff, 0x00, 0x00, 0x02]); f[13..21].copy_from_slice(&[1; 8]); f };
        let other_ext: [u8; 25] = { let mut f = ours_ext; f[5] = 0x03; f };
        let other_pan: [u8; 17] = { let mut f = UNICAST_AR; f[3] = 0x34; f[4] = 0x12; f };
        let other_short: [u8; 17] = { let mut f = UNICAST_AR; f[5] = 0x03; f };
        let bcast_pan: [u8; 17] = { let mut f = UNICAST_AR; f[3] = 0xff; f[4] = 0xff; f };
        let ack = [0x02u8, 0x00, 0x2d];
        for (name, frame, ok) in [("ours short", &UNICAST_AR[..], true), ("broadcast", &BROADCAST[..], true), ("ours ext", &ours_ext[..], true), ("broadcast PAN", &bcast_pan[..], true),
                                  ("other PAN", &other_pan[..], false), ("other short", &other_short[..], false), ("other ext", &other_ext[..], false), ("stray ack", &ack[..], false)] {
            let mut r = armed_rx();
            assert_eq!(r.receive(frame, -60, 200, None), ok, "{}", name);
            assert_eq!(r.events & EVENT_RX_DONE != 0, ok, "{}", name);
            if !ok { assert_eq!((r.rx_filtered, r.events & EVENT_RX_ABORT, r.read(0x80) >> 4 & 0x1f), (1, EVENT_RX_ABORT, RX_ABORT_BY_FILTER_FAIL), "{}", name); }
        }
        // a data frame without a destination: a coordinator on that PAN takes it, nobody else does
        let no_dst = [0x01u8, 0x80, 0x05, 0xcd, 0xab, 0x01, 0x00];
        let mut r = armed_rx();
        assert!(!r.receive(&no_dst, -60, 200, None));
        let mut r = configured(); { let c = r.read(0x04); r.write(0x04, c | CONF_COORDINATOR); } r.write(0x00, CMD_RX_START);
        assert!(r.receive(&no_dst, -60, 200, None));
        // promiscuous: the other PAN, and the filter's abort is not raised
        let mut r = configured(); { let c = r.read(0x04); r.write(0x04, c | CONF_PROMISCUOUS); } r.write(0x00, CMD_RX_START);
        assert!(r.receive(&other_pan, -60, 200, None));
        assert_eq!(r.rx_filtered, 0);
        // an abort reason the driver did not enable raises no event
        let mut r = armed_rx(); r.write(0x68, 0);
        assert!(!r.receive(&other_pan, -60, 200, None));
        assert_eq!(r.events & EVENT_RX_ABORT, 0);
    }

    #[test]
    fn multipan_matches_pan_and_address_in_the_same_entry() {
        let mut r = Ieee802154::new();
        r.write(0x04, 3 << 28);
        let entries = [(0xaaaa, 1, [0x11; 8]), (0xbbbb, 2, [0x22; 8])];
        for (i, &(pan, short, ext)) in entries.iter().enumerate() {
            let base = 0x08 + 0x10 * i as u32;
            r.write(base, short); r.write(base + 4, pan);
            r.write(base + 8, u32::from_le_bytes(ext[..4].try_into().unwrap()));
            r.write(base + 12, u32::from_le_bytes(ext[4..].try_into().unwrap()));
        }
        for &(pan, short, ext) in &entries {
            for dst_pan in [pan as u16, 0xffff] {
                let h = MacHeader { frame_type: 1, dst_pan: Some(dst_pan), dst_short: Some(short as u16), ..Default::default() };
                assert!(r.accepts(&h));
                assert!(r.accepts(&MacHeader { dst_short: None, dst_ext: Some(ext), ..h }));
            }
            let other_pan = if pan == 0xaaaa { 0xbbbb } else { 0xaaaa };
            let h = MacHeader { frame_type: 1, dst_pan: Some(other_pan), dst_short: Some(short as u16), ..Default::default() };
            assert!(!r.accepts(&h), "PAN and short address must match one entry");
            assert!(!r.accepts(&MacHeader { dst_short: None, dst_ext: Some(ext), ..h }), "PAN and extended address must match one entry");
        }
    }

    /// A received AR frame passing the filter is acknowledged by hardware: RX_DONE, then the ACK
    /// on the air 192 µs after the frame's end (the host sees it start, with the frame's
    /// sequence number and version), ACK_TX_DONE 352 µs after that, and the frame's own RX_DONE
    /// buffer untouched throughout.
    #[test]
    fn received_ar_frame_is_acknowledged() {
        let mut r = armed_rx();
        assert!(r.receive(&UNICAST_AR, -60, 200, None));
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        assert_eq!(r.state, RadioState::TxAck);
        assert_eq!(r.rx_write.take().unwrap().1[3], 0x2d);
        assert_eq!(r.next_deadline(), Some(ns_cycles(ACK_TURNAROUND_NS)));
        r.tick(ns_cycles(ACK_TURNAROUND_NS) - 1);
        assert!(!r.take_tx_started());
        r.tick(1);
        assert!(r.take_tx_started(), "the ACK starts exactly 12 symbols after the frame ended");
        assert_eq!(r.tx_frame, vec![0x02, 0x10, 0x2d]);
        assert_eq!(r.read(0x88) >> 8 & 1, 1, "tx_proc while the ACK is out");
        assert!(!r.receive(&BROADCAST, -60, 200, None), "half duplex: nothing is received while the ACK is out");
        r.tick(air_cycles(6 + 3 + 2) - 1);
        assert_eq!(r.events & EVENT_ACK_TX_DONE, 0);
        r.tick(1);
        assert_eq!(r.events & EVENT_ACK_TX_DONE, EVENT_ACK_TX_DONE);
        assert_eq!((r.state, r.ack_tx_count), (RadioState::Idle, 1));
        // the same frame without auto-ack-tx is only received
        let mut r = configured(); { let c = r.read(0x04); r.write(0x04, c & !CONF_AUTO_ACK_TX); } r.write(0x00, CMD_RX_START);
        assert!(r.receive(&UNICAST_AR, -60, 200, None));
        assert_eq!(r.state, RadioState::Idle);
    }

    /// Our AR frame: after TX_DONE the radio waits for the acknowledgement. The ACK with our
    /// sequence number lands in the RX buffer as the driver reads it (length 5 incl. FCS) and
    /// raises ACK_RX_DONE; other frames, and an ACK with another sequence number, are ignored.
    #[test]
    fn ar_transmit_waits_for_its_ack() {
        let mut r = configured();
        r.write(0xd0, 0x4081_6150); r.write(0x00, CMD_TX_START);
        assert_eq!(r.tx_request.take(), Some(0x4081_6150));
        r.tx_loaded(UNICAST_AR.to_vec());
        assert!(r.take_tx_started());
        r.tick(40);                                   // the round the write sat in
        r.tick(air_cycles(6 + 17 + 2));
        assert_eq!(r.events & EVENT_TX_DONE, EVENT_TX_DONE);
        assert_eq!(r.state, RadioState::RxAck);
        assert_eq!(r.read(0x80) >> 16 & 7, 1, "rx_state: listening, no frame coming in");
        assert!(!r.receive(&BROADCAST, -60, 200, None), "a data frame is not the ACK");
        assert!(!r.receive(&[0x02, 0x00, 0x2e], -60, 200, None), "another sequence number");
        assert_eq!(r.events & EVENT_ACK_RX_DONE, 0);
        assert!(r.receive(&[0x02, 0x00, 0x2d], -70, 180, None));
        assert_eq!(r.events & (EVENT_ACK_RX_DONE | EVENT_RX_SFD_DONE), EVENT_ACK_RX_DONE | EVENT_RX_SFD_DONE);
        assert_eq!(r.events & EVENT_RX_DONE, 0, "an ACK is not a received frame");
        assert_eq!(r.rx_write.take().unwrap(), (0x4081_0000, vec![5, 0x02, 0x00, 0x2d, (-70i8) as u8, 180]));
        assert_eq!((r.state, r.ack_rx_count, r.next_deadline()), (RadioState::Idle, 1, Some(u64::MAX)));
        // without auto-ack-rx, or without the AR bit, TX_DONE is the end of it
        let mut r = configured(); { let c = r.read(0x04); r.write(0x04, c & !CONF_AUTO_ACK_RX); } r.write(0x00, CMD_TX_START);
        r.tx_loaded(UNICAST_AR.to_vec()); r.tick(1); r.tick(air_cycles(6 + 17 + 2));
        assert_eq!(r.state, RadioState::Idle);
        let mut r = configured(); r.write(0x00, CMD_TX_START);
        r.tx_loaded(BROADCAST.to_vec()); r.tick(1); r.tick(air_cycles(6 + 19 + 2));
        assert_eq!(r.state, RadioState::Idle);
    }

    /// No ACK: with ACK_TIMEOUT programmed (units of 16 µs) hardware gives up with TX_ABORT
    /// reason RX_ACK_TIMEOUT; with it zero the wait lasts until the driver's own timer and STOP.
    #[test]
    fn ar_transmit_times_out() {
        let mut r = configured(); r.write(0x5c, 54);   // 864 µs
        r.write(0x00, CMD_TX_START); r.tx_loaded(UNICAST_AR.to_vec()); r.tick(1); r.tick(air_cycles(6 + 17 + 2));
        assert_eq!(r.state, RadioState::RxAck);
        assert_eq!(r.next_deadline(), Some(ns_cycles(54 * 16_000)));
        r.tick(ns_cycles(54 * 16_000) - 1);
        assert_eq!(r.events & EVENT_TX_ABORT, 0);
        r.tick(1);
        assert_eq!((r.events & EVENT_TX_ABORT, r.read(0x84) >> 4 & 0x1f, r.state), (EVENT_TX_ABORT, TX_ABORT_BY_RX_ACK_TIMEOUT, RadioState::Idle));
        let mut r = configured(); r.write(0x5c, 0);
        r.write(0x00, CMD_TX_START); r.tx_loaded(UNICAST_AR.to_vec()); r.tick(1); r.tick(air_cycles(6 + 17 + 2));
        r.tick(ns_cycles(300_000_000));
        assert_eq!((r.state, r.events & EVENT_TX_ABORT), (RadioState::RxAck, 0), "no hardware timeout: the driver's TIMER0 decides");
        r.write(0x00, CMD_STOP);
        assert_eq!(r.state, RadioState::Idle);
        r.write(0x00, CMD_RX_START);
        assert!(r.receive(&BROADCAST, -60, 200, None), "listening again");
    }

    /// Out of reset, with nothing written to ACK_TIMEOUT, a frame nobody acknowledges ends in
    /// TX_ABORT reason RX_ACK_TIMEOUT 1728 µs after TX_DONE, not at the driver's 200 ms timer.
    #[test]
    fn an_unacknowledged_transmit_aborts_at_the_idf_default_ack_timeout() {
        let mut r = configured();
        assert_eq!(r.read(0x5c), 108, "ACK_TIMEOUT out of reset");
        r.write(0x00, CMD_TX_START); r.tx_loaded(UNICAST_AR.to_vec()); r.tick(1); r.tick(air_cycles(6 + 17 + 2));
        assert_eq!((r.events & EVENT_TX_DONE, r.state), (EVENT_TX_DONE, RadioState::RxAck));
        assert_eq!(r.next_deadline(), Some(ns_cycles(1_728_000)));
        r.tick(ns_cycles(1_728_000) - 1);
        assert_eq!(r.events & EVENT_TX_ABORT, 0, "still waiting one cycle short of 1728 µs");
        r.tick(1);
        assert_eq!((r.events & EVENT_TX_ABORT, r.read(0x84) >> 4 & 0x1f, r.state), (EVENT_TX_ABORT, TX_ABORT_BY_RX_ACK_TIMEOUT, RadioState::Idle));
    }

    /// An acknowledgement still on the air when the hardware timeout fires is not ours to
    /// deliver. `RX_DONE` for a 3-byte ACK lands 352 µs after its first preamble byte, so one
    /// handed over more than 512 µs after `TX_DONE` completes when the timeout has already
    /// dropped the state to `Idle` — and `finish_rx` would then take the data-frame branch and
    /// report the ACK as a received frame, into the RX buffer, with `RX_DONE` raised.
    #[test]
    fn a_late_ack_is_dropped_rather_than_reported_as_a_frame() {
        let mut r = configured(); r.write(0x5c, 54);          // 864 µs
        r.write(0x00, CMD_TX_START); r.tx_loaded(UNICAST_AR.to_vec()); r.tick(1); r.tick(air_cycles(6 + 17 + 2));
        assert_eq!(r.state, RadioState::RxAck);
        r.tick(ns_cycles(600_000));                            // the medium starts the ACK 600 µs on
        assert!(r.receive(&[0x02, 0x00, 0x2d], -70, 180, Some(0)));
        assert_eq!(r.events & EVENT_ACK_RX_DONE, 0, "352 µs of air still to come");
        r.tick(ns_cycles(264_000));                            // 864 µs after TX_DONE: the timeout
        assert_eq!((r.events & EVENT_TX_ABORT, r.state), (EVENT_TX_ABORT, RadioState::Idle));
        r.tick(ns_cycles(200_000));                            // past where the ACK would have landed
        assert_eq!(r.events & (EVENT_RX_DONE | EVENT_ACK_RX_DONE), 0, "the ACK is gone, not received");
        assert_eq!((r.rx_count, r.ack_rx_count, r.rx_dropped), (0, 0, 1));
        assert!(r.rx_write.is_none(), "nothing reached the RX buffer");
        assert_eq!(r.next_deadline(), Some(u64::MAX), "no countdown left armed");
    }

    /// CCA: a transmit while a frame is being received is refused with CCA_BUSY and the receive
    /// goes on; on a quiet channel it transmits.
    #[test]
    fn cca_transmit_is_busy_while_a_frame_is_coming_in() {
        let mut r = armed_rx();
        assert!(r.receive(&BROADCAST, -60, 200, Some(0)));
        r.write(0xd0, 0x4081_6150); r.write(0x00, CMD_CCA_TX_START);
        assert_eq!((r.events & EVENT_TX_ABORT, r.read(0x84) >> 4 & 0x1f, r.tx_request), (EVENT_TX_ABORT, TX_ABORT_BY_CCA_BUSY, None));
        assert_eq!(r.state, RadioState::RxFrame);
        r.tick(air_cycles(6 + 19 + 2));
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        let mut r = armed_rx();
        r.write(0x00, CMD_CCA_TX_START);
        assert_eq!((r.tx_request, r.state), (Some(0), RadioState::Tx));
    }

    /// TX_START asks the bus for the frame; once loaded, SFD and DONE follow the air. The tick
    /// that closes the round of the write does not count (it precedes the write).
    #[test]
    fn tx_start_requests_the_frame_then_times_the_air() {
        let mut r = Ieee802154::new();
        r.write(0x60, 0x1fff); r.write(0xd0, 0x4081_6150); r.write(0x00, CMD_TX_START);
        assert_eq!(r.tx_request.take(), Some(0x4081_6150));
        assert_eq!(r.state, RadioState::Tx);
        r.tx_loaded(vec![0u8; 17]);
        assert!(r.take_tx_started() && !r.take_tx_started());
        r.tick(40);                                   // the round the write sat in
        assert_eq!(r.tx_done.remaining(), air_cycles(6 + 17 + 2));
        r.tick(air_cycles(SFD_BYTES));
        assert_eq!(r.events & EVENT_TX_SFD_DONE, EVENT_TX_SFD_DONE);
        r.tick(air_cycles(6 + 17 + 2) - air_cycles(SFD_BYTES) - 1);
        assert_eq!(r.events & EVENT_TX_DONE, 0);
        r.tick(1);
        assert_eq!(r.events & EVENT_TX_DONE, EVENT_TX_DONE);
        assert_eq!(r.state, RadioState::Idle);
        assert_eq!(r.read(0x64), EVENT_TX_SFD_DONE | EVENT_TX_DONE);
        r.write(0x64, EVENT_TX_DONE);
        assert_eq!(r.read(0x64), EVENT_TX_SFD_DONE);
    }

    /// STOP mid-frame raises RX_ABORT with the RX_STOP reason when the driver enabled it.
    #[test]
    fn stop_aborts_a_frame_in_flight() {
        let mut r = armed_rx();
        r.receive(&BROADCAST, -60, 200, Some(0));
        r.write(0x00, CMD_STOP);
        assert_eq!(r.events & EVENT_RX_ABORT, EVENT_RX_ABORT);
        assert_eq!(r.read(0x80) >> 4 & 0x1f, RX_ABORT_BY_RX_STOP);
        assert_eq!(r.state, RadioState::Idle);
        r.tick(air_cycles(100));
        assert_eq!(r.events & EVENT_RX_DONE, 0, "no RX_DONE after a stop");
    }

    /// The deadline is the nearest of what is armed, and nothing when the radio is quiet.
    #[test]
    fn deadline_follows_the_armed_countdowns() {
        let mut r = Ieee802154::new();
        assert_eq!(r.next_deadline(), Some(u64::MAX));
        r.write(0xa8, 100); r.write(0x00, CMD_TIMER0_START);
        assert_eq!(r.next_deadline(), Some(100 * (CPU_HZ / 1_000_000)));
        r.tick(50 * (CPU_HZ / 1_000_000));
        assert_eq!(r.read(0xac), 50);
        r.tick(50 * (CPU_HZ / 1_000_000));
        assert_eq!(r.events & EVENT_TIMER0_OVERFLOW, EVENT_TIMER0_OVERFLOW);
        assert_eq!(r.next_deadline(), Some(u64::MAX));
    }

    #[test]
    fn channel_from_frequency() {
        let mut r = Ieee802154::new();
        r.write(0x48, 78);
        assert_eq!(r.channel(), 26);
        r.write(0x48, 3);
        assert_eq!(r.channel(), 11);
    }

    /// The default scene is a quiet room: initial levels and every step after (WiFi
    /// moves and bursts alike) stay at or below -76 dBm, so ED CCA programmed as IDF
    /// defaults it (mode ED, threshold -75 dBm) clears on every channel instead of
    /// reporting the scanner picture as a permanently busy channel. A busy channel
    /// is still there to ask for, through `set_channel_dbm`.
    #[test]
    fn default_scene_stays_below_the_idf_ed_cca_threshold() {
        let mut r = Ieee802154::new();
        r.write(0x54, (CCA_MODE_ED << 14) | ((-75i8) as u8 as u32));
        for step in 0..2500 {            // 250 s of scene
            if step > 0 { r.scene_step(); }
            assert!(r.level_dbm.iter().chain(&r.target_dbm).all(|&l| l <= -76), "step {step}: {:?}", r.level_dbm);
            for ch in 11..=26u8 {
                r.freq = 3 + 5 * (ch - 11) as u32;
                assert!(!r.cca_busy(), "channel {ch} busy at step {step}");
            }
        }
    }

    /// Tick `cycles` in scheduling rounds of 64 cycles, as the machine does.
    fn rounds(r: &mut Ieee802154, mut cycles: u64) { while cycles > 0 { let c = cycles.min(64); r.tick(c); cycles -= c; } }

    /// An idle radio's tick is the scene alone: with nothing armed the tick clears `live`. A
    /// register write, `receive` and `tx_loaded` each reopen the full tick after such a quiet
    /// round, and the tick keeps it open while an energy scan, a radio timer or a countdown is
    /// armed, so every event still lands on its own cycle across many rounds.
    #[test]
    fn a_quiet_radio_ticks_only_the_scene_and_every_arming_entry_wakes_it() {
        // receive, after a quiet round: SFD, then RX_DONE with rx_done armed alone
        let mut r = armed_rx();
        r.tick(64);
        assert!(!r.live, "listening with nothing in flight: only the scene ticks");
        assert!(r.receive(&BROADCAST, -60, 200, Some(0)));
        let (sfd, air) = (air_cycles(SFD_BYTES), air_cycles(6 + 19 + 2));
        rounds(&mut r, sfd - 1);
        assert_eq!(r.events & EVENT_RX_SFD_DONE, 0);
        rounds(&mut r, 1);
        assert_eq!(r.events & EVENT_RX_SFD_DONE, EVENT_RX_SFD_DONE);
        rounds(&mut r, air - sfd - 1);
        assert_eq!(r.events & EVENT_RX_DONE, 0);
        rounds(&mut r, 1);
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        assert!(!r.live, "nothing armed after RX_DONE");
        // tx_loaded, after a quiet round that closed the TX_START write
        let mut r = configured();
        r.write(0xd0, 0x4081_6150); r.write(0x00, CMD_TX_START);
        r.tick(64);
        assert!(!r.live && r.tx_request.take().is_some(), "a requested frame arms nothing yet");
        r.tx_loaded(BROADCAST.to_vec());
        r.tick(64);                                   // the round the load sat in
        rounds(&mut r, air - 1);
        assert_eq!(r.events & EVENT_TX_DONE, 0);
        rounds(&mut r, 1);
        assert_eq!((r.events & EVENT_TX_DONE, r.state), (EVENT_TX_DONE, RadioState::Idle));
        // a register write: an energy scan of 3 symbols (48 µs) counted down over rounds
        let mut r = configured();
        r.tick(64);
        assert!(!r.live);
        r.write(0x50, 3); r.write(0x00, CMD_ED_START);
        rounds(&mut r, 3 * 16 * (CPU_HZ / 1_000_000) - 1);
        assert_eq!(r.events & EVENT_ED_DONE, 0);
        rounds(&mut r, 1);
        assert_eq!((r.events & EVENT_ED_DONE, r.scans, r.state), (EVENT_ED_DONE, 1, RadioState::Idle));
        // radio timer 1 alone
        let mut r = configured();
        r.tick(64);
        r.write(0xb0, 10); r.write(0x00, CMD_TIMER1_START);
        rounds(&mut r, 10 * (CPU_HZ / 1_000_000) - 1);
        assert_eq!(r.events & EVENT_TIMER1_OVERFLOW, 0);
        rounds(&mut r, 1);
        assert_eq!(r.events & EVENT_TIMER1_OVERFLOW, EVENT_TIMER1_OVERFLOW);
        r.tick(64);
        assert!(!r.live, "the overflow stopped the timer: quiet again");
    }

    // ------------------------------------------------------------ TX security offload
    //
    // Known answers generated with Python `cryptography`'s AESCCM (independent of
    // the `esp_periph::crypto` CCM under test): key 00112233…eeff, nonce address
    // 0807060504030201 (the sender extended address in OT `ExtAddress` order —
    // reversed on-air, which is the order OT's RX nonce builder uses), frame
    // counter 0x01020304 written big-endian into the nonce, security level in
    // the last nonce byte, the MHR as associated data. The plaintext is a
    // version-1 data frame, PAN compression, extended addresses both ends,
    // key-id mode 1: payload offset 27.

    const SEC_KEY: [u8; 16] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    const SEC_NONCE_ADDR: [u8; 8] = [0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01];

    /// Program the security block exactly as `ieee802154_transmit_security_config`
    /// does (little-endian packed address/key words, offset, then the enable).
    /// The address words pack the byte array the driver hands the LL setters —
    /// the sender address in platform (on-air) order, i.e. the reverse of the
    /// nonce address: OT core reverses its `ExtAddress` before the platform
    /// (`Radio::SetExtendedAddress`) and the ESP port reads that same order
    /// back from the multipan registers for these words, while the hardware
    /// nonce takes the words big-endian (see `apply_tx_security`). Packing
    /// `SEC_NONCE_ADDR` itself here (as this helper once did) would program a
    /// guest no real driver produces.
    fn program_tx_security(r: &mut Ieee802154, offset: u32) {
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let mut on_air = SEC_NONCE_ADDR;
        on_air.reverse();
        r.write(SECURITY_ADDR0, word(&on_air[..4]));
        r.write(SECURITY_ADDR1, word(&on_air[4..]));
        for i in 0..4 { r.write(SECURITY_KEY0 + 4 * i as u32, word(&SEC_KEY[4 * i..4 * i + 4])); }
        r.write(SECURITY_CTRL, 1 | (offset << 8));
    }

    /// The plaintext level-6 frame: aux byte 0x0e (level 6, key-id mode 1, counter
    /// present), counter 0x01020304, key id 1, payload "HelloThread!", reserved MIC.
    fn secured_plain(mic_len: usize) -> Vec<u8> {
        let mut f = vec![0x69, 0xdc, 0x2d, 0xcd, 0xab];
        f.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11]);
        f.extend_from_slice(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
        f.extend_from_slice(&[0x0e, 0x04, 0x03, 0x02, 0x01, 0x01]);
        f.extend_from_slice(b"HelloThread!");
        f.resize(f.len() + mic_len, 0);
        f
    }

    #[test]
    fn tx_security_encrypts_level6_and_clears_only_the_enable() {
        let mut r = configured();
        program_tx_security(&mut r, 27);
        r.write(0xd0, 0x4081_6150);
        r.write(0x00, CMD_TX_START);
        assert_eq!(r.tx_request.take(), Some(0x4081_6150));
        r.tx_loaded(secured_plain(8));
        assert!(r.take_tx_started());
        // the AESCCM known answer: header as associated data, ciphertext payload, MIC-64
        assert_eq!(r.tx_frame, hex_bytes("69dc2dcdabaabbccddeeff001101020304050607080e0403020101239d22515a79c2a108004de9231045b98cfac0c1"));
        assert_eq!(r.read(0x84) >> 16 & 0xf, 0, "no security error");
        r.tick(64);                                   // the round the load sat in
        r.tick(air_cycles(PHY_OVERHEAD_BYTES + 47 + 2));
        assert_eq!(r.events & EVENT_TX_DONE, EVENT_TX_DONE);
        // `ieee802154_sec_clear`: only tx_security_en goes; offset/key/addr remain
        assert_eq!(r.read(SECURITY_CTRL), 27 << 8);
        assert_eq!(r.read(SECURITY_KEY0), u32::from_le_bytes(SEC_KEY[..4].try_into().unwrap()));
    }

    #[test]
    fn tx_security_level1_authenticates_without_encrypting() {
        let mut r = configured();
        program_tx_security(&mut r, 27);
        r.write(0x00, CMD_TX_START);
        r.tx_request.take();
        let mut plain = secured_plain(4);
        plain[21] = 0x09;                             // level 1 (MIC-32), key-id mode 1
        r.tx_loaded(plain.clone());
        let mut want = plain;
        want[39..].copy_from_slice(&hex_bytes("70e5034e"));
        assert_eq!(r.tx_frame, want, "payload in the clear, 4-byte MIC filled in");
    }

    fn hex_bytes(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    /// A refused frame: TX_ABORT/TX_SECURITY_ERROR, the sub-reason in TX_STATUS, the
    /// enable cleared, nothing started, the DMA buffer's frame never on the air.
    #[test]
    fn tx_security_refusals_abort_with_their_sub_reason() {
        let tries: Vec<(Vec<u8>, u32, u32)> = vec![
            // FCF security bit clear (aux byte level 6 is then meaningless)
            ({ let mut f = secured_plain(8); f[0] &= !0x08; f }, TX_SEC_ERR_FRAME_CTRL_NOT_SET, 27),
            // reserved security level 4
            ({ let mut f = secured_plain(8); f[21] = 0x0c; f }, TX_SEC_ERR_RESERVED_SEC_LEVEL, 27),
            // destination address mode 1 (reserved): the header does not parse
            ({ let mut f = secured_plain(8); f[1] = (f[1] & !0x0c) | 0x04; f }, TX_SEC_ERR_HEADER_PARSE, 27),
            // the frame ends inside the 8-byte MIC footer
            ({ let mut f = secured_plain(8); f.truncate(27 + 4); f }, TX_SEC_ERR_PAYLOAD_ERROR, 27),
            // frame counter suppressed: the nonce cannot be built
            ({ let mut f = secured_plain(8); f[21] = 0x2e; f.drain(22..26); f }, TX_SEC_ERR_FRAME_COUNTER_SUPPRESSED, 23),
        ];
        for (frame, reason, offset) in tries {
            let mut r = configured();
            program_tx_security(&mut r, offset);
            r.write(0x00, CMD_TX_START);
            r.tx_request.take();
            let tx_count = r.tx_count;
            r.tx_loaded(frame);
            assert_eq!((r.events & EVENT_TX_ABORT, r.read(0x84) >> 4 & 0x1f, r.read(0x84) >> 16 & 0xf),
                (EVENT_TX_ABORT, TX_ABORT_BY_TX_SECURITY_ERROR, reason), "sub-reason {reason}");
            assert_eq!((r.state, r.tx_count, r.read(DEBUG_TX_SECURITY_ERROR_CNT)), (RadioState::Idle, tx_count, 1));
            assert!(!r.take_tx_started() && r.tx_frame.is_empty(), "nothing on the air");
            assert_eq!(r.read(SECURITY_CTRL) & 1, 0, "enable cleared on the abort");
            // and a following TX_START clears the latched sub-reason
            r.write(0x00, CMD_TX_START);
            assert_eq!(r.read(0x84) >> 16 & 0xf, 0);
        }
        // the programmed offset disagreeing with the frame is a header parse failure
        let mut r = configured();
        program_tx_security(&mut r, 28);
        r.write(0x00, CMD_TX_START);
        r.tx_request.take();
        r.tx_loaded(secured_plain(8));
        assert_eq!(r.read(0x84) >> 16 & 0xf, TX_SEC_ERR_HEADER_PARSE);
    }

    /// Without tx_security_en (the driver cleared it, or never set it) a secured
    /// frame passes through exactly as fetched — the software-processed case.
    #[test]
    fn tx_without_security_enable_passes_through() {
        let mut r = configured();
        r.write(0x00, CMD_TX_START);
        r.tx_request.take();
        let plain = secured_plain(8);
        r.tx_loaded(plain.clone());
        assert_eq!(r.tx_frame, plain);
    }

    /// A received secured frame is delivered byte-for-byte: RX decryption is the
    /// guest's software job (there are no RX security registers), so the ciphertext
    /// and MIC reach the DMA RX buffer untouched.
    #[test]
    fn rx_secured_frame_passes_through_untouched() {
        let mut r = configured();
        let c = r.read(0x04);
        r.write(0x04, c | CONF_PROMISCUOUS);
        r.write(0x00, CMD_RX_START);
        let secured = hex_bytes("69dc2dcdabaabbccddeeff001101020304050607080e0403020101239d22515a79c2a108004de9231045b98cfac0c1");
        assert!(r.receive(&secured, -60, 200, None));
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE);
        let (_, buf) = r.rx_write.take().unwrap();
        assert_eq!(&buf[1..1 + secured.len()], &secured[..], "ciphertext as received");
    }

    /// A guest-generated secured enhanced ACK: encrypted by the same engine, sent at
    /// the turnaround, enable cleared at ACK_TX_DONE. Known answer as above (counter
    /// 7, empty payload, MIC-64 — the tag is all there is).
    #[test]
    fn secured_guest_enhack_is_encrypted_on_its_way_out() {
        let mut r = armed_rx();
        let req = [0x61, 0xa8, 0x42, 0xcd, 0xab, 0x02, 0x00, 0x07, 0x00, 0xaa];
        assert!(r.receive(&req, -60, 200, None));
        assert_eq!(r.state, RadioState::TxAck);
        program_tx_security(&mut r, 17);
        let mut enhack = hex_bytes("4a2e42aabbccddeeff00110e0700000002");
        enhack.resize(enhack.len() + 8, 0);
        r.write(0xd0, 0x4081_2000);
        r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
        r.enhack_request.take();
        r.enhack_loaded(enhack);
        r.tick(ns_cycles(ACK_TURNAROUND_NS));
        assert!(r.take_tx_started());
        assert_eq!(r.tx_frame, hex_bytes("4a2e42aabbccddeeff00110e070000000230a90c891d24ed56"));
        r.tick(air_cycles(PHY_OVERHEAD_BYTES + 25 + 2));
        assert_eq!(r.events & EVENT_ACK_TX_DONE, EVENT_ACK_TX_DONE);
        assert_eq!(r.read(SECURITY_CTRL) & 1, 0, "cleared at ACK_TX_DONE");
    }

    /// A secured enhanced ACK the engine refuses (here: no security bit in its FCF):
    /// RX_ABORT/ENHACK_SECURITY_ERROR, the received frame stays handed up, no ACK.
    #[test]
    fn refused_guest_enhack_sends_no_ack() {
        let mut r = armed_rx();
        let req = [0x61, 0xa8, 0x42, 0xcd, 0xab, 0x02, 0x00, 0x07, 0x00, 0xaa];
        assert!(r.receive(&req, -60, 200, None));
        assert_eq!(r.state, RadioState::TxAck);
        program_tx_security(&mut r, 17);
        let mut enhack = hex_bytes("4a2e42aabbccddeeff00110e0700000002");
        enhack[0] &= !0x08;
        enhack.resize(enhack.len() + 8, 0);
        r.write(0xd0, 0x4081_2000);
        r.write(ENHACK_GENERATE_DONE_NOTIFY, 1);
        r.enhack_request.take();
        r.enhack_loaded(enhack);
        assert_eq!((r.state, r.read(0x80) >> 4 & 0x1f, r.read(0x84) >> 16 & 0xf),
            (RadioState::Idle, RX_ABORT_BY_ENHACK_SECURITY_ERROR, TX_SEC_ERR_FRAME_CTRL_NOT_SET));
        assert_eq!(r.read(SECURITY_CTRL) & 1, 0);
        r.tick(ns_cycles(ACK_TURNAROUND_NS) + air_cycles(100));
        assert!(!r.take_tx_started(), "no ACK after a security refusal");
        assert_eq!(r.ack_tx_count, 0);
        assert_eq!(r.events & EVENT_RX_DONE, EVENT_RX_DONE, "the received frame was handed up");
    }
}
