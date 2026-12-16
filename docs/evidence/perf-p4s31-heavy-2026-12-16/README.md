# P4 + S31 heavy-firmware speed before/after (2026-12-16)

Lane `agent/p4-s31-heavy-verify` on `md` @ `f74e2897` (worktree
`wt-esp32-p4s31speed`). Question: do the in-flight P4/S31 engine-speed fixes
hold on the heaviest available P4/S31 workloads at 30 emulated seconds, with
instruction counts and stdout bit-identical? Answer: yes for wifi/P4, partly
for the S31 Mosaico demo (still <1x realtime and <2x uncapped post-fix), and
one small incompatibility worth knowing: the mosaico lane's RISC-V deferral
costs the P4 scintilla workload ~5% against the p4speed-only tree under
matched quiet load, before the later idle-chunk commit swamps it at md tip.

## Harvest state (when the fixes landed)

- At lane start (~09:54 IST) both sibling fixes were uncommitted working-tree
  diffs (`wt-esp32-p4speed` 8 files, `wt-esp32-mosaico-speed` 9 files).
- Mosaico-speed landed `fcdf60be` (+ evidence `d1f4c73d`) on
  `agent/s31-mosaico-speed` at ~10:36 IST.
- P4-speed landed `b04b8a19`, `89497cd0`, `785dd947` on
  `agent/p4-engine-speed` at ~10:42 IST. Its remaining 2-line `soc.rs` WIP
  later landed on md as `0760fb2c` (idle chunk 64 -> 512, S31+P4).
- Main lane subsequently picked mosaico as `ec46d43c` and p4speed lineage as
  `0e80f0db`, `644e3c2d`, `e60d7d47`, `0760fb2c`; md tip measured here is
  `51b3fec4`. This lane commits no picks (evidence only, per brief); the
  staged picks used for measurements were reset (`git reset --hard
  f74e2897`) before this evidence commit.

## Trees measured (binary SHA-256 in results.json)

| Tree | Source | esp32sim-p4 | esp32sim-s31 |
|---|---|---|---|
| baseline | md `f74e2897` clean | c4fc7bbf… | 1516d4be… |
| fixed-mosaico | md + `fcdf60be` (--no-commit) | — | 38afc147… |
| fixed-p4speed | md + `b04b8a19`,`89497cd0`,`785dd947` (--no-commit) | 1be198d4… | 70757f0a… |
| combined | md + p4speed picks + `fcdf60be` on top (clean auto-merge of `cli/src/lib.rs`, `esp32s31/src/soc.rs`; no conflicts) | d2f17f1b… | 59f57ccb… |
| mdtip | detached scratch worktree @ `51b3fec4` (main picks + `--speed` `52d9f88a`) | 3958e468… | 71739e4c… |

All builds: `cargo build --release -p esp32sim --bin esp32sim-p4 --bin
esp32sim-s31`, `CARGO_BUILD_JOBS=2`, target dir inside this worktree's
`.tmp-vitest/` (deleted between trees; scratch targets deleted at lane end).
Binaries fingerprint-verified by SHA-256 after the third app crash before
reuse; no rebuild was needed.

## Workloads (30 emulated s unless noted; firmware SHA-256 in results.json)

- `p4-scintilla`: heaviest P4 workload available — LVGL/ST7796/FT5x06/ES8311
  synth on `waveshare-p4-lcd35`, rev300 ROM, 16 MiB flash + 32 MiB PSRAM,
  touch script at 4.5-6.0 s. The three scintilla bins are gitignored
  firmware data present in the heavy-profile worktree; copied into this
  tree's `web/wasm/fw/public/` for the runs (SHA-256 `cde6959a…` app) and
  removed afterwards. No P4 Linux image exists in tree.
