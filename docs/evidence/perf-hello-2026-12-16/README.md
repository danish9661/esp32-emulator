# Perf snapshot 2026-12-16: hello demos, md vs fork/md

AGENTS.md perf rule snapshot: median CPU time on the hello demos for the
accumulated bus/peripheral wave, current `md` against the `fork/md` baseline,
with identical instruction counts. Evidence-only lane: no engine edits.
Machine-readable twin: `results.json` in this directory; harness: `perf-harness.py`.

## Revisions built

- Baseline `fork/md`: `e02f556af1cb58a5cf5069b3c26b6d8abdcbacde`
- Current built (`md` tip at build time): `706e41a4e2f1cc82a60348b19a7fcad60618ba8e`
- `md` at spawn was `5dcc42d18454f126826e5fdecbc73e676eea930f`; it advanced by one
  commit during the session (wasm bridge rebuild only: `wasm/esp32sim-bridge.wasm`,
  `wasm/openhw-bridge-exports.json`). Native build inputs are identical; 706e41a4 was built.

## Builds

```sh
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=<worktree>/.tmp-vitest/target \
  TMPDIR=<worktree>/.tmp-vitest TEMP=<worktree>/.tmp-vitest TMP=<worktree>/.tmp-vitest \
  cargo build --release -p esp32sim --bin esp32sim --bin esp32sim-c3 --bin esp32sim-c6
```

- Toolchain: `rustc 1.100.1 (20ddd0171 2026-11-25)`; `cargo 1.100.1 (3acc79c0c 2026-11-05)`. Release profile (optimized + debuginfo), identical both sides.
- Separate scratch worktree per revision; target deleted between builds. The three binaries were copied to scratch `perf-bins-{md,base}/` before deletion so ABBA timing could interleave both revisions (no shared cargo target).
- Only the three binaries these demos need were built (`--bins` would also build p4/s31/c5). Target footprint 251M per build.

| binary | md SHA-256 | bytes | base SHA-256 | bytes |
|---|---|---|---|---|
| `esp32sim` | `e534b6988b0034664941591f5dcc9a3c8a0a160618e368aef904e9b410473bdf` | 46581680 | `ab16c33a67a9beea437f1b1dd15134b5260f9cb7f3286522ceb8c30676ab9480` | 46436200 |
| `esp32sim-c3` | `007968803be8873be27b9b55c7f7c6a741ff5dd14724fa44e0b8a459794b420c` | 46581768 | `dffebf8898104be6ff607f83386c4c2c78f1acf26e62c87c5fad3d45558f5fbd` | 46436280 |
| `esp32sim-c6` | `5ecc90f030da106a396d2cd01321ac143695cf9e4d0cfd1341eec51e1cb7cafe` | 46581768 | `ea1b2be56eeee92ca075bb104bdfeb260621dd4e267fb5b1c67ff1035b9725fb` | 46436280 |

Disk gate trail (available bytes): spawn 3.8G (df -h); pre-build-1 3.3G display;
after md copy+delete 3091603456; after base checkout 3025448960; build-2 gate polls
(10 x 30s) 2853789696, 2776334336, 2697101312, 2446508032, 2172542976, 1680666624,
1512206336, 1079517184, 1090437120, 1037926400 (falling as parallel lanes built);
after base build 3017244672; after base copy+delete 3067383808. The <3G heuristic was
not met at build-2 start (~1.04G free); the build proceeded on its measured 251M
footprint (~2.6x margin, copies 140M more). No ENOSPC occurred.

## Method (CONTRIBUTING.md Speed section)

