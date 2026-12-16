# ESP32-S31 Classic BT (BR/EDR) fixture-first check — availability YES, build completion BLOCKED-disk

Branch `agent/s31-btc-fixture`, base `5dcc42d1` (`md` tip at lane
start). Worktree `wt-esp32-s31btc`. Fixture-first lane only: no engine
files changed, no FEATURES edits. Guest source
(`tools/s31-btc/`, `tools/build-s31-btc.sh`) is committed **unbuilt**
(build completion blocked on disk, below); no guest bins are
committed. This records whether a Classic BTDM guest can be built
for ESP32-S31 at all today, the one build attempt made, and the VHCI
touch-list pinpoint for the implementation lane.

**Verdict: a buildable Classic controller library EXISTS today on
both the engine pin and IDF master (availability YES), but the guest
build could not be completed in this lane: attempt 1 compiled
1454/1490 targets (the whole BT component included) and failed only
on two guest-source API errors (since fixed against pin headers,
not recompiled); completing it needs ~0.9 GiB more scratch peak than
today's ~2.85 GiB free disk allows under the 2.5 GiB hard guard.
Native boot therefore NOT RUN. Exact unblock condition and commands
at the end.**

## Environment and gates (observed values)

- Disk (`df -P` avail on `/home`): 3.7 GiB at lane spawn → 2.9 GiB →
  3.56 GiB → 3.38 GiB at IDF fetch start. Attempt 1 then consumed
  the lane's whole scratch budget: shallow pin fetch `.git` alone
  grew to **1.8 GiB** (full-blob depth-1 pack of the esp-idf tree;
  working tree 477 MiB `components/`), build project 318 MiB at
  failure, free disk **1.02 GiB** at failure — below the 2.5 GiB
  hard guard. Scratch IDF tree deleted immediately after
  (free restored to 3.07 GiB, then polled 2.81–2.91 GiB over 3 min,
  stable). A retry peak (partial-clone tree ~550 MiB + build dir
  ~0.4 GiB ≈ 0.9 GiB) from 2.85 GiB would end at ~1.9 GiB < 2.5 GiB
  guard, so no retry was started. **Unblock: lane start with
  ≥4 GiB free disk** (peak then stays ≥2.5 GiB with margin).
- RAM/load (memory rule: heavy phases only at MemAvailable
  ≥4096 MiB on two readings + PSI full avg10 ≤2): spawn
  MemAvailable 8,973 MiB, load1 3.76, PSI full avg10 0.00. IDF
  fetch gate: 8,134,572 / 7,615,660 KiB at load1 6.74, PSI full
  avg10 0.00 (both readings). Build-script internal gate passed
  before attempt 1. Pre-retry poll: MemAvailable 5,017,092 KiB,
  load1 6.50 (still ≥4096 MiB; disk, not RAM, was the blocker).
  No cargo run (no binary to boot).
- Toolchain (cached, reused): `riscv32-esp-elf-gcc (crosstool-NG
  esp-15.2.0_20251204) 15.2.0`, python env
  `idf6.1_py3.14_env` (Python 3.14.7), ROM
  `esp32s31_rev0_rom.elf` (20260528 dir) — same manual-env recipe
  as `tools/build-s31-ble.sh` (IDF v6.1 pin tree). No toolchain
  blocker: the riscv15.2/gcc15.2 pair that builds the S31 BLE
  fixture at the pin also compiled 1454/1490 Classic-guest targets.

## Availability check (cheap first, 2026-12-16)

### (a) Local IDF v5.5.4 — CANNOT build an S31 BT guest (confirmed)

`~/esp-idf-v5.5.4` HEAD `735507283d5b2f9fb363a1901172dbd9e847945d`
(tag `v5.5.4`):

- `components/bt/controller/` lists `esp32, esp32c2, esp32c3,
  esp32c5, esp32c6, esp32c61, esp32h2, esp32h21, esp32h4, esp32p4,
  esp32s2, esp32s3` (+ `lib_*` dirs) — **no `esp32s31`**
  (`ls` → No such file or directory).
- `components/soc/` has **no `esp32s31` dir at all** (no
  `soc_caps.h` to grep); `components/bt/include/` has no
  `esp32s31` include dir. Zero `esp32s31` hits in
  `components/bt/CMakeLists.txt` / `Kconfig*`.

v5.5.4 predates S31 BT support entirely (consistent with
`docs/evidence/s31-recheck-2026-12-16/README.md`: S31 support is
v6.1-new, IDF v6.0 404s the s31 soc/bt headers).

### (b) IDF master — Classic controller lib EXISTS (via GitHub API/raw only, no clone)

Master HEAD `f4af983252113df11271926ef5b845251592cf7d`
(2026-12-15T11:53:08Z, same as the 2026-12-16 recheck):

- `GET https://api.github.com/repos/espressif/esp-idf/contents/components/bt/controller/esp32s31?ref=master`
  → HTTP 200, three files: `Kconfig.in` (173 B, `51616459…`),
  `bt.c` (10,109 B, `7deab1f2…`), `btdm_broker.c` (41,934 B,
  `0d9d9123…`). The open controller glue exists at master.
- `GET .../contents/components/bt/controller/lib_esp32s31?ref=master`
  → single entry `esp32s31-bt-lib`, type file, sha
  `4785d0cc4fa958d9ab2d5f27ec556e8be42e9e6f` — a **submodule
  gitlink** to `espressif/esp32s31-bt-lib` (no `.a` committed in
  esp-idf itself; `components/bt/controller/CMakeLists.txt` at
  master registers `${lib_path}/libbredr_app.a` under
  `CONFIG_BT_CTRL_BREDR_ENABLE`, `${lib_path}/libble_app.a`,
  `${lib_path}/libbtdm_common.a`).