- `s31-mosaico`: public Mosaico demo (the private factory dump named by
  `cpu_pairs.py`'s `S31_FLASH_IMAGE` is unavailable in this environment;
  the mosaico-speed lane's evidence records the same search). Board
  `mosaico`, `--imu-motion 1`, touch/keys/motor script at 4.5-6.5 s. No S31
  Linux image (`s31_full_flash.bin`) was present on disk, so the fallback
  below was used in addition, per brief.
- `s31-wifi`: committed `s31-wifi_station` fixture on the mosaico board
  (`cli/tests/goldens.rs` argv), scan/join/DHCP/ping then idle.

Harness: the heavy-profile lane's `perf-heavy-harness.py` copied into this
worktree's scratch, durations changed to uncapped 30 s x3 + realtime 30 s x2
per batch (`/usr/bin/time -v`; emu rate = emulated s / wall s from the
`[emu] stop:` line). Singles use the harness `single` mode (one run, no
gate; load/MemAvail recorded in the log header).

## Results

Rates are emulated-s per wall-s. "Batch" = harness timed (gate + warmup +
3 uncapped + 2 realtime). Load on this shared host swung widely (sibling
lanes building); gate column records the pre-batch quiet gate (MemAvail
>=4096 MiB x2 + PSI mem full avg10 <=2 + load1 <=12); per-run loads are in
results.json/logs. Batches that started gate-valid still saw load rise
mid-batch on this host — spreads show it.

### ESP32-P4 scintilla (30 s)

| Tree | Uncapped median (range) | Realtime median | Gate |
|---|---|---|---|
| baseline batch | 0.4091 (0.3902-0.4183) | 0.4618 | **FAIL** (600 s timeout, load1 13.8-24) |
| baseline quiet singles (ABBA, load ~6) | 0.6129, 0.6588 | — | singles, manual |
| fixed-p4speed batch | 1.1623 (1.1481-1.2937) | 0.8807 | ok |
| fixed-p4speed quiet singles | 1.3453, 1.3630 | — | singles |
| combined batch | 0.8032 (0.7175-0.8269) | 0.7990 | ok at gate, load rose to ~18 during runs |
| combined quiet singles | 1.2859, 1.2842 (interleaved re-checks 1.1806, 1.2685) | — | singles |
| **mdtip singles** | **2.7174, 2.9880** | **0.9671 (single)** | singles, load ~7 |

Headline caveats, in order of size:

1. The baseline batch number (0.4091) is load-depressed; the quiet-load
   baseline anchor is the ABBA singles median 0.6359 (and the heavy-profile
   lane's quiet 20 s baseline was 0.5594). Against the quiet anchor,
   p4speed-only is ~2.1x and md tip is ~4.5x uncapped. Do not quote 5-7x.
2. **Combined-vs-p4speed-only P4 dip (pre-chunk):** under matched quiet
   ABBA singles, combined (1.285 median) sits ~5% below p4speed-only
   (1.354 median), consistently across both pairs. The mosaico pick's
   shared RISC-V deferral path appears to tax the P4 active workload
   slightly. At md tip this is swamped by `0760fb2c` (idle chunk 512):
   md-tip singles (2.72-2.99) are ~2.3x the interleaved combined singles
   (1.18-1.27) under the same load. Net md-tip P4 heavy is strongly
   positive; the ~5% interaction only matters if the chunk commit is
   ever reverted or reordered.
3. Realtime @1x at md tip: single run 0.9671 (wall 31.02 s for 30 emu-s,
   user 11.74 s) — at 1x within noise, not a clean pass. The p4speed-only
   batch median was 0.8807 under rising load.

Verdict P4 (md tip, heavy basis): uncapped ~2.85x median of singles
(>=2x met); realtime ~0.97x (marginal, single run).

### ESP32-S31 mosaico demo (30 s)

| Tree | Uncapped median (range) | Realtime median | Gate |
|---|---|---|---|
| baseline batch | 0.2487 (0.2000-0.2838) | 0.1782 | ok at gate, load rose mid-batch |
| fixed-mosaico batch | 0.4445 (0.3855-0.4472) | 0.4408 | ok (load 11-22 during) |
| combined batch | 0.7847 (0.7732-0.7951) | 0.5667 | ok |
| mdtip singles | 0.7580, 0.7342, 0.7461 | 0.5614 (single) | singles, load ~6.5 |

Verdict S31-mosaico (md tip, heavy basis): uncapped ~0.75x (≈3.0x vs the
0.2487 baseline batch median; ≈2.6x vs its quietest run 0.2838) — still
<1x; realtime achieved ~0.56x — **1x not met, 2x not met** on the active
demo. Remaining cost is interpreted-block execution (no x86_64 JIT backend;
see mosaico-speed evidence). The combined batch (0.7847, tight range) is
the cleanest post-fix batch; md-tip singles (MemAvail ~3.7 GiB during) sit
~5% below it, within host noise.

### ESP32-S31 wifi station fixture (30 s)

| Tree | Uncapped median (range) | Realtime median | Gate |
|---|---|---|---|
| baseline batch | 0.3092 (0.2572-0.3515) | 0.3449 | ok at gate |
| fixed-mosaico batch | 6.8493 (6.5646-7.0588) | 0.9814 | ok |
| combined batch | 9.4340 (9.3458-9.4937) | 0.9983 | ok |
| mdtip singles | 8.2873 | 0.9817 | singles |

Verdict S31-wifi: ~27-30x uncapped vs baseline; realtime achieved
0.98-1.00x — **1x met** on this fixture (post-DHCP idle-dominated).

### Loaded low-end variant (md-tip binaries, uncapped 30 s, 1 run per chip)

`taskset -c 0,1` + 12 `nice -n 10` hashlib workers on cores 2-15 (kill +
verify after; the only surviving `heavyperf-gen` matches were this lane's
own shell command lines). Pre-run MemAvail 4778 MiB (P4) / 3950 MiB (S31),
never near the 3072 MiB abort.

- P4 scintilla loaded: **1.1619x** (wall 25.82 s, RSS 65 MiB) — still
  above 1x uncapped even loaded (quiet singles 2.72-2.99x).
- S31 mosaico loaded: **0.2954x** (wall 101.56 s, RSS 75 MiB, load1 hit
  ~23 from sibling lanes during) — loaded contention collapses the demo;
  do not read this as emulator-only cost.

## Identity proof (mandatory gate: passed everywhere)

Instruction counts and full stdout SHA-256 are **identical across all
trees, modes, singles and loaded runs per workload**:

- P4 scintilla: 21,581,153,280 insns; stdout sha256 `1f817a6f…d7bd`.
- S31 mosaico: 19,185,595,456 insns; stdout sha256 `c36e03e7…e9d`.
- S31 wifi: 19,194,028,608 insns; stdout sha256 `faa363b1…224`.

Every batch's internal determinism check (`identical`) is true, and the
cross-tree values match exactly. (The mosaico lane disclosed a small
per-core interrupt-histogram shift under VQ/batch tick presentation with
unchanged totals/insns/console; our stop-line counters were not parsed
per-source here.)

RSS is unchanged by the fixes: P4 ~65-66 MiB, S31 mosaico ~74-76 MiB,
S31 wifi ~73-75 MiB across trees.

## Verify (combined staged tree, release)

- `cargo test --release -p esp32p4 -p esp32s31 --lib`: esp32p4 98 passed,
  esp32s31 342 passed, 0 failed.
- `cargo clippy --release -p esp32p4 -p esp32s31 -p esp-periph -p
  riscv-rv32 -p emu-core -p esp32s3 --all-targets -- -D warnings`: clean.
- esp-soc BLE tests not run: the combined tree does not touch esp-soc
  (md-tip drift does; that is main lane's tree to verify).

## Row-ready matrix cells (draft for main lane; heavy basis, md tip)

Basis note: these replace hello-basis cells for S31/P4 (hello post-fix at
md tip is far faster — see main lane's `51b3fec4` footnote). Heavy basis =
heaviest workload per chip as above.

- **ESP32-S31 @1x (realtime achieved, heavy): 0.56x** — mosaico demo
  active (combined batch median 0.5667; md-tip single 0.5614). Wi-Fi
  fixture on the same build achieves 0.98x; if the matrix prefers the
  fixture basis, use 0.98x and footnote the demo.
- **ESP32-S31 @2x (uncapped, heavy): 0.75x** — mosaico demo (md-tip
  singles median 0.7461; combined batch 0.7847). Wi-Fi fixture uncapped
  8.3-9.4x on the same build.
- **ESP32-P4 @1x (realtime achieved, heavy): 0.97x** — scintilla synth,
  md-tip single run (0.9671). Marginal; p4speed-only batch under rising
  load was 0.88x. Treat as ≈1x with a single-run caveat.
- **ESP32-P4 @2x (uncapped, heavy): 2.85x** — scintilla synth, md-tip
  singles median (2.7174, 2.9880). Meets >=2x on heavy basis.

Suggested honest cell text (for main lane to adapt): S31 `0.56×@1x /
0.75×@2x (mosaico demo heavy; wifi fixture 0.98× / 9.4×)`, P4 `0.97×@1x /
2.85×@2x (scintilla heavy)`.

## Repro

```sh
# from this worktree root; bins built per tree table above (results.json
# carries full SHA-256 + firmware hashes + every run's argv/rate/user/RSS)
PERF_BINS=<tree-bins> PERF_SCRATCH=$PWD/.tmp-vitest/heavyperf-scripts \
  python3 .tmp-vitest/perf-heavy-harness.py timed \
  --workload p4-scintilla|s31-mosaico|s31-wifi \
  --out .tmp-vitest/results/<label>.json
# singles: same harness, mode `single --workload <w> --emu 30 [--realtime]`
```

Machine during measurements: 16-core x86_64 host shared with sibling lanes
(load1 ranged ~3-27 across batches; per-batch gate samples and end samples
are in results.json). Three app crashes interrupted the lane; all batch
JSONs/logs/binaries survived on disk and binaries were SHA-256 re-verified
before reuse. Salvaged vs redone: baseline x3, fixed-mosaico x2,
fixed-p4speed P4 x1 batches completed pre-crash-3; combined P4 batch was
lost mid-gate and redone whole; combined S31 batches and all singles/loaded
ran after resume.
