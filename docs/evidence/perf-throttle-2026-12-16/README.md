# Throttle profile 2026-12-16: achieved emu-rate and RSS per chip at 1x / 2x

User directive: profile RAM and CPU and make sure speed is 100% at 2x
throttle. This lane measures **achieved emu-rate = emulated seconds /
wall seconds** per chip and states PASS/FAIL against the criterion
below, plus a loaded low-end proxy phase (addendum). Machine-readable
twin: `results.json` (+ `loaded-results.json`) in this directory. No
engine behaviour change is claimed by the quiet/loaded measurements
and no fix was made by this lane: the FE tick-cap fix this profile's
arithmetic pointed at landed independently on FE `md` in the parity
lane (`45d055ee`); this lane measures pre/post around it (see
"Browser FE results").

## Criterion (defined before measuring)

- At throttle setting **1x**: PASS = achieved rate >= 0.95 (and, for the
  loaded phase, within ~±10% of 1.0).
- At throttle setting **2x**: PASS = achieved rate >= 1.9 (100% of
  requested within noise) on idle/hello workloads.
- Where the stack has **no 2x knob**, "2x feasibility" = the uncapped
  emu-rate is the ceiling a 2x throttle would need: PASS-capability =
  uncapped median >= 1.9, because a sleep-pacing throttle can only
  subtract speed, never add it. The existing native 1x pacing loop is
  the existence proof for the subtraction mechanism (measured below).

## Step 0: what throttle mechanism exists (report before measuring)

### Native CLI (`cli/src/lib.rs`, `esp-soc/src/machine.rs`)

- `--realtime` exists (cli/src/lib.rs:318 `--realtime => o.realtime =
  true`; :1485 `m.rt.enabled = true`). It is also implied by `--web`,
  `--uart-tcp`/`--uart1-tcp`, `--cam-stream` and the ROS-driver sim board.
- The pacing loop is `Realtime::rt_pace` (esp-soc/src/machine.rs:1400):
  every >=65536 cycles it computes `emulated = cycles/CPU_HZ` and
  `wall = wall_start.elapsed()`; if emulated is >2ms ahead of wall it
  `thread::sleep(emulated - wall)`; if wall is >50ms ahead it records
  `behind`; if >500ms ahead it **resyncs** (`wall_start = now -
  emulated`, lag silently dropped, `resyncs` counted). It also tracks
  measured `speed` (emu-s per wall-s over >=1s windows) — reported to
  the web UI stat line, not printed by the CLI.
- **There is no speed multiplier anywhere**: struct `Realtime`
  (machine.rs:80) has `enabled/wall_start/last_check/behind/resyncs/
  speed/log` — no target-speed field; no `--speed`/`--throttle` flag
  in the CLI parser or help text. `--max-seconds S` caps emulated time
  (`m.max_cycles = S*CPU_HZ`, lib.rs:1514); `--timeout` caps wall time.
  So native pacing is hard-wired **1.0x**: a 2x run today is either
  uncapped (as fast as the engine goes) or 1x.
- Minimal 2x implementation (pinpoint, not built here): add
  `speed: f64` (default 1.0) to `Realtime`; in `rt_pace` compare
  `emulated/speed` against wall for both the ahead-sleep and the
  behind/resync branches; add `--speed N` (implies `--realtime`) in
  cli/src/lib.rs next to `--realtime`, plumbing `o.speed` to
  `m.rt.speed` in `prepare()`. ~15 lines, golden-safe when speed=1.0
  and realtime off (the field is only read in `rt_pace`).
- Upstream reference (espressif/esp-emulator page speed control) was
  not fetched: the criterion above was given in the brief, and the
  local mechanism fully determines the semantics (sleep to
  `emulated == speed * wall`), so no definition import was needed.

### Wasm exports (`wasm/src/lib.rs`, `wasm/openhw-bridge-exports.json`)

