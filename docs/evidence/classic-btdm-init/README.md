# Classic ESP32 Bluedroid init panic (FE Limitation #17 follow-up)

## Claim

A browser-compiled Arduino `BLEDevice` sketch boots, prints `BLE_START`,
then panics LoadProhibited inside `BLEDevice::init` before `BLE_ADV_OK`.
Native reproduction with the exact catalog sketch (local Arduino-ESP32
3.3.10 build, classic ESP32, ROM boot) shows the same init-stage panic
when the engine's VHCI hooks are not installed, symbolized to the ROM
controller's `btdm_rom_ref_init` storing through a NULL
`r_modules_funcs_p`. Root cause: `load_rom` back-filled the ROM-side
copy of the BTDM data initializer only for esp32c3, not for classic
esp32, so the ROM's own `btdm_r_data_init` memcpy zeroed the RAM image.
Fix extends the existing back-fill to classic esp32. After the fix the
unhooked native boot progresses past `BLEDevice::init` into the real
controller task (then task-watchdogs, as expected without hooks), and
the hooked (`--ble`) native boot still reaches `BLE_ADV_OK:1`.

## Guest (exact FE catalog sketch)

`lib-ble` cell, `tests/e2e/esp32-catalog-sweep.spec.js` in the frontend
repo (verbatim, joined with `\n`):

```cpp
#include <BLEDevice.h>
#include <BLEServer.h>
void setup(){ Serial.begin(115200); delay(500); Serial.println("BLE_START");
 BLEDevice::init("ESP32SWEEP");
 BLEServer *srv=BLEDevice::createServer();
 BLEService *svc=srv->createService("12345678-1234-1234-1234-1234567890AB");
 svc->start();
 BLEAdvertising *adv=BLEDevice::getAdvertising(); adv->addServiceUUID("12345678-1234-1234-1234-1234567890AB");
 bool ok=adv->start(); Serial.print("BLE_ADV_OK:"); Serial.println(ok?1:0);
 Serial.println("BLE_DONE"); }
void loop(){ delay(1000); }
```

Compiled with `arduino-cli compile --fqbn esp32:esp32:esp32doit-devkit-v1`
(esp32 core 3.3.10): sketch 1,089,019 B. Relevant symbols (xtensa-esp32
nm): `esp_bt_controller_init` 0x400e91a4 size 0x213,
`_bt_controller_bss_start` 0x3ffc70d4 / `_bt_controller_bss_end`
0x3ffc7c4c (span 0xB78 ≥ the VHCI 512 B buffer), `xTaskCreatePinnedToCore`
0x400968e0. So `Ble::enable` accepts this ELF; hooks are the supported
path and work natively (below).

Call chain in the guest (Arduino-ESP32 3.3.10
`libraries/BLE/src/BLEDevice.cpp:326ff` → `cores/esp32/esp32-hal-bt.c`
`btStartMode`): `esp_bt_controller_get_status()` (idle) →
`esp_bt_controller_init(&cfg)` → busy-wait status → INITED →
`esp_bt_controller_enable(mode)` → ENABLED → `esp_bluedroid_init/enable`.

## Native repro (pre-fix engine, tip e67c46f3 code)

Engine binary: main-tree `target/release/esp32sim` built 07:10, before
the docs-only tip commit e67c46f3 (07:26); code-identical for this path.
ROM: `esp32_rev300_rom.elf` (esp-rom-elfs 20260528, via the CLI's
default lookup).

Hooked (`--ble --elf <sketch>.elf`): PASS — `BLE_START`, `BLE_ADV_OK:1`,
`BLE_DONE`, `[ble] … advertising service=12345678-… name="ESP32SWEEP"`.

Unhooked (no `--ble`; the real guest controller init runs): panics
every boot after `BLE_START`, verbatim first occurrence:

```
Guru Meditation Error: Core  0 panic'ed (StoreProhibited). Exception was unhandled.
PC      : 0x401694bd  PS      : 0x00060830  A0      : 0x801695cb  A1      : 0x3ffccc70
A2      : 0x400836e0  A3      : 0x3ffc7318  A4      : 0x3ffc192c  A5      : 0x3ffb6818
A10     : 0x00000000  A15     : 0x0000cdcd  SAR     : 0x00000000  EXCCAUSE: 0x0000001d
EXCVADDR: 0x0000019c
[emu] last bus fault: write 0x0000019c
```

Symbolized (xtensa-esp32-elf-addr2line on the sketch ELF): PC
0x401694bd = `btdm_rom_ref_init`. Disassembly around the fault:

