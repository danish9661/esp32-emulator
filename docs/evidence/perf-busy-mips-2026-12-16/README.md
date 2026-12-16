# Perf busy-MIPS 2026-12-16: ESP32 / ESP32-S3 / ESP32-CAM busy-basis throughput

Measure-only lane (`agent/busy-mips` on `md` `78bf4343`): busy-basis MIPS
(guest instructions per user CPU-second) for the classic, S3 and CAM columns
of the FEATURES matrix, from hello boot+run execution, uncapped and at
`--realtime` 1x. No engine changes. Machine-readable twin: `results.json`
in this directory (per-run records + gate samples).

## Revisions and build

- Engine rev built: `78bf4343` (`md` tip at worktree creation). No engine
  code changed by this lane (FEATURES.md cells + this evidence only).
- Build (isolated scratch target, deleted after the runs; generic binary
  only — it carries `--chip esp32|s3`):

```sh
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=.tmp-vitest/cargo-target \
TMPDIR=.tmp-vitest TEMP=.tmp-vitest TMP=.tmp-vitest \
cargo build --release -p esp32sim --bin esp32sim
# Finished release in 100.9 s; rustc 1.100.1 (20ddd0171 2026-11-25)
```

- Binary: `esp32sim`, 47,729,792 bytes,
  SHA-256 `e1d0827a16b641ad0906bbeef8f66c57e79d43a26a44d27dd73adc595c4a34c5`.
- ROM ELFs: `$ROMS` = the esp-rom-elfs 20260528 set (external, not in git);
  SHA-256s in `results.json`. Firmware inputs are the in-tree
  `web/wasm/fw/public/` hello images; their SHA-256s in `results.json`
  match the perf-speed2x lane record byte-for-byte.

## Method

- Workloads (argv templates reused from the perf-speed2x lane `measure.py`;
  firmware paths are tree-relative, `$ROMS` is the external ROM set):

```sh
# esp32 (classic hello)
esp32sim --chip esp32 --rom $ROMS/esp32_rev300_rom.elf --board esp32dev \
  --boot rom --no-dump --console uart0 --flash-mb 16 \
  --bootloader web/wasm/fw/public/classic-hello-bootloader.bin \
  --ptable web/wasm/fw/public/classic-hello-ptable.bin \
  --app web/wasm/fw/public/classic-hello_world.bin --max-seconds 10 [--realtime]
# s3 (hello)
esp32sim --chip s3 --rom $ROMS/esp32s3_rev0_rom.elf --board none \
  --boot rom --no-dump --console uart0 \
  --bootloader web/wasm/fw/public/hello-bootloader.bin \
  --ptable web/wasm/fw/public/hello-ptable.bin \
  --app web/wasm/fw/public/hello_world.bin --max-seconds 10 [--realtime]
# cam (classic hello under the ai-thinker-cam board preset; boot is the busy part)
esp32sim --chip esp32 --rom $ROMS/esp32_rev300_rom.elf --board ai-thinker-cam \
  --boot rom --no-dump --console uart0 --flash-mb 16 \
  --bootloader web/wasm/fw/public/classic-hello-bootloader.bin \
  --ptable web/wasm/fw/public/classic-hello-ptable.bin \
  --app web/wasm/fw/public/classic-hello_world.bin --max-seconds 10 [--realtime]
```

- Per chip batch: uncapped x3 and `--realtime` x2 at `--max-seconds 10`,
  interleaved rep-major, plus a supplementary uncapped x2 at
  `--max-seconds 2` (boot-window probe, see caveats; not the FEATURES
  cell basis). One throwaway smoke per chip preceded the batches.
- Per run: `/usr/bin/time -v` around the binary (user s, max RSS KiB),
  wall by monotonic clock, insns + emulated seconds from the
  `[emu] stop:` line, SHA-256 of guest stdout.
- **Busy MIPS per run = insns_total (core0+core1) / user_s / 1e6; cell =
  median of per-run values.** Emu-rate per run = emulated_s / wall_s
  (includes startup, conservative); cell = median of the same runs.
- Determinism: insns and stdout SHA-256 identical across every rep of a
  (chip, seconds) cell, and identical between uncapped and realtime at
  10 s (esp32/cam `4dc9a3f0fb59fa3e…`, s3 `b54dbaa3c20dd472…`). CAM stdout
  is byte-identical to ESP32 (same guest; only the board differs),
  as expected.
- Quiet gate before each batch (canonical): two consecutive samples
  >=10 s apart with MemAvailable >= 4096 MiB, load1 <= 12, PSI
  memory-full avg10 <= 2 and PSI cpu-some avg10 <= 2; poll every 15 s,
  bounded 1200 s per batch, else labelled noisy. **All three batches and
  the build passed the gate (`batch_noisy=false`); no batch timed out.**
  Final passing pairs: esp32 MemAvailable 4549/4587 MiB, load1 5.41/4.97;
  s3 4162/4481 MiB, load1 5.15/4.97 (19 samples — MemAvailable repeatedly
  dipped below 4096 on second readings before passing; full samples in
  `results.json`); cam 4547/4849 MiB, load1 4.37/3.93. During-batch
  load1 stayed 3.4–5.4 with PSI ~0; hard floor 2048 MiB never approached
  (lowest observed MemAvailable 2261 MiB was a pre-gate build sample).

