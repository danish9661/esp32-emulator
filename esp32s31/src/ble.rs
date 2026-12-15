//! Bluetooth on the S31: the shared virtual controller behind a named modem seam.
//!
//! The link side is the same `esp_soc::ble::peer::Session` the C6 NimBLE mount
//! (`esp32c6/src/ble.rs`, its `session` field) and the classic ESP32 VHCI mount
//! (`esp_soc::ble::vhci::Ble`, `esp32/src/ble.rs`) drive: HCI commands in, events
//! and ACL out, host script commands (`connect`, `read …`), BR/EDR inquiry and
//! paging pacing, and SCO both ways. What is *not* here is a guest packet
//! path: neither the
//! C6's NimBLE transport hooks (`ble_transport_to_ll_cmd_impl` & friends, with
//! its RISC-V trampoline) nor a RISC-V VHCI trampoline is wired into the S31
//! machine yet, so H4 packets reach the session only from the host side
//! (`send`, HCI forwarding, `push_hci`). That seam is deliberate and named:
//! `Soc::function_hooks`/`function_hook` stay at their defaults for S31.
//!
//! Register-level modem state this module would need is unsourced in the
//! pinned IDF v6.1 headers (rev fff9895c82d744c7237be8847347bdd1b07c6643),
//! and a 2026-12-13 re-search found no newer source either. The full
//! GitHub trees at that rev (26,174 entries, not truncated) and at master
//! `2ef4b3a9efb42740056f535aa2ff3312f8434c38` (28,511 entries, not
//! truncated) agree: `components/soc/esp32s31/register/soc/` holds 201
//! files at both revs and none is a BT/BLE MAC or baseband header (the
//! only `*_mac_*` file is the Ethernet `emac_mac_struct.h`); neither tree
//! has a `bt_ll`/`ble_ll` path anywhere; and
//! `components/soc/esp32s31/include/modem/` holds the same 8 files at both
//! revs (`modem_syscon`, `modem_lpcon`, `modem_widgets`, `i2c_ana_mst`
//! and `reg_base`, plus structs). Sourced today:
//!
//! - `MODEM_BASE 0x20100000` and `DR_REG_FE_BASE (MODEM_BASE + 0x0000)`
//!   (`components/soc/esp32s31/include/modem/reg_base.h:9,12`) — the front-end
//!   block already mounted as `wifi::ModemBb` (`BB_BASE`..`BB_END`).
//!   `reg_base.h:9-25` defines no BT/BLE window at all: its modem windows
//!   are FE, Wi-Fi MAC/BB/BB-BRX, modem timer/ETM/datadump/widgets, syscon,
//!   lpcon and the analog I2C master — not even a BT modem base to mount
//!   storage at.
//! - Interrupt sources, as enum index + 1 like every S31 source here
//!   (`interrupts.rs:49`): `ETS_MODEM_BT_MAC_INTR_SOURCE` = 124,
//!   `ETS_MODEM_BT_BB_INTR_SOURCE` = 125, `ETS_MODEM_BLE_TIMER_INTR_SOURCE`
//!   = 129, `ETS_MODEM_BLE_SEC_INTR_SOURCE` = 130 and
//!   `ETS_MODEM_BT_MAC_INT1_INTR_SOURCE` = 133
//!   (`components/soc/esp32s31/include/soc/interrupts.h:143-144,148-149,152`;
//!   the enum also names `ETS_MODEM_BT_BB_NMI_INTR_SOURCE` at `:145`,
//!   next after BT_BB — no constant is defined here and it is undriven too).
//! - `SOC_BLE_SUPPORTED` and `SOC_ESP_NIMBLE_CONTROLLER`
//!   (`components/soc/esp32s31/include/soc/soc_caps.h:644,648`).
//! - Clock/reset/wakeup bits only: `MODEM_SYSCON_CLK_BLE_TIMER_EN` and
//!   `MODEM_SYSCON_RST_BLE_TIMER` (`modem_syscon_reg.h:83-88,311-316`),
//!   `MODEM_LPCON_BLE_SEC_INTR_WAKEUP_EN` and
//!   `MODEM_LPCON_BLE_TIMER_INTR_WAKEUP_EN` (`modem_lpcon_reg.h:449,455`),
//!   and the `bt_mac`/`bt_bb`/`ble_timer` clock, reset and ICG helpers in
//!   `hal/modem_syscon_ll.h` (e.g. `:149,233,302-323,611,623`) — no packet,
//!   mailbox or doorbell bits anywhere in them.
//! - `components/esp_phy/esp32s31/include/btbb_retention_reg.h:14-23`:
//!   BB sleep-retention partition sizes and addresses
//!   (`0x20102000`/`0x20102800`/`0x20102C00`/`0x20102400`) only.
//!
//! The TRM does not fill the gap: ESP32-S31 TRM Pre-release v0.2 (1,332
//! pages) lists chapters 1–59 in its Release Status at a Glance with no
//! Bluetooth/BLE/Wi-Fi/802.15.4 chapter, planned or otherwise; in the
//! extracted text (152,044 lines) `bluetooth` occurs on 3 lines (a BBPLL
//! mention in the USB chapter, a garbled table fragment, the trademark
//! page) and the 7 word-`HCI` hits are the UHCI UART packet encoding.
//! The local QEMU tree (`~/qemu-wasm-src`) likewise has no `hw/bt`
//! directory (its `*_bt.c` files are IPMI block transfer) and no ESP
//! machine model.
//!
//! Rechecked 2026-12-14, still blocked, no new source: the S31 TRM fetched
//! again is bit-identical to the audit above (Pre-release v0.2,
//! 2026-11-18, 1332pp, sha256
//! 87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9); its
//! chapter list still ends at ch.59 Analog Voltage Comparator with no
//! Bluetooth/BLE/Wi-Fi/802.15.4 chapter (`802.15.4` 0 hits — the 10 `15.4`
//! hits are section 15.4 HMAC; `radio`/`wireless`/`modem` 0; the 7 word-`HCI`
//! hits are still the UHCI UART packet encoding, pp765-837; `bluetooth`
//! extracts to the trademark line only, p1332, in this extraction). IDF
//! master is unchanged (2ef4b3a9efb42740056f535aa2ff3312f8434c38):
//! soc/esp32s31/register/soc still lists 201 files with no BT/BLE MAC or
//! baseband header (only `emac_mac_struct.h`), hal/esp32s31/include/hal
//! lists 15 files with only the modem_syscon/lpcon/etm `_ll.h` helpers,
//! soc/esp32s31/include/modem still holds the same 8 files and its
//! reg_base.h (25 lines) still defines no BT/BLE window, and raw bt_ll.h /
//! ble_ll.h / bt_reg.h / ble_reg.h at the hal/soc paths all 404.
//!
//! Rechecked 2026-12-15, still blocked, no new source (fresh sparse
//! fetches this date): IDF master has moved to
//! `5b795ce66ff460733a2b44a0c0dae1172a8222a3` (2026-12-14) and
//! release/v6.1 reads `f055aa2808c74600d73215977dc53365f2b4010d`
//! (2026-12-09); at both revs soc/esp32s31/register/soc still lists 201
//! files with no BT/BLE header (`bt`/`ble`/`mac` name hits are only
//! bitscrambler/emac/gmac/hmac), hal/esp32s31/include/hal still lists the
//! same 15 files (no `bt_ll`/`ble_ll`), soc/esp32s31/include/modem still
//! holds the same 8 files and reg_base.h (25 lines) still defines only
//! FE/Wi-Fi/modem-timer/syscon/lpcon windows — `SOC_BT_SUPPORTED` (:143 in
//! master), `SOC_BLE_SUPPORTED` (:671) and `SOC_ESP_NIMBLE_CONTROLLER`
//! (:675) are capability bits, not a register map. The BTDM closed library
//! is still a headerless gitlink submodule
//! (`components/bt/controller/lib_esp32s31/esp32s31-bt-lib`, rev
//! `4498e1bb6f717bca4a40c4c4b095813c13886c04` at release/v6.1, moved from
//! the pin's `7f20740d...`); `bt.c` still ends in
//! `hci_transport_init(HCI_TRANSPORT_VHCI)` into that binary. The S31 TRM
//! re-fetched 2026-12-15 is bit-identical to the audits above (sha256
//! 87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9; latest
//! listed rev is still v0.2, 2026-11-18): no Bluetooth/BLE/Wi-Fi/802.15.4
//! chapter, `bluetooth` only on the trademark line. The sibling sbc-emu
//! S31 implementation (HEAD 932065b) has no BT model to cite-diff either:
//! no `ble.rs` file, `bluetooth|vhci` score 0 hits across its esp32s31
//! sources, and its `modem_lpcon.rs` models only clock/wakeup enables.
//! Both halves of the missing surface (register map and guest transport
//! contract) remain unsourced, so no VHCI mailbox is invented here.
//!
//! Nor is the S31 guest transport the C6's NimBLE shape to copy. S31's
//! `components/bt/controller/esp32s31/bt.c` (369 lines at the pin) is a
//! BTDM port: `esp_bt_controller_init` runs `btdm_osal_elem_mempool_init`
//! (element counts completed by the binary `ble_osal_elem_calc` /
//! `bredr_osal_elem_calc`, `bt.c:173-204`), `ble_stack_init` /
//! `bredr_stack_init`, `btdm_lp_init`, `r_btdm_task_init` and
//! `hci_transport_init(HCI_TRANSPORT_VHCI)` (`bt.c:228-266`). Those
//! callees — and the `r_ble_hci_trans_cfg_hs` / `bredr_hci_trans_register_tx`
//! / `btdm_hci_trans_register_tx` registrations the source transport in
//! `porting_btdm/transport/src/hci_transport.c:215-262` makes into them —
//! live in the closed submodule
//! `components/bt/controller/lib_esp32s31/esp32s31-bt-lib`: 5 entries at
//! the pinned submodule rev `7f20740dd66ee774ffce5db0b55507892551aa31`
//! (`libble_app.a`, `libbredr_app.a`, `libbtdm_common.a`, `README.md`,
//! `NOTICE`), no headers. Its TX-power API is declared without level
//! ranges, defaults or error codes
//! (`components/bt/include/esp32s31/include/esp_bt.h:626-653`), unlike the
//! C6 port's sourced `bt.c` parameters. The missing surface is therefore
//! both halves: the BT MAC/BB register bases, packet/mailbox registers
//! and doorbell/IRQ bits the binary library drives, and the BTDM init /
//! transport / pool-count / TX-power contract a trampoline would replace
//! it with. Wiring either half today would mean inventing registers or
//! binary-library behaviour, so `Soc::function_hooks` stays default.
//!
//! Guest accesses to the unsourced BT modem registers therefore land in the
//! bus's `unmodelled` storage (`bus.rs`), listed for `--debug`, until a
//! header or a register trace sources their map. The BLE timer/security and
//! BT MAC/BB interrupt lines are not driven: with no guest packet path there
//! is no modelled source to raise them from.
pub const BT_MAC_SOURCE: usize = 124;
pub const BT_BB_SOURCE: usize = 125;
pub const BLE_TIMER_SOURCE: usize = 129;
pub const BLE_SEC_SOURCE: usize = 130;
pub const BT_MAC_INT1_SOURCE: usize = 133;