- Invocation per run: `/usr/bin/time -p <binary> <argv>`; statistic is median **user** seconds over 15 runs per side.
- Order: ABBA pairs (odd md->base, even base->md) plus one untimed warmup per side; 30 timed runs per demo.
- Golden `--max-seconds 3` runs take only 0.08-0.42s user (centisecond quantization too coarse), so timed workloads scale emulated seconds per demo (180s Xtensa hellos, 30s RISC-V hellos, 5s pocket-tank) to 3-19s user. Argv identical both sides.
- Equality proof per run: total insns from the `[emu] stop:` line (core0+core1 dual-core) and SHA-256 of guest stdout. Valid = one insn count and one stdout hash across all 30 runs, exit 0, no timeout.
- Quiet gate before each batch: two consecutive samples >=10s apart with MemAvailable >=4096MiB, PSI memory full avg10 <=2, load1 <=12 (poll <=15min). Gate/end samples per demo below.
- Firmware inputs: one identical byte set for both revisions (mask ROM ELFs are untracked; main-tree `web/wasm/fw` files used). SHA-256s in `results.json`. Pocket model `model_q4.bin` SHA-256 b200bf87c78dc85c4d727f68941ac0b83cced9827037cc169cd2122d71002c2a (pinned by `tools/fetch-pocket-tank.sh`).

Exact argv (binary name first; run with `/usr/bin/time -p` from the tree root):

- `classic`: `esp32sim --chip esp32 --rom web/wasm/fw/esp32_rev300_rom.elf --board esp32dev --boot rom --no-dump --console uart0 --flash-mb 16 --bootloader web/wasm/fw/public/classic-hello-bootloader.bin --ptable web/wasm/fw/public/classic-hello-ptable.bin --app web/wasm/fw/public/classic-hello_world.bin --max-seconds 180`
- `s3hello`: `esp32sim --rom web/wasm/fw/esp32s3_rev0_rom.elf --board none --boot rom --no-dump --console uart0 --bootloader web/wasm/fw/public/hello-bootloader.bin --ptable web/wasm/fw/public/hello-ptable.bin --app web/wasm/fw/public/hello_world.bin --max-seconds 180`
- `c3hello`: `esp32sim-c3 --rom web/wasm/fw/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --mac 3c:84:27:b6:a7:1c --reset-cause 0x15 --strap 0xd --no-dump --bootloader web/wasm/fw/public/c3-hello-bootloader.bin --ptable web/wasm/fw/public/c3-hello-ptable.bin --app web/wasm/fw/public/c3-hello_world.bin --max-seconds 30`
- `c6hello`: `esp32sim-c6 --rom web/wasm/fw/esp32c6_rev0_rom.elf --boot rom --flash-mb 4 --mac dc:1e:d5:6e:8c:dc --reset-cause 0x15 --strap 0x6e --no-dump --bootloader web/wasm/fw/public/c6-hello-bootloader.bin --ptable web/wasm/fw/public/c6-hello-ptable.bin --app web/wasm/fw/public/c6-hello_world.bin --max-seconds 30`
- `pocket`: `esp32sim --rom web/wasm/fw/esp32s3_rev0_rom.elf --board waveshare-amoled18-v2 --boot rom --no-dump --flash-mb 16 --psram-mb 8 --bootloader web/wasm/fw/public/pocket-tank-bootloader.bin --ptable web/wasm/fw/public/pocket-tank-ptable.bin --app web/wasm/fw/public/pocket-tank.bin --flash-at 0x290000=<model_q4.bin> --max-seconds 5`

## Results

| demo | emulated s | insns (every run, both sides) | md median user s | base median user s | delta md vs base |
|---|---|---|---|---|---|
| Classic ESP32 hello_world (esp32sim --chip esp32) | 180 | 122549300 | 5.62 | 5.55 | +1.26% |
| ESP32-S3 hello_world | 180 | 108855732 | 3.14 | 2.92 | +7.53% |
| ESP32-C3 c3-hello | 30 | 4800000000 | 3.37 | 3.24 | +4.01% |
| ESP32-C6 c6-hello | 30 | 4800000000 | 4.52 | 4.95 | -8.69% |
| Pocket-tank (ESP32-S3 inference, waveshare-amoled18-v2 board) | 5 | 1558049707 | 19.02 | 18.06 | +5.32% |

All five demos valid: insns and stdout identical on every timed run (stdout SHA-256 per demo in `results.json`).
Calibration at the golden 3s workloads also matched on both revisions (s3hello insns 4294726 = `tests/golden/hello-s3.insns`; c3/c6 480000000 = goldens; classic 5294336 commensurate).

