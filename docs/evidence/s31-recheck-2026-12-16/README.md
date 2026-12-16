# ESP32-S31 recheck 2026-12-16 — DAC PDMA streaming + BT Classic guest VHCI: both still BLOCKED

Fresh recheck (2026-12-16) of the two hard-blocked S31 matrix yellows,
on base `3960a930` (`md`), branch `agent/s31-recheck-20261216`.
Research lane only: no engine implementation, no FEATURES edits,
`esp32s31/src/analog_sensors.rs` untouched (all-negative outcome).

**Verdict: both axes still BLOCKED. No new sourced mechanism found.**
The two defining DAC facts (FIFO depth/width, `PDMA_EMPTY` trigger
condition) remain unsourced at every newer revision checked today;
the BT Classic guest-wiring blockers (no BT MAC/BB register map, no
Classic guest fixture, TX-power values in the closed library) are
unchanged. Two dated changes since the 2026-12-15 passes are noted
below (Zephyr S31 DAC oneshot; IDF master BT header refactor) —
neither unblocks its axis.

## What the prior passes already searched (2026-12-15, not repeated blindly)

- DAC (`docs/evidence/s31-dac-pdma-2026-12-15/README.md`, exhaustive):
  IDF master `5b795ce6` (2026-12-14), release/v6.1 `f055aa28`,
  tags v6.1.1/v6.2-beta1/v6.3-dev/v6.2-dev/v6.1/v6.0.3, TRM EN+CN
  pre-release v0.2 (2026-11-18), datasheet v0.6 (2026-11-20),
  esp-chip-errata `27c97ff8`, TRM LaTeX `26855e24`, ROM ELF
  `a52ad751…`, QEMU `093b0c34`, esp-emulator `d145c96d`, Zephyr
  `a7341431` (2026-12-11), esp-pac, upstream sbc-emu `46bf0064`,
  web/forum/registry symbol searches. Result: `dac_reg.h`/
  `dac_struct.h`/`dac_ll.h`/`soc_caps.h` pin the register bits and
  the u16 driver-buffer format, but `PDMA_EMPTY` is literally
  `need_des` and no FIFO depth/width or EMPTY level is stated
  anywhere; `TRANS` stays accepted-but-inert.
- BT Classic (the Classic paragraph in `esp32s31/src/ble.rs`,
  rechecked 2026-12-15, plus `docs/evidence/s31-ble-vhci-2026-12-15/`
  and `docs/evidence/s31-ble-fixture/`): S31 silicon has BR/EDR
  (datasheet v0.6 §4.3.4, `SOC_BT_CLASSIC_SUPPORTED=1`, Bluedroid
  Classic examples listing ESP32-S31 at v6.1.1, IDFGH-18856 on
  record) and the VHCI packet seam is sourced at IDF source level
  (`bt.c` selects `HCI_TRANSPORT_VHCI`; `hci_driver_standard.c`
  defines the `esp_vhci_host_*` trio). Five wiring blockers were
  filed: (1) no BT MAC/BB register map (201 register files, none
  BT; `modem/reg_base.h` defines no BT window), (2) mode offset —
  since closed at the pin (180, fixture-proven), (3) trampoline
  patch locus unverified for a Classic guest (no `IRAM_ATTR` in
  `bt_s31.c`, no Classic ELF in tree), (4) TX-power ranges unsourced
  (`esp_bredr_tx_power_range_get` reads a closed-library table),
  (5) no S31 Classic guest fixture. BLE (BTDM mode) boots through
  the same mount to Advertising (s31-ble-fixture post-fix 4).

## What changed since 2026-12-15 (checked today, 2026-12-16)