- `esp32sim_run(emu, cycles, unix_ms)` advances `cycles` emulated CPU
  cycles (lib.rs:567); `esp32sim_cpu_hz`, `esp32sim_cycles`,
  `esp32sim_insns` expose the counters a driver needs to pace
  (lib.rs:580-599). The bridge export list in
  `wasm/openhw-bridge-exports.json` carries only the board-bridge
  symbols (GPIO/I2C/SPI/PWM/ADC/I2S/touch/ESP-NOW); pacing exports are
  the core `esp32sim_*` set above, used by the FE runner.
- No throttle/speed export exists in the wasm layer: pacing is
  entirely the driver's (FE workbook) job — see next section.

### Browser FE (`OpenHW-studio-frontend`, branch `md`)

- Simulation Speed dialog (SimulatorPage.jsx:7007): slider + presets
  0.1/0.5/1.0/2.0/5.0/10.0x, posts `{type:"SET_SPEED", speed}` to the
  board worker (pre-run it feeds `options.simulationSpeed` at START;
  mid-run it posts SET_SPEED live).
- `board.worker.ts:332` → `runner.setSpeed()` (arm-runner-base.ts:482,
  clamps to finite >0). The run loop is an 8ms `setTimeout` pump
  (arm-runner-base.ts:405, `tickIntervalMs()=8`).
- Per-tick budget (arm-runner-base.ts:367):
  `budget = governed ? 0 : min(budgetForDelta(deltaMs), maxBudgetPerTick())`.
  esp32sc overrides `budgetForDelta` correctly:
  `deltaMs * cpuHz/1000 * speed` (esp32sc-runner.ts:2768), and
  `maxBudgetPerTick() = 4_000_000` cycles flat (:2770).
- Pace governor (arm-runner-base.ts:334-364): if guest time leads
  `wall * speed` by >120ms (`paceLeadCapMs`), budget is zeroed that
  tick. This enforces a **ceiling** at the requested speed; nothing
  enforces a floor — a slow engine simply falls behind (by design:
  "a slow engine simply takes longer wall time").
- **The flat 4M-cycle cap makes 2x unreachable on fast-clock chips.**
  At a perfect 8ms tick the cap allows 4M cycles/8ms = 500M cycles/s:
  S31 (320MHz) ceiling **1.5625x**, P4 (360MHz) **1.389x**, regardless
  of workload or engine speed. On 240MHz chips (esp32/s3) the 2x
  budget per 8ms tick is 3.84M < cap, but any tick period >8.33ms
  (i.e. >0.33ms of work per tick — always, when the engine actually
  executes the budget) pushes the requested budget over the cap and
  the achieved rate decays toward `4M/period`. Only 160MHz chips
  (c3/c6/c61) track 2x correctly in steady state (budget at 12.5ms
  period = 4M). This is proven by arithmetic in the FE section and
  confirmed by measurement; fix = make the cap speed/clock-aware
  (separate flagged commit in the FE tree).

## Method — native quiet batch

- Source: esp32sim `md` at `f4c7f3d18435ebb46d0010f89914e473745a8126`
  (worktree branch `agent/throttle-profile`), built once:
  `CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target
  cargo build --release --bins -p esp32sim` (rustc 1.100.1;
  target deleted after the batches). Binary SHA-256s:
  esp32sim `f3ece271…`, esp32sim-c3 `b442aa5f…`, esp32sim-c6
  `bcdd1a36…`, esp32sim-p4 `ea6267f9…`, esp32sim-s31 `612f037b…`
  (full hashes in results.json).
- Per run: `/usr/bin/time -v <binary> <golden hello argv>
  --max-seconds {10,30}` (uncapped) or `+ --realtime` (1x), 3 reps
  (2 for realtime/mosaico), median rate. Emu-rate primary =
  emulated seconds from the `[emu] stop:` line / `time -v` elapsed
  (includes process startup + report; conservative — internal
  run-loop dt rates are slightly higher). User time and max RSS from
  `time -v`. Instruction counts must be (and are) identical across
  reps of the same cell — determinism sanity in results.json.