#[derive(Default)]
pub struct Ble {
    pub session: esp_soc::ble::peer::Session,
    /// The host asked for BLE (`--ble` with an ELF naming the controller
    /// init): the session accepts host commands and HCI forwarding. Mirrors
    /// the C6 mount's non-empty hook set (`ble_enabled` there).
    pub enabled: bool,
    /// `[ble]` lines: stderr, or kept for the browser build (`BleLog::keep`)
    pub lines: esp_soc::ble::log::BleLog,
}

impl Ble {
    pub fn new() -> Self { Self::default() }

    /// Arm the session for host commands. `has_controller_init` is whether the
    /// guest ELF names `esp_bt_controller_init` (the symbol every other
    /// chip's BLE enable requires first); without it the mount refuses,
    /// exactly as the shared VHCI enable does.
    pub fn enable(&mut self, has_controller_init: bool) -> Result<(), String> {
        if !has_controller_init {
            return Err("BLE requires ELF symbol esp_bt_controller_init".into());
        }
        self.enabled = true;
        Ok(())
    }

    /// A guest reset at `cycles`: a link it ends is reported then (`Session::reset`).
    /// The mount itself (the host's `--ble`) survives, as the C6 mount's hooks do.
    pub fn reset(&mut self, cycles: u64) {
        self.session.reset();
        self.log(cycles);
    }