## Results (medians; per-run records in `results.json`)

| chip / basis | mode | insns total | user s (runs) | MIPS per run | **MIPS median** | emu-rate median | RSS MiB median |
|---|---|---|---|---|---|---|---|
| esp32 hello @10 s | uncapped x3 | 7,060,024 | 0.33 / 0.27 / 0.26 | 21.39 / 26.15 / 27.15 | **26.1** | 33.67× | 45.6 |
| esp32 hello @10 s | realtime x2 | 7,060,024 | 0.50 / 0.52 | 14.12 / 13.58 | **13.8** | 1.00× (0.9976) | 45.7 |
| s3 hello @10 s | uncapped x3 | 6,227,104 | 0.15 / 0.15 / 0.15 | 41.51 / 41.51 / 41.51 | **41.5** | 58.82× | 26.1 |
| s3 hello @10 s | realtime x2 | 6,227,104 | 0.29 / 0.32 | 21.47 / 19.46 | **20.5** | 1.00× (0.9984) | 25.8 |
| cam (hello, ai-thinker-cam board) @10 s | uncapped x3 | 7,060,024 | 0.46 / 0.45 / 0.44 | 15.35 / 15.69 / 16.05 | **15.7** | 21.10× | 45.6 |
| cam @10 s | realtime x2 | 7,060,024 | 0.62 / 0.65 | 11.39 / 10.86 | **11.1** | 1.00× (0.9978) | 45.6 |
| esp32 hello @2 s (supplementary) | uncapped x2 | 5,042,088 | 0.10 / 0.09 | 50.42 / 56.02 | 53.2 | 16.74× | 45.6 |
| s3 hello @2 s (supplementary) | uncapped x2 | 4,018,672 | 0.07 / 0.07 | 57.41 / 57.41 | 57.4 | 24.13× | 25.7 |
| cam @2 s (supplementary) | uncapped x2 | 5,042,088 | 0.14 / 0.14 | 36.02 / 36.02 | 36.0 | 12.20× | 45.5 |

Row-ready FEATURES cells (column order ESP32 S3 CAM; MIPS 1dp under 100
as in the existing rows, emu-rate median 2dp):

| | ESP32 | S3 | CAM |
|---|:---:|:---:|:---:|
| Busy MIPS @1× (delivered, busy workload) | 13.8 (1.00×) | 20.5 (1.00×) | 11.1 (1.00×) |
| Busy MIPS uncapped (host peak) | 26.1 (33.67×) | 41.5 (58.82×) | 15.7 (21.10×) |

## Basis caveats (read before quoting)

- **10 s window composition.** The hello guest idles after the boot
  print. Of the esp32 10 s insns (7,060,024), 5,042,088 already execute
  in the first 2 emu-s (boot); the remaining 8 emu-s add only ~2.0M insns
  of idle-loop work while the host still spends user time advancing
  guest time through idle-skip. The @10 s MIPS above therefore averages
  dense boot execution with idle advancement and reads roughly half the
  first-2 s boot-window rate (supplementary rows: esp32 53.2, s3 57.4,
  cam 36.0 MIPS — consistent with the throttle lane's 2 s internal-dt
  smoke of ~50.9 / ~58 Minsn/s, here recomputed as insns/user_s).
  The @2 s user times (0.07–0.14 s) carry ±4–7% `time(1)` 10 ms
  quantization, so the boot-window medians are indicative peak rates,
  not cell-grade; the @10 s cells are the committed basis.
- **CAM basis.** CAM is measured directly: classic hello under
  `--board ai-thinker-cam` (the CLI board preset exists — no fallback
  needed). Guest insns/stdout are identical to the ESP32 column; the
  ai-thinker-cam VSYNC/deadline pump costs ~1.7x the user time of
  `--board esp32dev` (median 0.45 s vs 0.27 s uncapped), which is why
  CAM MIPS (15.7) reads below ESP32 (26.1) on identical guest code.
  This is the board-path host cost, not silicon difference.
- **Realtime user > uncapped user** on the same guest (esp32 median
  0.51 s vs 0.27 s; s3 0.31 vs 0.15): the pacing loop's wakeups add host
  cycles per slice, so @1x delivered MIPS reads below uncapped even
  though achieved rate is 1.00x. Sleep-dominated chips otherwise burn
  little CPU over a 10 s wall.
- Emu-rates here are hello-basis (idle-skip inflates them: s3 58.82x
  hello vs 7.55x on its wifi-station heavy fixture). The parenthesised
  ratios in the Busy rows are the hello-basis medians from these same
  runs, per the lane definition; the Speed rows keep their heavy basis.
- All batches gate-clean (above); sibling lanes shared the machine at
  load1 ~3–6 during these batches. First uncapped esp32 rep (user
  0.33 s vs 0.27/0.26) carries startup/JIT warmup; the median discards it.

Privacy: tree-relative paths plus `$ROMS` for the external ROM set; no
host, user or session identifiers.