- Workloads are the committed golden hello images
  (`web/wasm/fw/public/*hello*`, `esp32s31/firmware/s31-hello_*`)
  with the goldens.rs argv per chip; mask ROM ELFs from the main
  tree `web/wasm/fw/` (`$ROMDIR` below) resp.
  `~/.espressif/tools/esp-rom-elfs/20260528/` (c61 rev100). C61 has
  no committed hello image: its cell is the active
  `esp32c61/firmware/c61-core-merged.bin` fixture via
  `--chip c61 --flash-image`. One active workload cell:
  S31 `s31-mosaico-demo` (LVGL, `--board mosaico --imu-motion 1`).
- Quiet gate per chip batch (canonical, cf.
  `docs/evidence/perf-hello-2026-12-16`): two consecutive samples
  >=10s apart with MemAvailable >=4096MiB, PSI memory-full avg10
  <=2 and PSI cpu-some avg10 <=2, load1 <=12; bounded 90s poll, then
  the batch is recorded **noisy-invalid** (not discarded). Sibling
  lanes shared this machine throughout; gate values per batch are
  in results.json and summarised in the table.

## Native quiet results (per chip)

Medians over reps; wall = `time -v` elapsed (includes startup/report).
"Gate" = canonical quiet gate passed for that chip batch. Instruction
counts identical across reps in every cell (deterministic sanity).

| chip | workload | mode | req emu-s | emu-rate (median) | wall s | user s | max RSS MiB | gate | verdict |
|---|---|---|---|---|---|---|---|---|---|
| esp32 | hello_world | realtime 1x | 10 | 0.998 | 10.02 | 0.79 | 45.8 | invalid (load1 12.0) | 1x PASS |
| esp32 | hello_world | uncapped | 30 | **19.35** | 1.55 | 1.48 | 45.6 | invalid | 2x-capability PASS |
| esp32s3 | hello_world | realtime 1x | 10 | 0.999 | 10.02 | 0.49 | 26.0 | valid | 1x PASS |
| esp32s3 | hello_world | uncapped | 30 | **42.86** | 0.70 | 0.69 | 27.3 | valid | 2x PASS |
| esp32c3 | hello_world | realtime 1x | 10 | 0.999 | 10.01 | 2.2 | 14.7 | invalid (PSI-cpu) | 1x PASS |
| esp32c3 | hello_world | uncapped | 30 | **7.26** | 4.13 | 4.1 | 14.6 | invalid | 2x PASS |
| esp32c6 | hello_world | realtime 1x | 10 | 0.998 | 10.02 | 2.7 | 14.1 | valid | 1x PASS |
| esp32c6 | hello_world | uncapped | 30 | **5.14** | 5.84 | 5.8 | 14.9 | valid | 2x PASS (10s cell 3.73 — startup bias) |
| esp32c61 | c61-core (active) | realtime 1x | 10 | 1.000 | 10.00 | 2.3 | 15.2 | invalid (load1 21) | 1x PASS |
| esp32c61 | c61-core (active) | uncapped | 30 | **6.79** | 4.45 | 4.4 | 14.9 | invalid | 2x PASS |
| esp32s31 | hello_world | realtime 1x | 10 | 0.996 | 10.04 | 6.4 | 57.1 | valid | 1x PASS |
| esp32s31 | hello_world | uncapped | 30 | **1.95** | 15.37 | 15.3 | 57.0 | valid | 2x-capability marginal PASS (>=1.9 by 0.05; 10s cell 2.27 — steady-state decay) |
| esp32s31 | mosaico-demo (active LVGL) | uncapped | 30 | **0.234** | 128.9 | 127.4 | 73.7 | invalid | FAIL (<1x, engine-bound; see Part C) |
| esp32p4 | hello_world | realtime 1x | 10 | **0.759** | 13.23 | 13.1 | 12.0 | valid | 1x FAIL (first-10s window engine <1x) |
| esp32p4 | hello_world | uncapped | 30 | **1.03** | 29.13 | 29.0 | 12.0 | valid | 2x FAIL (misses by 1.94x) |