    pub fn advance_to(&mut self, cycles: u64) {
        if !self.enabled { return; }
        self.session.advance_to(cycles);
        self.log(cycles);
    }

    /// One H4 packet into the controller (`send` on the shared session): the
    /// seam a future guest transport hook calls, and what the host-side
    /// forwarding/tests drive today.
    pub fn send(&mut self, packet: &[u8]) { self.session.send(packet); }

    /// The next H4 packet the controller hands the guest transport.
    pub fn pop_packet(&mut self) -> Option<Vec<u8>> { self.session.pop_packet() }

    pub fn command(&mut self, command: &str, cycles: u64) -> Result<(), String> {
        if !self.enabled { return Err("BLE requires --ble and the application ELF".into()); }
        self.session.advance_to(cycles);
        let result = self.session.command(command);
        self.log(cycles);
        result
    }

    /// The devices around the station (`--ble-nearby`), replacing the ones there were.
    pub fn set_nearby(&mut self, list: Vec<esp_soc::ble::peer::Nearby>, cycles: u64) -> Result<(), String> {
        if !self.enabled { return Err("BLE requires --ble and the application ELF".into()); }
        self.session.advance_to(cycles);
        self.session.set_nearby(list);
        self.log(cycles);
        Ok(())
    }

    fn log(&mut self, cycles: u64) {
        for line in self.session.drain_log() {
            self.lines.note(format!("t={:.6}s {line}", cycles as f64 / crate::periph::CPU_HZ as f64));
        }
    }
}