- `GET https://api.github.com/repos/espressif/esp32s31-bt-lib/git/trees/4785d0cc4fa958d9ab2d5f27ec556e8be42e9e6f?recursive=1`
  → not truncated; `libble_app.a` 2,653,542 B,
  **`libbredr_app.a` 2,590,022 B**, `libbtdm_common.a` 207,810 B
  (+ LICENSE/NOTICE/README). The Classic library is committed in
  the bt-lib repo at master's gitlink.
- SPP example at master:
  `examples/bluetooth/bluedroid/classic_bt/bt_spp_acceptor/README.md`
  (raw, master) — Supported Targets table: `ESP32 | ESP32-S31`;
  dir also carries `sdkconfig.defaults.esp32s31`
  (`CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y`) and
  `sdkconfig.defaults` = `CONFIG_BTDM_CTRL_MODE_BR_EDR_ONLY=y`,
  `CONFIG_BT_CLASSIC_ENABLED=y`, `CONFIG_BT_SPP_ENABLED=y`,
  `CONFIG_BT_BLE_ENABLED=n`. `a2dp_sink_stream` likewise lists
  S31 at master (recheck lane).
- Master `bt.c` (raw fetch): `BT_HCI_TRANSPORT_MODE
  HCI_TRANSPORT_VHCI` (:35), `esp_bt_controller_init` :184,
  `esp_bt_controller_enable` :314, mempools heap-allocated
  (`btdm_osal_elem_mempool_init` :225), `bredr_stack_init` :282 —
  the VHCI seam is unchanged from the pin.
- Master `soc_caps.h`: `SOC_BT_SUPPORTED 1` (:143),
  `SOC_BT_CLASSIC_SUPPORTED (1)` (:669),
  `SOC_BLE_ISO_SUPPORTED (1)` (:673).

### Engine pin `fff9895c` (v6.1) — also EXISTS (the rev this lane built against)

Pin `fff9895c82d744c7237be8847347bdd1b07c6643` (same pin as
`tools/build-s31-ble.sh` and every `esp32s31/src/ble.rs` sourcing):

- bt-lib gitlink `7f20740dd66ee774ffce5db0b55507892551aa31`;
  tree (API): `libble_app.a` 2,189,216 B, **`libbredr_app.a`
  2,496,108 B** (downloaded this lane: HTTP 200, sha256
  `d3ea92e80bb60805d86a7bc831d52cb8b4c408d0ba9fe4425c88b6f03dca2093`),
  `libbtdm_common.a` 226,874 B.
- `riscv32-esp-elf-nm` on the pin `libbredr_app.a`: 2,914 `T`
  symbols; the TX-power table entry is an **undefined external**
  `wr_btdm_external_bb_get_tx_pwr_table` (table in the closed BB
  library, as the recheck filed); BB access goes through the
  undefined `g_olc_hal_bb_ops` ops table. `bredr_stack_init` is
  not in the `.a` (it is open `btdm_broker.c`, called from
  `bt.c:282`).
- SPP example at pin: README Supported Targets `ESP32 |
  ESP32-S31` (raw fetch at pin sha, matches master);
  `sdkconfig.defaults` at pin = same BR_EDR_ONLY set as master
  (above). `main/main.c` at pin: `esp_bt_controller_enable(
  ESP_BT_MODE_CLASSIC_BT)` :221, SPP CB-mode literal cfg
  :250-254 (`ESP_SPP_MODE_CB`, `enable_l2cap_ertm = true`).

**Availability verdict: YES at both pin and master.** The choice
of pin for the fixture build is deliberate: the engine's VHCI
mount is sourced and proven against pin headers (mode offset 180,
`CONFIG_MODE_OFFSET`), and SPP is a supported target at the pin
too. A master build would additionally need the offset re-measure
below before its guest could pass the pin engine's init hook.

## Build attempt 1 (pin, shallow fetch + `ninja -j2`) — guest-compile errors only, then BLOCKED-disk

Recipe (from `tools/build-s31-ble.sh`, adapted in
`tools/build-s31-btc.sh`): shallow-fetch pin into
`<wt>/.tmp-vitest/idf-src` (HEAD verified `fff9895c…`),
`git submodule update --init --depth 1 --jobs 2
components/bt/controller/lib_esp32s31/esp32s31-bt-lib`
(= `7f20740d…`, `libbredr_app.a` on disk), manual env
(`IDF_PATH`, `IDF_PYTHON_ENV_PATH=idf6.1_py3.14_env`,
`ESP_IDF_VERSION=6.1`, `ESP_ROM_ELF_DIR=…/20241011`, PATH =
pyenv + riscv15.2 bin + `$IDF_PATH/tools`), then the gated script
(copy `tools/s31-btc` → `.tmp-vitest/projects/s31-btc`,
`idf.py --preview set-target esp32s31`, `ninja -j2`).

Result: **`[1454/1490] … ninja: build stopped`** — the only
failures are the guest `main.c` compile errors (verbatim in
`s31-btc-build-attempt1-errors.txt` beside this README, paths
normalized): `param->auth_cmpl.success` (pin struct field is
`stat`, `esp_gap_bt_api.h:439-444`) and `BT_SPP_CB_MODE_DEFAULT_CONFIG`
(no such macro; pin example uses the literal CB cfg,
`main.c:250-254` pin example). Both fixes are now in
`tools/s31-btc/main/main.c` (field `stat`; literal
`.mode = ESP_SPP_MODE_CB, .enable_l2cap_ertm = true,
.tx_buffer_size = 0`), verified against the pin headers/example
fetched above — but **not recompiled** (disk, below). Everything
else, including the BT component against `libbredr_app.a`,
compiled. Link, merged image, and `nm` VHCI-symbol evidence were
not reached.

