//! Bluetooth on the S31: the shared virtual controller behind the sourced VHCI seam.
//!
//! The link side is the same `esp_soc::ble::peer::Session` the C6 NimBLE mount
//! and the classic ESP32 VHCI mount drive: HCI commands in, events and ACL
//! out, host script commands (`connect`, `read …`), BR/EDR inquiry and paging
//! pacing, and SCO both ways.
//!
//! Guest transport (implemented): Bluedroid guests reach that session through
//! the public VHCI packet API, intercepted as function hooks exactly like the
//! C3/S3/classic mounts (`esp_soc::ble::vhci::Ble`, the RV32 trampoline below,
//! `Soc::function_hooks`/`function_hook` in `soc.rs`). The contract is primary
//! IDF v6.1 source (release/v6.1 `f055aa2808c74600d73215977dc53365f2b4010d`;
//! the repo pin `fff9895c82d744c7237be8847447bdd1b07c6643` agrees on every item
//! below):
//!
//! - Prototypes and the callback struct (`notify_host_send_available`,
//!   `notify_host_recv`): `components/bt/include/esp32s31/include/esp_bt.h:329-357`.
//! - Their open implementation, compiled into the guest app for RAM/VHCI
//!   builds without NimBLE: `components/bt/porting_btdm/transport/driver/vhci/
//!   hci_driver_standard.c:301-334` — register stores the host callback (and
//!   requires ENABLED; the shared hook accepts earlier, harmless since real
//!   hosts register after enable), send checks ENABLED + non-null + non-zero
//!   length and forwards H4 packets host→controller, available is ENABLED.
//!   Driver selection: `components/bt/porting_btdm/CMakeLists.txt:33-41`.
//! - VHCI is the default HCI interface: `components/bt/porting_btdm/transport/
//!   Kconfig.in:7-13` (choice default `BT_CTRL_HCI_INTERFACE_USE_RAM`); the
//!   open `components/bt/controller/esp32s31/bt.c:35,287` then runs
//!   `hci_transport_init(HCI_TRANSPORT_VHCI)`. UART-HCI builds compile a
//!   different driver and have no `esp_vhci_host_*` symbols: `enable` refuses
//!   them by name, loudly.
//! - Controller lifecycle in the same open `bt.c` (`esp_bt_controller_init`
//!   :184, `esp_bt_controller_enable` :314 ignoring its mode argument :318,
//!   deinit/disable/get_status/mem_release below them): hooking init wholly
//!   (the trampoline pattern) means the closed library's pool counts
//!   (`ble_osal_elem_calc`/`bredr_osal_elem_calc`, `bt.c:218,222`) and stack
//!   inits never run, so they are not needed. The shared hook still requires
//!   enable's mode to equal the config's (the documented contract,
//!   `esp_bt.h:238-239` in master numbering), and reads that mode at
//!   `CONFIG_MODE_OFFSET` below.
//! - The trampoline's packet buffer needs a valid home: on the other mounts it
//!   sits in guest controller BSS (`_bt_controller_bss_start`/`_end`, generated
//!   for `libbtdm_app.a` by `SURROUND(bt_controller_bss)`,
//!   `components/bt/controller/linker_rw_bt_controller.lf:7-14,31-37`), but the
//!   real IDF v6.1 S31 link's span is 44 bytes ending at `_heap_start` (the
//!   s31-ble fixture, `docs/evidence/s31-ble-fixture/`), so S31 supplies the
//!   `Abi` override documented at `VHCI_BUFFER` below instead.
//!
//! Not hooked, deliberately:
//!
//! - `esp_ble_tx_power_*` (declared `components/bt/include/common/btdm_le.h:
//!   324,332,355,376` at v6.1): the wrappers live in the closed controller
//!   library (the open `bt.c` has none), their error codes are unsourced, and
//!   the enhanced API here includes ISO types (`SOC_BLE_ISO_SUPPORTED` is 1)
//!   the shared 4-slot `TxPower` model cannot represent. Guest calls run the
//!   library code against its BSS; the session ignores TX power.
//! - The NimBLE host seam (`hci_driver_host_cmd_tx`/`_acl_tx`/
//!   `hci_driver_host_callback_register`,
//!   `components/bt/porting_btdm/transport/driver/vhci/hci_driver_nimble.c:
//!   69-109`, compiled instead of the standard driver when
//!   `CONFIG_BT_NIMBLE_ENABLED`): mbuf-shaped ACL and a length-0 command
//!   forward whose contract needs its own sourced pass. NimBLE S31 firmwares
//!   carry no `esp_vhci_host_*` symbols, so `--ble` refuses them by name.
//!
//! Register-level modem state remains unsourced, unchanged from the audits
//! below, and is not needed by this seam: guest accesses to the BT modem
//! registers land in the bus's `unmodelled` storage (`bus.rs`), and the
//! BLE timer/security and BT MAC/BB interrupt lines are not driven (no
//! modelled source raises them). Sourced today:
//!
//! - `MODEM_BASE 0x20100000` (`components/soc/esp32s31/include/modem/
//!   reg_base.h:9` at master; 25 lines at v6.1) defines no BT/BLE window:
//!   FE, Wi-Fi MAC/BB/BB-BRX, modem timer/ETM/datadump/widgets, syscon,
//!   lpcon, analog I2C master only. The FE block is mounted as
//!   `wifi::ModemBb`.
//! - `components/soc/esp32s31/register/soc/` has 201 files at v6.1 (re-counted
//!   2026-12-15) and none is a BT/BLE MAC or baseband header (the `mac`
//!   name hits are `emac_*`/`gmac_*`/`hmac_*`); no `bt_ll`/`ble_ll` path
//!   exists in `hal/esp32s31` either. `components/soc/esp32s31/include/
//!   modem/` holds the same 8 files (syscon/lpcon/widgets/i2c_ana/reg_base
//!   plus structs) — clock/reset/wakeup bits only, no packet, mailbox or
//!   doorbell bits.
//! - Interrupt sources (enum index + 1): `ETS_MODEM_BT_MAC_INTR_SOURCE` 124,
//!   `ETS_MODEM_BT_BB_INTR_SOURCE` 125, `ETS_MODEM_BLE_TIMER_INTR_SOURCE`
//!   129, `ETS_MODEM_BLE_SEC_INTR_SOURCE` 130, `ETS_MODEM_BT_MAC_INT1_
//!   INTR_SOURCE` 133, plus `ETS_MODEM_BT_BB_NMI_INTR_SOURCE` next after
//!   BT_BB (`components/soc/esp32s31/include/soc/interrupts.h`).
//! - Capability bits only: `SOC_BT_SUPPORTED` (`soc_caps.h:141`),
//!   `SOC_BT_CLASSIC_SUPPORTED` (:659), `SOC_BLE_SUPPORTED` (:661),
//!   `SOC_BLE_ISO_SUPPORTED` (:663), `SOC_ESP_NIMBLE_CONTROLLER` (:665) at v6.1.
//!
//! The TRM does not fill the register gap: ESP32-S31 TRM Pre-release v0.2
//! (1,332 pages, 2026-11-18, sha256
//! 87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9 —
//! re-fetched bit-identical 2026-12-13/14/15) lists chapters 1–59 with no
//! Bluetooth/BLE/Wi-Fi/802.15.4 chapter; the LaTeX tree
//! (`espressif/esp-technical-reference-manual-latex`, `ESP32-S31/` dir listing
//! re-checked 2026-12-15) likewise has no BT/Wi-Fi/modem chapter directory.
//! The datasheet (v0.6) describes BLE features functionally, with no
//! register map. Espressif's QEMU fork supports only ESP32/S3/C3 machines
//! and lists Bluetooth unsupported for all of them
//! (`espressif/esp-toolchain-docs`, `qemu/README.md`); sbc-emu's S31 model
//! (HEAD 932065b at the 2026-12-15 audit) has no BT model; Renode has no
//! ESP32-S31 platform. The S31 mask ROM (esp-rom-elfs 20260528,
//! `esp32s31_rev0_rom.elf` sha256
//! a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87)
//! exports no VHCI/BLE function: `nm` finds 0 `vhci` symbols — only the
//! `_data/_bss_start_ble|bredr|btdm|btbbrom` section markers (all collapsed
//! to zero size), `phy_btbb_wifi_bb_cfg2` and the `__call_coex_bt_*`
//! veneers (re-checked 2026-12-15). Corroboration that VHCI interception is
//! the guest-visible seam: Espressif's own emulator (closed binary, public
//! docs) intercepts "the controller's standard VHCI driver" for S31
//! Bluedroid (`espressif/esp-emulator`, `docs/guides/BLE.md`; issue #17
//! logs the pre-fix `hci_driver_host_*` refusal this mount's NimBLE gap
//! mirrors). IDF v6.0 has no esp32s31 soc/bt headers at all (404 at
//! `157174ff40ae4a57013f637a14eeffe6b9064ec6`): S31 support is v6.1-new.
//!
//! Rechecks 2026-12-13/14/15 (IDF master `2ef4b3a9…` then
//! `5b795ce66ff460733a2b44a0c0dae1172a8222a3`, release/v6.1 `f055aa28…`)
//! found no newer register source either; the BTDM library stays a
//! headerless gitlink submodule (`components/bt/controller/lib_esp32s31/
//! esp32s31-bt-lib`, `4498e1bb6f717bca4a40c4c4b095813c13886c04` at v6.1:
//! `libble_app.a`, `libbredr_app.a`, `libbtdm_common.a`, README, NOTICE).
//! Full evidence trail: `docs/evidence/s31-ble-vhci-2026-12-15/README.md`.
//!
//! Classic (BR/EDR) silicon truth, rechecked 2026-12-15: the S31 silicon
//! **has** BR/EDR (it is not BLE-only). ESP32-S31 Series Datasheet
//! Pre-release v0.6 (2026-11-20, sha256
//! 6610f7e625c0769dfe7f43efa2ade590db2e5e90404a982bcc9291914decb243,
//! documentation.espressif.com/esp32-s31_datasheet_en.pdf) features page
//! and §4.3.4 (pp.86-87): BR 1 Mbps, EDR 2/3 Mbps, ACL + SCO/eSCO, voice
//! CVSD/A-law/µ-law/transparent, AFH/channel classification, SSP, E0 and
//! AES-CCM encryption, sniff/role-switch; RF tables 6-16..6-20. IDF
//! `soc_caps.h` agrees at every S31 rev: v6.1 (f055aa28, 2026-12-09)
//! `SOC_BT_CLASSIC_SUPPORTED=1` (:643), v6.1.1 (051e4c4e, 2026-11-13)
//! :657 plus `SOC_ORCA_BREDR_CONTROLLER=1` (:658), master (5b795ce6,
//! 2026-12-14) :669-670; IDF v6.0 has no esp32s31 soc_caps.h at all. The
//! guest stack is Bluedroid Classic on the Orca BR/EDR controller
//! (IDF v6.1.1 programming guide `classic_bt`, esp32s31: GAP/L2CAP/SDP/
//! SPP/A2DP/AVRCP/HFP/HID; examples/bluetooth/bluedroid/classic_bt/
//! {a2dp_sink_stream,a2dp_source,hfp_hf,hfp_ag,bt_discovery} READMEs list
//! Supported Targets ESP32 | ESP32-S31 at v6.1.1), and real-silicon
//! BR/EDR operation on IDF v6.1/v6.1.1 is on record (IDFGH-18856,
//! esp-idf#19556, S31 rev v0.0 inquiry/page fault). The mask ROM agrees
//! only weakly: esp32s31_rev0_rom.elf (sha256
//! a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87)
//! carries zero-size .data_bredr/.bss_bredr sections and no bredr/vhci/
//! hci/sco/a2dp text symbols — the controller ships as app-linked
//! libbredr_app.a, not ROM code. The VHCI guest transport is sourced at
//! IDF source level: `controller/esp32s31/bt.c` (master, 389 lines)
//! selects HCI_TRANSPORT_VHCI when UC_BT_CTRL_HCI_INTERFACE_USE_RAM
//! (the transport Kconfig default), its lifecycle rejects NULL/IDLE-mode
//! cfg with ESP_ERR_INVALID_ARG, `esp_bt_controller_enable` ignores its
//! mode argument (UNUSED(mode)), and both mem_release functions only
//! log and return ESP_OK; `porting_btdm/transport/driver/vhci/
//! hci_driver_standard.c` defines esp_vhci_host_register_callback
//! (ESP_FAIL unless ENABLED), esp_vhci_host_send_packet (drops unless
//! ENABLED) and esp_vhci_host_check_send_available (ENABLED only), over
//! the esp_vhci_host_callback_t in esp_bt.h. What still blocks wiring
//! that transport here is engine-side, not silicon-side: (1) no BT
//! MAC/BB register map (above; modem/reg_base.h at v6.1.1 and master
//! defines only FE/Wi-Fi/timer/ETM/syscon/lpcon windows); (2) the
//! cfg->btdm.bluetooth_mode offset is now sourced for the hooked path
//! (`CONFIG_MODE_OFFSET` below: 180 in the S31-local esp_bt.h structs,
//! whose fields carry no `#if` guards, superseding an earlier common-header
//! measurement); what does not transfer is the classic ESP32/C3
//! mode handling beyond that offset;
//! (3) the trampoline patch locus is unverified — bt_s31.c carries no
//! IRAM_ATTR (suggesting flash placement) but no S31 Classic guest ELF
//! is in tree to confirm esp_bt_controller_init's section, and S31
//! flash sits behind the guest-programmed cache MMU (cache.rs
//! translate is private; SocBus.flash and Cache.flash are separate
//! vecs), so patching needs a new translation helper plus
//! reboot-restore wiring; (4) TX-power ranges are unsourced for S31
//! (esp_bredr_tx_power_range_get in bredr.c reads its table from the
//! closed BB library; no esp_ble_tx_power_* definition sits in the
//! fetched bt_s31.c/bredr.c); (5) no S31 Classic guest fixture exists
//! in tree to prove a trampoline against. Until those close, the
//! host-side BR/EDR session above is the modelled surface and
//! `Soc::function_hooks` stays default for Classic too.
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

