# ESP32-S31 Bluetooth LE guest transport — VHCI evidence (2026-12-15)

Decision: **implemented the VHCI packet seam** (`esp32s31/src/ble.rs` now mounts
the shared `esp_soc::ble::vhci::Ble` like the C3/S3/classic mounts). The BT
modem **register map remains unsourced** and unmodelled; no register, mailbox,
FIFO or doorbell behaviour was invented. NimBLE-host and UART-HCI guests and
`esp_ble_tx_power_*` are not hooked (below).

## Positive contract (primary, IDF v6.1)

Checked in a sparse checkout of `espressif/esp-idf` `release/v6.1`
`f055aa2808c74600d73215977dc53365f2b4010d` (the repo pin
`fff9895c82d744c7237be8847347bdd1b07c6643` agrees on these items):

| Contract piece | Source |
| --- | --- |
| `esp_vhci_host_callback_t` (`notify_host_send_available`, `notify_host_recv`), `esp_vhci_host_check_send_available`, `esp_vhci_host_send_packet(uint8_t*, uint16_t)`, `esp_vhci_host_register_callback` | `components/bt/include/esp32s31/include/esp_bt.h:329-357` |
| Open implementation of the trio (register stores callback and requires `ESP_BT_CONTROLLER_STATUS_ENABLED`; send requires ENABLED, non-NULL, non-zero len; available == ENABLED) | `components/bt/porting_btdm/transport/driver/vhci/hci_driver_standard.c:301-334` |
| Standard vs NimBLE driver selection (RAM interface) | `components/bt/porting_btdm/CMakeLists.txt:33-41` |
| HCI interface choice defaults to RAM/VHCI | `components/bt/porting_btdm/transport/Kconfig.in:7-13` |
| `esp_bt_controller_init`/`_enable` (mode argument unused in bt.c), `hci_transport_init(BT_HCI_TRANSPORT_MODE)` with `HCI_TRANSPORT_VHCI` under RAM | `components/bt/controller/esp32s31/bt.c:35,184,287,314-318` |
| `_bt_controller_bss_start`/`_end` for `libbtdm_app.a` (`SURROUND(bt_controller_bss)`) | `components/bt/controller/linker_rw_bt_controller.lf:7-14,31-37` |
| Config struct layout for the mode byte (offset 196, measured) | `esp_bt.h:125-151`; `components/bt/include/common/btdm_le.h:222-315`; `btdm_bredr.h:105-162`; `soc_caps.h:659,663`; `components/bt/controller/esp32s31/Kconfig.in:7-9` |

Mode offset measurement (2026-12-15): the three structs extracted from the
v6.1 headers above were compiled with `riscv32-esp-elf-gcc`
(esp-14.2.0_20260121) and array sizes read with `nm -S`:
`esp_bt_ctrl_le_config_t` = 120 (ISO pointer at 112, `rtc_freq` at 24),
`esp_bt_ctrl_bredr_config_t` = 64, `bluetooth_mode` at +12 in
`esp_bt_ctrl_btdm_config_t`, combined offset **196**. Recompiled without the
`UC_BT_CTRL_LE_SUPPORT_MEM_RES` fields: still 120/196 (fields fall in padding
before the ISO pointer).