Notes: (1) These are the **HELLO-basis interim** values the FEATURES.md
"Speed @1×/@2× throttle" rows carry — the heavy-firmware sweep lane
replaces them with heavy-workload finals. (2) Realtime-1x user time is
small where the guest idles (esp32/s3 <1s CPU per 10 wall-s: sleep
pacing works); P4/S31 burn near-full CPU even paced at 1x because
their engines barely keep up uncapped. (3) RSS is tiny everywhere
native-side: 12–57 MiB (mosaico demo 74 MiB).

## Part C: chips below 1x at 1x-equivalent (bounded spot-check)

Chips/cells with uncapped emu-rate <1.0: s31-mosaico-demo only
(P4 hello is 0.86x over the first 10 emu-s but 1.03x over 30s — boot
phase heavier per emu-second; flagged under P4 gaps below, no profile
run needed to explain a >1x steady state). No `perf` binary on this
host, so the bounded profile is variant timing on the same 6 emu-s
mosaico run (identical insns 3,825,595,456 in every variant):

| variant | wall s | emu-rate | reading |
|---|---|---|---|
| baseline (quiet-gate samples: MemAvail 5896/4322 MiB, load1 5.3/6.3) | 16.13 | 0.372 | — |
| `--console none` | 16.09 | 0.373 | console output cost ≈ 0 |
| `--imu-motion 0` | 13.94 | 0.430 | IMU motion script ≈ 14% of wall |
| `--no-jit` | 28.96 | 0.207 | JIT halves cost; instruction execution is the largest single term |

(Under sibling load1 ≈14 the same variants read 0.267/0.275/0.279/
0.134 — same ordering, shown in results.json as
`partCMosaico6sUnderSiblingLoad`.)

Pinpoint: the cost is **not** a one-line per-tick waste — console and
IMU variants move wall time by 0–14%, and the workload is dual-core
busy (insns ≈ 2× cycles) with LVGL rendering over GP-SPI plus per-round
device advance. This matches the known EX265 follow-up ("per-round
device time — tick, deadlines, I2S — is ~40% of host time" on S31
playback): the next lever is per-round device-advance cost on the S31
bus when both cores are busy, not pacing. **No fix made** (none proven
one-line); suggested suspects for the engine lane, in order:
s31 bus `tick`/deadline advance per round (`esp32s31/src/bus.rs`),
GP-SPI/LCD device advance (`esp32s31/src/periph.rs` lcd_cam/gpspi),
then instruction execution (`riscv-rv32` block path). A sampled
profile (`perf` or `--profile-blocks` with the demo ELF, which is not
committed) is the missing evidence to go further.

## Browser FE results (post cap-fix; pre-fix delta is the headline)