```
40169496: l32r a8, (40019af0 <btdm_r_ip_func_p_get>)
40169499: callx8 a8
4016949c: l32r a2, (3ffc731c <r_ip_funcs_p>)      ; guest copy
4016949f: s32i.n a10, a2, 0                      ; *r_ip_funcs_p = result
401694a4: l32r a8, (4005427c <btdm_r_modules_func_p_get>)
401694a7: callx8 a8
401694ad: l32r a2, (3ffc7320 <r_modules_funcs_p>) ; guest copy
401694b3: s32i.n a10, a2, 0                      ; *r_modules_funcs_p = result
401694b5: l32i.n a2, a3, 0                       ; a3 = &r_osi_funcs_p (guest)
401694b7: l32i a8, a2, 124
401694ba: l32i a2, a2, 128                       ; osi funcs[128] = rand_wrapper
401694bd: s32i a2, a10, 0x19c                    ; *(a10+0x19c) = a2  ← FAULT, a10=0
```

`btdm_r_modules_func_p_get` (mask ROM 0x4005427c) is a plain getter:
`l32r a8,(3ffafd68 <r_modules_funcs_p>); l32i.n a2,a8,0; retw.n` — it
returns the ROM RAM cell at 0x3ffafd68. That cell's `.data_btdm`
initialiser value in `esp32_rev300_rom.elf` is 0x3ffafd6c (non-NULL;
section `.data_btdm` PROGBITS 0x3ffae6e0+0x1830, file offset 0x6cfb0,
cell offset 0x1688). `--peek 0x3ffafd68,4` before run confirms the
engine preloads it correctly (`3ffafd68: 3ffafd6c`). A `--watch`
0x3ffafd68 run stops at the first write (emulated 0.656 s, core1 in
ROM `memcpy+0x29`).

The overwriting copy is the ROM's `btdm_r_data_init` (ROM 0x4001002c):

```
entry a1,32
l32r a2, (3ffae6e0 <r_btdm_option_data>)        ; dst = _data_start_btdm
l32r a3, (4000d4f4 <_data_start_btdm_rom>)      ; src pointer cell
l32r a4, (3ffaff10 <_data_end_btdm>)
l32i.n a11, a3, 0                              ; src = *_data_start_btdm_rom
sub a4, a4, a2; mov.n a12,a4; mov.n a10,a2     ; len = 0x1830
call8 memcpy                                   ; dst ← src, 0x1830 bytes
… memset(_bss 0x3ffb8000..0x3ffbff70, 0)
```

`*_data_start_btdm_rom` (0x4000d4f4) = 0x4000d890 in the ROM ELF. That
ROM address is **not in any PT_LOAD file data** (the covering LOAD is
`vaddr=0 paddr=0x4000d890 filesz=0 memsz=0`); the initializer image
exists in the ELF only as the `.data_btdm` section at its RAM address.
On silicon the mask ROM physically holds the image at 0x4000d890.
In the engine it reads as zeros, so `btdm_r_data_init` memcpy's 0x1830
zero bytes over the correctly preloaded RAM image, `r_modules_funcs_p`
becomes NULL, and `btdm_rom_ref_init` stores through NULL+0x19c.
(The browser build's LoadProhibited variant at PC 0x400dc899,
A2=0x58, is the same function family under GNU-ld layout/codegen; its
ELF is not available here to symbolize.)

Engine side: `esp-soc/src/machine.rs` `load_rom` already back-fills
the ROM-side copy from the section — but gated to `S::NAME ==
"esp32c3"` (comment cites the C3 `btdm_controller_rom_data_init`).
Classic esp32 (`S::NAME == "esp32"`, `esp32/src/soc.rs:19`) was
omitted despite having the identical symbol pair
(`_data_start_btdm_rom` 0x4000d4f4, `.data_btdm` section) and the
identical ROM copy routine.

## Fix

`esp-soc/src/machine.rs`, `load_rom`: extend the gate to
`S::NAME == "esp32c3" || S::NAME == "esp32"` (comment updated with the
classic `btdm_r_data_init` citation). No other chip's ROM load changes.

New hermetic test `esp32/tests/rom_btdm_data.rs`
(`classic_rom_backfills_btdm_initializer_at_its_rom_source`, ignored
like the other ROM tests — needs `ESP32SIM_ROM_DIR` with
`esp32_rev300_rom.elf`): loads the ROM, then asserts the ROM source
`*_data_start_btdm_rom` carries the `.data_btdm` image (cell and first
word) and that the RAM cell holds its initialiser.

Pre-fix failure (verbatim):

```
thread 'classic_rom_backfills_btdm_initializer_at_its_rom_source' panicked at esp32/tests/rom_btdm_data.rs:33:5:
assertion `left == right` failed: ROM-side .data_btdm copy at 0x4000d890 must carry the r_modules_funcs_p initialiser
  left: 0
 right: 1073413484
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
```

