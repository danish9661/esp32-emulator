# ESP32-S31 Bluedroid GATT-server FIXEDBIN fixture (s31-ble) — built, native `--ble` boot BLOCKED-engine (BSS span)

Branch `agent/s31-ble-fixture`, base `b39e07d0` (engine md tip at lane
start; contains the S31 VHCI mount `43437128` + `2f677356`). Worktree
`wt-esp32-s31blefix`. Deliverables: guest sources
(`tools/s31-ble/`), gated build script (`tools/build-s31-ble.sh`),
bins in `esp32s31/firmware/` (`s31-ble.bin`, `s31-ble-merged.bin`,
`s31-ble-symbols.elf`), and uncommitted copies at the FE-gated paths
(`OpenHW-studio-frontend/public/firmware/esp32s31-ble-flash.bin`,
`esp32s31-ble-symbols.elf`). No engine files changed; no FEATURES flips.

**Verdict: BUILD PASS / native `--ble` boot BLOCKED-engine.**
The guest builds cleanly against IDF v6.1 and exports every VHCI hook
symbol, but `esp32sim --ble` refuses the install before boot:
the real IDF S31 link's `_bt_controller_bss` span is **44 bytes**
(the trampoline buffer check in `esp-soc/src/ble/vhci.rs` requires
≥512), and those 44 bytes end exactly at `_heap_start`, so the span
cannot simply be overrun. The wasm path (`esp32sim_ble_virtual` →
`enable_ble`, `wasm/src/ble.rs:75-88`) shares the refusal, so the FE
cell would report `elfRc != 0` with this fixture until the engine
places the VHCI buffer for S31's heap-adjacent controller BSS.
Pinpoint and options for the main lane are under "Engine pinpoint"
below. The `Advertising as ESP32S31_BLE...` line was **not** reached
in either boot mode; nothing here is claimed as a boot PASS.

## Environment and gates (observed values)

- Disk (`df -P` avail): 16,764 MiB at build start → 17,247 MiB after
  build → 17,216 MiB at evidence time (other lanes cleaning in
  parallel). The script's 3.5 GiB disk gate passed throughout.
- RAM/load (lane memory rule: start heavy phases only at
  MemAvailable ≥4096 MiB on two readings, load1 ≤12): readings
  5,922,888 / 6,536,936 KiB at load1 8 before the rebuild; in-script
  gate 4,864,060 / 4,968,056 KiB at load1 10; fresh-CLI build
  8,107,952 / 8,001,144 KiB at load1 7. No phase started below the
  2048 MiB floor.
- IDF: **surviving tree reused, nothing fetched** —
  `wt-esp32-s31fix4b/.tmp-vitest/idf-src`, HEAD verified
  `fff9895c82d744c7237be8847347bdd1b07c6643` (v6.1, same pin as
  fixtures#3/#4). That tree belongs to the fix4b lane and was left
  in place (read-only use). Toolchain `riscv32-esp-elf-gcc
  (crosstool-NG esp-15.2.0_20251204) 15.2.0` and python env
  `idf6.1_py3.14_env` already in `~/.espressif` (checked first, not
  re-fetched); manual env per fixtures#3 resume lane (`export.sh`
  demands absent xtensa tools): `IDF_PATH`, `IDF_PYTHON_ENV_PATH`,
  `ESP_IDF_VERSION=6.1`, `ESP_ROM_ELF_DIR=~/.espressif/tools/esp-rom-elfs/20241011`,
  PATH = pyenv + riscv bin + `$IDF_PATH/tools`.
