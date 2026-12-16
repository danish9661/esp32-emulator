# ESP32-C61 wireless IDF fixtures (Wi-Fi STA, BLE NimBLE, ESP-NOW) — built; BLE native-boot PASS, Wi-Fi/ESP-NOW blocked at `phy_init` (engine pinpoint below) — **since resolved, see Resolved addendum**

Branch `agent/c61-wireless-fixtures`, base `md` `1b77f798`. Three IDF
(not Arduino) ESP32-C61 guest apps — `tools/c61-wifi/`,
`tools/c61-ble/`, `tools/c61-espnow/` — built with ESP-IDF v5.5.4
(`735507283d5b2f9fb363a1901172dbd9e847945d`, target `esp32c61`,
local tree `~/esp-idf-v5.5.4`, builds out-of-tree in scratch) via
`tools/build-c61-wireless.sh`, mirroring the `tools/c61-core`
precedent (`tools/build-c61-fixture.sh`, `docs/evidence/c61-idf-fixture/`).
This bypasses the Arduino blocker: arduino-esp32 thru 4.0.0 ships no
`esp32c61-libs` (FQBN lane `a249e3f0`), while IDF v5.5.4 carries full
C61 support, including an `esp32c61` variant of the NimBLE GATT
example's sdkconfig.

| Fixture | Build | Native boot (CLI `--chip c61`, FE ROM) | Verdict |
|---|---|---|---|
| `c61-wifi` | PASS | reaches `esp_wifi_start` → `phy_init` spin (below), 0 exceptions, exit 1 (needle never matched in 30 emulated s) | **BLOCKED-engine → PASS post-fix** (see Resolved addendum below; native boot reaches `C61WIFI_DONE`) |
| `c61-ble` | PASS | `C61BLE_DONE`, advertising line from the engine, exit 0 on needle at t=0.238 s emulated, 0 exceptions | **PASS** |
| `c61-espnow` | PASS | reaches `esp_wifi_start` → same `phy_init` spin, 0 exceptions, exit 1 (needle never matched in 5 and in 30 emulated s) | **BLOCKED-engine → PASS post-fix** (see Resolved addendum below; native boot reaches `ESPNOW_DONE`) |

No engine files changed; no FEATURES flips; no push. Merged bins are
committed engine-side in `esp32c61/firmware/`; FE copies are placed
**uncommitted** (main lane commits them with its spec cells):
`public/firmware/esp32c61-{wifi,ble,espnow}-fixture.bin` (= the
merged images) and `public/firmware/esp32c61-ble-symbols.elf`,
sha256-identical to the engine artifacts (table below).

## Engine audit (what this lane relied on, cited)