Setup: FE worktree on FE `md` `45d055ee` (contains the parity lane's
cap fix `4_000_000 * Math.max(1, speed)`, esp32sc-runner.ts:2802 — this
lane did **not** re-implement it). Own vite dev on :5299 (scratch
spec, HMR frames dropped), software-GL headless Chromium, served
`esp32sim-bridge.wasm` SHA-256 verified `bb8199dd…` == disk == engine
`wasm/openhw-bridge-exports.json`; served s31 hello flash verified
against disk. Achieved rate = ΔsimMs/ΔwallMs from the runner's own
`__simPaceByBoard` telemetry (simMs = cycles/cpuHz) over steady
>=10s windows after a JIT-settle wait (simMs >= 12000). Dialog speed
set through the real UI (F1 menu → Simulation Speed → preset; preset
buttons render `2x`/`10x`). RSS = browser-tree VmRSS summed by
user-data-dir (unreliable under parallel lanes — the largest matching
profile group may be a sibling's; treat ±50%).

| chip (browser cell) | requested | achieved (post-fix) | % of requested | load1 during | RSS |
|---|---|---|---|---|---|
| esp32s31 hello (FIXEDBIN) | 1.0x | 0.534 | 53% | 6.2 | ~165 MiB |
| esp32s31 hello | 2.0x | 0.439 | 22% | 6.2 | ~163 MiB |
| esp32p4 hello (FIXEDBIN) | 1.0x | 0.406 | 41% | 8.9 | ~130 MiB* |
| esp32p4 hello | 2.0x | 0.388 | 19% | 8.6 | ~130 MiB |
| esp32 classic hello (browser-compiled sketch) | 1.0x | 0.942–1.000 (2 runs) | ~97% | 7.7–15.9 | ~250–320 MiB |
| esp32 classic hello | 2.0x | 1.329–1.387 (2 runs) | 66–69% | 8.4–13.8 | ~270 MiB |
| esp32 classic hello (10x probe) | 10x | 1.396 | ceiling probe | 10.6 | ~180–270 MiB |

*first P4 cell's RSS group (448 MiB) matched a sibling browser tree;
second cell 130 MiB is this run's.

**Pre-fix vs post-fix cap delta (headline).** Pre-fix, the flat
4,000,000-cycle tick cap ceilinged perfect-tick throughput at
500M cycles/s: **S31 ceiling 1.5625x, P4 ceiling 1.389x** (analytic,
no measurement needed — the cap is a hard per-tick bound), 240MHz
chips <2x whenever tick period >8.33ms. The parity lane measured the
240MHz pre-fix cell at **1.707x cap-bound at light load** and post-fix
1x=1.003 / 2x=1.718 at loadavg 12.66 (flagged `CLK_2X_LOAD_BOUND` in
their spec; FE md `45d055ee`). This lane's pre-fix partial capture
(S31 @1x = 0.472, dialog 2x cell invalid) is retained in results.json
as `fePreFixBaseline`. Post-fix (this lane, table above): the cap no
longer binds in any measured cell — budgets at 2x are 5.12M (S31),
5.76M (P4), 3.84M (classic) cycles per nominal 8ms tick vs caps of
8M/8M/8M at speed 2 — yet achieved rates remain far below request on
S31/P4 and at 69% on classic. **Verdict split: (a) pre-fix = cap-bound
(arithmetic ceilings above, parity-lane 1.707x measurement);
(b) post-fix = engine-throughput-bound in wasm** (see pinpoint).

**Pinpoint for classic @2x = 1.33–1.39x (native uncapped 19.4x):**
the 10x probe achieves 1.396x ≈ the 2x cell — at 10x neither the cap
(40M/tick) nor the budget nor the 120ms pace governor can bind (guest
never leads `wall*10`), so **1.4x is the wasm engine's uncapped
ceiling for this workload on this host** (~335M cycles/s vs native
~4.6G cycles/s at 19.4x — browsers/wasm + headless + shared host).
Governor check: at achieved < requested the lead never exceeds the
cap, so `paceLeadCapMs` zero-ticks cannot be the cause. Tick-period
arithmetic at 2x: executing the ~3.84M-cycle budget takes ~11ms of
worker time, period ≈19ms, delta-tracking requests 9.4M cycles but
the post-fix cap allows 8M — a minor secondary trim, not the main
effect (the 10x probe bypasses it and lands at the same rate).
**No governor/cap fix made**: the remaining gap is wasm throughput,
the same lever as the S31/P4 browser cells (S31 wasm ceiling here
~0.5x, P4 ~0.4x — both below their native uncapped rates, P4's native
rate being marginal already). The parity lane's 1.718x @2x (240MHz,
their fixture/host moment) vs this lane's classic 1.33–1.39x differ by
workload (compiled hello sketch here vs their cell) and host load
(8–16 during these runs); both are <1.9 and both are engine-bound
post-fix, which is the consistent headline.