Post-fix: `1 passed`.

## Post-fix native boots (fixed binary, same guest/ROM)

Unhooked: **no LoadProhibited/StoreProhibited in `BLEDevice::init`**.
Guest proceeds into the real controller; next named stage verbatim:
`E (?) task_wdt: CPU 0: btController` with backtrace
`0x4003ca02 0x4005516e 0x4017f042 0x40169633 0x40169b6b 0x40093e41`
symbolized `r_rwip_init` / `r_rw_pre_main` / `btdm_controller_task` —
the real controller task spins waiting on RWBT hardware the engine
does not model without hooks, so the task watchdog aborts and the
guest reboots. That stall is the known unhooked behaviour, not the
init fault.

Hooked (`--ble`): still PASS — `BLE_START`, `BLE_ADV_OK:1`,
`BLE_DONE`, advertising line as before. No regression.

## Tests

- `cargo test --release -p esp32 --test rom_btdm_data -- --include-ignored`
  with `ESP32SIM_ROM_DIR=<esp-rom-elfs 20260528>`: FAIL pre-fix above,
  PASS post-fix.
- `cargo test --release -p esp32 -p esp-soc -- --include-ignored --skip external_`
  (same ROM dir): all suites green (esp-soc 644+19+7+13+1, esp32
  342+54+…; 0 failed).
- `cargo clippy -p esp32 -p esp-soc --all-targets -- -D warnings`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings`: fails in the
  `esp32sim` (cli) crate with 10 unreachable-pattern errors (lib) /
  13 errors incl. E0425/E0609 (lib test). Verified identical with this
  change stashed — pre-existing on md tip with rustc 1.100.1, untouched
  by this change (diff is esp-soc + the new esp32 test only).

## Browser-cell caveat (FE re-proof owns this)

Whether the browser cell reaches `BLE_ADV_OK:1` after repin depends on
the FE supplying the compiled ELF to `esp32sim_ble_virtual` (hooks), as
the runner does via `firmwareElf`/`boardElfMap`
(`esp32sc-runner.ts` `startBle`). If the browser build's ELF is absent
or rejected (`Ble::enable` needs every named symbol plus
`esp_bt_controller_init` extent ≥ INIT+trampoline; `esp-soc/src/elf.rs`
reads sizes only from SHT_SYMTAB), the guest falls back to the unhooked
path fixed here and will stall in `btController`/WDT instead of
advertising. Re-proof should check the runner's BLE ELF rc/log line.
This note does not claim the browser cell passes.

## Gates / environment

Memory rule readings (MemAvailable / PSI-memory-full-avg10 / loadavg):
setup 6,495,108 KiB / 0.00 / 16.00 (spawn ~6.4 GiB); pre-build
10.19→13.44 load at 5,581,620→4,991,572 KiB / 0.00 (between the two
readings MemAvailable dipped to 3,022,752 KiB once while other lanes
built; no cargo build was started then — the prebuilt same-code binary
was used for the first repro, builds resumed at 5.58 GiB); CLI build at
4,663,064→4,544,540 KiB / 0.00 / load 11.5–11.7; tests/clippy at
8,722,120–9,519,544 KiB / 0.00 / load ≤13.4. All build/test launches
had MemAvailable ≥ 4,096 MiB (two readings) and PSI full avg10 ≤ 2;
load exceeded 12 at spawn-line but launches proceeded per the
≥4 GiB + PSI rule, reported here. `CARGO_BUILD_JOBS=2`; all scratch
under the worktree `.tmp-vitest/` (cargo target, sketch, logs); disk
free stayed ≥3.8 GiB (guard 3 GiB). Backend :5000 was healthy
(`{"status":"ok",…}` at repro time) and not needed — the guest was
compiled with the local Arduino toolchain instead.

Sketch/toolchain: arduino-esp32 3.3.10 (`~/.arduino15`), xtensa-esp-elf
esp-14.2.0_20260121 addr2line/objdump/nm, esp-rom-elfs 20260528
`esp32_rev300_rom.elf`, rustc/cargo 1.100.1 stable.

## Addendum 2026-12-16: browser-ELF capture lane (pinpoint, no engine change)

FE re-proof on pin bb8199dd (engine 5dcc42d ⊃ cf6dc559) still panicked
3× at `PC 0x400dc899 PS 0x00060330 A0 0x800db2ea A2 0x58 EXCCAUSE 0x1c`
with runner log `BLE virtual {"rc":0,"bytes":10213692,"via":"firmwareElf"}`
(FE md 4f4ae252). This lane captured the browser ELF (recipe below) to
symbolize that PC and re-run it natively. Verdict: **the FE-lane elf is
not reproducible any more — the shared compile-assets state changed
between the FE runs (~08:00–08:06) and the captures (08:19–08:25), and
the deterministic current elf passes hooked in both the pinned wasm
bridge and the native CLI. No engine hook-resolution defect is sourced
from the captured elf; no engine change is made.**
(FE re-proof of the `lib-ble` sweep cell is expected to pass now — it
did, PASS, in the capture worktree whose `src/`+`public/` trees are
byte-identical to FE md except the generated `public/version.json`.)

### Capture recipe (scratch FE worktree, discarded, no FE commit)

FE wt `wt-fe-elfcap` from FE `md` 4f4ae252 (branch `agent/elfcap-scratch`,
deleted with the wt), `node_modules` symlinked from FE main, vite dev
no-HMR (`vite.esp32sc-nohmr.config.mjs`, port 5182, `--strictPort`,
`ss`-checked free, `TMPDIR/TEMP/TMP=<wt>/.tmp-vitest`,
`LIBGL_ALWAYS_SOFTWARE=1` — mesa llvmpipe verified via glxinfo), backend
:5000 health `{"status":"ok",…}`. Playwright spec (scratch only) copied
the sweep's `lib-ble` sketch/setup verbatim and added an
`addInitScript` `Worker.prototype.postMessage` hook capturing the START
payload's `boardElfMap`/`boardHexMap` values
(`workerStartPostamble.js:160`) into `window.__capElfB64/__capBinB64`
— the least invasive point: `__openhwLastCompileResult`
(`genericBoardCompile.js:202`) drops `compiled.elf`. `/api/compile`
aborted+counted (0 backend hits). Two capture runs + one full sweep
`lib-ble` cell run in that wt, all identical:

```
ELFCAP elf bytes=8358204 sha256=a847ac3165f4988d604fa2f18fb6fc78efd368f08a3fd99192c26510e40bf93a
ELFCAP bin bytes=4194304 sha256=81cd3931a209cb65978030da2a8a8091a13485e25be05b2e67e1c1386fce811d
[Esp32ScRunner] BLE virtual {"rc":0,"bytes":8358204,"via":"firmwareElf","logs":[]}
serial: BLE_START / BLE_ADV_OK:1 / BLE_DONE   (verdict pass=true)
compile steps: ld.lld exit1 (IRAM0 overflow 3271 B) → ld.lld+ICF exit1
 → ld.bfd (xtensa-esp32-elf-ld.bfd, real IDF sections.ld) exit0 (110 s)