- ROM for boots: `esp32s31_rev0_rom.elf` sha256
  `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`
  (FE copy, same as fixtures#3/#4).
- CLI: `esp32sim-s31` freshly built from this worktree (base
  `b39e07d0`, `CARGO_BUILD_JOBS=2`, target in wt scratch) rather
  than trusting the shared-target binary, which at proof time
  already carried sperte-md `1b23accf` (efuse factory-MAC image)
  past this lane's base. Scratch target deleted after the boots.

## Guest (tools/s31-ble/)

IDF-native equivalent of the reference Arduino shape in
`esp32sim-s31-ble.spec.js` (`BLE_S31_SKETCH`; no esp32s31 FQBN exists
in arduino-esp32 3.3.10): Bluedroid GATT server, device name
`ESP32S31_BLE`, service `181A`, characteristic `2A6E` READ|NOTIFY
with CCCD, advertising data carries the service UUID, scan response
carries the name, advertising restarts on disconnect, and
`Advertising as ESP32S31_BLE...` prints on
`ESP_GAP_BLE_ADV_START_COMPLETE_EVT` success (stronger than the
Arduino sketch, which prints right after the start call).
Modelled on IDF v6.1 `examples/bluetooth/bluedroid/ble/gatt_server`
(one-by-one GATTS API, single profile). Step tokens (`BLE_BOOT`,
`BLE_NVS`, `BLE_CFG_MODE`, `BLE_CTRL_INIT`, …) each print+flush so a
stall pinpoints the step.

`sdkconfig.defaults` (verified against pin-tree Kconfig):
`CONFIG_BT_ENABLED=y`, `CONFIG_BT_BLUEDROID_ENABLED=y` (default host
choice, `components/bt/Kconfig:12-16`), `CONFIG_BT_CONTROLLER_ENABLED=y`,
`CONFIG_BTDM_CTRL_MODE_BTDM=y` (choice in
`porting_btdm/controller/btdm_common/Kconfig.in`; makes
`BT_CONTROLLER_INIT_CONFIG_DEFAULT()` fill `bluetooth_mode =
ESP_BT_MODE_BTDM` (3) at `esp_bt.h:330,481,558`, matched by the
guest's `esp_bt_controller_enable(ESP_BT_MODE_BTDM)` — the pairing
the emulator hook requires, `esp32s31/src/ble.rs` `CONFIG_MODE_OFFSET`
196), `CONFIG_BT_CTRL_HCI_INTERFACE_USE_RAM=y` (VHCI, the transport
Kconfig default, `porting_btdm/transport/Kconfig.in:7-13`),
`CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y` and the example's
feature trims (`BT_BLE_42_FEATURES_SUPPORTED=y`;
`BT_BLE_50_FEATURES_SUPPORTED`, `BT_GATTC_ENABLE`,
`BT_BLE_SMP_ENABLE`, `BT_BLE_42_SCAN_EN`, `BT_BLE_42_DTM_TEST_EN`
off — all symbols grep-verified in the pin tree), plus the
fixtures' reproducible-build project-ver settings.
`esp_bt_controller_mem_release` is deliberately not called: on S31
`bt.c:161-164` it only logs "not implement yet".

## Build (attempt 1 API fixes, attempt 2 PASS)

Attempt 1 reached `[1466/1492]` then failed on two guest API shapes
(fixed against the pin headers/example, no config change):
`ESP_GAP_BLE_UPDATE_CONNECTION_PARAMS_EVT`/`update_connection_params`
→ `ESP_GAP_BLE_UPDATE_CONN_PARAMS_EVT`/`update_conn_params`, and
`esp_ble_gatts_create_service` signature (v6.1:
`(gatts_if, esp_gatt_srvc_id_t*, num_handle)`, `esp_gatts_api.h:352`).
Attempt 2: `sh tools/build-s31-ble.sh` exit 0 (`ninja -j2`, 1492
targets). `flasher_args.json` offsets verified before merge
(0x2000/0x8000/0x10000). Bootloader sha256 `961c63ad…` (same as
fixtures#3 with this toolchain); partition table `5295e8c4…`
(SINGLE_APP_LARGE layout, differs from the hello pin `7f00b6c0…`).

| Artifact | Bytes | SHA-256 |
|---|---|---|
| `esp32s31/firmware/s31-ble.bin` (app) | 1,187,120 | `6b566d3e598308bceb79b7b22f1509972c750eb5f09aee4741db6f1075a79d8b` |
| `esp32s31/firmware/s31-ble-merged.bin` | 1,252,656 | `ad796b723fb8c21ec591c8d6dea08f87ef0576d34836aeb91ea07d8aafd8ca03` |
| `esp32s31/firmware/s31-ble-symbols.elf` | 624 | `13df95893f5f936be94c3ef53735c45c8aed5c2ce0497cb52a67bba789b2e1ff` |

FE copies (uncommitted in the FE repo, identical bytes):
`public/firmware/esp32s31-ble-flash.bin` = merged above,
`public/firmware/esp32s31-ble-symbols.elf` = symbols above
(copy sha256s re-verified at placement; see lane report).

### VHCI symbol evidence (`riscv32-esp-elf-nm`, app ELF)

The app ELF **does** export the standard VHCI driver (they are not
inlined away — `hci_driver_standard.c` is compiled in for
RAM/VHCI+Bluedroid builds):

```
2f01f200 A _bt_controller_bss_end
2f01f1d4 A _bt_controller_bss_start
400118c2 T esp_bt_controller_enable
40011a34 T esp_bt_controller_get_status
400115b6 T esp_bt_controller_init
40013e3a T esp_vhci_host_check_send_available
40013de0 T esp_vhci_host_register_callback
40013e0a T esp_vhci_host_send_packet
400e47fc T vTaskDelay
400e518a T xTaskCreatePinnedToCore
```

`s31-ble-symbols.elf` is the symbol-only extract
(`tools/make-ble-symbols-elf.py`, the esp32sc-c3 precedent; 624
bytes, 9 symbols) — `nm` on it reproduces the same nine
name/address pairs. The FE spec's expected shape
(`esp32sim-s31-ble.spec.js:62-64`) is exactly this extract, not the
9.3 MiB app ELF.

## Native boots (fresh CLI from base b39e07d0)

Command shape (fixtures#3 precedent; `--chip s31` is the generic
binary's spelling of the same `esp32sim-s31` setup):

```
esp32sim-s31 --flash-image esp32s31/firmware/s31-ble-merged.bin \
  --boot rom --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none \
  --console uart0 --no-dump [--ble] --elf <app-elf> \
  --max-seconds 30 --exit-on "Advertising as ESP32S31_BLE..."
```

### With `--ble`: install refusal, no boot (exit 2)

Verbatim stderr (`s31-ble-boot-ble.stderr.txt` beside this README):

```text
[emu] ROM loaded from .tmp-vitest/esp32s31_rev0_rom.elf
--ble: BLE controller BSS is too small or outside DRAM
```

`--ble` picks the ELF by `esp_bt_controller_init` and calls
`enable_ble` (`cli/src/lib.rs:1408-1414`) → `esp32s31/src/soc.rs:1031`
→ `esp_soc::ble::vhci::Ble::enable`, which requires
`_bt_controller_bss_end - _bt_controller_bss_start >= BUFFER_SIZE`
(512) inside DRAM (`esp-soc/src/ble/vhci.rs:9,270-276`). This
build's span is `0x2f01f200 - 0x2f01f1d4 = 44` bytes.

### Without `--ble`: guest boots, real controller spins at enable (exit 1, needle never matched)

Full serials beside this README
(`s31-ble-boot-noble.stdout.txt` / `.stderr.txt`). Guest lines:

```text
BLE_BOOT
BLE_NVS err=0x0
BLE_CFG_MODE 3
I (138) BTDM_INIT: BTDM version [39ed4dc]
W (138) BTDM_SLEEP: Using 136 kHz RC as clock source, use with caution as it may not maintain ACL or Sync process due to low clock accuracy!
I (138) BLE_INIT: BLE controller compile version [b8b0e63:1]
I (138) BLE_INIT: Bluetooth MAC: 00:00:00:00:00:01
I (138) BREDR_INIT: BT controller compile version [beae498]
I (238) BTDM_INIT: BTDM controller init OK
BLE_CTRL_INIT err=0x0
I (238) phy_init: phy_version 100,dd4c590,Jul 14 2026,10:33:03
W (238) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (268) phy: libbtbb version: d5590f7, Jul 14 2026, 10:33:07
E (5138) task_wdt: Task watchdog got triggered. ... CPU 0: btdm
MEPC    : 0x2f00ba0c  RA : 0x4008f73c  SP : 0x2f030960 ...
```

i.e. the guest reaches `esp_bt_controller_enable(ESP_BT_MODE_BTDM)`
(never returns — no `BLE_CTRL_ENABLE` token), the real `btdm` task
spins in IRAM at `0x2f00ba06/0c` starving IDLE0 (watchdog dumps at
5/10/15 s), `0 exceptions`, 222 unmodelled peripheral registers
used as storage (modem window `0x20107xxx`…), 2 refused-reg
registers. This is the expected unsourced-modem behaviour of the
unhooked closed controller library — the normal reason the VHCI
hook replaces init/enable wholesale — and is reported as-is.

## Engine pinpoint (for the main lane; no engine change in this lane)

- `esp_soc::ble::vhci::Ble::enable` places its 512-byte packet
  buffer + trampoline state at `_bt_controller_bss_start` and
  requires the `_bt_controller_bss` SURROUND span ≥512
  (`esp-soc/src/ble/vhci.rs:270-276`). On IDF v6.1 S31 BTDM builds
  that span is 44 bytes: ten 4-byte `r_sym_bt_*` symbols at
  `0x2f01f1d4..0x2f01f1f8` (plus alignment) immediately followed by
  `_bt_controller_bss_end == _bt_common_end == _bss_end ==
  _heap_start == 0x2f01f200` (`.dram0.bss` ends there). The S31
  controller's pools are heap-allocated at init
  (`btdm_osal_elem_mempool_init`, `controller/esp32s31/bt.c`), so
  almost nothing static lands in the `bt_bss` input sections the
  SURROUND brackets (`linker_rw_bt_controller.lf`, `[mapping:btdm]`).
  Neighbouring spans in this ELF: `_bt_bss` (host libbt)
  `0x2f01d06c..0x2f01f1d4` (8,552 B, live host state),
  `_bt_controller_common` and `_bt_controller_data` both zero-size.
- Consequence 1 (native): `[emu] --ble: BLE controller BSS is too
  small or outside DRAM`, exit 2, before any guest instruction.
- Consequence 2 (FE): `esp32sim_ble_virtual` returns 1 on the same
  refusal (`wasm/src/ble.rs:86-87`), so the FE cell's `elfRc == 0`
  assert fails with the otherwise-correct fixture pair placed.
  The browser path does **not** differ from native here.
- Options (main-lane call, none implemented here): (a) S31-specific
  buffer placement outside guest BSS/heap (e.g. a reserved SRAM
  scratch range in the S31 `Abi`, as the trampoline CODE itself is
  emulator-placed); (b) relax the span check only where the bytes
  after `_bt_controller_bss_start` are verifiably free — they are
  not here (heap starts at span end), so this needs (a)'s home
  anyway; (c) guest-side linker padding of the `bt_bss` surround —
  rejected as a fixture hack: it would put emulator scratch inside
  the guest's controller segment and still collide with the heap
  boundary semantics. The hermetic `esp32s31 ble::` tests fabricate
  a 0x1000 span (`esp32s31/src/ble.rs` test fixture), which is why
  this gap was invisible until a real IDF S31 link existed; a
  fixture-ELF test with span 44/heap-adjacent belongs with
  whichever fix lands.

## Reproduce

```sh
# manual env per fixtures#3 (IDF v6.1 pin fff9895c, toolchain cached)
export IDF_PATH=<idf-v6.1-tree>   # HEAD must be fff9895c82d7…
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
sh tools/build-s31-ble.sh        # -> esp32s31/firmware/s31-ble{,-merged}.bin + s31-ble-symbols.elf
# native proofs as in the two boot sections above (app ELF copied to .tmp-vitest/s31-ble.elf)
```

Scratch (`<wt>/.tmp-vitest/`: IDF-free build projects, fresh CLI
target, app ELF, ROM copy, logs) deleted after the boots; the
borrowed fix4b IDF tree was not touched. Tree clean after commit.

## Post-fix boot (VHCI buffer lane, `agent/s31-vhci-buffer` on `21987be9`)

The 512-byte packet buffer now has an engine-owned home on S31: a modeled
scratch page at `0x2f080000..0x2f081000` immediately above HP SRAM
(`esp32s31/src/bus.rs` `VHCI_SCRATCH_BASE`, backed by `S31Bus::vhci_scratch`),
reached through a new per-chip `Abi::vhci_buffer: Option<(addr, size)>`
(`esp-soc/src/ble/vhci.rs`); S31 supplies `(0x2f080000, 512)`, every other
chip stays `None` with the BSS-span path byte-identical. Why not inside
SRAM: this fixture's own `heap_init` serial (below) registers heap regions
`0x2f01f200+0x5bdb0`, `0x2f07afb0+0x41c0` and RTCRAM `0x2e000000+0x7fe8`,
covering every remaining HP SRAM candidate (stack reserve included) and
the LP RAM top — any fixed in-SRAM buffer sits inside guest-`malloc`
reach. The scratch page sits above HP SRAM and far below the mask ROM
(`0x2f800000`), so no guest linker segment, heap region, stack or ROM
section can target it on any S31 link; fetch and ELF segment loads refuse
it, keeping silicon's SRAM-top faults elsewhere. The exit-2 refusal is
gone: `--ble` now installs and the guest boots to its controller-init
call. Furthest guest line and the next, separate fault verbatim
(`s31-ble-boot-fixed.stdout.txt` beside this README; same command shape
as "Native boots" above, `--elf` = `s31-ble-symbols.elf`, whose symbol
sizes are preserved):

```text
I (137) heap_init: At 2F01F200 len 0005BDB0 (367 KiB): RAM
I (137) heap_init: At 2F07AFB0 len 000041C0 (16 KiB): RAM
I (137) heap_init: At 2E000000 len 00007FE8 (31 KiB): RTCRAM
...
BLE_BOOT
BLE_NVS err=0x0
BLE_CFG_MODE 3
BLE_CTRL_INIT err=0x102
E (138) S31_BLE: esp_bt_controller_init failed: ESP_ERR_INVALID_ARG
```

Exit 1 (needle never matched in 30 s emulated; 0 exceptions). Precise
fault, filed for a follow-up lane (not buffer-scoped, not fixed here):
`esp32s31::ble::CONFIG_MODE_OFFSET` is 196, but a temporary probe dump
of the guest `esp_bt_controller_config_t` at the init hook (arg
`0x2f022d50`, reverted after) shows the btdm sub-struct at +168 with
`bluetooth_mode = 3` at **+180** (le config 112 bytes, bredr 56; magics
`0x5a5aa5a5` at +108/+164/+184, btdm version `0x20260127` at +168), and
byte +196 = 0, so `take_mode` rejects the config as IDLE and init
returns `ESP_ERR_INVALID_ARG` (0x102) before the trampoline installs.
A build-independent derivation (mode byte at last-magic − 4 within the
config) or a re-measure against the IDF v6.1 pin headers belongs with
that fix; the hermetic 44-byte-span round-trip through the override
home is covered by `controller_bss_44b_span_uses_the_override_buffer`
in `esp32s31/src/ble.rs`.

## Post-fix 2 boot (mode-offset lane, `agent/s31-ble-mode-offset` on `a450b67e`)

`CONFIG_MODE_OFFSET` 196 → **180**, derived from the S31-local structs in
the pin header (`fff9895c`): `esp_bt_controller_config_t`
(`components/bt/include/esp32s31/include/esp_bt.h:247-323`) is an anonymous
`ble` struct (112 B, `config_magic` at +108) + `esp_bredr_controller_config_t`
(:176-224, 56 B, `bredr_magic` at +52) + `esp_btdm_controller_config_t`
(:229-240, 20 B, `bluetooth_mode` at +12, `magic` at +16); 112+56+12=180.
The earlier 196 measured the *common* `btdm_le.h`/`btdm_bredr.h` structs
(120/64 B) that S31 does not use. Verified by compiling the verbatim
structs (esp_bt.h:176-323) with riscv32-esp-elf-gcc 15.2.0_20251204:
bredr=56, btdm=20, cfg=192; offsets 108/164/168/180/184 — exact match to
the guest probe dump above. No `#if` guards any field of the three
structs, so 180 is sdkconfig-independent on this header; the filed
last-magic−4 scan was therefore unnecessary (its adjacency —
`bluetooth_mode` at `btdm.magic`−4 — is header-proven by the same layout,
but a scan needs a window bound and fails on magic-less custom configs,
where the constant cannot). `esp32s31` ble tests 13/13 (new
`fixture_shaped_config_bytes_take_their_mode_at_180`), `esp32c3` ble
50 passed/1 ignored, clippy `-D warnings` clean on `esp32s31`;
`esp-soc/src/ble/vhci.rs` untouched.

Native boot, same command shape as above, `--elf
esp32s31/firmware/s31-ble-symbols.elf` (`s31-ble-boot-modeoffset.*.txt`
beside this README): the filed fault is gone —

```text
BLE_CTRL_INIT err=0x0
BLE_CTRL_ENABLE err=0x0
```

Exit 1 in 30 s emulated (0 exceptions); `Advertising as ESP32S31_BLE...`
still not reached. Two further faults, filed precisely (neither is
mode-offset-scoped; neither fixed here):

1. **Fixture symbols extract omits `esp_bt_controller_get_status`.**
   Next guest lines verbatim: `E (138) BT_LOG: Controller not
   initialised`, `BLE_HOST_INIT err=0x103`,
   `E (138) S31_BLE: esp_bluedroid_init failed: ESP_ERR_INVALID_STATE`.
   `esp_bluedroid_init` requires `esp_bt_controller_get_status() ==
   ESP_BT_CONTROLLER_STATUS_ENABLED` (`esp_bt_main.c:144-148` at the pin),
   but the 9-symbol extract (`tools/make-ble-symbols-elf.py` `NEEDED`)
   lacks the symbol (app ELF: `0x40011a34`), so the shared hook's optional
   `Hook::Status` never installs and the guest's real `get_status`
   (`bt.c:366-369`) returns its BSS status 0 — init/enable being hooked
   wholly, the library never sets it. Proof (scratch symbols ELF with the
   one symbol added at `0x40011a34`, uncommitted;
   `s31-ble-boot-modeoffset-status.stdout.txt`): `BLE_HOST_INIT err=0x0`,
   `BLE_HOST_ENABLE err=0x0`, GATTS registers/creates/starts the service
   (`BLE_READY`). Committed fix belongs to the fixture lane: add the
   symbol to `NEEDED` and regenerate
   `esp32s31/firmware/s31-ble-symbols.elf` from the app ELF (not in tree).
2. **Advertising never starts (stack stalls before the first LE adv
   command).** With fault 1 worked around, `--debug ble` HCI trace shows
   the Bluedroid controller-init sequence completed — 13 commands, every
   Command Complete status 0, last `HCI_Set_Event_Filter (0x0C01)`
   `[01,01,0c,08,ff ff ff ff ff ff bf 3d]` →
   `[04,0e,04,01,01,0c,00]` — then zero further HCI tx in 20 s emulated:
   no `LE_Set_Advertising_Data (0x2008)`, no
   `LE_Set_Advertising_Enable (0x200A)`, no serial error, no watchdog.
   The fixture triggers advertising from
   `ESP_GATTS_START_EVT` → `esp_ble_gap_config_adv_data(&s_adv_data)`
   (`tools/s31-ble/main/main.c:214`, return discarded), which never
   reaches vhci `send`; whether the GAP call fails synchronously or the
   btc task stalls before sending is the next lane's first question
   (print that return; trace btc).

## Post-fix 3 boot (symbols lane, `agent/s31-ble-symbols` on `1b3540d8`)

Fault 1 above fixed in the fixture tooling: `esp_bt_controller_get_status`
added to `NEEDED` in `tools/make-ble-symbols-elf.py` and
`esp32s31/firmware/s31-ble-symbols.elf` regenerated from a rebuilt app ELF
(IDF v6.1 pin `fff9895c`, `tools/build-s31-ble.sh`; rebuilt app/merged bins
bit-identical to the committed `6b566d3e…`/`ad796b72…`, so every address
applies to the committed merged image). Audit against
`esp_soc::ble::vhci::Ble::enable` (`vhci.rs:270-330`): the nine `get()`
symbols were already all present; of the optional installs,
`esp_bt_controller_get_status` is the one this stack needs (`esp_bluedroid_init`
requires ENABLED), while `esp_bt_controller_disable`/`_deinit`/`_mem_release`/
`_rom_mem_release`/`esp_bt_mem_release` do not exist in this app ELF at all
(app-ELF `nm`) and the S31 `Abi` carries `tx_power: None`, so no further
`NEEDED` entries were added (they would make the shared extractor fail on
this fixture). App-ELF `nm` (verified, not carried over): `esp_bt_controller_get_status`
`40011a34 T`; the other nine addresses unchanged from the 9-symbol extract.
New symbols ELF: 672 bytes, 10 symbols, sha256
`a1e1465521818c9818f07838448a10170f134190d8b529626e03a898dfbf51c7`
(FE copy at `public/firmware/esp32s31-ble-symbols.elf` to be replaced by the
main lane; flash bin unchanged).

Native boot (fresh `esp32sim-s31` from `1b3540d8`, same command shape,
`--elf esp32s31/firmware/s31-ble-symbols.elf`;
`s31-ble-boot-symbols.*.txt` beside this README): `Hook::Status` now
installs and the filed fault is gone —

```text
BLE_CTRL_INIT err=0x0
BLE_CTRL_ENABLE err=0x0
BLE_HOST_INIT err=0x0
BLE_HOST_ENABLE err=0x0
BLE_GATTS_CB err=0x0
BLE_GAP_CB err=0x0
BLE_GATTS_REG status=0 app_id=0
BLE_SET_NAME err=0x0
BLE_CREATE_SERVICE err=0x0
BLE_SERVICE_CREATE status=0 handle=40
BLE_ADD_CHAR err=0x0
BLE_CHAR_ADD status=0 handle=42
BLE_ADD_DESCR err=0x0
BLE_DESCR_ADD status=0 handle=43
BLE_START_SERVICE err=0x0
BLE_SERVICE_START status=0 handle=40
BLE_GATTS_APP_REGISTER err=0x0
BLE_READY
```

Exit 1 in 30 s emulated (0 exceptions); `BLE_READY` is the furthest guest
line. Advertising still never starts — fault 2 above, the advertising
lane's scope, unchanged by this fix.
## Post-fix 3 (advertising-stall lane, `agent/s31-ble-advertising` on `1b3540d8`): guest-side, no engine fix

**Verdict: the stall is a fixture bug, not an engine bug.** No engine
files changed (one temporary debug-print instrumentation of
`esp-soc/src/ble/vhci.rs` was used for tracing and reverted;
`git status` shows docs only). Two guest defects, the second masked
by the first; both corrections below are for the fixture lane — the
committed fixture was **not** edited in this lane. A scratch copy
under `<wt>/.tmp-vitest/` (deleted after) with exactly those two
corrections plus diagnostic prints boots to
`Advertising as ESP32S31_BLE...`, proving the engine path complete.

Reproduction with corrected symbols (scratch symbols ELF = committed
extract + `esp_bt_controller_get_status` at `0x40011a34`, the
mode-offset lane's fault-1 workaround; `s31-ble-boot-advstall.*.txt`
beside this README; fresh CLI built from `1b3540d8` in wt scratch,
ROM `esp32s31_rev0_rom.elf` sha256 `a52ad751…`; the absolute ROM
path in the kept stderr files is normalized to `/home/alice/…` per
the evidence guide, otherwise verbatim): identical to the
mode-offset lane's trace — 13 controller-init commands
(`0C03, 0C31, 0C33, 1001, 1009, 1002, 200F, 2002, 201C, 2003, 202A,
2001, 0C01`), every Command Complete status 0, last
`[01,01,0c,08,ff…bf 3d] → [04,0e,04,01,01,0c,00]` — then silence to
`BLE_READY` + 20 s emulated, exit 1 (needle never matched). Note it
is `HCI_Set_Event_Mask (0x0C01)`, the classic mask ending
`controller.c` start-up (`make_set_event_mask(&CLASSIC_EVENT_MASK)`),
not Set_Event_Filter; the 13-command shape is exactly the BLE-only
host config's start-up (`CLASSIC_BT_INCLUDED` false → no
`1005/1004/0C6D`, LE block present → `ble_supported` true).

Hypotheses disposition:

- *(a) Engine never delivers the `0x0C01` Command Complete* —
  **disproved**. Temporary `--debug ble` hook tracing
  (`s31-ble-boot-advstall-hooks.stderr.txt`): 27
  `check_send_available` calls (2 per init command + 1 final), 13
  send attempts all accepted (`status=2, valid_range=true`, no
  rejection note — a rejection prints `[ble] rejected invalid…` to
  stderr immediately), the last `rx` printed at delivery,
  `poll send_ready → send_available cb`, one final downstream
  `available -> 1`, then poll-idle heartbeats every emulated second
  to t=19 s (`status=2`, callbacks registered, `send_ready=false`).
  The guest demonstrably received every init completion
  (`BLE_HOST_ENABLE err=0x0` requires the futured start-up chain).
- *(b) btc task stall* — **disproved as root cause**: the btc task
  processed every GATTS event through START, and the GAP call below
  fails before anything is queued to it (scratch build with
  `CONFIG_LOG_DEFAULT_LEVEL_DEBUG` + BTC/BTM/HCI trace level DEBUG
  shows no `CFG_ADV_DATA` handling at all in diag1).
- *(c) `esp_ble_gap_config_adv_data` fails synchronously* —
  **confirmed**: scratch diag1 (fixture + return print only) prints
  verbatim `BLE_ADV_CFG err=0x102 bt_state=2`
  (`s31-ble-boot-advdiag1.stdout.txt`). `0x102` is
  `ESP_ERR_INVALID_ARG`; `bt_state=2` is
  `ESP_BLUEDROID_STATUS_ENABLED`, so the status check passed
  (`esp_bt_defs.h` `ESP_BLUEDROID_STATUS_CHECK`). The only remaining
  `INVALID_ARG` return in the pin source (`esp_gap_ble_api.c:44-46`
  at `fff9895c`) is `adv_data->service_uuid_len & 0xf` ("not 16*n").
  In IDF v6.1 `esp_ble_adv_data_t.service_uuid_len`/
  `p_service_uuid` is an array of **128-bit** UUIDs:
  `btc_to_bta_adv_data` steps `position += LEN_UUID_128` (16) and
  `btc128_to_bta_uuid` compresses base UUIDs
  (`uuid16 = p_src[13]<<8 | p_src[12]`) — the IDF gatt_server example
  passes `adv_service_uuid128[32]` with `sizeof(...)`. The fixture
  (`tools/s31-ble/main/main.c:57-58,80-81`) passes the 16-bit form
  `s_service_uuid_le[2] = {0x1A, 0x18}`, length 2 → rejected. On real
  hardware the same fixture fails identically; the return was
  discarded at `main.c:214`, hence the silent stall with no HCI.

**Fixture correction 1 (for the fixture lane):** carry 181A in
128-bit LSB-first form and print/check the return at `main.c:214`:

```c
static uint8_t s_service_uuid128[16] = {
    0xfb, 0x34, 0x9b, 0x5f, 0x80, 0x00, 0x00, 0x80,
    0x00, 0x10, 0x00, 0x00, 0x1a, 0x18, 0x00, 0x00,
};
.service_uuid_len = sizeof(s_service_uuid128),

With only this correction (scratch diag2), the guest queues the
config, `LE_Set_Advertising_Data (0x2008)` flows
(`…03 03 1a 18…`, Command Complete 0), `BLE_SCANRSP_CFG err=0x0`
prints — and then a **second, masked fixture defect** fires: the
guest panics (`Load access fault`, `MEPC 0x2f003c82`, `MTVAL 0x20`,
RA in `r_ble_txpwr_get` at `0x40044800`, scratch-ELF symbols) inside
`btc_gap_ble_call_handler` → `btc_to_bta_adv_data` →
`esp_ble_tx_power_get(ESP_BLE_PWR_TYPE_ADV)`, reboot-loops (85 boots
in 15 s emulated), `0x2009` never sent. Cause:
`s_scan_rsp_data.include_txpower = true` (`main.c:88`) makes
`btc_to_bta_adv_data` call `esp_ble_tx_power_get`, which runs the
closed controller library's `r_ble_txpwr_get` — deliberately
unhooked on S31 (`esp32s31/src/ble.rs` header: TX-power wrappers
live in the closed library, semantics unsourced) — against BSS the
hooked init never initialized. On hardware the real init sets it
up; under the VHCI hook it faults.

**Fixture correction 2:** `s_scan_rsp_data.include_txpower = false`
(the adv-data struct already has it false). No engine change is
warranted for this: modelling S31 TX-power readback needs sourced
semantics, out of scope here.

Proof (scratch diag3 = committed fixture + corrections 1–2 + the
`BLE_ADV_CFG` return print + DEBUG trace config; full app ELF as
`--elf`; `s31-ble-boot-advdiag3.*.txt`): exit 0 on the needle at
0.224 s emulated, verbatim guest lines

BLE_ADV_CFG err=0x0 bt_state=2
BLE_SCANRSP_CFG err=0x0 status=0
BLE_SCANRSP_DONE status=0
BLE_ADV_START_CALL err=0x0
Advertising as ESP32S31_BLE...
I (334) S31_BLE: Advertising start successfully

and engine HCI trace `0x2008` (flags/name/`03 03 1a 18`) →
`0x2009` → `0x200A(00)` → `0x2006` params → `0x200A(00)` →
`0x200A(01)`, every Command Complete status 0, 0 exceptions. The
fixture lane still owes: fault-1 symbols extract fix (above),
corrections 1–2, regenerate bins/symbols, and the FE pair update;
this lane touched none of those. Engine sanity after reverting the
temporary instrumentation (docs-only diff): `esp32s31` ble tests
27/27, `esp-soc` ble tests 114/114 (`cargo test --release`).
Gates: boots/builds started only at MemAvailable ≥ ~5.2 GiB
(readings 5,235,076–9,147,420 KiB) with load1 ≤ 12 (starts at
4.5–9.2);
`CARGO_BUILD_JOBS=2`, target and guest build in wt
`.tmp-vitest/` (deleted after; evidence txts above kept).

## Post-fix 4 boot (fixture-fix lane, `agent/s31-ble-fixture-fix` on `33f3ffa0`): both guest corrections applied, Advertising reached

**Verdict: BUILD PASS / native `--ble` boot PASS to Advertising (exit 0).**
Both validated corrections from the advertising-stall lane above are now
in the committed fixture (`tools/s31-ble/main/main.c` only;
`tools/build-s31-ble.sh` and `tools/make-ble-symbols-elf.py` unchanged):

1. 128-bit service UUID: `s_service_uuid_le[2]` replaced by
   `s_service_uuid128[16]` = `{fb 34 9b 5f 80 00 00 80 00 10 00 00
   1a 18 00 00}` (181A Bluetooth base UUID, LSB-first),
   `.service_uuid_len = sizeof(s_service_uuid128)`.
2. `s_scan_rsp_data.include_txpower = true` → `false` (true calls the
   unhooked `esp_ble_tx_power_get` into uninitialized BSS under the
   VHCI hook; S31 `Abi.tx_power` is `None` by design).
3. The previously discarded `esp_ble_gap_config_adv_data` return at the
   `ESP_GATTS_START_EVT` handling is now printed/checked in the
   existing token vocabulary:
   `BLE_ADV_CFG err=0x0 bt_state=2` (plus an `ESP_LOGE` on failure).
   The `esp_ble_gap_start_advertising` return was already printed as
   `BLE_ADV_START_CALL err=…`; unchanged.

Rebuild (`sh tools/build-s31-ble.sh`, IDF v6.1):
- Attempt 1 failed at `main.c` compile (`ret` redefinition: the
  `ESP_GATTS_START_EVT` case is unbraced and shares the switch scope
  with the `ESP_GATTS_ADD_CHAR_DESCR_EVT` case above it). Fixed by
  reusing that `ret`; no other change.
- Attempt 2 exit 0 (`ninja -j2`, 1492 targets). `flasher_args.json`
  offsets verified by the script before merge:
  `0x2000=bootloader/bootloader.bin`, `0x8000=partition_table/partition-table.bin`,
  `0x10000=s31_ble.bin` — "flasher_args offsets OK". Bootloader sha256
  `961c63ad…`, partition table `5295e8c4…` (unchanged from Post-fix 3).
- No surviving IDF v6.1 tree was found (`wt-esp32-s31fix5`/`wt-esp32-s31fix4b`
  `.tmp-vitest/idf-src` and the ethfix-lane scratch are gone;
  `wt-esp32-s31adcdma/.tmp-vitest/idf61` is at `b3c3e252…`, not the pin),
  so the pin `fff9895c82d744c7237be8847347bdd1b07c6643` was shallow-fetched
  into this worktree's scratch (679M, HEAD verified; submodules
  `--depth 1 --jobs 2`) and deleted afterward. Toolchain cached:
  `riscv32-esp-elf-gcc (crosstool-NG esp-15.2.0_20251204) 15.2.0`,
  python env `idf6.1_py3.14_env`.

| Artifact | Bytes | SHA-256 |
|---|---|---|
| `esp32s31/firmware/s31-ble.bin` (app) | 1,187,280 | `ab12073533f6e23ba9d88e3ac83bde54829b19449694ec0fdf92f4511168828a` |
| `esp32s31/firmware/s31-ble-merged.bin` | 1,252,816 | `e98013fbf18036dba54c79a5e98a34385010be535f616bdbe29ffd80b211d945` |
| `esp32s31/firmware/s31-ble-symbols.elf` | 672 | `59ed8ae30ac360f3d40b561c0c0b4268b208729148af7e05e0910c7bcf4ab5cc` |

Symbols regenerated by `tools/build-s31-ble.sh` (which runs
`tools/make-ble-symbols-elf.py`, `NEEDED` incl.
`esp_bt_controller_get_status` from Post-fix 3) from the new app ELF.
App-ELF `nm` (`riscv32-esp-elf-nm`) vs symbols-ELF `nm` — identical
addresses, 10 symbols:

```
2f01f200 A _bt_controller_bss_end
2f01f1d4 A _bt_controller_bss_start
40011914 T esp_bt_controller_enable
40011a86 T esp_bt_controller_get_status
40011608 T esp_bt_controller_init
40013e8c T esp_vhci_host_check_send_available
40013e32 T esp_vhci_host_register_callback
40013e5c T esp_vhci_host_send_packet
400e484e T vTaskDelay
400e51dc T xTaskCreatePinnedToCore
```

(Addresses shifted from Post-fix 3, e.g. `get_status` `40011a34` →
`40011a86`; the symbols ELF matches the new app ELF exactly.)
FE copies placed **uncommitted** (main lane commits the FE pair):
`OpenHW-studio-frontend/public/firmware/esp32s31-ble-flash.bin` =
merged `e98013fb…` (1,252,816 B) and `esp32s31-ble-symbols.elf` =
`59ed8ae3…` (672 B), byte-identical to the engine artifacts above
(copy sha256s re-verified after placement).

Native boot (fresh `esp32sim-s31` built from `33f3ffa0` in wt scratch,
`CARGO_BUILD_JOBS=2`, 1m49s — the shared-target binary at
`<main>/target/release/esp32sim-s31`, timestamped 20:28, predates the
21:39–21:44 md commits and was not trusted):

```
esp32sim-s31 --ble --elf esp32s31/firmware/s31-ble-symbols.elf \
  --flash-image esp32s31/firmware/s31-ble-merged.bin \
  --boot rom --rom <FE public/firmware/esp32s31_rev0_rom.elf> \
  --board none --console uart0 --debug ble --max-seconds 30 \
  --exit-on "Advertising as ESP32S31_BLE..."
```

ROM sha256 `a52ad751…` (FE copy, same as above sections). Exit **0**,
needle matched at emulated t=0.220 s, 0 exceptions
(`s31-ble-boot-blefix2.stdout.txt` / `.stderr.txt` beside this README;
the absolute ROM path in the kept stderr is normalized to `/home/alice/…`
per the evidence guide, otherwise verbatim). Guest lines verbatim:

```text
BLE_BOOT
BLE_NVS err=0x0
BLE_CFG_MODE 3
BLE_CTRL_INIT err=0x0
BLE_CTRL_ENABLE err=0x0
BLE_HOST_INIT err=0x0
BLE_HOST_ENABLE err=0x0
BLE_GATTS_CB err=0x0
BLE_GAP_CB err=0x0
BLE_GATTS_REG status=0 app_id=0
BLE_SET_NAME err=0x0
BLE_CREATE_SERVICE err=0x0
BLE_SERVICE_CREATE status=0 handle=40
BLE_ADD_CHAR err=0x0
BLE_CHAR_ADD status=0 handle=42
BLE_ADD_DESCR err=0x0
BLE_DESCR_ADD status=0 handle=43
BLE_START_SERVICE err=0x0
BLE_SERVICE_START status=0 handle=40
BLE_ADV_CFG err=0x0 bt_state=2
BLE_GATTS_APP_REGISTER err=0x0
BLE_READY
BLE_SCANRSP_CFG err=0x0 status=0
BLE_SCANRSP_DONE status=0
BLE_ADV_START_CALL err=0x0
Advertising as ESP32S31_BLE...
I (328) S31_BLE: Advertising start successfully
```

HCI (`--debug ble` stderr): the 13 controller-init commands complete
status 0, then `LE_Set_Advertising_Data (0x2008)` carrying
`…03 03 1a 18…` → `0x2009` → `0x200A(00)` → `0x2006` →
`0x200A(00)` → `0x200A(01)`, every Command Complete status 0, and the
engine's advertising parse
`advertising name="ESP32S31_BLE" service=181a …data=0201060d09…03031a18…`.

Gates (lane memory rule; heavy phases started only at MemAvailable
≥4096 MiB on two readings with load1 ≤12): IDF fetch 7,351,784 /
9,045,940 KiB at load1 10; in-script rebuild gate 9,289,968 /
9,285,840 KiB at load1 7 (disk avail 11,723 MiB, script's 3.5 GiB disk
gate passed); fresh CLI build 8,671,728 / 8,573,600 KiB at load1 4;
native boot 8,776,780 / 8,643,616 KiB at load1 10. No phase started
below the 2048 MiB floor. Scratch (IDF tree, cargo target, guest build
projects — the build script already drops its project dir after
merging) deleted after the boot; tree clean after commit.