No loaded-browser cell was run (timebox after two harness crashes;
S31 browser is already engine-bound below 1x unloaded, so a loaded
point would not change any verdict).

## Loaded low-end proxy (addendum)

Method (exact): emulator `taskset -c 0,1`; 12 background workers
`nice -n 10 taskset -c <2..13> python3 -c <hashlib.sha256 loop>`
(CPU-only, ~15 MiB each); workers spawned per chip batch, **killed
immediately after each batch and verified gone** (`pgrep`, left=[]
every batch; post-run sweep clean — two `heavyperf-gen` pythons seen
once belong to a sibling lane, untouched). Pre-batch abort if
MemAvailable <3072 MiB (never triggered; min observed 5572 MiB).
load1 during batches 10.7–24.0 (12 workers + emulator + sibling lanes
on top of the 2x-logical-cores target of ~14 — recorded per batch in
`loaded-results.json`). Jobs per chip: uncapped 10 emu-s ×2 +
realtime-1x 10 emu-s ×1 (mosaico uncapped ×1). Rates vs outer wall.

| chip | uncapped-loaded (median) | realtime-achieved loaded | (a) sustains 1x (±10%)? | (b) assume 2x (uncapped ≥2.0)? |
|---|---|---|---|---|
| esp32 | 10.51 | 0.993 | **YES** | **YES** (5.3x margin) |
| esp32s3 | 18.62 | 0.996 | **YES** | **YES** |
| esp32c3 | 3.51 | 0.997 | **YES** | **YES** (1.8x margin) |
| esp32c6 | 3.32 | 0.997 | **YES** | **YES** (1.7x margin) |
| esp32c61 | 3.14 | 1.000 | **YES** | **YES** (1.6x margin) |
| esp32s31 hello | 0.543 | 0.515 | **NO** (0.52x) | **NO** — misses 2x by 3.7x |
| esp32s31 mosaico | 0.167 | — (uncapped only) | **NO** | **NO** — misses by 12x |
| esp32p4 | 0.520 | 0.508 | **NO** | **NO** — misses by 3.8x |

Reading: under a 2-core pin + saturation load, the four
single-core-ish hello cells keep >3x uncapped headroom and realtime
pacing holds 1.000±0.007 (resync path never needed — achieved ≈
requested, `rt_pace` sleep branch does all the work). S31/P4 collapse
to ~0.5x: dual-core guests pinned to 2 shared cores (siblings also
run on cores 0–1) lose their second core's worth of throughput plus
contention — this is **engine-throughput-bound under the pin**, not
pacing-bound (realtime-achieved ≈ uncapped-loaded in both cases:
0.515≈0.543, 0.508≈0.520 — the pacer is asking for 1x and the engine
simply delivers 0.5x, resyncing lag away). A low-end 2-core assumption
of 1x realtime is therefore safe for esp32/s3/c3/c6/c61 hello-class
workloads and **unsafe for s31/p4** (and for s31 active/LVGL-class
workloads anywhere).

## Conclusions per chip (1x sustains? 2x feasible?)

Native (quiet gates; hello-basis interim for FEATURES rows):