/// Offset of `bluetooth_mode` in `esp_bt_controller_config_t` for IDF v6.1
/// S31 builds: 180. The S31 header defines the config locally (not the common
/// `btdm_le.h`/`btdm_bredr.h` structs): anonymous `ble` struct ending in
/// `config_magic` (`components/bt/include/esp32s31/include/esp_bt.h:251-315`,
/// in `esp_bt_controller_config_t` :247-323; 112 bytes, `rtc_freq` u64 at 24,
/// `config_magic` at 108) + `esp_bredr_controller_config_t` (:176-224; 56
/// bytes, `bredr_magic` last at +52) + 12 into `esp_btdm_controller_config_t`
/// (:229-240: `version` 4 + `task_stack_size` 2 + six u8 fields, so
/// `bluetooth_mode` is at 12 and `magic` at 16; 20 bytes). 112+56+12=180.
/// Measured by compiling the verbatim structs (esp_bt.h:176-323, pin
/// `fff9895c`) with riscv32-esp-elf-gcc 15.2.0_20251204: bredr=56, btdm=20,
/// cfg=192; offsets `ble.config_magic`=108, `bredr.bredr_magic`=164,
/// `btdm.version`=168, `btdm.bluetooth_mode`=180, `btdm.magic`=184. No `#if`
/// guards any field of the three structs, so the layout is sdkconfig-
/// independent on this header (the earlier 196 used the common structs'
/// 120/64 sizes, which S31 does not use). Cross-check: the real s31-ble
/// fixture's guest bytes at the init hook (`docs/evidence/s31-ble-fixture/`
/// post-fix section) — magics `0x5a5aa5a5` at +108/+164/+184
/// (`BLE_CONFIG_MAGIC` esp_bt.h:149, `ESP_BREDR_CTRL_CONFIG_MAGIC_VAL` :56,
/// `BTDM_CONFIG_MAGIC_VALUE` :152; set by the defaults at :430/:469/:482),
/// version `0x20260127` at +168 (`BTDM_CONFIG_VERSION` :151), mode 3 at +180
/// (`ESP_BT_MODE_BTDM` :42) — match exactly; byte +196 is 0 (past the
/// 188-byte field end). `bt.c:187-189` rejects IDLE mode with
/// `ESP_ERR_INVALID_ARG`, which the shared hook replicates via this offset.
pub const CONFIG_MODE_OFFSET: u32 = 180;

