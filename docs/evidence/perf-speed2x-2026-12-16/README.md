# Native `--speed` realtime throttle: requested vs achieved, 2026-12-16

Implementation + measurement lane for the native speed multiplier. Machine-readable
twin: `results.json`; harnesses: `measure.py`, `analyze.py` (this directory).

## Implementation (commit `3259d92b` on `md` `f74e2897`)

Files changed (102 insertions, 9 deletions):

- `esp-soc/src/machine.rs`
  - `Realtime` gains `pub requested_speed: f64` (default 1.0, constructor line ~261).
    The pre-existing `speed: Option<f64>` field keeps its meaning: *measured* achieved
    rate over the last ≥1 s (web UI stat consumers unchanged).
  - New pure helper `rt_pace_decision(emulated, wall, requested) -> RtPace::{Sleep, Behind{lag, scaled, resync}, OnTime}`
    (lines ~80–98): target instant = `emulated / requested`; the legacy thresholds
    (2 ms ahead-slack, 50 ms behind-report, 500 ms resync) apply unchanged in that
    scaled domain. At `requested == 1.0` a shortcut uses `emulated` itself, so sleep
    amounts, `behind`, resync origin (`now - scaled`) and thresholds are byte-identical
    to the legacy `--realtime` path. Unusable rates (≤0, NaN, ∞) pace as 1.0; finite
    rates clamp to [1e-6, 1e9] so `Duration` scaling can never overflow/panic.
  - `rt_pace()` (lines ~1450–1461) is now a match over `rt_pace_decision(...)`;
    the measured-`speed` tracking block above it is untouched.
- `cli/src/lib.rs`
  - `--speed X` flag: parses f64, rejects non-positive/non-finite/non-numeric via
    `usage_error` (line ~326); implies realtime pacing and sets
    `m.rt.requested_speed` in the generic `prepare()` (lines ~1513–1514, all chips).
  - Help text (lines ~45–47): "Achieved speed is min(requested, uncapped engine
    throughput): a chip that cannot reach X runs at its own top speed, never faster".
  - `--max-seconds` (emulated cap) and `--timeout` (wall cap) semantics unchanged.

Hermetic unit tests (`machine.rs`, `mod rt_pace_tests`, 3 tests):

- `pace_at_1x_matches_legacy_thresholds` — exact legacy boundaries (2 ms edge on-time,
  50 ms report edge, resync only past 500 ms: wall 600 vs scaled 100 not resync, 601 resync).
- `pace_at_2x_and_4x_scales_the_target_instant` — 100 ms emulated due after 50 ms (2x) /
  25 ms (4x) / 200 ms (0.5x); behind-lag and resync re-based on the scaled instant at 2x/4x.
- `pace_sanitizes_an_unusable_requested_speed` — 0/−2/NaN/±∞ ≡ 1.0; 1e-300 / 1e300 clamp, no panic.

Verification: `cargo test -p esp-soc --lib` → **653 passed** (incl. the 3 new tests);
`cargo clippy -p esp-soc --lib` clean; `cargo build --release --bins -p esp32sim` OK.
`esp32sim` (lib) still emits exactly the 10 pre-existing `unreachable pattern` warnings
(lib.rs:490–499 on md); none on the new lines. cli lib tests remain pre-existing broken
on md (not touched, not worsened differently — same 10 warnings).

Sibling-lane overlap: `wt-esp32-mosaico-speed` edits `cli/src/lib.rs` only in `setup_s31`
(vq/bb defaults, ~line 1117) and does not touch `esp-soc/src/machine.rs`; `wt-esp32-p4speed`
touches neither file. No overlapping hunks with this lane.

## Method

- Workloads (hello demos; argv in `measure.py` `chips()`):
  esp32 classic-hello, s3 hello, c3 c3-hello, c6 c6-hello (perf-hello-2026-12-16 argv),
  s31 s31-hello, p4 p4-hello (goldens argv), c61 `c61-core` fixture (no c61 hello_world
  exists in-tree), s31-mosaico demo with the goldens script + `--imu-motion 1`
  (rv32-jit pairs.py shape, 7.5 emulated s).
- c5 skipped: the bin exists but no c5 hello firmware exists in-tree; the c6 hello
  image drops the c5 ROM into download mode (`waiting for download`, app never runs).
- Cells per chip: uncapped ×2, `--speed 1/2/4` ×3 at S emulated seconds, `--speed 2`
  at 2S ×3 (steady-state two-point), esp32 also `--realtime` (no flag) ×3 regression.
  S = 10 s (30 s for s31/p4, 7.5 s mosaico). 105 runs total, all rc=0, reps interleaved
  rep-major so load drift spreads across cells.
- Per run: wall by monotonic clock around `/usr/bin/time -v` (user s, max RSS KiB),
  insns + emulated seconds from the `[emu] stop:` line, load1 before/after.
  **Instruction counts are deterministic**: one insns tuple per (chip, emulated-seconds)
  across every cell including uncapped (verified in `results.json: insns_by_chip_seconds`).
- Achieved incl-startup = `emulated_s / wall_s` (median). Achieved steady @2x =
  `(emu@2S − emu@S) / (median wall@2S − median wall@S)` — cancels process startup
  (~15–60 ms here); the CLI stop line's own dt is 0.1 s-coarse and carries no
  timestamps, so this two-point form is the steady estimator.