packs: esp32:esp32:esp32, SPI, Wire, BLE, x32-sysroot, classic-overlay, esp32-ledc-overlay
SWEEP lib-ble pass=true … 1 passed (3.2m)   [the unmodified sweep cell]
```

Captured elf is **8,358,204 B ≠ FE lane's 10,213,692 B**: a different
link (layout/debug/archive pull set), so the FE fault PC does not
transfer. Symbolized in the captured elf (xtensa-esp32-elf-addr2line):
`0x400dc899` → `gpio_config` (esp_driver_gpio gpio.c:357);
`A0 0x800db2ea` stripped of the Xtensa window-callinc top bits →
`0x400db2ea` → BLEService map `emplace` helper. Neither is on the
`BLEDevice::init` path. The init-path fault family in this layout is
`btdm_rom_ref_init` at `0x40176634` (.flash.text) — the pre-fix native
fault PC class, not `0x400dc899`.

### Native repro with the captured elf/bin (engine wt, md 2f609582)

Hooked (`--chip esp32 --board none --boot rom --flash-image <bin>
--elf <elf> --ble`, ROM esp32_rev300_rom.elf 20260528): PASS —
`BLE_START`, `BLE_ADV_OK:1`, `BLE_DONE` (exit-on matched, 0.892 s emulated).

Unhooked (same minus `--ble`): no init panic — guest progresses into
the real controller, next named stage verbatim `E task_wdt: CPU 0:
btController … Aborting.` with backtrace
`0x4003c9fd 0x4005516e 0x4018c236 0x40176807 0x40176d3f 0x40093fad`
symbolized r_rwip_init / r_rw_pre_main / btdm_controller_task /
vPortTaskWrapper — the known unhooked stall cf6dc559 leaves. So for
this elf the hook **does** intercept (`Ble::enable` + `install`), and
the unhooked path is fixed too.

### Symtab diff: captured elf vs `Ble::enable` wants

`esp-soc/src/ble/vhci.rs:270` `Ble::enable` needs (readelf -sW on the
captured elf; each name exactly one record — no duplicates/renames):

| symbol | need | captured elf |
|---|---|---|
| `esp_bt_controller_init` | required + size ≥ INIT(48)+code(150)=198 | `0x400ea4a0` FUNC sz 531, .flash.text |
| `_bt_controller_bss_start/end` | required, span ≥512 in DRAM | `0x3ffc76a4`/`0x3ffc821c` ABS, span 0xB78 |
| `xTaskCreatePinnedToCore` | required | `0x40096a4c` sz 124 |
| `vTaskDelay` | required | `0x400960bc` sz 62 |
| `esp_bt_controller_enable` | required | `0x400ea6b4` sz 112 .flash.text |
| `esp_vhci_host_register_callback` | required | `0x400ea40c` sz 22 .flash.text |
| `esp_vhci_host_check_send_available` | required | `0x400ea3b8` sz 13 .flash.text |
| `esp_vhci_host_send_packet` | required | `0x400ea3c8` sz 66 .flash.text |
| `esp_bt_controller_get_status`, `esp_bt_mem_release`, `esp_bt_controller_rom_mem_release`, `esp_ble_tx_power_get` | optional | present |
| `esp_bt_controller_disable/deinit/mem_release`, `esp_ble_tx_power_set(_enhanced)` | optional | absent (by design; unused by this sketch) |

No missing/renamed/duplicated required symbol, no IRAM locus, no
trampoline-room failure: init is a plain `.text.esp_bt_controller_init`
flash function (bt.c.obj in `libbt.a`).

### Why the FE elf differed (timeline evidence)

- FE vite (wt-fe-libble28) started 07:59:05; its log stops ~08:06.
  The compile-assets plugin snapshots its pack allowlist from
  `data/fqbns.json`+`web/board-runtime.json` on **first request per
  vite process** and caches it forever (`vite-plugins/compile-assets.js`
  `loadAllowlist`), so each vite launch pins the pack set of its
  launch minute.
- 08:08–08:10 a parallel pack lane rebuilt esp32 packs
  (`dist/packs/cores/…/esp32h2/eb63ca2bdd19` 08:08, pruned+libs
  `eb63ca2bdd19` 08:10; P4 `ecc4a5f6f5e3` 08:21) and regenerated the
  indexes (`data/fqbns.json` mtime 08:22:54; `web/board-runtime.json`,
  `web/pack-files.json`, `web/libraries.json` 08:23:22).
- Classic esp32 pack *contents* did not change today
  (`…/esp32-esp32-esp32/cb661e7bf54c` Dec 7/10; pruned same hash), and
  the two on-disk classic core packs (`cb661e7bf54c` vs `5f781b8360a3`)
  carry **byte-identical `libbt.a`** (sha256 d500529e…) with identical
  `bt.c.obj` (`esp_bt_controller_init` sz 0x233, `.text.…`): the bt.o
  locus/size did not move. They differ in link plan/archive set
  (lnk/ 162 vs 77 members, extensionArchives) — enough to change the
  ld.bfd layout and elf size (10,213,692 vs 8,358,204 B) between
  registry snapshots.

Pinpoint: the FE panic came from a browser elf linked under the
pre-rebuild registry snapshot (different link layout; its
`0x400dc899` fault is in that layout's init path, guest executing the
real controller init — consistent with a hook miss or a corrupted
trampoline neighbourhood in that layout, **not distinguishable without
that elf**). Under the current registry the same sketch+pin passes
3× in wasm and natively. No engine patch is sourceable from available
evidence, and none is invented here.

Unblock/next step (FE/pack lane, no engine change): re-proof `lib-ble`
on current packs (expected PASS, already observed in the capture wt).
If a future pack set again yields a ~10.2 MB elf + the same panic,
recapture with the recipe above **before** changing engine code:
symbolize the fault PC/A0 in that elf, dump the table above, and check
`esp_bt_controller_init` section/size/duplicates first.

### Tests (this lane; wt code-change-free, so md baseline)

- `ESP32SIM_ROM_DIR=$HOME/.espressif/tools/esp-rom-elfs/20260528 cargo
  test --release -p esp32 -p esp-soc --no-fail-fast --
  --include-ignored --skip external_` (`CARGO_TARGET_DIR=<wt>/.tmp-vitest/target`,
  `CARGO_BUILD_JOBS=2`): EXIT 0 — esp-soc 644+19+7+13+1, esp32
  342+54+1+4+1+15+15+6+9+1+1+2, 0 failed. (With
  `ESP32SIM_ROM_DIR=web/wasm/fw` the suite is red only in
  `camera_jpeg` 2 tests: that test reads
  `$ESP32SIM_ROM_DIR/esp32_rev300_rom.elf` directly with no fallback
  (`esp32/tests/camera_jpeg.rs:42`) and fw/ has no rom elf fetched —
  env issue, not a regression; cf6dc559 lane used the rom-elfs dir.)
- `cargo clippy -p esp32 -p esp-soc --all-targets -- -D warnings`:
  clean (EXIT 0). The cli crate's pre-existing unreachable-pattern
  warnings on this toolchain are untouched (no cli change).
- Gates: MemAvailable 6.6–10.2 GiB across launches (two readings each
  ≥4,096 MiB), PSI memory-full avg10 0.00–0.05, load 5.1–12.7 (launches
  proceeded per ≥4 GiB + PSI rule, reported); disk free 3.0–3.7 GiB,
  never <2.5 GiB; all scratch under `<wt>/.tmp-vitest/` (deleted), FE
  capture wt removed. Toolchain: xtensa-esp-elf esp-14.2.0_20260121,
  esp-rom-elfs 20260528, mesa 25.3.6 llvmpipe (software GL).

## Addendum 2026-12-16 (recapture lane 2): faulting 10.2 MB elf
## symbolized — missing guest constructor, engine hooks exonerated
## (pinpoint, no engine change)

The faulting elf **was recaptured bit-identically** under closure
conditions and symbolized. The fault is not in the controller-init
path at all: the guest image is missing the BLE library constructor,
so Arduino core init releases BLE memory, `BLEDevice::init` aborts
before ever calling the controller, `createServer()` returns
nullptr, and the sketch dereferences a NULL `BLEServer*`. The engine
hooks are never reached in the faulting run, and the same elf faults
identically with hooks uninstalled. Fix locus is the FE browser
zip-compile of `BLEDevice.cpp`, not engine hook interception; no
engine patch is made.

### Capture (two runs, engine wt scratch, FE wt discarded)

Scratch FE wt from FE md `d52c721b`, vite no-HMR `:5182` strictPort
(ss-checked), `LIBGL_ALWAYS_SOFTWARE=1`, backend `:5000` healthy
(`{"status":"ok",…}`), `/api/compile` aborted+counted (0 hits),
Worker-postMessage START-payload hook as in the previous addendum.
Registry files under `Pictures/wasm-compiler` are unchanged since
08:48:27/08:48:50 today (the closure snapshot); the pack variable is
the **vite backend proxy**, not the registry:

- Run A (deviation found and corrected): vite launched without
  `VITE_API_BASE_URL` and without FE main's untracked `.env`
  (`VITE_API_BASE_URL=http://localhost:5000/api`) → proxy falls back
  to `http://localhost:5001` (`vite.config.js:85`) → vite log
  `http proxy error: /api/lib-zip?name=BLE&arch=esp32
  AggregateError [ECONNREFUSED]` → the BLE core-zip fetch returns
  null (`zipLibraries.js:83-84`, `browserCompile.js:351`) → BLE
  takes the packed path (`browserCompile.js:372` isPacked continue,
  despite `:324` packedExtensionBlocked) → packs
  `["esp32:esp32:esp32","SPI","Wire","BLE","x32-sysroot",
  "classic-overlay","esp32-ledc-overlay"]`, elf **8,358,204 B**
  sha256 `a847ac3165f4988d604fa2f18fb6fc78efd368f08a3fd99192c26510e40bf93a`
  (byte-identical to the previous lane's passing capture), serial
  `BLE_ADV_OK:1 / BLE_DONE`, `BLE virtual {"rc":0,"bytes":8358204,…}`.
- Run B (closure conditions): fresh vite with
  `VITE_API_BASE_URL=http://localhost:5000/api` → lib-zip via `:5182`
  is 200 (280,528 B, same as `:5000` direct) → packs
  `["esp32:esp32:esp32","SPI","Wire","x32-sysroot","classic-overlay",
  "esp32-ledc-overlay"]` (BLE via `zip0.o…zip25.o` clang steps),
  elf **10,213,692 B** sha256
  `96fc0025b7d04f4317fe82476af041e94908541df4a95e826d2ebc7c0e92e14d`,
  bin 4,194,304 B sha256 `0ef4e663…`, `BLE virtual
  {"rc":0,"bytes":10213692,"via":"firmwareElf"}`, serial `BLE_START`
  then the identical panic: `PC 0x400dc899 PS 0x00060330 A0
  0x800db2ea A2 0x00000058 EXCCAUSE 0x1c EXCVADDR 0x84`,
  `ELF file SHA256: 96fc0025b`.

### Symbolization (xtensa-esp32-elf-addr2line/objdump on run-B elf)

- PC `0x400dc899` = `FreeRTOS::Semaphore::take(String)`
  (`/inc/zip/BLE/src/FreeRTOS.cpp:200`): `l8ui a8, a2, 44`.
  EXCVADDR `0x84` = A2 `0x58` + 44.
- A0 `0x800db2ea` → return `0x400db2ea` =
  `BLEServer::createService(BLEUUID, unsigned long, unsigned char)`
  (`BLEServer.cpp`), at `addi a10, a2, 88` (0x400db2dd) +
  `callx8 take` (0x400db2e7): callee A2 = caller A10 (callx8 window
  shift) = `this + 88`. A2 = `0x58` = 88 ⇒ **`this` (the
  `BLEServer*`) is NULL**; offset 88 is its `m_semaphore`
  (`FreeRTOS::Semaphore`) member.
- Caller chain: `setup()` (0x400d22bc) calls
  `BLEDevice::createServer()` (0x400d9638, `BLEDevice.cpp:189`):
  `l8ui initialized (0x3ffc3948); beqz → movi a2,0; retw` — returns
  nullptr when the file-static `initialized` is false; otherwise
  allocates/caches `m_pServer`.
- `BLEDevice::init(String)` (0x400d96f8): if `btMemReleased(1)`
  (BLE) returns nonzero it jumps to the epilogue with its
  success register zeroed and **never stores `initialized=1`**
  (the store exists only on the security-param success path,
  0x400d97a3 `s8i a8,a4,0`). So by `createServer()` time
  `initialized` is still false.

### Native repro (CLI `esp32sim` built from wt md `32daa4da`,
### ROM `esp32_rev300_rom.elf` 20260528, captured bin+elf)

- Hooked (`--ble --elf`): same panic verbatim — `BLE_START`, then
  `LoadProhibited PC 0x400dc899 … EXCVADDR 0x84`, backtrace
  `0x400dc896:0x3ffcc968 |<-CORRUPTED`, `ELF file SHA256: 96fc0025b`,
  reboot loop. No `BLE_ADV_OK`.
- Unhooked (same minus `--ble`): **identical fault** — same PC
  `0x400dc899`, same EXCVADDR `0x84`, same reboot loop. Hooks are
  irrelevant to this fault.
- Hooked with `--trace-fn` on `esp_bt_controller_init/enable/
  get_status`, `esp_bluedroid_init/enable`, the three
  `esp_ble_gap*/gattc/gatts register_callback`, `esp_ble_gap_set_*`
  (each probe armed, 1–2 functions): **zero `[fn]` hits** across
  repeated boots — the guest never calls any controller or
  Bluedroid callback-registration function; it aborts at the
  `btMemReleased` check before `btStart()`.
- Hooked with `--watch 0x3ffc3499` (`_bleMemReleased`): stop at
  emulated 0.162 s in `_btUpdateMemReleasedFlags+0xe`
  (0x400d52d6, `s8i` of 1), return address into
  `__wrap_esp_bt_mem_release` (A0 `0x800d5364`), A2 = 1 (BLE mode)
  — long before `BLE_START`.

### Root cause (guest image, sourced end to end)

1. **Missing constructor in the zip-compiled BLE TU.** The BLE
   library marks itself in-use via
   `__attribute__((constructor)) _setBleLibraryInUse()`
   (`esp32-hal-alloc-ble-mem.h`, included by `BLEDevice.cpp`),
   which sets `_bleLibraryInUse = true` before `app_main`. In the
   run-B elf: no `_setBleLibraryInUse` symbol at all; the only
   reference to `_bleLibraryInUse` (0x3ffc349b) in the whole
   `.flash.text` disassembly is the *load* in `bleInUse()`
   (0x400d531f) — no store exists; `__init_array_start/end`
   (0x3f429020..0x3f429050) holds 12 entries
   (hardware-serial/String/SPI/TwoWire sub-I, esp_ipc_init,
   stack-guard, timer-calibration, reset-reason, wifi-log-level,
   eh-globals, gnu_cxx) and no BLE constructor. The packed
   `BLEDevice.cpp.o` from the BLE pack (sha-pinned
   `fabf3e74…`, extracted from
   `dist/packs/libs/esp32/esp32-esp32-esp32/BLE/3.3.10/cb661e7bf54c/pack.tar.br`)
   **has** `t _setBleLibraryInUse` plus a `.ctors` section — the
   packed path (run A) therefore passes.
2. **Core init releases the BLE memory.** `initArduino()`
   (`esp32-hal-misc.c:353-354`): `if (!bleInUse() && !(userOverridden
   && btInUse())) btMemRelease(BT_MODE_BLE);` — with the flag false
   it calls `btMemRelease(1)` → `__wrap_esp_bt_mem_release(1)` →
   real `esp_bt_mem_release(1)` returns ESP_OK →
   `_btUpdateMemReleasedFlags(1)` sets `_bleMemReleased = 1`
   (watch hit above; xrefs: the only `btMemRelease` callers are
   initArduino ×2 and `btStartMode`'s BR/EDR branch, unreachable
   here).
3. **`BLEDevice::init` refuses to start.** Its first check,
   `btMemReleased(ESP_BT_MODE_BLE)`, is now true → returns without
   setting `initialized` (and without calling `btStart`, hence the
   zero trace hits).
4. **`createServer()` returns nullptr; sketch dereferences it.**
   `srv->createService(...)` with `srv == NULL` → semaphore member
   at NULL+88 → `Semaphore::take` loads `[0x58+44]` →
   LoadProhibited at PC 0x400dc899. This bin faults the same way
   unhooked, i.e. it would fault on silicon too; it is not an
   emulator defect.

Pinpoint for the FE lane: the drop is in the browser zip-compile
link path for `zip12.o` (`BLEDevice.cpp`), before/regardless of the
final ld.bfd link — FE `full-worker.js:2338-2341,2393-2395` already
KEEPs `.init_array SORT(.init_array.*)` for clang ctors, so the
next step is dumping that TU's sections/symbols in the worker
(`_setBleLibraryInUse`, `.ctors` vs `.init_array` emission,
sdkconfig guard `CONFIG_BT_CONTROLLER_ENABLED`, and survival
through `normalizeXtensaInputs`) rather than engine changes.

### Symtab diff: run-B elf (10,213,692 B) vs run-A elf (8,358,204 B)

All `Ble::enable` (`esp-soc/src/ble/vhci.rs:270`) requirements are
present exactly once in both; only addresses shift. No
duplicate/renamed/IFUNC/veneer record, no IRAM locus (all in
section 17 `.flash.text`), init extent 531 ≥ 48+208 trampoline in
both. Hook interception by symbol value therefore behaves
identically in both layouts — it simply is never reached in run B.

| symbol | run-B (faulting) | run-A (passing, prior addendum) |
|---|---|---|
| `esp_bt_controller_init` | `0x400eaf98` sz 531 .flash.text | `0x400ea4a0` sz 531 .flash.text |
| `_bt_controller_bss_start/end` | `0x3ffc7564`/`0x3ffc80dc` ABS span 0xB78 | `0x3ffc76a4`/`0x3ffc821c` span 0xB78 |
| `xTaskCreatePinnedToCore` | `0x40096a4c` sz 124 | `0x40096a4c` sz 124 |
| `vTaskDelay` | `0x400960bc` sz 62 | `0x400960bc` sz 62 |
| `esp_bt_controller_enable` | `0x400eb1ac` sz 112 | `0x400ea6b4` sz 112 |
| `esp_vhci_host_register_callback` | `0x400eaf04` sz 22 | `0x400ea40c` sz 22 |
| `esp_vhci_host_check_send_available` | `0x400eaeb0` sz 13 | `0x400ea3b8` sz 13 |
| `esp_vhci_host_send_packet` | `0x400eaec0` sz 66 | `0x400ea3c8` sz 66 |
| `esp_bt_controller_get_status` | `0x400eb21c` sz 10 | present |
| `esp_bt_mem_release` / `…_rom_mem_release` | `0x400eaf1c` sz 124 / `0x400eae10` sz 158 LOCAL | present |
| `esp_ble_tx_power_get` | `0x400eb228` sz 16 | present |
| optional disable/deinit/mem_release, tx_power_set(_enhanced) | absent (by design) | absent |
| **`_setBleLibraryInUse` constructor** | **ABSENT (no symbol, no store, not in init_array)** | present via packed .o `.ctors` (behavioural: flag set, init proceeds, `BLE_ADV_OK:1`) |

### Tests (this lane; no engine code change, wt on md `32daa4da`)

- `ESP32SIM_ROM_DIR=$HOME/.espressif/tools/esp-rom-elfs/20260528
  CARGO_TARGET_DIR=<wt>/.tmp-vitest/target CARGO_BUILD_JOBS=2
  cargo test --release -p esp32 -p esp-soc --no-fail-fast --
  --include-ignored --skip external_`: EXIT 0, 1135 passed,
  0 failed (21 suites).
- `cargo clippy -p esp32 -p esp-soc --all-targets -- -D warnings`:
  clean (EXIT 0).
- Gates: heavy launches (capture ×2, CLI build, native runs,
  suites) each at MemAvailable ≥ 4,096 MiB on two readings with
  PSI-memory-full avg10 ≤ 2 (readings ranged 4.2–7.0 GiB at
  launches; load 5–15 reported, launches proceeded per the
  ≥4 GiB + PSI rule); hard floor 2,048 MiB never crossed by a
  launch of this lane. Disk free 9.3–12 GiB. All scratch under
  `<wt>/.tmp-vitest/` (deleted after; FE capture wt removed with
  branch `scratch/elfcap2`). Toolchain: xtensa-esp-elf
  esp-14.2.0_20260121, esp-rom-elfs 20260528, mesa 25.3.6 llvmpipe.