/// Packet-buffer home for the trampoline on this chip: `(address, size)` at the start of
/// the emulator-modeled scratch page above HP SRAM (`bus.rs` `VHCI_SCRATCH_BASE`/
/// `VHCI_SCRATCH_SIZE`), supplied through `Abi::vhci_buffer` because the guest
/// `_bt_controller_bss` span cannot hold the 512-byte buffer. Evidence (fixture
/// `esp32s31/firmware/s31-ble{,-merged}.bin` + `s31-ble-symbols.elf`, sha256
/// ad796b72…/a1e14655…; mask ROM `esp32s31_rev0_rom.elf` a52ad751…; the fixture's own
/// `heap_init` serial, `docs/evidence/s31-ble-fixture/`):
///
/// - The span really is unusable: `_bt_controller_bss_start` 0x2f01f1d4 to `_end`
///   0x2f01f200 is 44 bytes (ten `r_sym_bt_*`), ending exactly at `_heap_start`;
///   the app image's DRAM segments end at 0x2f01b338 with BSS to 0x2f01f200, and the
///   controller pools are heap-allocated (`btdm_osal_elem_mempool_init`), so writing
///   512 bytes at the span start would overwrite the first heap bytes (pools) — rejected,
///   as are shrinking to the span (a 44-byte staging area cannot hold a real HCI event).
/// - No in-SRAM address is provably free either: the guest registers heap regions
///   `0x2f01f200 + 0x5bdb0` (to 0x2f07afb0), `0x2f07afb0 + 0x41c0` (to 0x2f07f170) and
///   RTCRAM `0x2e000000 + 0x7fe8` — together covering every remaining HP SRAM candidate
///   and the LP RAM top (the ROM link's stack reserve `0x2f07a600..0x2f07e600` and ROM
///   data above it included) — so any fixed in-SRAM buffer sits inside a region guest
///   `malloc` may hand out. LP RAM is additionally guest IPC with the LP core.
/// - The scratch page at `0x2f080000` sits above HP SRAM (`0x2f000000..0x2f080000`,
///   `bus.rs` `SRAM_BASE`/`SRAM_SIZE`, `docs/esp32s31.md`) and far below the mask ROM
///   (`0x2f800000`): no guest linker segment, heap region, stack or ROM section can
///   target it, for this fixture or any other S31 link. It is modeled RAM like the
///   trampoline code is emulator-placed: guest-readable via the bus `memory` paths,
///   persistent in `S31Bus::vhci_scratch`, and refused to instruction fetch and ELF
///   segment loads (`bus.rs`), so silicon's SRAM-top faults hold everywhere else.
pub const VHCI_BUFFER: (u32, u32) = (crate::bus::VHCI_SCRATCH_BASE, 512);