- Quiet gates per batch: two samples ≥10 s apart with MemAvailable ≥4096 MiB,
  load1 ≤12, PSI cpu some avg10 ≤2; bounded poll (420 s first batch, 180 s after).
  The machine was under sibling-lane load throughout (16 cores; load1 mostly 14–28,
  PSI avg10 spikes to ~50 during s31/mosaico batches). Batches that never met the gate
  are labelled `noisy` with full gate samples in `results.json`. Two batches passed
  the gate outright (c61, p4-start). Fast chips are sleep-dominated when paced, so
  their achieved rates are load-immune (proof: interleave-identical walls); s31/p4/
  mosaico numbers are loaded-machine values and are reported with spreads.

## Results (medians; incl = incl-startup achieved rate)

| chip / workload | req 1x incl | req 2x incl | req 2x steady | req 4x incl | uncapped (same batch) | user s @2x / uncapped | RSS MiB |
|---|---|---|---|---|---|---|---|
| esp32 classic | 0.996 | 1.981 | **2.007** | 3.926 | 12.61 | 0.69 / 0.71 | 45.7 |
| s3 hello | 0.997 | 1.977 | **2.009** | 3.942 | 19.53 | 0.42 / 0.38 | 26.0 |
| c3 hello | 0.998 | 1.991 | **1.999** | 3.970 | 4.58 | 2.39 / 2.14 | 14.6 |
| c6 hello | 0.998 | 1.995 | **2.000** | 3.984 | 5.85 | 2.42 / 1.68 | 14.3 |
| c61-core | 0.999 | 1.995 | **2.000** | 3.978 | 4.76 | 2.22 / 2.08 | 15.0 |
| s31 hello (30 s) | 0.883 | 1.225 | 1.132 | 1.320 | 1.09 | 24.4 / 27.2 | 56.9 |
| p4 hello (30 s) | 0.750 | 0.745 | 0.804 | 0.657 | 0.70 | 39.9 / 42.0 | 11.9 |
| s31 mosaico (7.5 s) | — | 0.340 | — | — | 0.18 | 22.0 / 41.6 | 74.0 |

Per-run walls, user, RSS, loads and gate samples: `results.json` (`cells`, `gates`).

Criterion check (achieved ≥95% of requested @2x where throughput allows):

- esp32/s3/c3/c6/c61: **met** — steady @2x = 1.999–2.009 (≥99.95% of requested);
  incl-startup @2x ≥1.977 (≥98.8%). @4x incl-startup 3.93–3.98 (98.2–99.6%; the
  shortfall is the ~0.05 s process startup inside a 2.5 s wall, not pacing).
  @1x incl 0.996–0.999.
- s31 hello: **throughput-bound under load** — uncapped here 1.09x (STEP-0 quiet
  reference 1.95x); @2x achieved 1.13 steady / 1.23 incl ≈ uncapped, i.e. pacing
  extracts ~100% of available throughput; spread is load-dominated
  (@2x walls 18.9/24.5/39.7 s; @1x walls 31.3/34.0/35.1 s — the engine itself
  could not hold 1x during the loaded reps).
- p4 hello: **throughput-bound** — uncapped here 0.70x (STEP-0 quiet 1.03x);
  @1x/@2x/@4x achieved 0.75/0.74/0.66 with user CPU ≈ uncapped user CPU:
  the pacer never binds, the engine is the cap. Reported achieved@2x ≈ 0.74x
  (steady two-point 0.80 under falling load; treat as ≈ uncapped ± load spread).
- s31 mosaico active @2x: **throughput-bound** — achieved 0.34x (walls
  25.4/22.1/20.7 s for 7.5 emulated s) vs uncapped 0.18x single run measured
  at peak load (STEP-0 quiet reference 0.23x). Same insns/user-work class;
  pacing at 2x does not slow the engine below its uncapped rate.

Regression (1.0 identity): esp32 `--realtime` (no `--speed`) incl = 0.9974
(walls 10.026/10.046/10.024) vs explicit `--speed 1` incl = 0.9959
(10.041/10.050/10.032) — identical within run noise (≤0.2%), as constructed.

Row-ready FEATURES draft — "Speed @2x throttle (achieved)":

| esp32 | s3 | c3 | c6 | c61 | c5 | s31 | p4 |
|---|---|---|---|---|---|---|---|
| 2.01x | 2.01x | 2.00x | 2.00x | 2.00x | — | 1.23x (saturated) | 0.74x (saturated) |

(Steady values for the five fast chips; saturated chips show incl-startup median @2x
under load — their caps are the uncapped throughputs in the table above.)

## Reproduce

```sh
CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target CARGO_BUILD_JOBS=2 \
  cargo build --release --bins -p esp32sim
ESP32SIM_ROM_DIR=<esp-rom-elfs dir with esp32*_rom.elf> \
  python3 measure.py --chips esp32,s3,c3,c6,c61,s31,p4,s31-mosaico \
      --out runs.jsonl --gate-max-wait 180
python3 analyze.py runs.jsonl
```

Conditions/limitations: shared 16-core machine under parallel sibling lanes
(load1 9–28 across batches; two batches passed the quiet gate, six are labelled
noisy with samples retained). Fast-chip achieved rates are startup-bounded only;
s31/p4/mosaico achieved rates move with available CPU and should be re-read on a
quiet machine — the saturation *conclusion* (achieved ≈ uncapped) is load-robust
because uncapped was measured in the same batches. Release profile includes
debuginfo (workspace default). ROM ELFs are external Espressif files
(sha256 in `results.json`); firmware inputs are the in-tree files hashed there.

Privacy: repository-relative paths only, plus `$ESP32SIM_ROM_DIR` for the external
ROM set; no host, user or session identifiers.