| Source | Identity | Change vs 12-15 |
|---|---|---|
| IDF master | `f4af983252113df11271926ef5b845251592cf7d` (2026-12-15T11:53Z) | +33 commits over `5b795ce6` (GitHub compare API). Touched files: BT for esp32c5/c6/h2 only, `esp32s31` only `riscv_trace_ll.h` + USB headers. Zero DAC files. No S31 BT file. |
| IDF release/v6.1 | `f055aa2808c74600d73215977dc53365f2b4010d` | Unchanged (still branch HEAD). |
| IDF release/v6.2 (new this lane) | `6b6da3bcfd20af7c58b3285aa05753072ff02615` (2026-12-07) | Older than master enablement: `SOC_DAC_SUPPORTED` still commented out (`TODO: [ESP32S31] IDF-14767`, `soc_caps.h:28`), no `generic/dac_dma.c` (404), `dac_ll.h` differs from master only by `HAL_FORCE_*` macro spelling. |
| IDF tags v6.1.1 / v6.2-beta1 / v6.3-dev / v6.0.3 | peeled commits `051e4c4e…` / `9675f1c4…` / `fe3412a3…` / `76f5dedd…` | Unmoved (identical to 12-15 peels). |
| TRM EN / CN, datasheet EN | re-downloaded 2026-12-16 | Bit-identical: EN sha256 `87cc211d102691e054ceb091b06d437e4d09b913b83761402992deafcaf016a9`, CN `7a85b8152049017b47e89f1e0fb20d7502b3e3ee46e1087c6f35ba9ddfd2e249`, DS `6610f7e6…` — all equal to the 12-15 hashes. Extracted EN text: ch.58 `DAC Controller (DAC) [to be added later]` (line 420), `PDMA_EMPTY` 0 hits, `DAC.*FIFO` 0 hits. |
| esp-chip-errata / TRM LaTeX | `27c97ff8…` / `26855e24…` (ls-remote) | Unchanged heads. |
| QEMU (`espressif/qemu`) | `093b0c343e5457f16ead57d89cf2a75361cf3acf` | Unchanged HEAD; `hw/riscv` (40 files) has esp32c3/c5/c6/c61/h2/h4/p4 machines, still no esp32s31 machine. |
| Zephyr | `edc0fe45e251586fb28caba052f9cc74e1615115` (2026-12-16) | **Changed**: `drivers/dac/dac_esp32.c` gained `CONFIG_SOC_SERIES_ESP32S31` paths (`dac_ll_pad_set_output_code`, direct-source setup, pad release). Still oneshot-only: 0 hits for `pdma`/`fifo`/`dma` streaming. No FIFO/EMPTY semantics. |
| sbc-emu (local) | `932065b` (2026-12-13) | Unchanged since 12-15 audit. `esp32s31/src` grep: `2081a000`/`LP_DAC`/`pdma_empty` 0 hits (its `analog.rs` is the analog-I2C master; PDMA hits are AXI/AHB PDMA interrupt names). No VHCI/BT model in its esp32s31 sources. |
| IDF BT header (master) | `esp_bt.h` refactor (see BT axis) | **Changed vs pin**: S31-local config structs replaced by common `btdm_le.h`/`btdm_bredr.h` includes; `BTDM_CONFIG_VERSION` `0x20260127` (pin, `esp_bt.h:151`) → `0x20261116` (master, `:115`); two fields added after `bluetooth_mode`. Pin offset 180 unaffected; newer-IDF combined offset must be re-measured on re-pin. |

## DAC PDMA axis — queries run today

Raw fetches (`raw.githubusercontent.com/espressif/esp-idf/<rev>/…`)
at master `f4af9832…` and release/v6.2 `6b6da3bc…`:
`soc/esp32s31/register/soc/dac_reg.h`, `dac_struct.h`,
`soc/soc_caps.h`, `esp_hal_ana_conv/esp32s31/include/hal/dac_ll.h`,
`esp_driver_dac/generic/dac_dma.c`, `esp_driver_dac/CMakeLists.txt`,
`esp_hal_dma/esp32s31/include/hal/gdma_channel.h`; GitHub contents
API listings for `esp_driver_dac{,/generic}`,
`soc/esp32s31/register/soc` (201 files), `bt/controller/esp32s31`;
TRM/DS PDF re-download + sha256 + `pdftotext` greps; Zephyr
`dac_esp32.c` at `edc0fe45…`; sbc-emu local grep; QEMU contents API.

Negative results (master `f4af9832…`, all line numbers from today's
fetches; `dac_reg.h` sha256 `72fe4444…` and `dac_ll.h` `297b5e3d…`
are byte-identical to the 12-15 master hashes):

- `PDMA_EMPTY` still `need_des`: `dac_reg.h:397,400-406` (R/WTC/SS
  bit31 is sourced; the trigger condition is not), `dac_struct.h:327-330`.