- **Wi-Fi**: `esp32c61/src/wifi.rs` models the C61 modem baseband
  (`0x600A0000`, `ModemBb`) and the 802.11 MAC at `0x600A4000`
  (`WifiMac`, "a relative of the S3's MAC … never a source of
  addresses"); `esp32c61/src/soc.rs:119-130` wires
  `attach_wifi` / `attach_wifi_station` / `wifi_nearby`. FE-side
  probe of the pinned bridge recorded `esp32sim_wifi` and
  `esp32sim_wifi_sta` returning rc 0 on an `esp32c61` construct
  (`esp32sim-c61-wireless.spec.js` header, pin `5bf4cf95`).
- **BLE**: native NimBLE model, `esp32c61/src/ble.rs`
  (`SpiMem`-style header: "Native NimBLE transport"). `Ble::enable`
  requires ELF symbols `esp_bt_controller_init` / `_enable`,
  `hci_transport_host_callback_register`, `r_ble_hci_trans_buf_alloc`
  / `_free`, `ble_transport_to_ll_cmd_impl` / `_acl_impl`, the NPL/OS
  glue set (`npl_freertos_*`, `esp_register_npl_funcs`,
  `nimble_port_get_dflt_eventq`, `r_os_*`, `calloc`/`malloc`/`free`,
  `xTaskCreatePinnedToCore`, `vTaskDelay`), and
  `esp_app_desc.idf_ver` matching `v5.5.x`; wired at
  `esp32c61/src/soc.rs:88` (`enable_ble`). This is the C6 hook set,
  so the symbols extract uses `tools/make-ble-symbols-elf.py --c6`
  verbatim (25 symbols + 160-byte `esp_app_desc` payload).
- **ESP-NOW**: `esp32c61/src/soc.rs:157-161`
  `take_espnow_frames` / `receive_espnow_frame` forward to the shared
  `StationLink` (native seam test at `soc.rs:396`); wasm exports
  `esp32sim_espnow_receive` / `_take` (`wasm/src/espnow.rs:8,22`),
  FE-probed rc 0 on a valid peer frame (`esp32sim-c61-wireless.spec.js`).

## Guests and token maps

### `tools/c61-wifi` (station example + scan example, IDF v5.5.4)

Scan BEFORE join (post-association scans stall against the gateway
AP, wireless-chips spec note): `esp_wifi_scan_start(NULL, true)`,
then `SCAN n=<count>` and one `SCAN-SSID=<ssid>` per record. Join
attempt 1 is `ESP-GUEST` open — the FE gateway virtual AP (runner
default SSID when `attrs.ssid` is absent,
`esp32sc-runner.ts` `startGateway`; the esp32sim-wireless-chips C5
cell joins exactly this AP). Attempt 2, only if attempt 1 got no IP
**and** the scan saw the SSID, is `esp32sim` / `esp32sim-pass`
(the engine internal virtual AP). Outcome prints mirror the
wireless-chips guest: `STATUS=3` (WL_CONNECTED) or `6`, `IP=<addr>`
(`192.168.4.x` via the gateway relay; `10.0.2.15` via the internal
AP), `SSID=<joined>`, plus the station example's
`connected to ap SSID:…` / `got ip:…`. Always ends at
`C61WIFI_DONE` (bounded 8 s waits, max 2 retries per attempt), so a
no-AP native boot still proves init + scan completion.

### `tools/c61-ble` (NimBLE_GATT_Server adapted, single file)

Device name `ESP32C61_BLE`, service `181A`, characteristic `2A6E`
READ|NOTIFY (att access echoes a fixed 2-byte value). Advertising
fields carry flags, complete name, `181A` UUID16, appearance,
peripheral role and TX-power-auto (the example's field set);
advertising restarts on disconnect/adv-complete. Tokens:
`C61BLE_START`, `BLE_NVS`, `BLE_NIMBLE_INIT`, `BLE_GAP_INIT`,
`BLE_GATT_INIT`, `BLE_HOST_TASK`, then from the GAP sync callback
the example's verbatim `advertising started!` line, bracketed by
`BLE_ADV_START name=ESP32C61_BLE svc=181a` and `C61BLE_DONE`
(once). The guest's own LED-strip/heart-rate tasks and managed
component are dropped; no network fetch is needed to build.

App-ELF `nm` (`riscv32-esp-elf-nm`) — every symbol `Ble::enable`
requires is present, e.g. `esp_bt_controller_init 42019f3e T`,
`esp_bt_controller_enable 4201a438 T`,
`hci_transport_host_callback_register 4201b1fc T`,
`ble_transport_to_ll_cmd_impl 4201b34c T`,
`ble_transport_to_ll_acl_impl 4201b35c T`,
`r_ble_hci_trans_buf_alloc 420412c2 T`, `nimble_port_get_dflt_eventq
408020a0 T`, `esp_app_desc 42080020 V`. The optional hooks
`esp_bt_controller_get_status` (`4201a59a T`), `_disable`, `_deinit`
exist in the app ELF but are **not** in the `--c6` extract, and
`esp_ble_tx_power_*` / `esp_bt_controller_mem_release` do not exist
in this ELF at all (verified by `nm`); the native boot below proves
this guest's happy path needs none of them (NimBLE `nimble_port_init`
calls only init/enable at `nimble_port.c:292,298` in the pin tree).

### `tools/c61-espnow` (s31-espnow shape, v5.5.4 API verified)

`esp_now.h:120,127` callback types confirmed in the pin tree.
STA + channel 6 + broadcast peer (`channel=6`), one send of
`C61ESPNOW` (9 bytes). Tokens: `ESPNOW_INIT err=0x0`,
`ESPNOW_CHAN err=0x0`, `ESPNOW_PEER err=0x0`, `ESPNOW_SEND_BEGIN`,
`ESPNOW_SEND_CB status=0`, `ESPNOW_SEND err=0x0`,
`ESPNOW_TX cb_seen=1`, `ESPNOW_DONE`; the RX callback prints
`ESPNOW_RX len=9 first=0x43 payload=C61ESPNOW`. After the TX
callback the guest additionally waits up to 5 s for an RX before
`ESPNOW_DONE` (the FE `espnowLoopback` reinjection window) and
keeps running afterwards so late callbacks still print.

## Build recipe (reproduce)

```
. ~/esp-idf-v5.5.4/export.sh
tools/build-c61-wireless.sh [wifi|ble|espnow|all]
```

Per fixture the script: gates (disk abort <3584 MiB, re-checked
after each fixture; RAM gate per the lane memory rule — two
readings at MemAvailable ≥4096 MiB with memory PSI full avg10 ≤2,
load1 logged but not gating, hard floor 2048 MiB never started
below, bounded 20 min wait), copies `tools/c61-<fix>` to
`.tmp-vitest/projects/c61-<fix>`, `idf.py set-target esp32c61`,
`ninja -j2` (log in `.tmp-vitest/logs/c61-<fix>-build.log`), reads
merged offsets from that build's `flasher_args.json` (asserted
present, never assumed — observed **bootloader `0x0`, partition
table `0x8000`, app `0x10000`**, mode `dio`, freq `80m`, size
`4MB` for all three builds; esptool `merge_bin`/`merge-bin` probed),
prints bootloader/ptable SHA-256 (identical across all three
builds: bootloader `1555eb19…`, partition table `7f00b6c0…`, the
same pair as the c61-core fixture), extracts BLE symbols with
`--c6`, then deletes the build dir. The BLE app ELF is kept at
`.tmp-vitest/c61-ble.elf` during the lane only.