Corroboration (secondary): Espressif's own emulator intercepts the same seam —
`espressif/esp-emulator` `docs/guides/BLE.md` ("Bluedroid on ESP32-S31 (its
BTDM controller's standard VHCI driver is intercepted the same way)"), repo
tree `d145c96d921c1cdcde8d3329eb18a24797b55f71` (docs/tools/test_apps only, no
emulator source); issue #17 (2026-10-03…09) logs the pre-fix refusal
(`BTDM controller without the NimBLE transport (hci_driver_host_*) is not
modelled`) and the maintainer's fix in a later release.

## Negative register evidence (re-verified 2026-12-15)

| Source | Version/commit | Result |
| --- | --- | --- |
| IDF soc headers | v6.1 `f055aa28…`, master `5b795ce66ff460733a2b44a0c0dae1172a8222a3` (`git ls-remote` 2026-12-15) | `components/soc/esp32s31/register/soc/` = 201 files, no BT/BLE MAC/BB header (`mac` hits: `emac_*`, `gmac_*`, `hmac_*`, `bitscrambler_*`); no `bt_ll`/`ble_ll` under `hal/esp32s31`; `include/modem/` = same 8 files; `include/modem/reg_base.h` (25 lines) defines `MODEM_BASE 0x20100000` and FE/Wi-Fi/timer/syscon/lpcon windows only |
| IDF v6.0 | `release/v6.0` `157174ff40ae4a57013f637a14eeffe6b9064ec6` | No `components/soc/esp32s31/**` or `components/bt/**/esp32s31/**` paths (404): S31 support is v6.1-new |
| TRM | Pre-release v0.2, 2026-11-18, https://documentation.espressif.com/esp32-s31_technical_reference_manual_en.pdf | Chapter list 1–59, no Bluetooth/BLE/Wi-Fi/802.15.4 chapter (prior bit-identical re-fetches: sha256 `87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9`) |
| TRM LaTeX | `espressif/esp-technical-reference-manual-latex` `26855e24e42e69dae1f836a4883049ad381ee505` (2026-12-14) | `git ls-tree ESP32-S31/`: no BT/BLE/Wi-Fi/radio/modem chapter directory |
| Datasheet | v0.6 pre-release, https://documentation.espressif.com/esp32-s31_datasheet_en.pdf | BLE features functionally; no register map |
| Mask ROM | esp-rom-elfs 20260528 `esp32s31_rev0_rom.elf`, sha256 `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87` (matches `tools/fetch-rom-elfs.sh`), `riscv32-esp-elf-nm` | 4194 symbols, 0 `vhci`; only `_data/_bss_start|end_{ble,bredr,btdm,btdm_common,bt_porting,btbbrom}` markers at collapsed zero-size ranges, `phy_btbb_wifi_bb_cfg2`, `__call_coex_bt_{request,release}` |
| QEMU | `espressif/qemu` releases (esp-develop-9.2.2-20261109); `espressif/esp-toolchain-docs` `qemu/README.md` | Machines ESP32/S3/C3 only; Bluetooth unsupported (❌ all targets); no S31 machine |
| sbc-emu | HEAD `932065b` (2026-12-15 audit in `esp32s31/src/ble.rs` history) | No BT model in its esp32s31 sources (`bluetooth\|vhci` 0 hits) |
| Renode | renode.readthedocs.io supported boards; `mithro/renode-espemu` status doc | No ESP32-S31 platform; ESP32 effort core-only |
| Zephyr | `zephyrproject-rtos/zephyr` board `esp32s31_function_coreboard`; `drivers/bluetooth/hci/hci_esp32.c` | Board exists; HCI driver guards ESP32/S3/C3 series — corroborates VHCI packet use, no register evidence |
| BTDM binary lib | gitlink `components/bt/controller/lib_esp32s31/esp32s31-bt-lib` @ `4498e1bb6f717bca4a40c4c4b095813c13886c04` (v6.1) | 5 entries (`libble_app.a`, `libbredr_app.a`, `libbtdm_common.a`, README, NOTICE), no headers. Closed binary alone is not a register map; the open transport layer above is what was implemented against |

Sourced register-adjacent facts that remain true and are cited in `ble.rs`:
interrupt sources 124/125/129/130/133 (+ BT_BB_NMI), capability bits
(`soc_caps.h:141,659,661,663,665` at v6.1), modem clock/reset/wakeup bits.
None defines a packet/mailbox/doorbell surface.

## Implementation

- `esp32s31/src/ble.rs`: `VhciBus` for the S31 `SocBus` (Abi: SRAM
  `0x2f000000..0x2f080000`, `config_mode: Some(196)`, `tx_power: None`), the
  C3 RV32 trampoline bytes (emulator-injected code, byte-identical to
  `esp32c3/src/ble.rs` `CODE`), `intercept`, tick `advance`, `host_sco_push`.
  `Soc::function_hooks/function_hook` wired in `soc.rs`; `enable_ble` passes
  ELF symbols + `esp_bt_controller_init` size.
- `esp32s31/src/cache.rs`: `flash_offset` (flash-VA → NOR offset through the
  programmed flash MMU) for the trampoline patch.
- `esp32s31/src/soc.rs`: trait `load_bytes` flash-window branch (contiguous
  physical writes into both flash copies via `write_flash`), `flash_patch`
  override, reboot restores trampoline bytes from NOR and resets the mount
  (hooks survive, as on C3).
- `esp-soc/src/ble/vhci.rs`: `Abi.tx_power` becomes `Option<TxPowerParams>`;
  `None` skips the TX-power hooks (C3/S3/classic pass `Some`, unchanged).

Deviations/limitations (also in `ble.rs` header):

- `esp_ble_tx_power_*` runs guest library code; the session ignores TX power.
  Enhanced ISO types exist on this chip and error codes are unsourced.
- NimBLE-host S31 firmware (`hci_driver_host_*`, `hci_driver_nimble.c:69-109`)
  and UART-HCI firmware have no `esp_vhci_host_*` symbols: `--ble` refuses
  them by symbol name. Precise unblock for NimBLE: a sourced pass over that
  driver's mbuf/CMD-forward contract.
- Shared-hook semantics kept: callback registration accepted before ENABLED
  (standard driver requires ENABLED), `mem_release` returns
  `ESP_ERR_INVALID_STATE` while enabled (open S31 `bt.c` returns `ESP_OK`),
  enable mode must equal the config mode (documented in `esp_bt.h`).
- Packet/BSS buffers must lie in HP SRAM (PSRAM-hosted controller BSS builds
  are refused at enable).

## Verification (2026-12-15)

Hermetic fixture tests in `esp32s31/src/ble.rs` (flash-MMU-programmed SocBus,
synthetic guest stubs): trampoline task creation + config-mode enable,
NULL/IDLE config refusal, guest-task receive/send-ready/delay poll,
VHCI register/available/send, missing-symbol refusals, plus the adapted
session tests (HCI Reset/connect, paced BR/EDR create/inquiry, guest/host SCO).

```sh
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=<main tree>/target \
  cargo test -p esp32s31 --lib ble::        # 11 passed
  cargo test -p esp32s31 --lib              # 328 passed
  cargo test -p esp32c3 --lib ble           # 50 passed, 1 ignored
  cargo test -p esp32s3 -p esp32 -p esp-soc --lib ble   # 18 + 106 + 30 passed
  cargo check -p esp32sim-wasm              # ok (pre-existing unused-dep warning)
  cargo clippy -p esp32s31 -p esp-soc -p esp32c3 -p esp32s3 -p esp32 \
    --all-targets -- -D warnings            # clean
```

Note on the shared target dir: another worktree's path-dependency build can
leave a stale `esp-soc` rlib that `esp32c3` then compiles against
(`expected TxPowerParams, found Option<…>`); `touch esp-soc/src/ble/vhci.rs`
and rebuilding resolves it (observed twice, 2026-12-15).

Gates observed while running the above (two consecutive readings each launch):
MemAvailable 5153–10067 MiB, load1 ≤ 12 (launches waited for both); hard floor
2048 MiB never approached. Scratch (sparse IDF/TRM clones, layout objects)
was under the worktree `.tmp-vitest/` and removed before finish.
