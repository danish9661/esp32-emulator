# Engine speed 2026-12-16: S31-first, then P4/shared (agent/p4-engine-speed)

Lane brief: fix the measured P4 slowness (realtime-1x achieved 0.759 FAIL,
uncapped ~0.86–1.03× at 360 MHz) and hunt general engine-speed wins,
S31-first per the priority addendum ("speed up the engine for S31 itself
and rest will speedup"). Targets: instruction counts + stdout identical,
timing semantics intact (ETM/UART/systimer pacing tests green), goldens
unchanged. Machine-readable numbers: the `measure-*.json` / `abba-*.json`
summaries quoted in the tables below (scratch-retained; full per-run
lists in this file).

## Sibling coordination (read first)

The mosaico-speed lane (`wt-esp32-mosaico-speed`) owns (committed
`fcdf60be` during this lane, plus one further uncommitted
`defer_access` plain-memory check): `cli/src/lib.rs` (S31 VQ/BB
defaults), `emu-core/src/core.rs` (`StepKind::Deferred`),
`esp32s3/src/timing.rs`, `esp32s31/src/pads.rs` (`sample` visibility),
`esp32s31/src/soc.rs` (routed-pin sampling + EX133 deferral + S31
IDLE_CHUNK 512), `riscv-rv32/src/{block,core,exec,jit}.rs` (defer
stops, JIT work) and `riscv-rv32/tests/blocks_differential.rs`. This
lane touches **none** of `riscv-rv32/` or `emu-core/`. The one shared
file is `esp32s31/src/soc.rs`; see the hunk map at the end (one
identical-value duplication: S31 `IDLE_CHUNK`).

## Method

- Binaries: baseline = md `698b792c` built once (release, fat LTO);
  fixed = same tree + this lane's commits, built in the isolated
  worktree target (Compiling paths verified = `wt-esp32-p4speed`;
  `CARGO_BUILD_JOBS=2`). Baseline copies retained in scratch so ABBA
  could interleave both revisions (no shared target). SHA-256:
  baseline p4 `fdfc7051…`, c6 `729d4e58…`, s31 `c95575da…`;
  fixed p4 `8de92ba3…`, c6 `747d4293…`, s31 `50870778…`.
- Workloads (golden hello argv per `cli/tests/goldens.rs`):
  P4 `esp32sim-p4 --rom esp32p4_rev0_rom.elf --flash-mb 2
  --bootloader p4-hello-bootloader.bin --ptable p4-hello-ptable.bin
  --app p4-hello_world.bin --max-seconds N` (+`--realtime` cell);
  S31 `esp32sim-s31 --rom esp32s31_rev0_rom.elf --boot rom
  --flash-mb 16 --console uart0 --no-dump --bootloader
  s31-hello-bootloader.bin --ptable s31-hello-ptable.bin --app
  s31-hello_world.bin --max-seconds N`;
  C6 analogously (160 MHz control). Emu-rate = emulated seconds
  (`--max-seconds`) / elapsed wall (`time -v`), user-time rate also
  recorded (load-robust).
- Quiet gate per batch: two consecutive samples ≥10 s apart with
  MemAvailable ≥4096 MiB, PSI cpu-some avg10 ≤2, PSI memory-full avg10
  ≤2, load1 ≤12 (bounded 600 s poll per cell in the ABBA round; batches
  that never gated are labelled invalid-with-readings, and their ABBA
  user-time pair ratios are reported only as relative evidence).
- Profiling: no `perf` on the host; gdb stack sampling (attach, `bt 7`,
  every ~0.35 s + attach time, 40 samples S31 hello, 17 P4 hello,
  3 C6 hello) under the same binaries. Sample stacks retained in
  scratch (`stacks-*.txt`).

## Baseline repro (gated, pre-crash batch salvaged)

- S31 hello 10 s: median **1.81×** elapsed (reps 1.96/1.80/1.81,
  user 5.05/5.49/5.29 s, RSS ~56 MiB, insns 6,398,072,256 =
  core0 3,200,000,000 + core1 3,198,072,256 every rep).
  S31 hello 30 s: median **1.70×** (reps 1.19/1.70/1.96 elapsed —
  first two reps under rising sibling load, user 22.71/17.50/15.19 s;
  best-rep user-rate 1.98×). Mild decay 10 s → 30 s in user-rate
  (10/5.29 = 1.89× vs 30/17.5 = 1.71× median), consistent with the
  brief's 2.27×→1.95× claim direction under quieter conditions.
- P4 hello 10 s uncapped: median **1.00×** (reps 1.00/0.88/1.07,
  user 9.95/11.10/9.27 s, insns 3,600,000,000 every rep, RSS ~11 MiB).
  Confirms the ~0.86–1.03× class from throttle profiling.

## Profile (top of stack, gdb samples)

- **S31 hello: 40/40 samples in the all-cores-asleep idle path**
  (`Machine::run_unmodeled` idle branch → `after_round→Bus::tick(64)`
  or `idle_budget→next_deadline`), zero in block/JIT execution.
  Leaves: `__udivti3` u128 divisions (rtc_timer `advance_cpu_cycles`,
  rtc_calibration `advance_cpu`, `next_deadline` systimer conversion,
  TIMG/MWDT `advance_xtal`), `Clocks::rates_of`/`rates` via
  `calibration_hz` every tick (even for non-SYS/APB sources),
  `TimgS31::cycles_until_alarm`/`Mwdt::enabled` in `timed_deadline`.
  Root cause: `IDLE_CHUNK = 64` cycles — at 320 MHz that is
  5,000,000 tick+deadline evaluations per emulated second, each tick
  running the full unconditional S31 tick list.
- **P4 hello: 17 samples, ~12 in `refresh_lines→ClicCore::set_input`**
  via `after_round`. Root cause: P4 `Bus::tick` returned `1`
  unconditionally and `devices()` discarded `Dispatch::tick`'s
  irq-changed result, so the machine re-derived every interrupt line
  (source_status over all devices + CLIC set_input loops over 48 IDs ×
  2 cores) after every 64-cycle round. C6 already returns
  `u32::from(irq_dirty)` and folds in the dispatch result.
- C6 hello control finishes 10 emulated seconds in ~1.5 s wall
  (~7×): its per-tick work is small enough that the 64-cycle chunk
  does not dominate. This is the control proving the S31/P4 cost is
  per-tick work, not the chunk alone.

## Fixes (commits on `agent/p4-engine-speed`)

1. **S31 tick arithmetic** (`esp32s31/src/{clocks,rtc_timer,
   rtc_calibration,mwdt,periph,soc}.rs`): exact u64 fast paths
   (checked, u128 fallback) for the per-tick scaled divisions;
   `calibration_hz` computes `rates()` only for SYS/APB/ROM sources;
   `advance_calibration` early-out when no calibration is in flight;
   u64 board-ns accumulation and systimer-deadline conversion.
   No semantic change: every fast path is the same integer formula
   when it fits.
2. **P4 tick result** (`esp32p4/src/{bus,periph}.rs`): `devices()`
   folds `Dispatch::tick`'s irq-changed result into `irq_dirty`;
   `Bus::tick` returns `u32::from(irq_dirty)` (the C6 pattern);
   `Peripherals::tick` now returns the dispatch bool. Every other
   `devices()` step already set `irq_dirty` when it could move a line
   (audited: SPI/PSRAM exec run synchronously in the write path,
   i2s/spi2/aes/eth/rmt/adc/sd/uart-pace/pcnt/etm/board steps all set
   it; LP-pump peripheral writes end in `periph_write`'s dirty flag;
   sleep wake sets it in `wake`).
3. **Shared CLIC** (`esp-periph/src/clic.rs`): `ClicCore::set_input`
   early-outs when the input word is unchanged (rising-edge set is
   empty and the stored word would be rewritten with itself).

## ABBA results (base = md `698b792c`, fixed = +commits 1–3 below)

Median elapsed emu-rate (user-time medians in parentheses). Every pair
listed had the fixed binary faster unless noted; insn counts and
stdout SHA-256 identical base vs fixed in every run of every cell.

| cell | gate | base | fixed (commits 1–3) | Δ user |
|---|---|---|---|---|
| P4 hello 10 s uncapped | valid | 0.998× (9.98 s) | **2.54× (3.93 s)** | −61% |
| P4 hello 30 s uncapped | valid | 1.11× (27.09 s) | **3.61× (8.31 s)** | −69% |
| P4 hello 10 s realtime-1x (achieved) | valid | 0.784× (elapsed 12.01/13.61 s) | **1.000× (elapsed 10.0/10.0 s, user 5.0/5.7 s)** | — |
| S31 hello 10 s uncapped | invalid* | 0.95× (10.44 s) | 1.37× (7.18 s) | −31% |
| S31 hello 30 s uncapped | invalid* | 1.79× (16.71 s) | 2.38× (12.57 s) | −25% |
| C6 hello 10 s uncapped (transfer) | valid | 6.62× (1.50 s) | 5.75× (1.72 s) | mixed pairs† |

\* S31 cells: the gate poll timed out at load1 14–28 (sibling storm);
rows are labelled invalid-with-readings. The ABBA pairs themselves are
consistent (fixed faster in all 5 S31 pairs; fixed user times tightly
clustered 7.06–7.22 s @10 s while base ranged 9.65–17.25 s under the
same interleaving), so the relative delta is evidence, the absolute
rates are not gate-valid. Insns: S31 10 s 6,398,072,256; 30 s
19,194,213,952 (both variants, every run).
† C6 is affected only by the shared CLIC early-out. Pairs: fixed
faster in pair 0, slower in pair 1, tied pair 2; ranges overlap
(1.38–1.97 s both). No measurable transfer claimed.

Targets met at commits 1–3: P4 uncapped ≥2× stretch (2.54× @10 s,
3.61× @30 s) and realtime achieved ≥0.95 (1.000×). S31 hello also
improves before any chunk change.

## IDLE_CHUNK 64 → 512 (commit 4, separate)

`IDLE_CHUNK` (S31 + P4 `Soc` impls) 64 → 512, the S3/classic setting;
idle jumps remain bounded by `next_deadline`, core wakeups, script
events and limits — only the cap changes. ABBA vs the chunk-64 fixed
build (all cells gate-valid, insns + stdout identical every pair):

| cell | chunk64 | chunk512 | Δ user |
|---|---|---|---|
| S31 hello 10 s | 1.89× (5.24 s) | **12.5× (0.77 s)** | −85% |
| S31 hello 30 s | 2.50× (11.95 s) | **13.9× (2.12 s)** | −82% |
| P4 hello 10 s | 1.72× (5.71 s) | **9.01× (1.06 s)** | −81% |

(Chunk-64 ABBA medians differ from the valid cells above because the
machine load differed; pair ratios are the measure — fixed faster in
every pair by 5–7×.) Combined vs baseline md: S31 hello 30 s
1.70× → ~13.9×, P4 hello 10 s 1.00× → ~9.0× in their respective
gate-valid ABBA rounds.

Semantics guardrails on the chunk tree: `esp32s31` + `esp32p4` suites
all green; goldens `hello_world_p4{,_reboot,_smp,_rev3,_rev3_smp}`,
`hello_s31_flash_16mb`, `hello_world_c6{,_reboot}` and the four
`mosaico_*_s31` goldens pass bit-identical; clippy `-D warnings`
clean on touched crates. The sibling mosaico lane independently
resulted in the same S31 value (`fcdf60be`: "IDLE_CHUNK 64 -> 512
(largest cap keeping demo esp_timer stamps bit-identical; 4096+
drifts)") — cross-validation that 512 is the safe cap; this lane
does not go further toward EX274-style idle-skip-to-deadline.

## Tests

- `cargo test --release -p esp32s31 -p esp32p4 -- --include-ignored
  --skip external_`: all green (341 + 98 + integration binaries) on
  both the chunk-64 fixes and the chunk-512 tree.
- `cargo test --release -p esp-periph --lib`: 291 passed.
- Goldens (above): pass. Note `hosted_p4`/`hosted_p4_rev3` FAIL in
  this worktree environment on **both** baseline and fixed binaries
  with byte-identical stdout (stalls before "Identified slave" /
  "got ip"); pre-existing/environmental, not caused by this lane
  (diff of baseline vs fixed hosted stdout: 0 lines). Fetched
  firmware images were copied in from the main tree for these runs
  and removed afterwards.
- `cargo clippy --release -p esp32s31 -p esp32p4 -p esp-periph
  --all-targets -- -D warnings`: clean.
- Pre-existing failures on md tip `698b792c` (verified by running
  with this lane's changes stashed, identical failures):
  `esp-periph/tests/timer_rtc_regressions`
  `rtc_watchdog_interrupt_stage_sets_the_documented_raw_bit` and
  `rtc_watchdog_layouts_protect_feed_and_reset_at_their_own_offsets`.
  Not touched by this lane; flagged for the main lane.

## Remaining headroom / not done

- With chunk 512 the hello workloads are no longer tick-bound
  (S31 ~12–14×, P4 ~9× uncapped); remaining time is boot + countdown
  execution and the guest's own busy/idle instruction stream.
- Busy (non-idle) workloads still pay a device tick per 64-cycle
  quantum. The sibling lane's EX133 virtual-quanta/round-batching
  (S31 deferral, `fcdf60be`) addresses the busy S31 case; the same
  deferral on P4 would need the sibling's `StepKind::Deferred`
  executor changes (this lane deliberately did not touch
  `riscv-rv32/`/`emu-core/`) plus P4-bus `can_defer` hooks — the
  natural follow-up for the main lane to sequence after merging
  `fcdf60be`.
- S31 busy-path cache-window reads still translate per byte
  (`Cache::physical` per byte in `cache_window_read`); not the hello
  bottleneck (idle-dominated), left for a measured follow-up.
- `next_deadline` on P4 still scans `has_deadline` over the device
  table per idle iteration; amortized by chunk 512 + tick fix.
  Board-ns conversion in P4's deadline path was not profiled hot.

## soc.rs hunk map (for main-lane merge with the mosaico lane)

This lane in `esp32s31/src/soc.rs` (base `698b792c` line numbers):
- `impl esp_soc::SocBus for SocBus::next_deadline` (~L984): systimer
  ticks→cycles conversion gets a checked-u64 path. (The sibling's
  `fcdf60be` edits the `timed` gating lines just above in the same
  function and leaves this conversion as u128; the two hunks are
  adjacent but disjoint — applies cleanly in either order.)
- `impl Bus for SocBus::tick` (~L1636): board-ns accumulation in u64.
- `impl Soc for S31` `IDLE_CHUNK` const (commit 4): **duplicates the
  sibling's identical 64→512 change in `fcdf60be`** — drop this lane's
  S31 chunk hunk when merging if `fcdf60be` lands first (same value;
  the P4 chunk hunk in `esp32p4/src/soc.rs` is this lane's alone).
Sibling lane in the same file touches `Soc` impl (doc + chunk),
`SocBus` fields/`new`, `sampled_words`/`matrix_edges_step`,
`next_deadline` timed gating, `plain_memory` region,
`can_defer`/`set_defer`/`take_deferred`, `read8/16/32`+`write8/16/32`
backstops, `defer_*` in the `Bus` impl, and one test. No function
body is edited by both lanes except the identical chunk const.

## Repro

```sh
# isolated worktree target, jobs=2:
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target \
  cargo build --release -p esp32sim --bin esp32sim-p4 --bin esp32sim-c6 --bin esp32sim-s31
# ABBA pairs (gate inside), see harness in scratch:
python3 abba.py "s31:10:0:3:s31-10s;p4:10:0:3:p4-10s;c6:10:0:3:c6-10s"
```