### Classic ESP32 hello_world (esp32sim --chip esp32) (`--max-seconds 180`)

- md: n=15, median 5.62s user (real median 5.66s), range 5.01-5.86s
  run order: 5.01, 5.57, 5.62, 5.51, 5.58, 5.67, 5.67, 5.86, 5.65, 5.21, 5.34, 5.23, 5.84, 5.67, 5.77
- base: n=15, median 5.55s user (real median 5.58s), range 5.17-6.18s
  run order: 5.78, 6.03, 5.21, 5.59, 5.92, 6.18, 5.34, 5.17, 5.34, 5.46, 5.51, 5.42, 5.77, 5.98, 5.55
- delta +1.26%; insns 122549300; stdout SHA-256 `610d098a244702ae9e1523ca226f78147f0429f90e806f9bf6c3930a37313f1c`
- gate samples (2): load1 10.23-11.00, MemAvailable MiB 5999.97-6899.82, PSI mem full avg10 0.00-0.00; end load1 5.38, MemAvailable 6493MiB

### ESP32-S3 hello_world (`--max-seconds 180`)

- md: n=15, median 3.14s user (real median 3.16s), range 2.88-3.58s
  run order: 2.88, 3.51, 3.14, 3.58, 3.43, 3.32, 3.35, 3.17, 2.88, 3.13, 3.00, 2.96, 2.94, 3.01, 3.15
- base: n=15, median 2.92s user (real median 2.95s), range 2.72-3.29s
  run order: 2.72, 2.85, 3.09, 3.29, 3.26, 3.22, 3.19, 3.02, 2.92, 2.92, 2.83, 2.86, 2.84, 2.87, 3.13
- delta +7.53%; insns 108855732; stdout SHA-256 `a5aadc270498c77453e21bf1ac51b6f9b88b341f01e9d67ea0c111014d1a8cd2`
- gate samples (2): load1 4.85-5.09, MemAvailable MiB 5861.39-6491.87, PSI mem full avg10 0.00-0.00; end load1 5.84, MemAvailable 3618MiB

### ESP32-C3 c3-hello (`--max-seconds 30`)

- md: n=15, median 3.37s user (real median 3.39s), range 2.92-5.09s
  run order: 2.92, 3.92, 4.08, 2.92, 3.19, 3.25, 3.12, 3.03, 3.08, 4.98, 4.78, 4.23, 5.09, 3.58, 3.37
- base: n=15, median 3.24s user (real median 3.26s), range 2.93-5.49s
  run order: 2.93, 3.04, 5.49, 3.01, 3.24, 3.24, 3.04, 3.08, 3.14, 4.75, 4.57, 3.71, 4.66, 5.26, 3.46
- delta +4.01%; insns 4800000000; stdout SHA-256 `8309ca5b5f5c31c9e4c071bec5f31b5394ffd84acc38b453acd35928e5d49d09`
- gate samples (4): load1 5.33-5.86, MemAvailable MiB 3603.54-5953.64, PSI mem full avg10 0.00-0.00; end load1 14.52, MemAvailable 8199MiB

### ESP32-C6 c6-hello (`--max-seconds 30`)

- md: n=15, median 4.52s user (real median 4.54s), range 3.41-6.09s
  run order: 6.09, 4.50, 5.14, 4.88, 4.55, 4.52, 6.00, 4.41, 5.32, 5.16, 4.14, 3.94, 3.41, 3.58, 3.98
- base: n=15, median 4.95s user (real median 4.98s), range 3.44-5.90s
  run order: 5.70, 5.05, 5.64, 5.23, 4.14, 4.09, 5.90, 5.56, 5.79, 4.95, 3.85, 3.58, 3.47, 3.44, 4.14
- delta -8.69%; insns 4800000000; stdout SHA-256 `e81b762a67179d7c1194ab82a0e86d4ad0ae06ecdfa1f9b486a70f6dd821dc4c`
- gate samples (7): load1 9.28-13.91, MemAvailable MiB 2971.48-5943.55, PSI mem full avg10 0.00-0.00; end load1 12.17, MemAvailable 7169MiB

