# Region-entry / real-time batching lane (2026-12-16)

Lane `agent/region-entry` on `md` @ `e1754f09` (worktree `wt-esp32-region`).
Mission: close the S31 Mosaico and P4 heavy-firmware `@1×` gaps (`--realtime`
achieved < 1.0×) after the x86_64 JIT and inline plain-memory path landed.
Host: Linux x86_64, 16 logical CPUs; scratch under `.tmp-vitest/`. Gates
recorded before/after every run (`MemAvailable ≥ 4096 MiB` ×2, PSI full
avg10 ≤ 2, load1 ≤ 12, disk ≥ 3 GiB); all batches below passed.

**Verdict in one line:** real-time pacing no longer disables region batching;
each batch is capped at the next pacing check, and headless runs keep their
wall-clock origin instead of resynchronising away boot/startup lag. On the
30 s heavy basis S31 Mosaico real-time rises **0.768× → 0.998×** (rows to
1.00×), S31 `--speed 2` rises **0.75× → 1.08×** (throughput-bound; uncapped
1.117×), and P4 scintilla `--speed 2` rises **1.55× → 2.00×** (matches the
2× request); P4 real-time stays **0.999×**. Every run has identical guest
instruction counts and stdout SHA-256 vs the base binary.

## Change

- `esp-soc/src/machine.rs`:
  - `can_batch` no longer requires `!self.rt.enabled`; a real-time batch is
    bounded by `rt_quanta_cap(last_check, now, quantum)` to the next
    `1 << 16`-cycle pacing check, applied in `bb_quanta` and `vq_quanta`.
    Pacing still runs from `after_round_rest` when the check is due.
  - New `Realtime::set_realtime_origin` / `Machine::set_realtime_origin`.
  - `RtPace::Behind` resync (skip lag by moving `wall_start`) now fires only
    for an interactive web run (`self.web.is_some()`); a headless run keeps
    its origin so a faster-than-realtime engine recovers boot/startup lag and
    still finishes on its wall-clock target.
  - Unit test `rt_quanta_cap` boundaries.
- `cli/src/lib.rs`: `run()` records `Instant::now()` before `prepare()` and
  calls `set_realtime_origin` when real-time pacing is enabled, so firmware
  preparation is inside the pacing window.
- Correctness: `cargo test --release --offline -p esp-soc --lib` → 660 passed,
  0 failed (includes `rt_pace_tests::*`, 4 tests).

## Binaries

- Base (`md` @ `e1754f09`, unmodified): `bins-base/esp32sim-s31` sha256
  `4306d8ed0eff0b6d5e2b2363e1b8c25362fc2b85f8356aeeeb30a0c89fad1f7f`,
  `esp32sim-p4` sha256
  `565f4a2fe6b5ce3ea14270f3bf9aa909fcfa6d66ab172943f3997192734443b9`.
- Patched (this change): `bins-l6d/esp32sim-s31` sha256
  `62d19437ebfdd35703d7a702c8b9f22e54b37a635b63f6fd3b6efca8dfc43dc1`,
  `esp32sim-p4` sha256
  `ae0fb85e9ab209106bc7693a4c748209fabb6d172fed4f279147383a006c594f`.
- Built with `CARGO_TARGET_DIR=.tmp-vitest/target cargo build --release
  --offline --bin esp32sim-s31 --bin esp32sim-p4` from the worktree.

## Workloads (30 emulated seconds, native CLI)

- `s31-mosaico`: `esp32s31_rev0_rom.elf`, `--boot rom --board mosaico`,
  committed `web/wasm/fw/public/s31-mosaico-demo{,-bootloader,-ptable}.bin`,
  touch/button script, `--imu-motion 1`, `--max-seconds 30`.
  Insns **19,185,595,456** (both cores), stdout sha256
  `c36e03e763bc5820935bf9dc2658e67a8f8a3e6ec995751fb1b56e46eb2dab9d`.
- `p4-scintilla`: `esp32p4_rev300_rom.elf`, `--board waveshare-p4-lcd35
  --flash-mb 16 --psram-mb 32`, committed `web/wasm/fw/public/
  p4-scintilla-lcd35{,-bootloader,-ptable}.bin`, touch script,
  `--max-seconds 30`. Insns **21,581,153,280**, stdout sha256
  `1f817a6f1a154b1235f798d0aafd2a11fe9e64eba30a248f9d623c392d20d7bd`.
  Firmware SHA-256s are in `results.json`.

Rate is `emulated_s / wall_s` from `/usr/bin/time -v`; MIPS in `FEATURES.md`
is guest instructions ÷ user CPU-seconds (so a throttled run reports its
CPU-side throughput, not the sleep fraction).

## Results

ABBA pairs (A = base, B = patched), 3 pairs = 6 interleaved runs:

| Workload / mode | Base | Patched | Insns / stdout |
|---|---|---|---|
| S31 mosaico 30 s, uncapped | 1.1033× (1.0957–1.1062) | **1.1169×** (1.1086–1.1249) | identical |
| S31 mosaico 30 s, `--realtime` | 0.7684× (0.7661–0.7764) | **0.9977×** (0.9960–0.9980) | identical |
| P4 scintilla 30 s, `--realtime` | 0.9990× (0.9983–0.9990) | **0.9993×** (0.9993) | identical |

Direct 30 s matrices of the patched binary (gate-checked, same hashes):

| Workload / mode | Runs (rate) | Median |
|---|---|---|
| S31 mosaico `--speed 2` | 1.0642×, 1.0953× | **1.0798×** (throughput-bound, below uncapped 1.1169×) |
| P4 scintilla `--speed 2` | 1.9960×, 1.9973× | **1.9967×** (meets the 2× request) |
| P4 scintilla uncapped | 4.0053×, 4.0000×, 4.0541× | **4.0053×** |

Raw JSON (sanitized home paths): `results.json`; runner: `perf.py`.
All runs exit 0, `timeout=false`, `ident=true` for insns and stdout in every
comparison.

## Honesty and limits

- `@1×` real-time achieved includes subprocess startup and teardown; the
  patched medians are **0.9977× (S31)** and **0.9993× (P4)**, which round to
  1.00× at the 2-decimal presentation but are 0.23% / 0.07% below exact 1.0.
  Within the same harness the old S31 value was 0.56–0.77×; the gap closed
  is real batching/pacing work, not a measurement change.
- S31 `@2×` at 1.08× is throughput-limited (uncapped 1.12×); it cannot reach
  the requested 2× on this workload.
- P4 `--speed 2` at 1.9967× is a 0.17% shortfall from exact 2.0×
  (same subprocess-overhead explanation); `@2×` matrix displays 2.00×.
- Browser wasm was not rebuilt/re-pinned in this lane; the FE browser cells
  remain on repin-29 pin `3dd85acb`. A next wasm repin will pick up the same
  `machine.rs` batching/pacing change (browser keeps its resync behaviour).
- Host memory/load was shared with sibling lanes; per-run gate samples are in
  `results.json` (all passed the configured gate; load1 mostly 1–3).