- **esp32**: 1x PASS (0.998), 2x-capability PASS (19.4x). Loaded: sustains 1x, assumes 2x.
- **esp32s3**: 1x PASS (0.999), 2x PASS (42.9x). Loaded: YES/YES.
- **esp32c3**: 1x PASS (0.999), 2x PASS (7.3x). Loaded: YES/YES.
- **esp32c6**: 1x PASS (0.998), 2x PASS (5.1x @30s). Loaded: YES/YES.
- **esp32c61**: 1x PASS (1.000, c61-core fixture), 2x PASS (6.8x). Loaded: YES/YES.
- **esp32s31**: 1x PASS on hello (0.996) but 2x-capability **marginal** (1.95x @30s, decaying from 2.27x @10s — a native 2x knob would saturate on longer/steadier workloads); mosaico-class active work is 0.23x uncapped (FAIL all). Loaded: NO/NO even on hello.
- **esp32p4**: 1x **FAIL** on the first-10s window (0.759 achieved realtime; 30s uncapped 1.03x), 2x FAIL (1.03x). Loaded: NO/NO.

Browser (post cap-fix): classic 1x PASS (~1.00), 2x FAIL at 69% of
requested (engine-bound ~1.4x ceiling, pinpointed by the 10x probe);
s31/p4 FAIL at 1x already (0.53x/0.41x — wasm throughput). The
pre-fix flat tick cap additionally ceilinged S31 at 1.5625x and P4 at
1.389x; that bound is gone post-fix (parity lane `45d055ee`), and the
remaining browser gap is engine throughput, not pacing.

**Answer to the directive ("speed is 100% at 2x throttle"):** not yet,
in three distinct ways — (1) native has no 2x knob at all (1x pacing
only; pinpointed ~15-line implementation in Step 0, lane
`agent/native-speed-throttle` now owns it); (2) where the engine's
uncapped rate is <2x (p4 1.03x, s31 steady-state ~1.95x, s31 active
0.23x), no throttle can deliver 2x — engine throughput is the bound;
(3) in the browser, post-cap-fix 2x still delivers only ~1.3–1.7x
(classic, engine-bound in wasm) and <0.55x on s31/p4. What *is* 100%:
the 1x pacing loop on every chip whose engine sustains 1x uncapped
(achieved 0.996–1.000 quiet and loaded on esp32/s3/c3/c6/c61).

## Remaining gaps after this profile, ranked

1. **Native `--speed` knob absent** — `--realtime` is hard-wired 1.0x
   (`esp-soc/src/machine.rs` `Realtime`/`rt_pace`). Pinpointed
   implementation in Step 0; owned by lane `agent/native-speed-throttle`.
   Until it lands, "2x" native numbers are uncapped-capability only.
2. **P4 native throughput ~1.0x** — hello steady-state 1.03x is the
   lowest of all chips despite a 360MHz single-core guest; first-10s
   realtime achieves only 0.759x. Suspects: P4 bus/device advance per
   round (EX265 noted versions arrived for P4 in EX270; re-profile
   with `--profile-blocks` + elf). This blocks 1x on P4 under any
   throttle.
3. **S31 steady-state decay (2.27x @10s → 1.95x @30s) and mosaico
   0.23x** — active-workload device-advance cost (Part C suspects).
   Blocks a credible 2x assumption for S31 and any realtime for
   mosaico-class guests.
4. **Browser wasm throughput** — classic ceiling ~1.4x here (parity
   lane saw 1.7x on their cell), s31 ~0.5x, p4 ~0.4x. The browser 2x
   criterion (>=1.9 or >=95% of requested) cannot pass on this host
   class until wasm execution gets faster; pacing is no longer the
   bound post-fix. A quiet-host (load1 <4) classic/S3 re-measure
   would tighten the number (parity lane's spec already asserts
   >=1.8 only under loadavg <4).
5. **C5/H2 not measured** — no hello fixtures in the committed sets
   used here (C5/H2 cells exist as fixtures elsewhere; matrix rows
   stay ⏳ pending per the sweep lane).
6. **Gate-invalid quiet batches** (esp32, c3, c61, mosaico ran under
   sibling load; load1/PSI readings in results.json). Their rates are
   3–40x or deterministic-insn cells, so conclusions are insensitive,
   but a quiet-host rerun would upgrade them to valid.

## Repro