- FIFO: the only FIFO helpers/caps remain `dac_ll_dma_reset_fifo`
  (`dac_ll.h:570`, the last DMA helper; the full DMA helper list is
  timer target `:536`, enable timer `:546`, alternate mode `:562`)
  and the UART/LP-UART length caps (`soc_caps.h:513-514`). No
  `SOC_DAC` FIFO-length cap; DAC caps unchanged (`SOC_DAC_SUPPORTED 1`
  `:28`, `SOC_DAC_CHAN_NUM 2` / `SOC_DAC_HS_RESOLUTION 10` /
  `SOC_DAC_RESOLUTION 12` `:169-171`).
- Driver still completes via GDMA, never the DAC interrupt:
  `generic/dac_dma.c:114` `GDMA_MAKE_TRIGGER(GDMA_TRIG_PERIPH_DAC, 0)`,
  callbacks `on_trans_done`/`on_trans_total_eof` `:133-136`,
  `dac_ll_dma_reset_fifo()` `:172,177`, start order note `:184`.
  Trigger table (`gdma_channel.h:35,66` master): `SOC_GDMA_TRIG_PERIPH_DAC0 1`,
  LP bus — the ID/width routing is sourced, the FIFO behind it is not.
  `CMakeLists.txt:25` puts `generic/dac_dma.c` in the non-esp32/s2
  else-branch under `CONFIG_SOC_DAC_SUPPORTED` (master only so far).
- release/v6.2 (above) and the unmoved tags add nothing; TRM EN/CN
  and datasheet are bit-identical to 12-15 (ch.58 still
  `[to be added later]`); Zephyr's new S31 code is oneshot direct
  source (`dac_esp32.c:75-82` write path) with no streaming.

**DAC verdict: still BLOCKED on the same two facts** — FIFO
depth/width and `PDMA_EMPTY` empty-vs-watermark / level-vs-edge.
Everything sourced on 12-15 (register bits, u16 format, timer
domain, GDMA trigger 1, DMA-side completion) is unchanged at
master `f4af9832…`. No code change.

## BT Classic VHCI axis — queries run today

Raw fetches at master `f4af9832…`, release/v6.2 `6b6da3bc…` and pin
`fff9895c82d744c7237be8847347bdd1b07c6643` (2026-08-25, v6.1.0):
`bt/controller/esp32s31/bt.c`, `bt/include/esp32s31/include/esp_bt.h`
(pin file 52,699 B vs master 21,885 B), `hci_driver_standard.c`,
`porting_btdm/controller/bredr/src/bredr.c` (pin + master),
`btdm_common/src/btdm_external.c`, `soc/esp32s31/include/modem/reg_base.h`,
`soc_caps.h`; GitHub API: master compare `5b795ce6...f4af9832`
(76 files), `esp_bt.h` commit history, bt-lib gitlink SHAs
(pin `7f20740d…`, v6.2 `b2fa2128…`, master `4785d0cc…`, submodule
`espressif/esp32s31-bt-lib`); classic examples
`bt_spp_acceptor`/`a2dp_sink_stream` READMEs at master (both list
`ESP32 | ESP32-S31`).

Findings per blocker:

1. **Register map — still absent.** Master `register/soc/` still
   201 files, no BT/BLE/BB/modem header (`mac` hits are
   emac/gmac/hmac only); `include/modem/` still the same 8 files;
   `reg_base.h` (master == v6.2, sha `86a99099…`) defines
   `MODEM_BASE 0x20100000` with FE/Wi-Fi/timer/ETM/datadump/widgets/
   syscon/lpcon windows only. `SOC_BT_CLASSIC_SUPPORTED` (1) at
   master `soc_caps.h:669` — capability bit only.
2. **Mode offset — pin value stands; master layout changed.**
   Pin `fff9895c`: S31-local structs, `bluetooth_mode` at combined
   **180** (fixture-proven, `esp32s31/src/ble.rs` `CONFIG_MODE_OFFSET`).
   Master/v6.2 header instead includes the common
   `btdm_le.h`/`btdm_bredr.h` structs and adds
   `hci_leading_len`/`hci_require_align_4bytes` after
   `bluetooth_mode` in `esp_bt_ctrl_btdm_config_t` (master
   `esp_bt.h:134-136`; the mode byte stays at +12 within the
   sub-struct, `magic` stays 4-aligned). The combined offset on
   newer IDF therefore differs from 180 and must be re-measured on
   re-pin — 180 must not be transplanted. Irrelevant to the pin
   today; recorded so a re-pin does not silently reuse it.