Observed gates: wifi build RAM 5864/5911 MiB load1 ~23.1 PSI
0.02/0.00; ble build 4201/4769 MiB load1 24.4/30.3 PSI 0.74/0.75;
espnow build waited through a sibling dip (readings down to
1134 MiB, never started below the floor) then 4918/4383/5176 MiB;
fresh CLI build (scratch target, `-j2`) started at 4248/4320 MiB
after readings at 3680-4012 MiB. Load1 stayed 23-31 throughout
(sibling storms); per the user-corrected rule phases launched at
MemAvailable ≥4096 MiB with PSI ≤2 regardless, load reported
honestly. Disk: 5551 MiB at first build start, 10315-12109 MiB
later (sibling cleanups), never below the script gate.

Attempt history (guest-side only, both fixed against pin headers):
wifi attempt 1 failed compiling `wifi_sta_config_t.pmk_cache`
(no such member in v5.5.4) and an `ip4_addr_t`/`esp_ip4_addr_t`
type mismatch in the IP print; ble attempt 1 failed on implicit
`ble_hs_util_ensure_addr` / `ble_store_config_init` declarations
(the example's `common.h` include + forward declaration).

| Artifact | Bytes | SHA-256 |
|---|---|---|
| `esp32c61/firmware/c61-wifi.bin` | 796224 | `825f8236415e3f58dc8746e6a02712615220b2fabe3313dc4e798b62a90846a5` |
| `esp32c61/firmware/c61-wifi-merged.bin` | 861760 | `ce349533b9528bad83bceccc86c9008a5eeeb21540e7ea5aafd0501898f0705d` |
| `esp32c61/firmware/c61-ble.bin` | 644720 | `519fed22a1316cdc8b2dfa6ca536bb47ffea84f6fe00c26c4b6ce49b648f4d8e` |
| `esp32c61/firmware/c61-ble-merged.bin` | 710256 | `57d0158bd37694600ae861ff240a2b8cbd4e456e52b03cff7858898e77cb9edd` |
| `esp32c61/firmware/c61-ble-symbols.elf` | 1392 | `fbe2eff126de9694ed443abc2de56a5ad39bb01c449b20ab8624e61fe6691db3` |
| `esp32c61/firmware/c61-espnow.bin` | 824288 | `9684b2b7100c2ae88fd701762215073c0051cec5ed43b43a39e81257290336ed` |
| `esp32c61/firmware/c61-espnow-merged.bin` | 889824 | `91d50d4091adea76724c40b4aab47242c5fef95249d37ce3b59bc7c910e48611` |

(Scratch rebuilds of the wifi/espnow apps for `addr2line` below
reproduced these app SHA-256s bit-identically.)

## Native boots (fresh CLI from base `1b77f798`, scratch target)

ROM: FE `public/firmware/esp32c61_rev100_rom.elf` sha256
`c4ee94d3a8e335da4ef5f30a8a1ebb9691e639f1c773f484e9ba721aa1557c2e`.
A scratch copy of each merged image is booted (`--flash-image` is
written back at exit). Full stdout/stderr beside this README
(`c61-<fix>-boot.{stdout,stderr}.txt`; the absolute ROM path in
stderr is normalized to `/home/alice/…` per the evidence guide,
otherwise verbatim).

```
esp32sim --chip c61 --boot rom --rom <FE rom> --board none \
  --flash-image .tmp-vitest/boot-<fix>.bin --max-seconds 30 \
  --exit-on "C61WIFI_DONE"        (wifi; espnow: "ESPNOW_DONE", 30 s then 5 s)
esp32sim --chip c61 --boot rom --rom <FE rom> --board none \
  --flash-image .tmp-vitest/boot-ble.bin --ble \
  --elf esp32c61/firmware/c61-ble-symbols.elf \
  --max-seconds 30 --exit-on "C61BLE_DONE"
```

### BLE — PASS (exit 0)

Guest lines verbatim (tail):

```text
C61BLE_START
BLE_NVS err=0x0
BLE_NIMBLE_INIT err=0x0
BLE_GAP_INIT rc=0 name=ESP32C61_BLE
BLE_GATT_INIT rc=0
BLE_HOST_TASK rc=1
BLE_STACK_SYNC
BLE_SYNC addr=01:00:00:49:53:02
BLE_ADV_FIELDS rc=0
BLE_ADV_START_CALL rc=0
I (275) ESP32C61_BLE: advertising started!
BLE_ADV_START name=ESP32C61_BLE svc=181a
C61BLE_DONE
```

Engine truth line verbatim:
`[ble] t=0.227811s advertising service=181a name="ESP32C61_BLE" data=02010603031a180d0945535033324336315f424c45020a8003190002021c00`;
stop line: needle matched at t=0.238 s, `38076476 insns … 0 exceptions, 68 interrupts`.

### Wi-Fi and ESP-NOW — BLOCKED-engine at `phy_init` (identical fault)

Both guests boot the ROM → bootloader → `app_main`, print their
init tokens (`C61WIFI_INIT err=0x0`, `…_MODE err=0x0` /
`ESPNOW_WIFI_INIT err=0x0`, `ESPNOW_WIFI_MODE err=0x0`), enter
`esp_wifi_start()`, and stop printing after:

```text
I (98) phy_init: phy_version 282,b51baae,Dec  2 2025,11:14:13
W (98) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (98) phy: error: pll_cal exceeds 2ms!!!
```

30 emulated s (wifi; espnow re-run at 5 s after a 30 s first run,
same lines) end with 0 exceptions and the core spinning in flash:
wifi `pc=0x4207dd24`, espnow `pc=0x42085962`. Neither
`C61WIFI_WIFI_START` nor `ESPNOW_WIFI_START` ever prints, so no
scan/send token is reached natively — and, since the browser
bridge runs the same `ModemBb`, the FE live cells will hit the
same spin until the engine fix below lands. (No AP is attached on
the native CLI path in these boots, but the spin is before any
scan/connect and is AP-independent.)

**Pinpoint (reproduced from the committed app ELFs; scratch
rebuilds are bit-identical, see Build).** `addr2line` puts both
PCs in `phy_iq_est_enable_new` (libphy). Disassembly of that
function (wifi ELF) shows the C61 `_new` IQ-estimate handshake at
the modem baseband `0x600A0000`:

- control/status word: writes bit0 then bit1 (start) at
  `+0x450` (`0x600A0450`, also the word `phy_iq_est_disable`
  clears bits 1:0 in);
- poll loop: done when bit16 of `+0x47c` (`0x600A047C`) reads 1
  **and** bits 21:20 of `+0x8d0` (`0x600A08D0`) read nonzero —
  an unbounded poll (the loop counter advances only when the
  `0x8d0` field is nonzero; there is no timeout exit).

The engine's `ModemBb` (`esp32c61/src/wifi.rs`) models the C6
handshake instead — start bit1 at `+0x474`, done bit16 at
`+0x4a0` (`IQ_EST`/`IQ_EST_STATUS`, "the scan runs on every
channel") — so on the C61 the `_new` poll reads stored-zero
forever at `+0x47c`/`+0x8d0`. Suggested follow-up (not applied
here; no engine edits in this lane): give `ModemBb` the `_new`
semantics alongside the C6 ones — a start write of bit1 at
`+0x450` asserts bit16 at `+0x47c` and a nonzero field at
`+0x8d0` bits 21:20 (values sourced from the disassembly above;
which exact field value libphy consumes is the follow-up's to
measure). The preceding `pll_cal exceeds 2ms!!!` line is libphy's
own error print on the unseeded-calibration-data path and the
guest proceeds past it — it is not the stall.

Note the C61 model was cloned from the C6 ("the specimen is
`examples/c6-wifi-station`", `wifi.rs` header); C6 libphy uses the
`+0x474/+0x4a0` handshake the model implements, C61 libphy's
`phy_iq_est_enable_new` does not. A fixture-shaped regression
test (guest poll sequence at `+0x450/+0x47c/+0x8d0`) belongs with
that fix.

### Resolved addendum (engine lane, branch `agent/c61-modembb-iq`)

Fixed in `esp32c61/src/wifi.rs` (`ModemBb`, C61 only; C6/C5 models untouched).
Semantics sourced from the IDF v5.5.4 C61 libphy disassembly
(`components/esp_phy/lib/esp32c61/libphy.a`, object `phy_rx_cal.o`,
`phy_iq_est_enable_new`; no IQ-est register header exists in
`components/soc/esp32c61/` — only `modem_lpcon`/`modem_syscon`):

- `+0x450`: bit0 enable (after configuration incl. sample-count field bits 17:2),
  bit1 start; `phy_iq_est_disable` clears bits 1:0.
- Poll: `+0x47C` bit16 (done) checked first each iteration; if clear,
  `+0x8D0` bits 21:20 nonzero increments a RAM counter (`phy_param+0x1AC`,
  stored back on exit only if the field was seen nonzero). Unbounded.
- The C6 pair (`+0x474`/`+0x4A0`, `ram_iq_est_enable`) has no reference anywhere
  in the C61 libphy archive disassembly; C5's `phy_iq_est_enable_new` polls only
  `+0x47C` (bounded), C61's adds the `+0x8D0` check. Both libphy readers of
  `+0x8D0` bits 21:20 (this poll, and `phy_check_rx_sat` counting nonzero polls)
  test the field against zero only.

Model: done bit16 at `+0x47C` follows the `+0x450` start bit; `+0x8D0` bits 21:20
read `01` while started, the rest of the register reads as written. With done
asserted synchronously the guest exits on its first poll (`phy_param+0x1AC`
stays 0, the value `phy_rxdc_est_min_new` treats as the clean accept path).

Native verification then exposed two further instances of the same
clone-divergence class in the same `phy_init` full-calibration path, fixed in
the same file with the same sourcing method (guest app rebuilt in scratch,
SHA-256 bit-identical to the committed `c61-wifi.bin`, `825f8236…46a5`;
`addr2line` on the linked ELF):

1. `phy_pwdet_tone_start` spin at `0x4207c206`: sets `PWDET_CONF` bit0 and spins
   on bits 16:14 == 7. C61's conf is `+0x808`
   (`components/soc/esp32c61/register/soc/reg_base.h:64`, `PWDET_CONF_REG
   0x600A0808`), status `+0x80C` — the model had C6's `+0x810`/`+0x814`.
   `+0x810`/`+0x814` are plain configuration registers on C61
   (`phy_pwdet_reg_init` writes a constant to `+0x810`;
   `phy_txdc_cal_pwdet_init` masks/rewrites `+0x814`), so `+0x814` reverted to
   plain RAM and `+0x80C`'s tone field became hardware-driven over
   as-written configuration bits.
2. `phy_set_chan_freq_sw_start` spin at `0x4207b0c4` on `+0x28` bit8:
   `phy_freq_chan_en_sw` writes the frequency index to `+0x1C` bits 6:0 and
   pulses bit17 (the pair C5 already models). Added as `FREQ_SW_*` with a
   `freq_done` flag and `freq_index`, channel-switch semantics unchanged.

Hermetic test first, pre-fix failure verbatim
(`esp32c61/tests/wifi.rs::iq_estimate_new_is_done_while_started`):

```text
thread 'iq_estimate_new_is_done_while_started' panicked at esp32c61/tests/wifi.rs:71:5:
assertion `left != right` failed: done follows the start bit
  left: 0
 right: 0
```

Post-fix: `--test wifi` 8/8 pass (incl. updated PWDET pair in
`txdc_and_calibration_status_follow_start_without_a_clock` and new
`freq_switch_is_done_at_the_start_pulse`); full `-p esp32c61` suite pass;
`cargo clippy --release -p esp32c61 --all-targets -- -D warnings` pass
(verified live by reintroducing the `identity_op` lint it caught, which failed
again with exit 101).

Native boots post-fix (fresh CLI built in the lane worktree, FE ROM
`esp32c61_rev100_rom.elf` sha256 `c4ee94d3…c2e`; full logs:
`c61-wifi-boot-fixed.{stdout,stderr}.txt`,
`c61-espnow-boot-fixed.{stdout,stderr}.txt` beside this README):

- Wi-Fi: exit 0, needle `C61WIFI_DONE` matched at t=9.830 s emulated,
  0 exceptions. Verbatim tail tokens: `C61WIFI_WIFI_START err=0x0`,
  `SCAN_START err=0x0`, `SCAN_GETNUM err=0x0`, `SCAN n=0` (no AP on the
  native path — the expected native ceiling), `STATUS=6`, `IP=0.0.0.0`,
  `C61WIFI_DONE`; engine line `44 frames sent by the station, 0 received`.
  The five `pll_cal exceeds 2ms!!!` lines still print (libphy's
  unseeded-calibration path, as noted above — not a stall).
- ESP-NOW: exit 0, needle `ESPNOW_DONE` matched at t=5.105 s emulated,
  0 exceptions. Verbatim: `ESPNOW_WIFI_START err=0x0`, `ESPNOW_INIT err=0x0`,
  `ESPNOW_CHAN err=0x0 chan=6`, `ESPNOW_PEER err=0x0`, `ESPNOW_SEND_BEGIN`,
  `ESPNOW_SEND_CB status=0`, `ESPNOW_SEND err=0x0`,
  `ESPNOW_TX cb_seen=1 status=0`, `ESPNOW_RX_WAIT seen=0` (RX reinjection is
  the FE runner's; natively the guest times out its RX wait and still
  prints `ESPNOW_DONE`).

### RX addendum (engine lane, branch `agent/c61-wifi-rx`, base `md` `3ad97ecf`)

Pinpoint for the repin-27 live RX-only failure above (pin `ccdb5f69`:
TX end-to-end, `SCAN n=0`, `ESPNOW_RX` never printed despite the
gateway being up and a reinjected ESP-NOW frame returning rc=0).
Same clone-divergence class as the `phy_iq_est_enable_new` fix, one
layer up: the C61 Wi-Fi MAC model was cloned from the C6, including
its RX control-header size, but the C61 guest library reads the C5
layout.

**Sourced RX consumption semantics** (IDF v5.5.4 pin tree,
`components/esp_wifi/lib/esp32c61/libpp.a`, object `wdev.o`;
riscv32-esp-elf-objdump of the archive member, no guest rebuild):

- `get_sublen_offset`: `li s1,56` at +0x12 is the default return.
  Byte 43 loaded signed (`lb` +0x0): negative takes the
  channel-estimate dump path. Otherwise MAC+0x98 (`0x600a4098`)
  bit 11 (`0x800`, +0x54..+0x62) gates a second dump-length path
  over bytes 37..39 (+0x64.., adding `(dump+3)&2044` only when
  those fields are nonzero). The header the hardware produces here
  has bytes 37..43 zero, so the offset is 56 on either branch.
- `wDev_ProcessRxSucData`: calls `get_sublen_offset(buf, &tmp)`
  at +0x52; the signal word is read at `buf+offset` (+0x62 `lw`),
  the frame pointer is `buf+offset+8` (+0x66), and the length is
  reconstructed from bytes 56/57 at +0x280 (`lbu 57`, `lbu 56`,
  `(byte57&63)<<8 | byte56`).
- Contrast: the C6 `libpp.a` `get_sublen_offset` returns 84
  (`li a0,84`, dump length over bytes 33..34) — the 92-byte header
  the C61 model cloned. The C5 `libpp.a` `get_sublen_offset`
  instruction stream is identical to the C61 one.
- Not divergent: `hal_mac_rx.o` (`hal_mac_rx_get_last_dscr`,
  `_get_end_info`, `_get_end_state`, `_set/_is_dscr_reload`) is
  instruction-identical between the C5 and C61 archives (objdump
  diff is the header line only), so the descriptor layout
  (`size:14 length:14 _:2 has_data:1 owner:1`), the ring registers
  (+0x084/+0x088/+0x08C, high bits at +0xC70), EVENT_RX bit 14 at
  +0xC48 and its CLIC routing were already right; only the
  in-buffer header offset was wrong. TX is untouched.

**Fix** (`esp32c61/src/bus.rs` `wifi_rx_deliver` only): `RX_CTRL`
92 → 64, the frame-length word moves from byte 84 (`words[21]`)
to byte 56 (`words[14]`) and the receive-state word from byte 88
(`words[22]`) to byte 60 (`words[15]`), matching the C5/S31
delivery. The C6 model keeps its own 92-byte header; C5/C6 code
unchanged. The existing hermetic beacon test was updated to the
64-byte expectations it should have had.

**Guest-shaped hermetic tests first** (`esp32c61/tests/wifi.rs`):
`guest_rx_frame` replays the disassembly above over the delivered
buffer (byte-43 sign, MAC+0x98 bit 11, bytes 37..39, length at
`buf+offset`, state at +4, frame at +8) for both a VirtualAp
beacon and an ESP-NOW-shaped frame injected through
`receive_espnow_frame` (the entry the wasm bridge uses). Pre-fix,
verbatim:

```text
thread 'guest_reader_extracts_the_beacon_at_its_sublen_offset' panicked at esp32c61/tests/wifi.rs:191:5:
guest sig_len at byte 56 (buf+56 per get_sublen_offset) is 0x0: the ROM reader sees an empty frame and discards it (SCAN n=0)

thread 'guest_reader_extracts_an_injected_espnow_frame' panicked at esp32c61/tests/wifi.rs:224:5:
guest sig_len at byte 56 (buf+56 per get_sublen_offset) is 0x0: the ROM reader sees an empty frame and discards it (ESPNOW_RX never fires)

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 8 filtered out
```

Post-fix: `--test wifi` 10/10 pass; full `--release -p esp32c61`
suite pass (104 unit + all integration suites, 3 `external_*`
ignored for want of the ROM ELF in this lane); `-p esp32c5 --test
wifi` 9/9 pass (unchanged sanity); `cargo clippy -p esp32c61
--all-targets -- -D warnings` pass. The change is confined to
header constants inside `wifi_rx_deliver` — no dispatch,
interrupt-routing or per-tick code moved, so non-Wi-Fi instruction
counts are unchanged by construction.

**Beyond hermetic — wasm Node smoke.** Built `esp32sim-wasm`
(release, wasm32-unknown-unknown, scratch target in the lane
worktree, deleted after) and drove it from Node's `WebAssembly`
the way `tools/wasm-test.mjs` does: board `esp32c61`, ROM
`esp32c61_rev100_rom.elf`, the committed `c61-wifi-merged.bin`
fixture loaded at flash 0, internal AP attached through
`esp32sim_wifi` (`ssid=esp32sim,psk=esp32sim-pass`), interpreter
(`esp32sim_set_jit(0)`). The unmodified guest firmware then
completed scan → join → DHCP end-to-end (emu 11.54 s), verbatim
key lines:

```text
SCAN n=1
SCAN-SSID=esp32sim
I (10566) wifi:connected with esp32sim, aid = 1, channel 6, BW20, bssid = 02:53:49:4d:00:01
C61WIFI_GOT_IP ip=10.0.2.15
STATUS=3
IP=10.0.2.15
SSID=esp32sim
C61WIFI_DONE
SMOKE PASS: SCAN n=1 + SCAN-SSID=esp32sim at emu 11.54s
```

Before this fix the same guest on pin `ccdb5f69` printed
`SCAN n=0` / `STATUS=6` / `IP=0.0.0.0` with the gateway AP live.

**FE un-gate condition (verified read-only in
`esp32sim-c61-wireless.spec.js`).** `RX_GATED = (PINNED_WASM_SHA256
=== C61_RX_PINNED_SHA256)` where `C61_RX_PINNED_SHA256` is the
full `ccdb5f69…bd0` sha (spec line 323-324) and `PINNED_WASM_SHA256`
is parsed from `esp32sim-chips.spec.js` (line 18, currently the
same `ccdb5f69…` value); both the wifi cell (`test.skip(RX_GATED,
…)` line 603) and the espnow cell (line 724) skip while it holds.
The gate auto-clears with no spec edit when the main lane mirrors
repin-28 — the first pinned wasm whose sha differs from
`ccdb5f69…bd0` and which contains this fix — by updating
`PINNED_WASM_SHA256` in `esp32sim-chips.spec.js`; the live bodies
then run unchanged.

Lane gates: heavy phases at MemAvailable 5359/5358 MiB (pre-fix
test), 8879/8879 MiB (release suite) and 9472/9468 MiB (wasm
smoke), memory PSI full avg10 0.00 throughout, load1 4.5–6.8
reported, disk 3385–4142 MiB free (never below the 3 GiB guard),
`CARGO_BUILD_JOBS=2`, all scratch under the worktree's
`.tmp-vitest/` and deleted at lane end.

## FE cell recipes (for the main/FE lanes; mirrors the live specs)

Common FIXEDBIN shape: board `openhw-esp32c61`, ROM
`esp32c61_rev100_rom.elf`, flash = the merged fixture at offset 0
(FE copies named above), `--flash-mb 4` equivalent.

- **Wi-Fi** (mirror `esp32sim-wireless-chips.spec.js` C5 cell):
  component attrs `{gateway:'1', gatewayUrl:'ws://127.0.0.1:5030/api/network-gateway', room:'wirechips-wifi-c61', macAddress:'24:6F:28:13:00:61'}`
  (room/mac are this lane's suggested C61 values; SSID is the
  runner default `ESP-GUEST`, open). Needle `C61WIFI_DONE`.
  Assert `SCAN n=` ≥1, a `SCAN-SSID=` line (gateway AP visible
  pre-join), `STATUS=3`, `IP=192.168.4.<n>` (gateway DHCP pool),
  `SSID=ESP-GUEST`. **Unblocked by the `phy_iq_est_enable_new` engine fix in
  the Resolved addendum above** (lands with that branch + a bridge re-pin);
  on the previously pinned bridge the guest spun in `phy_init`.
  Internal-AP variant (no gateway): attrs `{wifiAp:'ssid=esp32sim,psk=esp32sim-pass'}`
  → assert `STATUS=3`, `IP=10.0.2.15`; same engine fix unblocks it.
- **BLE** (mirror `esp32sc-ble.spec.js` / `esp32sim-h2-ble.spec.js`):
  attrs `{ble:'1', bleConnect:'connect', macAddress:'24:6F:28:13:00:62'}`,
  symbols ELF = `esp32c61-ble-symbols.elf` (the `--c6` extract the
  native `--ble` boot above consumed). Needle
  `Advertising as ESP32C61_BLE` is NOT printed by this guest;
  use needle `C61BLE_DONE` (or `BLE_ADV_START`). Assert guest
  `BLE_ADV_START name=ESP32C61_BLE svc=181a` plus runner host
  truth `elfRc=0`, an `advertising service=181a
  name="ESP32C61_BLE"` line and `connected handle=0x0001
  guest=peripheral` after `bleConnect:'connect'`. This path is
  **unblocked**: the native `--ble` boot with the same symbols
  ELF reached advertising at t=0.228 s emulated.
- **ESP-NOW** (mirror the S31 FIXEDBIN / wireless-chips cells):
  attr `espnowLoopback:'1'`, needle `ESPNOW_DONE`. Assert guest
  `ESPNOW_INIT err=0x0`, `ESPNOW_CHAN err=0x0`,
  `ESPNOW_PEER err=0x0`, `ESPNOW_SEND_CB status=0`,
  `ESPNOW_SEND err=0x0`, `ESPNOW_TX cb_seen=1`, and (runner
  reinjects the guest TX frame via `esp32sim_espnow_receive`)
  `ESPNOW_RX len=9 first=0x43 payload=C61ESPNOW` — the guest
  waits up to 5 s for that RX before `ESPNOW_DONE`, and keeps
  printing RX callbacks afterwards. **Unblocked by the same
  `phy_iq_est_enable_new` fix** (Resolved addendum above; on the
  previously pinned bridge the guest spun in `esp_wifi_start`
  before `esp_now_init`).

## Verification

- Builds: `tools/build-c61-wireless.sh wifi|ble|espnow` each exit
  0 after the guest API fixes noted above; `flasher_args.json`
  offsets verified present per build before merge.
- Native boots: BLE exit 0 PASS (advertising reached); wifi and
  espnow exit 1 BLOCKED-engine at `phy_iq_est_enable_new`
  (0 exceptions in all three boots; full serials beside this
  README). No engine code changed, so no Rust test/clippy delta
  is claimed by this lane (the committed tree is base `1b77f798`
  plus guest sources, bins, build script and this evidence).
- FE copies sha256-verified identical to the engine artifacts
  above and left uncommitted (`??` in the FE checkout).
- Scratch (IDF build copies, cargo target, boot flash copies,
  debug rebuilds) lived only under this worktree's
  `.tmp-vitest/` and is deleted at lane end.