use crate::bus::{SRAM_BASE, VHCI_SCRATCH_BASE, VHCI_SCRATCH_SIZE};
use crate::soc::SocBus;
use emu_core::Bus;
use esp_soc::ble::vhci::{Abi, Ble, VhciBus};

pub fn intercept(cpu: &mut riscv_rv32::Cpu, bus: &mut SocBus) -> bool {
    esp_soc::ble::vhci::intercept(cpu, bus, |cpu, pc| {
        cpu.pc = pc;
        cpu.insn_count += 1;
        cpu.retired_count += 1;
        cpu.cycle_count += 1;
    })
}

impl VhciBus for SocBus {
    fn abi() -> Abi {
        Abi {
            code: CODE,
            // HP SRAM plus the modeled VHCI scratch page above it (contiguous), so the
            // override home validates as RAM; silicon SRAM itself stays `SRAM_SIZE`.
            ram: SRAM_BASE..VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32,
            hz: crate::periph::CPU_HZ,
            config_mode: Some(CONFIG_MODE_OFFSET),
            // No sourced TX-power error/ISO semantics on this chip (see header).
            tx_power: None,
            vhci_buffer: Some(VHCI_BUFFER),
        }
    }
    fn ble(&mut self) -> &mut Ble { &mut self.inner.ble }
    fn valid_callback(&mut self, pc: u32) -> bool { pc & 1 == 0 && self.fetch(pc).is_ok() }
    fn flash_offset(&mut self, pc: u32) -> Option<usize> { self.inner.cache.flash_offset(pc) }
    fn ble_debug(&self) -> bool { self.debug.has("ble") }
}