Native (from esp32sim tree root; `$ROMDIR` = a `web/wasm/fw` with the
mask ROM ELFs, e.g. `tools/fetch-rom-elfs.sh` output; c61 ROM round
20260528):

```sh
CARGO_BUILD_JOBS=2 cargo build --release --bins -p esp32sim
T=target/release
/usr/bin/time -v $T/esp32sim --chip esp32 --rom $ROMDIR/esp32_rev300_rom.elf --board esp32dev --boot rom --no-dump --console uart0 --flash-mb 16 --bootloader web/wasm/fw/public/classic-hello-bootloader.bin --ptable web/wasm/fw/public/classic-hello-ptable.bin --app web/wasm/fw/public/classic-hello_world.bin --max-seconds 30
/usr/bin/time -v $T/esp32sim --rom $ROMDIR/esp32s3_rev0_rom.elf --board none --boot rom --no-dump --console uart0 --bootloader web/wasm/fw/public/hello-bootloader.bin --ptable web/wasm/fw/public/hello-ptable.bin --app web/wasm/fw/public/hello_world.bin --max-seconds 30 --realtime
/usr/bin/time -v $T/esp32sim-c3 --rom $ROMDIR/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 --bootloader web/wasm/fw/public/c3-hello-bootloader.bin --ptable web/wasm/fw/public/c3-hello-ptable.bin --app web/wasm/fw/public/c3-hello_world.bin --no-dump --max-seconds 30
/usr/bin/time -v $T/esp32sim-c6 --rom $ROMDIR/esp32c6_rev0_rom.elf --boot rom --flash-mb 4 --bootloader web/wasm/fw/public/c6-hello-bootloader.bin --ptable web/wasm/fw/public/c6-hello-ptable.bin --app web/wasm/fw/public/c6-hello_world.bin --no-dump --max-seconds 30
/usr/bin/time -v $T/esp32sim --chip c61 --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32c61_rev100_rom.elf --boot rom --flash-mb 4 --flash-image esp32c61/firmware/c61-core-merged.bin --no-dump --console uart0 --max-seconds 30
/usr/bin/time -v $T/esp32sim-s31 --rom $ROMDIR/esp32s31_rev0_rom.elf --boot rom --flash-mb 16 --console uart0 --no-dump --bootloader esp32s31/firmware/s31-hello-bootloader.bin --ptable esp32s31/firmware/s31-hello-ptable.bin --app esp32s31/firmware/s31-hello_world.bin --max-seconds 30
/usr/bin/time -v $T/esp32sim-p4 --rom $ROMDIR/esp32p4_rev0_rom.elf --flash-mb 2 --bootloader web/wasm/fw/public/p4-hello-bootloader.bin --ptable web/wasm/fw/public/p4-hello-ptable.bin --app web/wasm/fw/public/p4-hello_world.bin --no-dump --max-seconds 30
```

Emu-rate = `emulated X.XXXs` from the `[emu] stop:` line ÷ elapsed
wall from `time -v`. Loaded phase: wrap the same argv in
`taskset -c 0,1` and run 12 `nice -n 10 taskset -c 2..13 python3 -c
<hashlib loop>` workers alongside (kill + `pgrep`-verify after).
Browser phase: scratch spec (FE worktree, not committed) —
`tests/e2e/esp32-throttle-prof.spec.js` pattern: own vite
`--port 5299`, `PW_BASE_URL=http://localhost:5299 npx playwright test
-g "S31 hello|classic hello|P4 hello" --workers=1`, speed via the
real dialog (F1 → Simulation Speed → `2x` preset), achieved from
`window.__simPaceByBoard` simMs deltas over >=10s windows.

Limitations: single host (i5-13450HX, shared with sibling lanes —
gate values recorded per batch); hello-workload basis (heavy-firmware
finals belong to the sweep lane); browser RSS grouping is
best-effort under parallel lanes; browser cells ran headless
(software GL) via vite dev, not a production build.
