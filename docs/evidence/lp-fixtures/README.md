# LP-core guest fixtures — ESP32-C5 / P4 / S31 (IDF lp_timer_interrupt)

Branch `agent/lp-fixtures`, worktree `wt-esp32-lpfix` from `md`
`61a30737`. Three IDF LP-core FIXEDBIN fixtures built from the stock
`examples/system/ulp/lp_core/lp_timer_interrupt` example (the example
whose HP tokens the FE `esp32sim-lp-chips.spec.js` live bodies assert;
the shipped C6 precedent `esp32c6-lp-gpio` used the sibling `gpio`
example because on C6 the timer path is blocked — see its NOTICE).

| Chip | Guest source | IDF | App bin (engine `firmware/`) | Merged (engine + FE copy) | Native boot |
|---|---|---|---|---|---|
| ESP32-C5 | `tools/lp-c5` | v5.5.4 | `lp-c5.bin` 201776 B `366b311b…1d` | `lp-c5-merged.bin` 267312 B `4cdcac2e…25` | **PASS** counts 1–6 |
| ESP32-P4 | `tools/lp-p4` | v5.5.4 | `lp-p4.bin` 208976 B `68b4fbaa…f3` | `lp-p4-merged.bin` 274512 B `8bc77286…89` | **BLOCKED-engine** (timer path) |
| ESP32-S31 | `tools/s31-lp` | v6.1 `fff9895c82d744c7237be8847347bdd1b07c6643` | `lp-s31.bin` 192496 B `e9f4d4eb…fd` | `lp-s31-merged.bin` 258032 B `59e76da9…9c` | **BLOCKED-engine** (timer path) |

Full SHA-256s are in the FE NOTICE drafts (below) and the per-firmware
README entries. Merged offsets verified against each build's
`flasher_args.json` in-script: bootloader@0x2000, partition@0x8000,
app@0x10000 (all three chips).

## Guest shape (all chips, per-chip token suffix)

- LP program: the example's own `main/lp_core/main.c` unchanged
  (LP-timer ISR clears the timer interrupt, increments the shared
  `lp_timer_intr_count`, re-arms 500000 µs; `main` enables interrupts
  and `wfi`s). Verified byte-identical between IDF v5.5.4 and the
  v6.1 pin (`diff` clean), as is `sdkconfig.defaults`
  (`CONFIG_ULP_COPROC_ENABLED=y`, `TYPE_LP_CORE=y`, `RESERVE_MEM=4096`).
- HP main (`main/lp_interrupts_main.c`): adapted from the example
  only in the readback loop so raw serial carries strictly-increasing
  counts (the example's ANSI erase-and-reprint would duplicate
  values in a raw capture):
  `LP5_BOOT_<CHIP>` → `ulp_lp_core_load_binary` + `ulp_lp_core_run`
  → `LP core loaded with firmware and running successfully` →
  each new `Interrupt count: N` printed once → `LP5_DONE_<CHIP>` once
  at N≥6 (printing continues). This matches the lp-chips spec asserts
  verbatim: ROM banner (per chip), the loaded line, ≥3 strictly
  increasing `Interrupt count:` readbacks.

## Build recipes

Builder: `tools/build-lp-fixtures.sh` (`ONLY=lp-c5|lp-p4|s31-lp`,
manual env precedent from `tools/build-s31-fixtures*.sh`, `ninja -j2`
under `.tmp-vitest/projects/<fix>`, build tree deleted after merge,
logs kept under `.tmp-vitest/logs/`).

C5/P4 (IDF v5.5.4 at `~/esp-idf-v5.5.4`; its `tools.json` requires
riscv32-esp-elf `esp-14.2.0_20260121` — present in `~/.espressif`):

```sh
export IDF_PATH=$HOME/esp-idf-v5.5.4
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf5.5_py3.14_env
export ESP_IDF_VERSION=5.5 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-14.2.0_20260121/riscv32-esp-elf/bin:$HOME/.espressif/tools/xtensa-esp-elf/esp-14.2.0_20260121/xtensa-esp-elf/bin:$IDF_PATH/tools:$PATH
ONLY=lp-c5 sh tools/build-lp-fixtures.sh
ONLY=lp-p4 sh tools/build-lp-fixtures.sh
```

S31 (IDF v6.1; no surviving full tree — `wt-esp32-s31fix6/7` scratch
was gone and `wt-esp32-s31adcdma/.tmp-vitest/idf61` is an 8.6 MiB
sparse remnant — so depth-1 fetch of the pin into this worktree's
scratch, targeted submodule init only (micro-ecc, tlsf, lwip,
mbedtls, protobuf-c, spiffs, esp_wifi/lib, esp_phy/lib, esp_coex/lib;
531 MiB total), tree deleted after the build):

```sh
git -C .tmp-vitest/idf61 fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
export IDF_PATH=$PWD/.tmp-vitest/idf61
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20260528
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
ONLY=s31-lp sh tools/build-lp-fixtures.sh   # idf.py --preview set-target esp32s31
```

Deviations from a clean script run, for the record:

- C5 first script run built the app but failed at the merge step
  (esptool v4.14.0 in the v5.5 python env wants `merge_bin` with
  `--flash_mode/--flash_freq/--flash_size` underscore flags, not the
  v5 hyphen/`merge-bin` form the S31 scripts use). The script was
  fixed to try the underscore form first; the C5 merge was then
  completed from that same build tree with the identical command the
  fixed script runs. P4 and S31 built end-to-end via the fixed
  script. (IDF builds are not bit-reproducible here — the two C5
  attempts produced different app hashes — so the committed C5 bins
  are the second attempt's.)
- S31's final in-script disk gate tripped after the merge (5755 MiB
  free < 6144 MiB, disk pressure from parallel lanes) and the script
  exited 1 post-merge; the app+merged bins were already written and
  hash-verified. The IDF tree was deleted at that point.