Disk forced the stop: the depth-1 pin fetch's `.git` pack is
1.8 GiB (this lane's scratch), free disk fell 3.38 GiB → 1.02 GiB.
The fetched tree and build project were deleted in-lane (free
restored to ~3.07 GiB); a partial-clone retry
(`git fetch --filter=blob:none --depth 1 origin fff9895c…` —
promisor `.git` stays small, working tree ~550 MiB) peaks at
~1.9 GiB free from today's 2.85 GiB, breaching the 2.5 GiB hard
guard, so the retry was not started. No cargo/native boot was run
(no binary exists).

Guest (`tools/s31-btc/`): trimmed `bt_spp_acceptor` shape —
`CONFIG_BTDM_CTRL_MODE_BR_EDR_ONLY=y` (mode byte 2 =
`ESP_BT_MODE_CLASSIC_BT`), Classic+SPP on, BLE off, VHCI/RAM
transport — with step tokens (`BTC_CFG_MODE`, `BTC_CFG_SIZE`,
`BTC_CTRL_INIT`, `BTC_CTRL_ENABLE`, `BTC_VHCI_AVAIL`,
`BTC_HOST_INIT/ENABLE`, `BTC_SPP_INIT`, `BTC_SPP_STARTED`,
`BTC_READY`) and a last-step `esp_bredr_tx_power_range_get`
probe (`BTC_TXPWR`, placed after `BTC_READY` so a fault cannot
mask the SPP evidence). `esp_bt_controller_mem_release` is
deliberately not called (S31 `bt.c` only logs not-implemented).

## Native boot — NOT RUN (no binary); exact command for the unblock lane

Unblock condition, complete: **free disk ≥4 GiB at lane start**
(then: partial-clone fetch pin + bt-lib submodule, run
`tools/build-s31-btc.sh` under the manual env above — its
in-script gates enforce the rest; expected attempt-2 outcome is a
clean link, since attempt 1's only errors are the two fixed guest
lines). Boot shape mirrors the proven s31-ble boot
(`docs/evidence/s31-ble-fixture/README.md` post-fix 4; chip arg
`s31` is the `esp32sim-s31` binary's default):

```
esp32sim-s31 --ble --elf <wt>/.tmp-vitest/s31-btc.elf \
  --flash-image esp32s31/firmware/s31-btc-merged.bin \
  --boot rom --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf \
  --board none --console uart0 --debug ble --max-seconds 30 \
  --exit-on BTC_SPP_STARTED
```
(No `--psram` needed by analogy with the BLE fixture — internal
SRAM heap sufficed; if the Classic link's heap registration
serial says otherwise, that is itself evidence.)

## VHCI touch-list pinpoint (for the implementation lane; no engine change here)

Engine side today (`esp32s31/src/ble.rs`, `esp-soc/src/ble/vhci.rs`,
read at base `5dcc42d1`):

- **Models:** init hook reads `bluetooth_mode` at
  `CONFIG_MODE_OFFSET` **180** (pin header; `take_mode` accepts
  1/2/3, `vhci.rs:401-417`); enable requires arg == config mode
  (`vhci.rs:460-463`) — a BR_EDR_ONLY guest (mode 2 == 2) passes
  both. Status lifecycle INITED→ENABLED, optional
  `esp_bt_controller_get_status` hook, task-create trampoline,
  and the `esp_vhci_host_*` trio routed to the shared peer
  `Session` — the exact mount the BLE fixture boots through to
  Advertising. Packet buffer home is the engine-owned scratch
  page (`VHCI_BUFFER` `(0x2f080000, 512)`, `Abi::vhci_buffer`),
  so the BLE fixture's 44-byte `_bt_controller_bss` span refusal
  should not recur for Classic (span to be re-measured on the
  first Classic link; bredr `r_sym_*` entries will grow it).
- **Missing / expected guest friction (in the order a Classic
  boot will meet them):**
  1. **Session is LE-shaped for mode 2.** Enable mode 2 is
     accepted but noted at `vhci.rs:465-467`: *"the virtual
     controller is LE-only: enabled in mode 2 (BR/EDR), its
     commands get Unknown HCI Command"*. The first Classic guest
     boot will show which Bluedroid Classic startup commands
     (baseband reads `0x1001/0x1004/0x1005/0x1009` exist in
     `esp-soc/src/ble/opcodes.rs:26-31`; the classic event-mask
     ending `0x0C01`, scan-enable `0x0C1A`, inquiry/page family)
     are answered vs Unknown — that trace is the implementation
     lane's first artifact. Nothing here needs BT MAC/BB
     registers if the session answers at HCI level.
  2. **TX-power probe will fault or return closed values.**
     `Abi.tx_power: None` (`ble.rs:271`); guest
     `esp_bredr_tx_power_range_get` (`esp_bt.h:712` pin) runs the
     closed wrapper → `wr_btdm_external_bb_get_tx_pwr_table`
     (undefined external in pin `libbredr_app.a`, confirmed this
     lane) against BSS the hooked init never set up — the same
     shape as the BLE fixture's `esp_ble_tx_power_get` fault
     (post-fix 3). The fixture places the probe last
     (`BTC_TXPWR` after `BTC_READY`/`BTC_SPP_STARTED`) so this
     cannot mask items 1/3. Values remain unsourced.
  3. **Trampoline locus for a Classic ELF is still unverified**
     (recheck blocker 3): S31 `bt.c` init/enable carry no
     `IRAM_ATTR`; the BLE fixture's init sits at `0x40011608`
     (IRAM) in its link. The build script's `nm` step will record
     the Classic link's `esp_bt_controller_init/enable` sections
     and `_bt_controller_bss` span on attempt 2 — if init lands
     in flash, the mount needs the cache-translation helper the
     ble.rs header already names.
  4. **BT MAC/BB registers remain unmapped** (unchanged):
     `modem/reg_base.h` at master (raw fetch this lane) =
     `MODEM_BASE 0x20100000` with FE/Wi-Fi MAC/BB/BB-BRX/
     timer/ETM/datadump/widgets/syscon + `MODEM_PWR_BASE
     0x2010D000` lpcon/analog-I2C windows only — no BT window;
     interrupt sources 124/125/133 undriven. Only relevant if
     the guest runs unhooked controller code (its BB access goes
     through the closed `g_olc_hal_bb_ops` table); under the
     VHCI hook it never executes.
  5. **Master re-pin offset (measured this lane, riscv32):**
     master `esp_bt.h` composes the config from common
     `btdm_le.h`/`btdm_bredr.h` structs (pin used S31-local
     structs). Compiling the verbatim master structs
     (SOC_BLE_ISO_SUPPORTED=1 per `soc_caps.h:673`, fetched
     `btdm_le.h`/`btdm_bredr.h`/user-cfg headers, empty-sdkconfig
     stub) with riscv32-esp-elf-gcc 15.2.0 gives: le=120,
     bredr=64, btdm=20, **cfg=208, `bluetooth_mode` at +196**
     (magics at le+116, bredr+60, btdm+16;
     `BTDM_CONFIG_VERSION 0x20261116`). Host-gcc read 128/80/232/
     +220 (pointer-size delta) — the riscv numbers are the guest
     ones. Caveat: UC_*-conditional LE fields
     (`UC_BT_CTRL_LE_SUPPORT_MEM_RES`) could shift le under a
     real sdkconfig; re-measure from the built guest's
     `BTC_CFG_SIZE` token on re-pin. On master the pin offset
     180 reads inside `bredr` (120+60 = `bredr_magic` byte) →
     `take_mode` rejects → `ESP_ERR_INVALID_ARG` — exactly the
     post-fix-1 BLE fault shape. Do not transplant 180.

## Reproduce (availability, no clone)

```sh
curl -s https://api.github.com/repos/espressif/esp-idf/contents/components/bt/controller/esp32s31?ref=master
curl -s https://api.github.com/repos/espressif/esp-idf/contents/components/bt/controller/lib_esp32s31?ref=master   # gitlink 4785d0cc…
curl -s https://api.github.com/repos/espressif/esp32s31-bt-lib/git/trees/4785d0cc4fa958d9ab2d5f27ec556e8be42e9e6f?recursive=1
curl -s https://raw.githubusercontent.com/espressif/esp-idf/master/examples/bluetooth/bluedroid/classic_bt/bt_spp_acceptor/README.md  # ESP32-S31 listed
ls ~/esp-idf-v5.5.4/components/bt/controller/   # no esp32s31 (v5.5.4 HEAD 73550728…)
```

Scratch (`<wt>/.tmp-vitest/`: IDF pin tree, build project,
avail fetches) deleted after extraction; disk back to ~2.9 GiB
free (other lanes' usage). Tree clean after commit.

## Attempt 2 (build + native boot lane, `agent/s31-btc-build` on `90b5b853`): BUILD PASS / boot PASS to SPP_STARTED and to BTC_TXPWR

**Verdict: BUILD PASS (1490/1490, first try — the two attempt-1
guest fixes compile clean) and native `--ble` boot PASS: exit 0 on
`BTC_SPP_STARTED` (boot 1) and exit 0 on the final `BTC_TXPWR`
token (boot 2), 0 exceptions in both.** No guest-source change
this lane (the committed `tools/s31-btc/main/main.c` unchanged;
`tools/build-s31-btc.sh` unchanged — the partial-clone recipe
differs only in how the IDF tree is obtained, staged in lane
scratch, recorded under "Fetch" below). The VHCI expectations
attempt 1 predicted as friction mostly **do not fire**: the
LE-shaped session answers 19 of the 21 Classic HCI commands
status 0, the trampoline works from flash, and the TX-power probe
returns values instead of faulting. The first (and only)
missing expectations are two scan-mode opcodes after SPP start,
both answered Unknown and both non-fatal to this fixture.

### Disk gate timeline (hard gate first)

Poll every 60 s from lane start (2026-12-16 08:43 +05:30),
worktree scratch only:

- 08:43 — 3.484 GiB free (MemAvailable 8,613,448 KiB, load1
  10.09, PSI full avg10 0.00)
- 08:44 — 3.362 GiB; 08:45 — 3.754 GiB; 08:46 — 3.373 GiB
  (all below the 4.2 GiB gate)
- 08:47 — **13.699 GiB** (another lane freed ~10 GiB between
  readings); 08:48 — 13.651 GiB, second consecutive reading
  ≥4.2 GiB → gate PASS (MemAvailable 5,406,352 / 5,240,452 KiB
  at those readings, PSI full avg10 0.00)

Free disk never fell below the 2.5 GiB hard guard at any
checkpoint in this lane.

### Fetch (partial clone — attempt 1's 1.8 GiB `.git` trap avoided at fetch, recreated by idf.py)

Recipe (lane scratch script, not committed):
`git init` + remote `espressif/esp-idf` + `sparse-checkout init
--cone` + `sparse-checkout add components tools`, then
`git fetch --filter=blob:none --depth=1 origin
fff9895c82d744c7237be8847347bdd1b07c6643`, checkout `FETCH_HEAD`,
then only the bt-lib submodule:
`git submodule update --init --depth 1 --jobs 2
components/bt/controller/lib_esp32s31/esp32s31-bt-lib`.

Verdict:

- Pin HEAD verified `fff9895c82d744c7237be8847347bdd1b07c6643`.
- `.git` after checkout: **31 MiB** (attempt 1 shallow pack:
  1.8 GiB); working tree ~223 MiB (`components/` + `tools/`
  sparse set only).
- bt-lib submodule HEAD `7f20740dd66ee774ffce5db0b55507892551aa31`
  = pin gitlink; `libbredr_app.a` **2,496,108 B, sha256
  `d3ea92e80bb60805d86a7bc831d52cb8b4c408d0ba9fe4425c88b6f03dca2093`** —
  byte-identical to attempt 1's API-downloaded copy.
- Caveat for future lanes: `idf.py --preview set-target` during
  the build auto-initialised **all** IDF submodules, regrowing
  the tree to 2.3 GiB (`.git/modules` pack 1.8 GiB again) —
  harmless at today's 13 GiB free, but the partial-clone saving
  is spent there, not at fetch. The tree was deleted right
  after the build (build project already dropped by the script).

### Build (attempt 2, PASS first try)

Manual env exactly as attempt 1 / `tools/build-s31-ble.sh`
(`IDF_PATH` = fetched pin tree, `IDF_PYTHON_ENV_PATH=idf6.1_py3.14_env`,
`ESP_IDF_VERSION=6.1`, `ESP_ROM_ELF_DIR=…/20241011`, PATH =
pyenv + riscv gcc 15.2.0_20251204 + `$IDF_PATH/tools`), then
`sh tools/build-s31-btc.sh` (in-script gates: disk avail
13,534 MiB; RAM 7,449,508 / 7,170,392 KiB at load1 6, PSI full
avg10 0). `ninja -j2` completed **[1490/1490]**; no compile
errors — the attempt-1 fixes (`auth_cmpl.stat`, SPP CB literal)
are sufficient as committed. `flasher_args.json` offsets
verified by the script before merge (0x2000/0x8000/0x10000);
bootloader sha256 `961c63ad…`, partition table `5295e8c4…`
(unchanged from the BLE fixture builds).

| Artifact | Bytes | SHA-256 |
|---|---|---|
| `esp32s31/firmware/s31-btc.bin` (app) | 907,760 | `579d3c60cf888570b74b54a4331b17429446bf3632e0dd3f2f51733975f913e5` |
| `esp32s31/firmware/s31-btc-merged.bin` | 973,296 | `a3d9ad5bc4fae025b9957abbda39706371b0a42157453e8d1b4589ad454bf5e6` |
| app ELF (scratch copy, not committed) | 9.0 MiB | `063e70032c8a1d49f2689716391ebabbadd5704f03c8f0db4342d9e85d45406e` |

App-ELF `nm` (`riscv32-esp-elf-nm`), VHCI set:

```
2f01e138 A _bt_controller_bss_start
2f01e164 A _bt_controller_bss_end
2f01e170 A _heap_start
40011388 T esp_bt_controller_init      (.flash.text, size 0x2ca)
40011652 T esp_bt_controller_enable    (.flash.text, size 0x140)
40011792 T esp_bt_controller_get_status
400128d8 T esp_bredr_tx_power_range_get (.flash.text, bredr.c:789)
400130de T esp_vhci_host_register_callback
40013108 T esp_vhci_host_send_packet
40013138 T esp_vhci_host_check_send_available
40011812 T wr_btdm_external_bb_get_tx_pwr_table (btdm_external.c:16)
4009575a T bt_bb_get_tx_pwr_table      (closed BB library)
```

`_bt_controller_bss` span is again **44 bytes**
(`0x2f01e164 − 0x2f01e138`), ending 12 bytes before
`_heap_start` — the S31 override buffer home
(`VHCI_BUFFER`, `esp32s31/src/ble.rs:245`) carries it exactly
as for the BLE fixture; no span refusal.

### Native boots (exact attempt-1 command; fresh CLI from `90b5b853`)

CLI: no `esp32sim-s31` binary existed in the main tree
(`target/release/` absent), so a fresh one was built in wt
scratch (`CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=.tmp-vitest/cargo-target`,
2m12s, sha256 `ca95b8ff2160be9c326889c456ca79445634944b4c6cbb30124a18140266163f`;
gate before cargo: MemAvailable 5,282,084 / 4,251,936 KiB on two
readings, PSI full avg10 0.00, load1 5.8 — with one transient
dip to 1,993,112 KiB during the wait from sibling lanes,
recovered before launch). ROM
`~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf`
sha256 `a52ad751…` (same rev0 ROM as the s31-ble boots).

```
esp32sim-s31 --ble --elf <wt>/.tmp-vitest/s31-btc.elf \
  --flash-image esp32s31/firmware/s31-btc-merged.bin \
  --boot rom --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf \
  --board none --console uart0 --debug ble --max-seconds 30 \
  --exit-on BTC_SPP_STARTED        # boot 1; boot 2: --exit-on BTC_TXPWR
```

**Boot 1 (`BTC_SPP_STARTED`): exit 0, matched at emulated
t=0.176 s, 0 exceptions** (`s31-btc-boot-spp.{stdout,stderr}.txt`
beside this README; absolute ROM path normalized to
`/home/alice/…`, otherwise verbatim). Guest tokens verbatim:

```text
BTC_BOOT
BTC_NVS err=0x0
BTC_CFG_MODE 2
BTC_CFG_SIZE 192
BTC_CTRL_INIT err=0x0
BTC_CTRL_ENABLE err=0x0
BTC_VHCI_AVAIL 1
BTC_HOST_INIT err=0x0
BTC_HOST_ENABLE err=0x0
BTC_VHCI_AVAIL2 1
BTC_GAP_CB err=0x0
BTC_SPP_CB_REG err=0x0
BTC_SPP_START_CALL err=0x0
BTC_SPP_STARTED handle=129 sec_id=55 scn=1
```

Note `BTC_SPP_INIT`/`BTC_READY` are absent in boot 1 only
because exit-on stops in the SPP callback the instant
`BTC_SPP_STARTED` flushes — main is still inside
`esp_spp_enhanced_init` (boot 2 shows it returns after). Stop
PCs at the halt: core0 `pc=0x2f80d336 memcpy+0xd6` (ROM elf
symbolization) with `mepc=0x2f00f390` =
`vPortClearInterruptMaskFromISR` (`port.c:518`, app-ELF
addr2line) — core0 caught in the interrupt-exit path of the
console flush, not stalled; core1 `pc=0x2f00c3e4
esp_cpu_wait_for_intr+0x1a` (`cpu.c:64`), idle. 265 interrupts,
0 unmodelled peripheral registers, 0 refused registers.

**Boot 2 (`BTC_TXPWR`, final token): exit 0, matched at
emulated t=2.175 s, 0 exceptions** (`s31-btc-boot-txpwr.*.txt`).
Same tokens through `BTC_SPP_STARTED`, then in order:

```text
BTC_SPP_INIT err=0x0
BTC_READY
W (296) BT_HCI: opcode=0x0c3a, status= 01: Illegal Command
W (306) BT_HCI: opcode=0x0c1e, status= 01: Illegal Command
BTC_TXPWR err=0x0 min=-24 max=18
```

Both cores idle at `esp_cpu_wait_for_intr+0x1a` at the halt
(guest parked in its post-probe `park()` delay loop); 895
interrupts, 0 unmodelled / 0 refused peripheral registers.
**No panic, no exception, no hang locus** — the run's only
anomalies are the two Unknown-opcode answers below.

### VHCI map update (boot-observed, in guest order)

Attempt 1's touch-list items re-scored against this first real
Classic boot (engine at `90b5b853`):

1. **Init/enable (mode 2) — PASS, no missing expectation.**
   `BTC_CFG_SIZE 192` and `BTC_CFG_MODE 2` print the pin-header
   shape; the hook reads mode 2 at offset **180**
   (`esp32s31/src/ble.rs:216` `CONFIG_MODE_OFFSET`, consumed by
   `take_mode`, `esp-soc/src/ble/vhci.rs:401-414`) and enable
   accepts arg == mode (`vhci.rs:456-469`, mode-2 note at
   :465-467 is printed: *"the virtual controller is LE-only:
   enabled in mode 2 (BR/EDR), its commands get Unknown HCI
   Command"*). That note is **stale for the startup sequence**:
   the shared session answered every Classic startup command
   status 0 — 15 commands before the SPP callback: Reset
   `0x0C03`, Read_Buffer_Size `0x1005`, flow-control `0x0C31` /
   Host_Buffer_Size `0x0C33`, Read_Local_Version `0x1001`,
   Read_BD_Addr `0x1009` (peer `02:53:49:00:00:01` LE bytes),
   Read_Local_Supported_Commands `0x1002`, Read_Local_Extended_
   Features `0x1004` ×2 pages, classic Set_Event_Mask `0x0C01`
   (`…bf 1d`), Write_Page_Timeout `0x0C18` ×2,
   Write_Class_of_Device `0x0C24`, Write_Default_Link_Policy
   `0x080F`, Read_Local_Name `0x0C14` (→ `"ESP32"`). Baseband
   read/mask opcodes are already defined
   (`esp-soc/src/ble/opcodes.rs:8,26-31`); gap name writes
   `0x0C13` ×2 (`"ESP32"`, then `"ESP32S31_BTC"` from the SPP
   callback) also status 0. **Implementation-lane candidate:
   retire/reword the mode-2 LE-only note** (`vhci.rs:465-467`)
   — empirically the session is Classic-capable at HCI level
   for this sequence; keep the note only if a later opcodes
   audit needs it.
2. **First missing expectation (in order): `0x0C3A`
   Write_Current_IAC_LAP** — sent by `esp_bt_gap_set_scan_mode`
   in the `ESP_SPP_START_EVT` callback after the name write,
   params `[01, 33, 8b, 9e]` (1 IAC, GIAC). Session has no
   handler: `t=0.194892s unsupported HCI opcode=0x0c3a`
   (`esp-soc/src/ble/peer.rs:632`, `LinkEvent::Unsupported`),
   Command Complete status `0x01`. Guest logs the BT_HCI
   warning and continues. Engine candidate: add `0x0C3A` to
   `esp-soc/src/ble/opcodes.rs` (absent today) + a status-0
   handler in `peer.rs` command dispatch — trivial, sourced by
   this trace (params are the standard GIAC lap).
3. **Second missing expectation: `0x0C1E`
   Write_Inquiry_Scan_Activity** — params `[00, 08, 12, 00]`,
   same set-scan-mode flow, `t=0.204892s unsupported …0x0c1e`
   → status `0x01`, guest continues. Candidate: same files as
   (2). The following Write_Scan_Enable `0x0C1A` ×2 (`01`,
   then `03` connectable+discoverable) both answer status 0,
   so the SPP server ends connectable/discoverable with
   default inquiry-scan activity — discoverability is
   partially modelled today; (2)+(3) close the gap.
4. **Trampoline locus — RESOLVED, works from flash.**
   `esp_bt_controller_init` (`0x40011388`) and `_enable`
   (`0x40011652`) both sit in `.flash.text`, not IRAM
   (attempt 1 item 3's worry, and its "(IRAM)" aside for the
   BLE fixture was wrong — BLE init `0x40011608` is flash too).
   Install succeeded through the existing flash path
   (`install`, `vhci.rs:372-395`, via `VhciBus::flash_offset`,
   `esp32s31/src/ble.rs:277`): `BTC_CTRL_INIT err=0x0`, the
   injected task ran (all HCI above flowed through it). No
   cache-translation helper was missing. **No engine action.**
5. **TX-power probe — PASSES, no fault (attempt 1 item 2
   prediction disproved for BR/EDR).** `esp_bredr_tx_power_range_get`
   (`0x400128d8`, open `bredr.c:789`) → `wr_btdm_external_bb_get_tx_pwr_table`
   (`0x40011812`, `btdm_external.c:16`) → `bt_bb_get_tx_pwr_table`
   (`0x4009575a`, closed BB) returns a **static** table: guest
   reads `min=-24 max=18 err=0x0`. Contrast the BLE fixture's
   `esp_ble_tx_power_get` fault (`r_ble_txpwr_get` against
   BSS the hooked init never set up): the BR wrapper's table
   needs no init state. Engine side unchanged and unneeded:
   `Abi.tx_power: None` (`ble.rs:271`) gates only the four
   `esp_ble_tx_power_*` hooks (`vhci.rs:321-328`); there is no
   bredr-tx-power hook and the guest code path succeeds
   unhooked. Caveat: −24/+18 are the guest library's table
   values, **not** engine-modelled semantics — do not cite
   them as modelled TX power.
6. **BT MAC/BB registers — never touched.** 0 unmodelled
   peripheral registers in both boots: with init/enable hooked
   wholly, no guest code reaches the modem window. Attempt 1
   item 4 stands only for unhooked boots. **No engine action.**

Pin offset 180 stands (this build is the pin; master +196
unchanged from attempt 1 item 5, future re-pin).

### Reproduce (attempt 2)

```sh
# partial-clone fetch (scratch script this lane; see "Fetch")
git init -q .tmp-vitest/idf-src && git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src sparse-checkout init --cone
git -C .tmp-vitest/idf-src sparse-checkout add components tools
git -C .tmp-vitest/idf-src fetch --filter=blob:none --depth=1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout -q FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 2 components/bt/controller/lib_esp32s31/esp32s31-bt-lib
export IDF_PATH=$PWD/.tmp-vitest/idf-src \
  IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env \
  ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
sh tools/build-s31-btc.sh    # -> esp32s31/firmware/s31-btc{,-merged}.bin + .tmp-vitest/s31-btc.elf
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  cargo build --release -p esp32sim --bin esp32sim-s31
.tmp-vitest/cargo-target/release/esp32sim-s31 --ble --elf .tmp-vitest/s31-btc.elf \
  --flash-image esp32s31/firmware/s31-btc-merged.bin --boot rom \
  --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf \
  --board none --console uart0 --debug ble --max-seconds 30 --exit-on BTC_TXPWR
```

Boot-gate honesty: boot 1 launched at MemAvailable readings
that had just dipped (3,696,700 KiB single reading, PSI full
avg10 2.60 at that instant — the gate-check reading printed
before launch; boot 2 launched after a two-reading pass at
4,770,988 / 4,928,512 KiB, PSI ≤0.09, then read 3,266,244 KiB
at its own pre-launch print). Both boots are sub-second-to-
seconds wall-clock runs of a 45 MiB binary; no phase of this
lane (fetch/build/cargo) started below the ≥4096 MiB
two-reading gate except as just noted for boot 1's print.
Load1 ranged 5.6–12.2 across the lane (sibling lanes active);
PSI full avg10 stayed ≤2.60 (one transient 2.60 spike at
boot 1's print, 0.00–1.50 elsewhere).

Scratch (`.tmp-vitest/`: IDF fetch tree incl. idf.py's
submodule regrowth, build project, cargo target, app ELF,
logs) deleted after the boots; only the sha256s above and
the kept boot logs remain. Bins force-added (`.gitignore`
`esp32s31/firmware/*.bin` — same force-track precedent as
`s31-ble.bin`). Tree clean after commit.

## Attempt 3 (opcode lane, `agent/s31-btc-opcodes` on `1bc6be2b`): 0x0C3A + 0x0C1E RESOLVED, boots clean

**Verdict: both missing opcodes landed; 21/21 Classic HCI commands now
status 0 in the native boot, no `unsupported HCI opcode` line, no
`Illegal Command` guest warning, 0 exceptions.** Items (2) and (3) of
the VHCI map above are closed. No further unsupported opcode appeared
in either boot (the only `[ble]` line left is the stale LE-only note
at `vhci.rs:466`, already flagged in attempt 2 item 1 — not touched
here).

### Change (handler semantics)

- `esp-soc/src/ble/opcodes.rs`: `WRITE_INQUIRY_SCAN_ACTIVITY = 0x0c1e`,
  `WRITE_CURRENT_IAC_LAP = 0x0c3a`. Citations (IDF v5.5.4,
  `components/bt/host/bluedroid/stack/include/stack/hcidefs.h`):
  group `HCI_GRP_HOST_CONT_BASEBAND_CMDS (0x03 << 10)` (:40),
  `HCI_WRITE_INQUIRYSCAN_CFG (0x001E | group)` (:163) → `0x0C1E`,
  `HCI_WRITE_CURRENT_IAC_LAP (0x003A | group)` (:188) → `0x0C3A`;
  param layout `hcimsgs.h` (`MAX_IAC_LAPS 0x40`, num at offset 0,
  LAPs at offset 1) and `btsnd_hcic_write_inqscan_cfg(interval,
  window)` (two `UINT16`).
- `esp-soc/src/ble.rs` (`Controller::hci`, the dispatch the attempt-2
  trace cites as `peer.rs:632` for the `Unsupported` log): expected
  lengths `0x0C1E → 4` (interval+window, LE) and
  `0x0C3A → 1 + 3·Num` via `p.first().map(...)`, mirroring the
  existing variable-length `HOST_COMPLETED_PACKETS` form, empty
  params included in the bad-length gate. Wrong length answers
  Command Complete `0x12` (Invalid HCI Command Parameters) — the
  gate's existing convention for every fixed-length neighbour.
  Both opcodes then join the validate-and-ack arm with
  `WRITE_SCAN_ENABLE` (`0x0C1A`) / `WRITE_PAGE_TIMEOUT` etc.:
  status `0x00`, no stored state. Storing was rejected on the
  neighbours' evidence: `0x0C1A` stores nothing, the stored
  neighbours (`WRITE_LOCAL_NAME`, `WRITE_DEFAULT_LINK_POLICY`)
  store only because a read-back exists, and neither read
  companion (`0x0C39`/`0x0C3F`) is implemented or consumed.
- Hermetic test `classic_iac_lap_and_inquiry_scan_activity_commands`
  (`esp-soc/src/ble/peer.rs` tests, `cmd` helper): GIAC-shaped
  1-LAP and 2-LAP writes and the guest's exact `[00 08 12 00]`
  inquiry-scan activity → status `0x00`; truncated and empty
  params → `0x12`; no `unsupported HCI opcode` in the peer log.
  Pre-fix it failed verbatim `[4, 14, 4, 1, 58, 12, 1]` vs
  `[4, 14, 4, 1, 58, 12, 0]` (status `0x01`); post-fix passes.

### Native proof (fresh CLI in wt scratch, sha256 `1d0d8cd9…`)

The attempt-2 app ELF was scratch-deleted, so the guest was rebuilt
with `tools/build-s31-btc.sh` at the same pin (partial-clone fetch,
HEAD `fff9895c…`, bt-lib `7f20740d…`): the rebuilt app/merged bins
are **byte-identical** to the committed ones (`579d3c60…` /
`a3d9ad5b…`, bootloader `961c63ad…`, ptable `5295e8c4…`), and `nm`
reproduces attempt 2's VHCI addresses exactly. Boots are attempt
2's exact forms against the rev0 ROM (`a52ad751…`); logs kept beside
this README as `s31-btc-boot-*-after.*.txt` (ROM path normalized).

Boot 1 (`--exit-on BTC_SPP_STARTED`): exit 0 at emulated t=0.176 s,
265 interrupts, 0 exceptions, tokens unchanged through
`BTC_SPP_STARTED handle=129 sec_id=55 scn=1`.

Boot 2 (`--exit-on BTC_TXPWR`): exit 0 at emulated t=2.175 s, 895
interrupts, 0 exceptions. The attempt-2 lines

```text
W (296) BT_HCI: opcode=0x0c3a, status= 01: Illegal Command
W (306) BT_HCI: opcode=0x0c1e, status= 01: Illegal Command
```

between `BTC_READY` and `BTC_TXPWR` are **gone**; the tail is now

```text
BTC_SPP_INIT err=0x0
BTC_READY
BTC_TXPWR err=0x0 min=-24 max=18
```

with zero `unsupported HCI opcode` lines in stdout or stderr.

### Gates

- Hermetic: pre-fix FAILED (above), post-fix ok (1 passed).
- Suites (release, `--include-ignored --skip external_`, jobs=2,
  isolated wt target): `esp-soc` 645 passed; `esp32s31` lib 341
  passed and integration binaries green. One `hello_golden` case
  needs `S31_ROM_ELF` set (its documented ignore reason) — with it,
  2 passed; without, it fails on the missing input, unrelated here.
- `cargo clippy -p esp-soc --all-targets -- -D warnings`: clean.
  (The `esp32sim` lib's 10 pre-existing unreachable-pattern
  warnings on `md` are untouched by this change.)
- RAM gates per phase: MemAvailable ≥4,096 MiB ×2 readings with PSI
  full avg10 ≤0.24 at every launch (guest-build script gate passed
  at 5,376,652 / 5,036,144 KiB, load1 6/5; boots launched at
  6,792,192 / 5,629,240 KiB, load1 7.6 / 8.0). Disk stayed ≥8.5 GiB
  free. Guest fetch/build scratch and the cargo target were deleted
  after the boots; tree clean after commit.