3. **Trampoline locus — still unverified for Classic.** `bt.c` at
   pin (`:169` init, `:293` enable) and master (`:184`, `:314`)
   carries no `IRAM_ATTR` on init/enable; VHCI selection unchanged
   (`BT_HCI_TRANSPORT_MODE HCI_TRANSPORT_VHCI`, master `bt.c:35`;
   `hci_transport_init` `:287`). The trio is unchanged
   (`hci_driver_standard.c:303,314,328` master; pin prototypes
   `esp_bt.h:727,738,746`). No S31 Classic guest ELF exists in
   tree (`tools/` has only `s31-ble`; `esp32s31/firmware/` has no
   classic guest) to confirm section placement as the BLE fixture
   did for BTDM mode.
4. **TX power — values still in the closed library.** Pin and
   master `bredr.c` both implement `esp_bredr_tx_power_range_get`
   (pin `:788`, master `:838-860`) as first/last entries of
   `wr_btdm_external_bb_get_tx_pwr_table(…, TX_PWR_TABLE_MODEM_CFG_BREDR)`,
   which is a thin wrapper over the extern
   `bt_bb_tx_pwr_table_get`/`bt_bb_get_tx_pwr_table`
   (`btdm_external.c:12-29` master) — i.e. the table lives in
   `libbredr_app.a` (bt-lib gitlink above), not in open source.
   Master's new dynamic ACL TX-power API (`bredr.c:862-901`,
   `esp_bt.h:268,295,314`) likewise delegates to closed
   `bredr_ctrl_configure_acl_dft_tx_pwr`/`_read_…`. The error-code
   contract is now fully readable (INVALID_ARG on both-NULL /
   out-of-range, NOT_SUPPORTED on empty table, INVALID_STATE when
   not INITED/ENABLED for the dynamic pair), but the min/max dBm
   values an implementation would return are not sourced. BLE
   `esp_ble_tx_power_*` remains unhooked on S31 by design
   (`Abi.tx_power: None`).
5. **Fixture — still none.** Upstream Classic examples support
   S31 at master (above), but no guest build exists in this repo
   to prove a Classic (mode 2/BTDM-with-BR/EDR) boot through the
   mount, as `s31-ble-fixture` did for BLE.

**BT verdict: still BLOCKED as guest wiring.** What is sourced
today is exactly what was sourced on 12-15, plus two dated
non-unblocking changes (master header refactor requiring offset
re-measurement on re-pin; readable TX-power error contract with
values still closed). The host-side BR/EDR session remains the
modelled surface; a Classic guest fixture build is the next
fixture-lane step, not an engine-source gap a header can close.

## Decision

No implementation in this lane. DAC: `TRANS` stays
accepted-but-inert, `PDMA_EMPTY` never raises, until a TRM DAC
chapter or an ll helper sources the FIFO depth and the EMPTY
level. BT Classic: keep the ⏳ yellow; unblock order is
(1) Classic guest fixture (SPP acceptor shape) proven against the
existing mount, (2) TX-power table values sourced (silicon trace
or an open bt-lib revision), (3) offset re-measurement bundled
with any IDF re-pin past `fff9895c`.

Reproduction: `git ls-remote` the revisions above; re-fetch the
listed raw paths and grep `PDMA_EMPTY|need_des|SOC_DAC.*FIFO|fifo`
(DAC) and `HCI_TRANSPORT_VHCI|tx_power|bluetooth_mode` (BT);
re-download the three PDFs and compare sha256; `pdftotext` the TRM
and grep `PDMA_EMPTY`, `DAC.*FIFO`, `to be added later`.
Scratch (raw fetches, PDFs, extracts) lived under
`<wt>/.tmp-vitest/recheck16/` and was deleted after extraction;
disk guard held (≥6.2 GiB free at write time, abort threshold
3 GiB never approached). No cargo was run (research only).