/// Machine-clock advance for the tick path (`soc.rs`): paced session
/// completions fire on emulated time, logged like the hook path does.
pub fn advance(ble: &mut Ble, cycles: u64) {
    if ble.hooks.is_empty() { return; }
    ble.session.advance_to(cycles);
    for line in ble.session.drain_log() {
        ble.lines.note(format!("t={:.6}s {line}", cycles as f64 / crate::periph::CPU_HZ as f64));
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

// RV32IMC trampoline: create task, poll VHCI, call the guest callback, delay one tick.
// Same emulator-injected code layout as the C3 mount (INIT/TASK/POLL/CREATED in
// `esp_soc::ble::vhci`); it is our code, not a chip register transplant.
const CODE: &[u8] = &[
    0x41, 0x11, 0x06, 0xc6, 0x01, 0x00, 0x01, 0x00, 0x97, 0x02, 0x00, 0x00, 0x03, 0xa3, 0xc2, 0xfc, 0x03, 0xa5,
    0x02, 0xfd, 0x83, 0xa5, 0x42, 0xfd, 0x03, 0xa6, 0x82, 0xfe, 0x81, 0x46, 0x5d, 0x47, 0x81, 0x47, 0x01, 0x48,
    0x02, 0x93, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x97, 0x02, 0x00, 0x00, 0x03, 0xa3,
    0x82, 0xfb, 0x02, 0x93, 0xb2, 0x40, 0x41, 0x01, 0x82, 0x80, 0x97, 0x02, 0x00, 0x00, 0x03, 0xa3, 0x42, 0xfa,
    0x02, 0x93, 0x19, 0xc9, 0x2a, 0x83, 0x01, 0x00, 0x97, 0x02, 0x00, 0x00, 0x03, 0xa5, 0xc2, 0xf9, 0x0c, 0x41,
    0x41, 0x05, 0x02, 0x93, 0xcd, 0xb7, 0x05, 0x45, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x97, 0x02, 0x00, 0x00,
    0x03, 0xa3, 0x82, 0xf7, 0x02, 0x93, 0xf9, 0xb7, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x82, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x82, 0x80,
];

#[cfg(test)]
mod tests {
    use super::*;
    use emu_core::Core;
    use esp_soc::ble::vhci::{install, TASK};
    use riscv_rv32::Cpu;
    use std::collections::HashMap;

    const INVALID_ARG: u32 = 0x102;
    // Flash VA page 0 (32 KiB pages, phys 0), symbols at +0x1000 like an IDF app's IROM.
    const BASE: u32 = 0x4000_1000;
    const RETURN: u32 = SRAM_BASE + 0x6_0000;
    const SEND_CB: u32 = SRAM_BASE + 0x3_0000;
    const RECV_CB: u32 = SRAM_BASE + 0x3_1000;
    const CONFIG: u32 = SRAM_BASE + 0x1000;
    const DATA: u32 = SRAM_BASE + 0x2000;

    fn fixture() -> (SocBus, HashMap<String, u32>) {
        let mut bus = SocBus::new(1 << 20, [0; 6]);
        // Program flash MMU page 0 as boot_app does (32 KiB page, phys page 0),
        // and open the SPI0 AXI bit so flash fetches pass the MSPI gate.
        bus.write32(crate::cache::FLASH_MMU + 0x384, 3 << 3).unwrap();
        bus.write32(crate::cache::FLASH_MMU + 0x3c, 0x4000_0001).unwrap();
        bus.write32(crate::cache::FLASH_MMU + 0x380, 0).unwrap();
        bus.write32(crate::cache::FLASH_MMU + 0x37c, 1 << 12).unwrap(); // valid | physical page 0
        let mut dummy = vec![0u8; 16];
        bus.inner.mspi.write(0, 0x3c, 1, &mut dummy).unwrap();
        let symbols: HashMap<String, u32> = [
            ("esp_bt_controller_init", BASE),
            ("xTaskCreatePinnedToCore", BASE + 0x400),
            ("vTaskDelay", BASE + 0x500),
            ("esp_bt_controller_get_status", BASE + 0x600),
            ("esp_bt_controller_enable", BASE + 0x610),
            ("esp_vhci_host_check_send_available", BASE + 0x620),
            ("esp_vhci_host_send_packet", BASE + 0x630),
            ("esp_vhci_host_register_callback", BASE + 0x640),
            ("_bt_controller_bss_start", SRAM_BASE + 0x2_0000),
            ("_bt_controller_bss_end", SRAM_BASE + 0x2_1000),
        ]
        .into_iter()
        .map(|(n, a)| (n.into(), a))
        .collect();
        for &pc in symbols.values().filter(|&&pc| pc >= BASE) {
            bus.write_flash((pc - crate::cache::FLASH_VADDR) as usize, &[0x82, 0x80]).unwrap();
        }
        for pc in [SEND_CB, RECV_CB] { bus.load_bytes(pc, &[0x82, 0x80]).unwrap(); }
        // Default BTDM config: bluetooth_mode (3) at CONFIG_MODE_OFFSET.
        bus.load_bytes(CONFIG + CONFIG_MODE_OFFSET, &[3]).unwrap();
        bus.inner.ble.enable(&symbols, 0x400, &<SocBus as VhciBus>::abi()).unwrap();
        (bus, symbols)
    }

    fn caller(pc: u32, arg: u32) -> Cpu {
        let mut cpu = Cpu::new_esp32s31();
        cpu.pc = pc;
        cpu.x[2] = SRAM_BASE + 0x7_0000;
        cpu.x[1] = RETURN;
        cpu.x[10] = arg;
        cpu
    }

    /// Drive a `Cpu` parked at the init hook through the trampoline's task
    /// creation, like the C3 fixture: intercepts hooks, stubs the create call.
    fn run_init(bus: &mut SocBus, cpu: &mut Cpu) {
        for _ in 0..100 {
            if cpu.pc == RETURN { break; }
            if cpu.pc == bus.inner.ble.create {
                let args: Vec<u32> = (0..6).map(|n| cpu.arg(bus, n)).collect();
                assert_eq!(args, [BASE + TASK, bus.inner.ble.buffer + 4, 4096, 0, 23, 0]);
                assert_eq!(cpu.arg(bus, 6), 0);
                cpu.return_from_stub(bus, 1);
            } else if !intercept(cpu, bus) {
                let stepped = cpu.step(bus);
                assert!(stepped.trap().is_none(), "trap {stepped:?} at pc {:#x}", cpu.pc);
            }
        }
        assert_eq!(cpu.pc, RETURN);
    }

    #[test]
    fn trampoline_creates_guest_task_and_enable_takes_the_config_mode() {
        let (mut bus, symbols) = fixture();
        let mut cpu = caller(BASE, CONFIG);
        assert!(intercept(&mut cpu, &mut bus));
        run_init(&mut bus, &mut cpu);
        assert_eq!(cpu.x[10], 0, "init returns ESP_OK");
        assert_eq!((bus.inner.ble.status, bus.inner.ble.mode), (1, 3), "BTDM from the config");
        assert!(bus.inner.ble.task_created);
        // esp_bt.h: the enable mode must equal the config's (`esp_bt_controller_enable(3)`).
        let call = |bus: &mut SocBus, pc: u32, arg: u32| {
            let mut cpu = caller(pc, arg);
            assert!(intercept(&mut cpu, bus));
            cpu.x[10]
        };
        for mode in [1u32, 2] {
            assert_eq!(call(&mut bus, symbols["esp_bt_controller_enable"], mode), INVALID_ARG, "enable {mode}");
            assert_eq!(bus.inner.ble.status, 1);
        }
        assert_eq!(call(&mut bus, symbols["esp_bt_controller_enable"], 3), 0);
        assert_eq!(bus.inner.ble.status, 2);
        let hooks = bus.inner.ble.hooks.clone();
        bus.inner.ble.reset(0, crate::periph::CPU_HZ);
        assert_eq!(bus.inner.ble.status, 0);
        assert!(!bus.inner.ble.task_created);
        assert_eq!(bus.inner.ble.hooks, hooks, "the mount stays armed across a guest reset");
    }

    #[test]
    fn init_refuses_a_null_or_idle_mode_config() {
        let (mut bus, _) = fixture();
        let mut cpu = caller(BASE, 0);
        assert!(intercept(&mut cpu, &mut bus));
        assert_eq!(cpu.x[10], INVALID_ARG, "NULL cfg (bt.c: cfg == NULL)");
        let idle = SRAM_BASE + 0x1800; // zeroed: bluetooth_mode == ESP_BT_MODE_IDLE
        let mut cpu = caller(BASE, idle);
        assert!(intercept(&mut cpu, &mut bus));
        assert_eq!(cpu.x[10], INVALID_ARG, "IDLE mode (bt.c rejects it)");
        assert_eq!(bus.inner.ble.status, 0);
    }

    /// The real s31-ble fixture's config bytes at the init hook
    /// (`docs/evidence/s31-ble-fixture/` post-fix section): magics
    /// `0x5a5aa5a5` at +108/+164/+184, btdm version `0x20260127` at +168,
    /// mode 3 at +180, byte +196 = 0. Init must take mode 3 from +180 (the
    /// stale 196 read IDLE and returned ESP_ERR_INVALID_ARG); the same
    /// image with the mode byte zeroed is still refused as IDLE, so the
    /// magics alone never pass. Offsets are `CONFIG_MODE_OFFSET`'s header
    /// derivation (esp_bt.h:176-323 at pin `fff9895c`), pinned literally
    /// here so a future const change fails loudly.
    #[test]
    fn fixture_shaped_config_bytes_take_their_mode_at_180() {
        assert_eq!(CONFIG_MODE_OFFSET, 180);
        const MAGIC: u32 = 0x5a5a_a5a5;
        let (mut bus, _) = fixture();
        let guest = |bus: &mut SocBus, base: u32, mode: u8| {
            for off in [108u32, 164, 184] {
                bus.load_bytes(base + off, &MAGIC.to_le_bytes()).unwrap();
            }
            bus.load_bytes(base + 168, &0x2026_0127u32.to_le_bytes()).unwrap();
            bus.load_bytes(base + 180, &[mode]).unwrap();
            assert_eq!(bus.read8_unpriced(base + 196).unwrap(), 0, "byte +196 stays 0, as in the guest dump");
        };
        // IDLE control: magics present, mode byte 0 -> refused (bt.c:187-189).
        let idle = SRAM_BASE + 0x2800;
        guest(&mut bus, idle, 0);
        let mut cpu = caller(BASE, idle);
        assert!(intercept(&mut cpu, &mut bus));
        assert_eq!(cpu.x[10], INVALID_ARG, "IDLE mode despite the magics");
        assert_eq!(bus.inner.ble.status, 0);
        // Fixture image: mode 3 at +180 -> init succeeds through the trampoline.
        let good = SRAM_BASE + 0x2_8000;
        guest(&mut bus, good, 3);
        let mut cpu = caller(BASE, good);
        assert!(intercept(&mut cpu, &mut bus));
        run_init(&mut bus, &mut cpu);
        assert_eq!(cpu.x[10], 0, "init returns ESP_OK");
        assert_eq!((bus.inner.ble.status, bus.inner.ble.mode), (1, 3), "BTDM read at +180");
    }

    #[test]
    fn guest_task_calls_receive_and_send_ready_then_delays() {
        let (mut bus, _) = fixture();
        install(&mut bus).unwrap();
        bus.inner.ble.status = 2;
        bus.inner.ble.callbacks = [SEND_CB, RECV_CB];
        bus.inner.ble.send_ready = true;
        bus.inner.ble.session.send(&[1, 3, 12, 0]);
        let mut cpu = caller(BASE + TASK, 0);
        let (mut received, mut ready, mut delayed) = (false, false, false);
        for _ in 0..100 {
            if cpu.pc == RECV_CB {
                let (ptr, len) = (cpu.arg(&mut bus, 0), cpu.arg(&mut bus, 1));
                let bytes: Vec<u8> = (0..len).map(|i| bus.read8_unpriced(ptr + i).unwrap()).collect();
                assert_eq!(bytes, [4, 14, 4, 1, 3, 12, 0], "HCI Reset Command Complete");
                cpu.return_from_stub(&mut bus, 0);
                received = true;
            } else if cpu.pc == SEND_CB {
                assert!(delayed, "host must run after receiving a packet");
                cpu.return_from_stub(&mut bus, 0);
                ready = true;
            } else if cpu.pc == bus.inner.ble.delay {
                assert_eq!(cpu.arg(&mut bus, 0), 1);
                delayed = true;
                if ready { break; }
                cpu.return_from_stub(&mut bus, 0);
            } else if !intercept(&mut cpu, &mut bus) {
                let stepped = cpu.step(&mut bus);
                assert!(stepped.trap().is_none(), "trap {stepped:?} at pc {:#x}", cpu.pc);
            }
        }
        assert!(received && ready && delayed);
    }

    /// The VHCI trio: callback registration, send-available follows the
    /// ENABLED state, and a guest H4 packet reaches the session.
    #[test]
    fn vhci_register_available_and_send_packet() {
        let (mut bus, symbols) = fixture();
        let call = |bus: &mut SocBus, pc: u32, arg: u32| {
            let mut cpu = caller(pc, arg);
            assert!(intercept(&mut cpu, bus));
            cpu.x[10]
        };
        let avail = symbols["esp_vhci_host_check_send_available"];
        assert_eq!(call(&mut bus, avail, 0), 0, "not available before enable");
        let table = SRAM_BASE + 0x2400;
        bus.load_bytes(table, &SEND_CB.to_le_bytes()).unwrap();
        bus.load_bytes(table + 4, &RECV_CB.to_le_bytes()).unwrap();
        assert_eq!(call(&mut bus, symbols["esp_vhci_host_register_callback"], table), 0);
        assert_eq!(bus.inner.ble.callbacks, [SEND_CB, RECV_CB]);
        bus.inner.ble.status = 2;
        assert_eq!(call(&mut bus, avail, 0), 1, "available once ENABLED");
        bus.load_bytes(DATA, &[1, 3, 12, 0]).unwrap();
        let mut cpu = caller(symbols["esp_vhci_host_send_packet"], DATA);
        cpu.x[11] = 4;
        assert!(intercept(&mut cpu, &mut bus));
        assert_eq!(bus.inner.ble.session.pop_packet(), Some(vec![4, 14, 4, 1, 3, 12, 0]), "Reset answered");
    }

    /// Builds without the standard VHCI driver (NimBLE host, UART HCI, or no
    /// BTDM controller BSS in the link) are refused by symbol name.
    #[test]
    fn missing_vhci_symbols_are_rejected_by_name() {
        let (mut bus, mut symbols) = fixture();
        symbols.remove("esp_vhci_host_send_packet");
        let err = bus.inner.ble.enable(&symbols, 0x400, &<SocBus as VhciBus>::abi()).unwrap_err();
        assert!(err.contains("esp_vhci_host_send_packet"), "{err}");
        let (mut bus, mut symbols) = fixture();
        symbols.remove("_bt_controller_bss_start");
        let err = bus.inner.ble.enable(&symbols, 0x400, &<SocBus as VhciBus>::abi()).unwrap_err();
        assert!(err.contains("_bt_controller_bss_start"), "{err}");
    }

    /// The real IDF v6.1 S31 link shape (s31-ble fixture): a 44-byte
    /// `_bt_controller_bss` ending at `_heap_start`. Enable succeeds through
    /// the `Abi` override home at `VHCI_BUFFER`, install names the task
    /// there, a Reset round-trips through it (length at +0, packet at +16),
    /// and the guest span bytes stay untouched. The same symbols under a
    /// `None` override — every other chip's `Abi` — keep the old refusal,
    /// and an override outside DRAM is refused by name.
    #[test]
    fn controller_bss_44b_span_uses_the_override_buffer() {
        const BSS: u32 = 0x2f01_f1d4;
        const HEAP: u32 = 0x2f01_f200;
        let (mut bus, mut symbols) = fixture();
        symbols.insert("_bt_controller_bss_start".into(), BSS);
        symbols.insert("_bt_controller_bss_end".into(), HEAP);
        let abi = <SocBus as VhciBus>::abi();
        let none_abi = Abi { code: abi.code, ram: abi.ram.clone(), hz: abi.hz, config_mode: abi.config_mode, tx_power: abi.tx_power, vhci_buffer: None };
        let err = bus.inner.ble.enable(&symbols, 0x400, &none_abi).unwrap_err();
        assert!(err.contains("BLE controller BSS is too small or outside DRAM"), "{err}");
        bus.inner.ble.enable(&symbols, 0x400, &abi).unwrap();
        assert_eq!(bus.inner.ble.buffer, VHCI_BUFFER.0, "buffer lives at the override home, not the span");
        install(&mut bus).unwrap();
        let name: Vec<u8> = (0..5).map(|i| bus.read8_unpriced(VHCI_BUFFER.0 + 4 + i).unwrap()).collect();
        assert_eq!(name, b"vhci\0", "task name written at override+4");
        assert!((0..HEAP - BSS).all(|i| bus.read8_unpriced(BSS + i).unwrap() == 0), "guest span (heap head) untouched");
        bus.inner.ble.status = 2;
        bus.inner.ble.callbacks = [SEND_CB, RECV_CB];
        bus.inner.ble.session.send(&[1, 3, 12, 0]);
        let mut cpu = caller(bus.inner.ble.init + esp_soc::ble::vhci::POLL, 0);
        assert!(intercept(&mut cpu, &mut bus));
        assert_eq!(cpu.x[10], RECV_CB, "poll returns the receive callback");
        assert_eq!(bus.read32_unpriced(VHCI_BUFFER.0).unwrap(), 7, "packet length at override+0");
        let packet: Vec<u8> = (0..7).map(|i| bus.read8_unpriced(VHCI_BUFFER.0 + 16 + i).unwrap()).collect();
        assert_eq!(packet, [4, 14, 4, 1, 3, 12, 0], "HCI Reset Command Complete at override+16");
        let bad_abi = Abi { code: abi.code, ram: abi.ram.clone(), hz: abi.hz, config_mode: abi.config_mode, tx_power: abi.tx_power, vhci_buffer: Some((VHCI_SCRATCH_BASE + VHCI_SCRATCH_SIZE as u32, 512)) };
        let err = bus.inner.ble.enable(&symbols, 0x400, &bad_abi).unwrap_err();
        assert!(err.contains("BLE VHCI buffer override is misaligned, undersized or outside DRAM"), "{err}");
    }

    /// HCI Reset (0x0c03) answered with its Command Complete, then the host
    /// script's connect brings the peer link up on handle 1 and disconnect
    /// ends it — the session-level shape of the C6 mount's HCI tests.
    #[test]
    fn hci_reset_and_host_connect_disconnect() {
        let (mut bus, _) = fixture();
        bus.inner.ble.session.send(&[1, 3, 12, 0]);
        assert_eq!(bus.inner.ble.session.pop_packet(), Some(vec![4, 14, 4, 1, 3, 12, 0]), "Reset: Command Complete");
        bus.inner.ble.session.send(&[1, 0x0a, 0x20, 1, 1]);
        bus.inner.ble.command("connect", 0, crate::periph::CPU_HZ).unwrap();
        assert_eq!(bus.inner.ble.session.conn_handle(), Some(1));
        bus.inner.ble.command("disconnect", 0, crate::periph::CPU_HZ).unwrap();
        assert_eq!(bus.inner.ble.session.conn_handle(), None);
        assert!(!bus.inner.ble.session.is_connected());
    }

    /// BR/EDR over the same session: Create Connection is paced — Command
    /// Status at once, no Connection Complete and no live link before
    /// `PAGING_DELAY` controller cycles, then completion on handle 1; a
    /// Disconnect clears it and a second one answers status 2.
    #[test]
    fn bredr_create_connection_is_paced_and_disconnect_clears_it() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let (mut bus, _) = fixture();
        let session = &mut bus.inner.ble.session;
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        session.send(&create);
        assert_eq!(session.pop_packet(), Some(vec![4, 15, 4, 0, 1, 5, 4]), "command status at once");
        assert_eq!(session.pop_packet(), None, "no Connection Complete at the command's cycle");
        assert_eq!(session.conn_handles(), Vec::<u16>::new(), "not live while paging");
        session.advance_to(esp_soc::ble::PAGING_DELAY - 1);
        assert_eq!(session.pop_packet(), None, "no Connection Complete before the due cycle");
        session.advance_to(esp_soc::ble::PAGING_DELAY);
        let mut complete = vec![4, 3, 13, 0, 1, 0];
        complete.extend_from_slice(&PEER);
        complete.extend_from_slice(&[1, 0, 0, 0]);
        assert_eq!(session.pop_packet(), Some(complete), "Connection Complete at the due cycle");
        assert_eq!(session.conn_handles(), [1], "live link on handle 1");
        session.send(&[1, 6, 4, 3, 1, 0, 0x13]); // HCI Disconnect (0x0406)
        assert_eq!(session.pop_packet(), Some(vec![4, 15, 4, 0, 1, 6, 4]), "disconnect status 0");
        assert_eq!(session.pop_packet(), Some(vec![4, 5, 4, 0, 1, 0, 0x13]));
        assert_eq!(session.conn_handles(), Vec::<u16>::new(), "conn cleared");
        session.send(&[1, 6, 4, 3, 1, 0, 0x13]);
        assert_eq!(session.pop_packet(), Some(vec![4, 15, 4, 2, 1, 6, 4]), "dead handle: status 2");
    }

    /// Inquiry is paced too: Command Status at once, the Inquiry Result for
    /// the virtual peer only at `INQUIRY_RESULT_DELAY`.
    #[test]
    fn bredr_inquiry_result_waits_for_controller_cycles() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let (mut bus, _) = fixture();
        let session = &mut bus.inner.ble.session;
        session.send(&[1, 1, 4, 5, 0x33, 0x8b, 0x9e, 8, 1]); // HCI Inquiry (0x0401)
        assert_eq!(session.pop_packet(), Some(vec![4, 15, 4, 0, 1, 1, 4]), "command status at once");
        assert_eq!(session.pop_packet(), None, "no result at the command's cycle");
        session.advance_to(esp_soc::ble::INQUIRY_RESULT_DELAY - 1);
        assert_eq!(session.pop_packet(), None, "no result before the due cycle");
        session.advance_to(esp_soc::ble::INQUIRY_RESULT_DELAY);
        let mut result = vec![4, 2, 13, 1];
        result.extend_from_slice(&PEER);
        result.extend_from_slice(&[0, 0, 0, 0, 0x60, 0x00]);
        assert_eq!(session.pop_packet(), Some(result), "result at the due cycle");
        assert_eq!(session.pop_packet(), None);
    }

    /// The host SCO seam refuses before the link is up and while paging,
    /// delivers an intact H4 type-3 packet on the established link, and
    /// refuses again under HCI forwarding.
    #[test]
    fn host_sco_push_delivers_only_on_an_established_link() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let (mut bus, _) = fixture();
        assert!(!host_sco_push(&mut bus.inner.ble, 1, &[9, 9, 9]), "no link yet");
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        bus.inner.ble.session.send(&create);
        assert!(!host_sco_push(&mut bus.inner.ble, 1, &[9, 9, 9]), "still paging");
        bus.inner.ble.session.advance_to(esp_soc::ble::PAGING_DELAY);
        while bus.inner.ble.session.pop_packet().is_some() {}
        assert!(!host_sco_push(&mut bus.inner.ble, 2, &[9, 9, 9]), "dead handle");
        assert!(!host_sco_push(&mut bus.inner.ble, 1, &[]), "empty payload");
        assert!(host_sco_push(&mut bus.inner.ble, 1, &[9, 9, 9]));
        assert_eq!(bus.inner.ble.session.pop_packet(), Some(vec![3, 1, 0, 3, 9, 9, 9]), "type-3 packet intact");
        bus.inner.ble.session.forward_hci_mode(1);
        assert!(!host_sco_push(&mut bus.inner.ble, 1, &[9, 9, 9]), "forwarding owns type 3");
    }

    /// SCO from the guest side is routed to the peer on an established link
    /// (and not echoed back); SCO while paging, with a mismatched length,
    /// or on a dead handle reaches nobody.
    #[test]
    fn bredr_guest_sco_reaches_the_peer_and_bad_packets_are_rejected() {
        const PEER: [u8; 6] = [2, 0, 0, 0x49, 0x53, 2];
        let (mut bus, _) = fixture();
        let session = &mut bus.inner.ble.session;
        let mut create = vec![1, 5, 4, 13];
        create.extend_from_slice(&PEER);
        create.extend_from_slice(&[0xcc, 0x18, 0, 0, 0, 0, 1]);
        session.send(&create);
        assert_eq!(session.pop_packet(), Some(vec![4, 15, 4, 0, 1, 5, 4]));
        session.send(&[3, 1, 0, 3, 9, 9, 9]);
        assert!(session.drain_log().iter().any(|l| l.contains("invalid SCO")), "SCO while paging is rejected");
        session.advance_to(esp_soc::ble::PAGING_DELAY);
        while session.pop_packet().is_some() {}
        session.drain_log();
        session.send(&[3, 1, 0, 3, 9, 9, 9]);
        assert_eq!(session.pop_packet(), None, "guest SCO is not echoed to the guest");
        assert!(session.drain_log().iter().any(|l| l == "sco handle=0x0001 len=3 data=090909"), "peer received the guest SCO");
        session.send(&[3, 1, 0, 4, 9, 9, 9]);
        assert!(session.drain_log().iter().any(|l| l.contains("invalid SCO")), "length byte must match");
        session.send(&[3, 2, 0, 1, 7]);
        assert!(session.drain_log().iter().any(|l| l.contains("invalid SCO")), "dead handle rejected");
        assert_eq!(session.conn_handles(), [1], "link survives SCO rejects");
    }

    /// A reset ends the session's links (and reports them) but keeps the
    /// mount armed, like the C6 mount keeps its hooks across a guest reset.
    #[test]
    fn reset_ends_links_and_keeps_the_mount_armed() {
        let (mut bus, _) = fixture();
        bus.inner.ble.session.send(&[1, 0x0a, 0x20, 1, 1]);
        bus.inner.ble.command("connect", 0, crate::periph::CPU_HZ).unwrap();
        assert_eq!(bus.inner.ble.session.conn_handle(), Some(1));
        bus.inner.ble.reset(0, crate::periph::CPU_HZ);
        assert!(!bus.inner.ble.hooks.is_empty(), "still armed after reset");
        assert_eq!(bus.inner.ble.session.conn_handle(), None);
        assert!(bus.inner.ble.command("connect", 0, crate::periph::CPU_HZ).is_ok(), "still armed after reset");
    }
}