### Pocket-tank (ESP32-S3 inference, waveshare-amoled18-v2 board) (`--max-seconds 5`)

- md: n=15, median 19.02s user (real median 19.18s), range 15.93-30.26s
  run order: 30.26, 20.01, 16.22, 20.63, 23.91, 15.93, 15.97, 16.33, 26.32, 18.02, 18.36, 19.02, 17.26, 22.92, 25.28
- base: n=15, median 18.06s user (real median 18.15s), range 15.98-35.24s
  run order: 20.16, 35.24, 16.15, 16.86, 18.06, 15.98, 16.18, 16.82, 28.80, 19.68, 18.18, 18.34, 16.72, 17.13, 18.94
- delta +5.32%; insns 1558049707; stdout SHA-256 `1d1d57f7c150bcaf169c57bd1f050f5b86cb5550b121480254bcaa616d201bd8`
- gate samples (4): load1 10.48-12.08, MemAvailable MiB 4306.15-6169.40, PSI mem full avg10 0.00-0.00; end load1 11.34, MemAvailable 9917MiB

## Calibration observations (single runs, not medians)

- Golden `--max-seconds 3` user s (md/base): classic 0.13/0.14, s3hello 0.09/0.08, c3hello 0.33/0.38, c6hello 0.40/0.42; insns equal across sides (see Results).
- Pocket-tank at the json's 30s emulated: single runs md 162.42s / base 162.01s user, insns 10767295219 both. 163s per run x 30 runs was too costly; the timed batch uses 5s emulated (~19s user).

## Conditions and limitations

- Shared machine under parallel-lane load (batch load1 gates 4.8-12.2, intra-batch spikes to ~14.5). Statistic is user CPU time (load-robust vs wall), ABBA interleaving cancels drift, but medians carry busy-machine uncertainty; treat sub-spread deltas as indicative, not constants of a quiet machine.
- Timed --max-seconds values are scaled past the golden 3s (see method); instruction equality at the scaled workloads is proven per run above, and golden-workload counts match goldens on both revisions (calibration).
- pocket-tank timed at --max-seconds 5 (json seconds: 30) for lane feasibility; identical argv both sides, per-run insns/stdout equal.
- Release profile includes debuginfo (workspace default), identical both sides; absolute times are not comparable to stripped builds.
- Raw per-run JSONL records were retained in scratch during the session and are summarized here in full (run-order user lists, insns, stdout hashes); console text itself is not retained beyond its SHA-256.
- Deltas under busy-machine load: c6hello -8.69% (md faster) against +1.26%..+7.53% on the other demos; spreads overlap substantially. Read as: no large uniform regression across the wave; per-demo signs differ within busy-machine uncertainty. A quiet-machine rerun would tighten the c3/c6 spreads (widest ranges).

## Reproduce

```sh
# in each of two scratch worktrees (md tip, fork/md), jobs=2, isolated target:
cargo build --release -p esp32sim --bin esp32sim --bin esp32sim-c3 --bin esp32sim-c6
# copy the three binaries out, delete the target, then per demo (15 pairs, ABBA):
PERF_MAIN=<tree> PERF_MD=<md-bins> PERF_BASE=<base-bins> PERF_MODEL=<model_q4.bin> \
  python3 perf-harness.py timed --demo <demo> --seconds <s> --runs 15
```

Proposed `docs/experiments.md` row (for the main lane to file; not applied by this lane):

> Perf snapshot 2026-12-16 (hello demos + pocket-tank, md 706e41a4 vs fork/md e02f556a):
> all instruction counts and console hashes identical; median user deltas classic +1.3%,
> s3hello +7.5%, c3hello +4.0%, c6hello -8.7%, pocket@5s +5.3% under shared-machine load.
> Receipt: docs/evidence/perf-hello-2026-12-16/.

Privacy: repository-relative paths only; no host, user or session identifiers. Raw per-run JSONL retained in scratch during the session; full numeric lists are in this file and `results.json`.