## Native boots (engine CLIs built worktree-local: `-p esp32sim --bin esp32sim-c5/-p4/-s31`, JOBS=2, 5m10s)

All boots: `--flash-image <merged> --boot rom --board none --console uart0 --no-dump`, ROMs from FE `public/firmware`.

### ESP32-C5 — PASS

`esp32sim-c5 … --rom esp32c5_rev0_rom.elf` (sha256 `49693d74…27a`)
`--max-seconds 30 --exit-on LP5_DONE_C5`, rc=0, 0 exceptions,
`[emu] lp-core: 1830 instructions`:

```
ESP-ROM:esp32c5-eco2-20250121
LP5_BOOT_C5
LP core loaded with firmware and running successfully
Interrupt count: 1
Interrupt count: 2
Interrupt count: 3
Interrupt count: 4
Interrupt count: 5
Interrupt count: 6
LP5_DONE_C5
```

### ESP32-P4 — BOOT-BLOCKED-engine (timer guest path)

IDF v5.5.4 default P4 build is a rev≥3.1 image. With
`esp32p4_rev0_rom.elf` (`948f2c7d…c44`) the bootloader faults:
`Guru Meditation Error: Core 0 panic'ed (Load access fault)` right
after `I (249) boot: Multicore bootloader`. With
`esp32p4_rev300_rom.elf` (`90e723f7…b97`, `ESP-ROM:esp32p4-eco5-20250430`,
`chip revision: v3.1`) it boots clean (0 exceptions) and prints
`LP5_BOOT_P4` + `LP core loaded with firmware and running successfully`,
but **zero** `Interrupt count:` lines in both 15 s and 30 s emulated
(HP loop alive — no WDT dump, its 50 ms delay avoids the C6 probe's
busy-poll spin). The hermetic pump tests pass
(`esp32p4/tests/lp_core.rs` 6/6), so the gap is in the live guest
path (IDF driver register sequence vs the hand-driven test sequences),
not in the fixture. The P4 lp-chips FE cell must stay skipped until
the engine increments the shared count for a live IDF guest.

### ESP32-S31 — BOOT-BLOCKED-engine (timer guest path)

`esp32s31_rev0_rom.elf` (`a52ad751…b87`, `ESP-ROM:esp32s31-20251218`),
0 exceptions: boots clean, prints `LP5_BOOT_S31` + banner, zero
`Interrupt count:` lines in 15 s and 30 s emulated. Same shape as P4.
Hermetic `esp32s31/tests/lp_core.rs` passes 3/3.

Hermetic baseline on this tree (unchanged engine):
`cargo test --release -p esp32c5 --test lp_core -p esp32p4 --test lp_core -p esp32s31 --test lp_core`
→ 8 + 6 + 3 passed.

## FE copies (UNCOMMITTED — main lane commits)

Byte-identical copies of the merged images at FE
`public/firmware/esp32{c5,p4,s31}-lp-fixture.bin` (sha256 match the
engine merged bins) plus per-chip NOTICE drafts
`esp32{c5,p4,s31}-lp-fixture-NOTICE.txt` carrying parts/hashes, the
build recipe and the boot verdicts above.

FE cell recipes for the main lane (mirror `esp32sim-lp-chips.spec.js`
live bodies exactly; do not loosen):

- **C5: un-skip ready.** FIXEDBIN `esp32c5-lp-fixture.bin`, ROM
  `esp32c5_rev0_rom.elf`, banner `ESP-ROM:esp32c5-eco2-20250121`,
  asserts loaded line + ≥3 strictly-increasing counts — all proven
  natively above.
- **P4: keep skipped**, reason updated to guest-path BLOCKED-engine
  (fixture exists now; rev300 ROM required; counts never increment
  natively). Un-skip only when a native boot shows ≥3 increasing
  counts.
- **S31: keep skipped** (no FQBN; fixture exists; same blocked-engine
  reason). The spec's S31 placeholder becomes a real cell only after
  the engine counts.

## Environment gates (observed)

- Disk: 8.6 GiB at worktree creation, 7.7–7.9 GiB at C5/P4 builds
  (in-script ≥6 GiB gate), 6.3 GiB at S31 fetch start, 5.7 GiB at the
  S31 post-merge gate (other lanes), 6.4 GiB after the CLI build,
  12 GiB at the test run. IDF tree (531 MiB) and all build dirs
  deleted; only `.tmp-vitest/logs/` + cargo-target scratch remain
  (untracked, deletable).
- RAM (lane rule): C5 build launched at MemAvailable 5948/6006 MiB,
  load1 7.8/7.3 (script gate: ≥4096 MiB ×2, load1 ≤12); P4 at
  6946/7287 MiB, load1 9.3/8.7. From ~22:59 other lanes sustained
  load1 ≈25–38 with MemAvailable 4.3–7.2 GiB and PSI memory-full
  avg10 ≈0–0.26 throughout (never <3072 MiB, PSI ≤2): the S31 fetch
  and `-j2` build proceeded under the lane's pause conditions with
  the load deviation logged here and in the script header (the
  script gates hard-footprint phases on MemAvailable×2 + PSI-full
  ≤2; load1>12 is advisory only under those). CLI build launched at
  MemAvailable 6431/5591 MiB. Hard floor 2048 MiB never approached.
- Toolchains (cached, reused): riscv32-esp-elf `esp-14.2.0_20260121`
  (IDF v5.5.4 requirement, verified present — no download needed),
  `esp-15.2.0_20251204` (v6.1); python envs `idf5.5_py3.14_env` /
  `idf6.1_py3.14_env`.