/// Host-side SCO injection on the S31 session, the classic ESP32 seam
/// (`esp32/src/ble.rs::host_sco_push`): queue one peer SCO payload on a live
/// BR/EDR link, delivered to the guest transport as an H4 type-3 packet.
/// `false` when HCI forwarding is on (the external controller owns the link;
/// hosts push type-3 packets with `push_hci` instead) or `handle` is not a
/// live built-in link (including one still paging), or the payload is empty
/// or past the HCI SCO packet's one-octet length.
pub fn host_sco_push(ble: &mut Ble, handle: u16, payload: &[u8]) -> bool {
    if handle == 0 || handle > 0xfff || payload.is_empty() || payload.len() > u8::MAX as usize { return false; }
    if ble.session.is_forwarding() || !ble.session.conn_handles().contains(&handle) { return false; }
    ble.session.send_sco(handle, payload);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled() -> Ble {
        let mut ble = Ble::new();
        ble.enable(true).unwrap();
        ble
    }

    #[test]
    fn enable_requires_the_controller_init_symbol() {
        let mut ble = Ble::new();
        assert_eq!(ble.enable(false).unwrap_err(), "BLE requires ELF symbol esp_bt_controller_init");
        assert!(!ble.enabled);
        assert_eq!(ble.command("connect", 0).unwrap_err(), "BLE requires --ble and the application ELF");
    }

    /// HCI Reset (0x0c03) answered with its Command Complete, then the host
    /// script's connect brings the peer link up on handle 1 and disconnect
    /// ends it — the session-level shape of the C6 mount's HCI tests.
    #[test]
    fn hci_reset_and_host_connect_disconnect() {
        let mut ble = enabled();
        ble.send(&[1, 3, 12, 0]);
        assert_eq!(ble.pop_packet(), Some(vec![4, 14, 4, 1, 3, 12, 0]), "Reset: Command Complete");
        ble.send(&[1, 0x0a, 0x20, 1, 1]);
        ble.command("connect", 0).unwrap();
        assert_eq!(ble.session.conn_handle(), Some(1));
        ble.command("disconnect", 0).unwrap();
        assert_eq!(ble.session.conn_handle(), None);
        assert!(!ble.session.is_connected());
    }

    /// BR/EDR over the same session: Create Connection is paced — Command
    /// Status at once, no Connection Complete and no live link before
    /// `PAGING_DELAY` controller cycles, then completion on handle 1; a
    /// Disconnect clears it and a second one answers status 2. (The pacing
    /// constants and handlers are the shared controller's, as the classic
    /// mount's tests pin them; inquiry pacing is pinned below.)
    #[test]
    fn bredr_create_connection_is_paced_and_disconnect_clears_it() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let mut ble = enabled();
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        ble.send(&create);
        assert_eq!(ble.pop_packet(), Some(vec![4, 15, 4, 0, 1, 5, 4]), "command status at once");
        assert_eq!(ble.pop_packet(), None, "no Connection Complete at the command's cycle");
        assert_eq!(ble.session.conn_handles(), Vec::<u16>::new(), "not live while paging");
        ble.advance_to(esp_soc::ble::PAGING_DELAY - 1);
        assert_eq!(ble.pop_packet(), None, "no Connection Complete before the due cycle");
        ble.advance_to(esp_soc::ble::PAGING_DELAY);
        let mut complete = vec![4, 3, 13, 0, 1, 0];
        complete.extend_from_slice(&PEER);
        complete.extend_from_slice(&[1, 0, 0, 0]);
        assert_eq!(ble.pop_packet(), Some(complete), "Connection Complete at the due cycle");
        assert_eq!(ble.session.conn_handles(), [1], "live link on handle 1");
        ble.send(&[1, 6, 4, 3, 1, 0, 0x13]); // HCI Disconnect (0x0406)
        assert_eq!(ble.pop_packet(), Some(vec![4, 15, 4, 0, 1, 6, 4]), "disconnect status 0");
        assert_eq!(ble.pop_packet(), Some(vec![4, 5, 4, 0, 1, 0, 0x13]));
        assert_eq!(ble.session.conn_handles(), Vec::<u16>::new(), "conn cleared");
        ble.send(&[1, 6, 4, 3, 1, 0, 0x13]);
        assert_eq!(ble.pop_packet(), Some(vec![4, 15, 4, 2, 1, 6, 4]), "dead handle: status 2");
    }

    /// Inquiry is paced too: Command Status at once, the Inquiry Result for
    /// the virtual peer only at `INQUIRY_RESULT_DELAY`.
    #[test]
    fn bredr_inquiry_result_waits_for_controller_cycles() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let mut ble = enabled();
        ble.send(&[1, 1, 4, 5, 0x33, 0x8b, 0x9e, 8, 1]); // HCI Inquiry (0x0401)
        assert_eq!(ble.pop_packet(), Some(vec![4, 15, 4, 0, 1, 1, 4]), "command status at once");
        assert_eq!(ble.pop_packet(), None, "no result at the command's cycle");
        ble.advance_to(esp_soc::ble::INQUIRY_RESULT_DELAY - 1);
        assert_eq!(ble.pop_packet(), None, "no result before the due cycle");
        ble.advance_to(esp_soc::ble::INQUIRY_RESULT_DELAY);
        let mut result = vec![4, 2, 13, 1];
        result.extend_from_slice(&PEER);
        result.extend_from_slice(&[0, 0, 0, 0, 0x60, 0x00]);
        assert_eq!(ble.pop_packet(), Some(result), "result at the due cycle");
        assert_eq!(ble.pop_packet(), None);
    }

    /// The host SCO seam refuses before the link is up and while paging,
    /// delivers an intact H4 type-3 packet on the established link, and
    /// refuses again under HCI forwarding.
    #[test]
    fn host_sco_push_delivers_only_on_an_established_link() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let mut ble = enabled();
        assert!(!host_sco_push(&mut ble, 1, &[9, 9, 9]), "no link yet");
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        ble.send(&create);
        assert!(!host_sco_push(&mut ble, 1, &[9, 9, 9]), "still paging");
        ble.advance_to(esp_soc::ble::PAGING_DELAY);
        while ble.pop_packet().is_some() {}
        assert!(!host_sco_push(&mut ble, 2, &[9, 9, 9]), "dead handle");
        assert!(!host_sco_push(&mut ble, 1, &[]), "empty payload");
        assert!(host_sco_push(&mut ble, 1, &[9, 9, 9]));
        assert_eq!(ble.pop_packet(), Some(vec![3, 1, 0, 3, 9, 9, 9]), "type-3 packet intact");
        ble.session.forward_hci_mode(1);
        assert!(!host_sco_push(&mut ble, 1, &[9, 9, 9]), "forwarding owns type 3");
    }

    /// SCO from the guest side is routed to the peer on an established link
    /// (and not echoed back); SCO while paging, with a mismatched length,
    /// or on a dead handle reaches nobody.
    #[test]
    fn bredr_guest_sco_reaches_the_peer_and_bad_packets_are_rejected() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let mut ble = enabled();
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        ble.send(&create);
        assert_eq!(ble.pop_packet(), Some(vec![4, 15, 4, 0, 1, 5, 4]));
        ble.send(&[3, 1, 0, 3, 9, 9, 9]);
        assert!(ble.session.drain_log().iter().any(|l| l.contains("invalid SCO")), "SCO while paging is rejected");
        ble.advance_to(esp_soc::ble::PAGING_DELAY);
        while ble.pop_packet().is_some() {}
        ble.session.drain_log();
        ble.send(&[3, 1, 0, 3, 9, 9, 9]);
        assert_eq!(ble.pop_packet(), None, "guest SCO is not echoed to the guest");
        assert!(ble.session.drain_log().iter().any(|l| l == "sco handle=0x0001 len=3 data=090909"), "peer received the guest SCO");
        ble.send(&[3, 1, 0, 4, 9, 9, 9]);
        assert!(ble.session.drain_log().iter().any(|l| l.contains("invalid SCO")), "length byte must match");
        ble.send(&[3, 2, 0, 1, 7]);
        assert!(ble.session.drain_log().iter().any(|l| l.contains("invalid SCO")), "dead handle rejected");
        assert_eq!(ble.session.conn_handles(), [1], "link survives SCO rejects");
    }

    /// A reset ends the session's links (and reports them) but keeps the
    /// mount armed, like the C6 mount keeps its hooks across a guest reset.
    #[test]
    fn reset_ends_links_and_keeps_the_mount_armed() {
        let mut ble = enabled();
        ble.send(&[1, 0x0a, 0x20, 1, 1]);
        ble.command("connect", 0).unwrap();
        assert_eq!(ble.session.conn_handle(), Some(1));
        ble.reset(0);
        assert!(ble.enabled);
        assert_eq!(ble.session.conn_handle(), None);
        assert!(ble.command("connect", 0).is_ok(), "still armed after reset");
    }
}
