# WASM JIT browser activation audit + S31 gate fix 2026-12-16

Question posed: P4/S31 reach only ~0.4x achieved emu-rate at 2x throttle in
the browser (classic esp32 1.33-1.39x). Suspected: the RV32-to-WASM JIT is
never activated by the FE runner pump, so browser runs are interpreter-only.
**Verdict: the suspicion is wrong for the FE pump and wrong for P4/C3, but
right in effect for S31 — for an engine-side reason.** Details and numbers
below; machine-readable twin: `results.json`; Node census harness:
`jit-census.mjs` (this directory).

## Audit verdict (file:line per gap)

1. **FE activation is present and complete — hypothesis disproved.**
   `esp32sc-runner.ts` provides the JIT host exactly like the engine demo:
   `createJitHost()` :610 (`host_jit_compile`/`host_jit_release`, slot =
   `__indirect_function_table.grow(1)`, installs `instance.exports.run`),
   instantiation with `{ env: { ...jit.imports, host_log } }` :4297-4299,
   `jit.attach(exports)` :4301, and `esp32sim_set_jit(emu, 1)` per boot
   :4423. The pinned bridge wasm (sha256 `bb8199dd…`) imports
   `env.host_jit_compile`, `env.host_jit_release`, `env.host_log` (verified
   in Node via `WebAssembly.Module.imports`) and exports
   `esp32sim_jit_stats`/`esp32sim_set_jit`. No pump change was needed.

2. **The `esp32sim_jit_prepare/commit` sidecar is a red herring for
   P4/S31.** `wasm/src/browser_jit.rs` (:48 prepare, :189 commit) is the
   Xtensa ESP32-S3 SRAM sidecar: `m.s3_mut()` else 0 (:55), core 0 only,
   straight-line blocks of exactly the requested size (5 opcodes:
   `L32i/L32iN/MoviN/Sub/Saltu/Memw`, `wasm-jit/src/lib.rs:117-146`),
   `JIT_MODULE_LIMIT` 1024 (:8). The FE never calls it, and P4/S31 would
   get 0 from it anyway. RV32 chips use the in-engine block JIT
   (`riscv-rv32/src/jit.rs`, wasm backend :640, `host_jit_compile` via
   `env` imports :653-657, module exports `run` :1015 — matching the FE
   host). Adjacent finding, out of scope: `src/engines/uno-r4/js/s3-worker.js:86`
   stubs `host_jit_compile: () => 0` (interpreter fallback by design there).

3. **The S31 break is an engine dispatch gate.**
   `riscv-rv32/src/block.rs` pre-fix :353 required `!cpu.privileged` to
   enter compiled code. `privileged` is true only on the S31 Linux profile
   (`state.rs:305`, `new_esp32s31`). The documented reason (`mmu.rs:75-77`
   pre-fix): compiled load/store helpers do not translate Sv32. Consequence
   on the pinned wasm, measured in Node: **S31 `host_jit_compile` is never
   called** (0 calls, 0 failures), `blocks_compiled` 0, all
   6,398,072,064 insns interpreted over a 10 emu-s hello — JIT on/off
   identical insns and near-identical wall. P4/C3 (privileged=false)
   compile normally (193/154 regions on hello).

4. **Census blind spots hid this.** There is no `esp32sim_kernel_census`
   export in the pinned wasm (full export list checked). `esp32sim_jit_stats`
   exists but for RV32 `jit_retired_instructions`/`translated_instructions`/
   `resident_blocks` are defined 0 (`emu-core/src/core.rs:113-121`), and the
   FE read it once right after boot (pre-compile zeros) into a worker
   console log nobody sees. Coverage below therefore comes from a scratch
   Node harness counting host compile calls plus temporary entry counters
   (instrumented builds, not committed; method in `jit-census.mjs`).

5. **Hello coverage is small even where JIT is allowed — and that is not
   the hello bottleneck.** Instrumented census (10 emu-s hello):
   P4 420,076 JIT calls / 3,897,278 insns via JIT; gate entries 579,514,
   of which still-warming (`hits < HOT=256`) 148,653, hwlp/block-break/
   translating ≈ 0. The `insns` denominator (3.6B) is mostly
   `idle_advance` accounting (`core.rs:26`: idle cycles counted as insns),
   i.e. hello guests are predominantly idle; real executed insns are tens
   of millions. JIT on/off hello rates are within noise on every RV32 chip
   (Node A/B below). The binding constraint for hello-class browser rates
   is per-slice machine/device overhead in wasm, not instruction execution
   — the same conclusion the throttle-profile lane reached for native
   (`docs/evidence/perf-throttle-2026-12-16`), whose EX133-deferral numbers
   are in the sibling lane's commits (below).

## Fix

Engine `cd2cbc1c` (this repo, branch `agent/wasm-jit-browser`):
replace the blanket profile gate with the actual hazard — translation at
entry. `block.rs` dispatch now requires `!cpu.translating(Access::Load)`
(`mmu.rs:66`, MPRV-aware via `data_priv`). Entry check covers a whole
region because effective privilege, satp and MPRV/MPP change only through
CSR writes/`mret`/traps, all of which end blocks and regions; fetch-side
translation was already gated by `blocks_allowed` (`mmu.rs:79`). M-mode
firmware (ROM/bootloader/OpenSBI/ESP-IDF apps — i.e. all current S31
fixtures) and satp-off S/U code now JIT on S31; S/U with Sv32 on still
steps. Doc comments in `block.rs`/`mmu.rs` updated. Guest-visible results
bit-identical in every measured cell (insn counts below).

> **Lane coordination:** `wt-esp32-rtspeed` has an uncommitted edit on the
> same gate line adding `&& !bus.defer_armed()` (checked 2026-12-16 during
> this lane; its committed `c67017cf` EX133 deferral work reports native
> S31 hello 1.71x → 9.4x uncapped). Merge must keep both predicates:
> `!cpu.translating(Access::Load) && … && !bus.block_break() && !bus.defer_armed()`.
> This lane did not touch `riscv-rv32/src/{core,exec}.rs`.

FE `020abe72` (branch `agent/wasm-jit-runner`): census surfacing only —
`jitEngineCensus()` helper, live `diag().jit.engine`, and host
`jitCompiled`/`jitFailed` counters mirrored into `state.perf`. No pump,
budget, or guest-visible change; interpreter fallback (host returns 0)
untouched. The fixed bridge wasm was copied into the FE **worktree only**
for measurement and restored; FE main repin is main-lane work
(fixed sha256 `7471e70d…`, rebuild bit-identical).

Considered and rejected: lowering wasm `HOT` 256→32 (`jit.rs:54`).
On active S31 mosaico, warming entries are 3,986,605 of 36,170,286 gate
entries (11%) and 3,399 regions already cost ~7.0 s of JS compile time in
Node; more regions → more 8 ms-tick jank in the browser for a single-digit
% steady-state gain. Revisit only with compile-cost data from the browser.

## Node census (pinned `bb8199dd…` vs fixed `7471e70d…`)

Harness `jit-census.mjs`: instantiates the bridge with an FE-equivalent
JIT host, boots hello/active fixtures, fixed emu-time targets in 2M-cycle
slices. Rates taken under load1 17-25 (sibling lanes) — indicative only;
insn counts deterministic. Full JSON in `results.json`.

| cell | pinned JIT on | pinned/blocked off | fixed JIT on |
|---|---|---|---|
| S31 hello 10s | 0 compiled, 0.600x | 0.666x (step) | **409 compiled**, 0.711x; insns 6,398,072,064 identical all variants |
| S31 mosaico 6s (active) | 0 compiled, 73.4 Minsn/s | 50.2 Minsn/s (step, fixed build off) | **3,399 compiled**, 81.7 Minsn/s incl. ~7 s one-time compile; insnsViaJit 364,752,785 of 31,028,486 JIT calls (86% of 36,170,286 gate entries enter JIT); insns 3,825,595,264 identical |
| P4 hello 10s | 193 compiled, 0.631x | 0.760x (step; hello is idle) | 193 compiled, 0.833x (variance) |
| P4 LCD35 synth 6s (active) | 2,385 compiled, 0.216x | 0.181x (step) | — (gate unchanged for P4); insns 4,301,153,152 identical |
| C3 hello 10s | 154 compiled, 5.32x | 5.50x | — |
| classic esp32 hello 10s | 338 host compiles, jit_retired 1,123,882, 11.45x | — | 338 compiled (identical; Xtensa untouched) |

Reading: the gate fix turns S31 JIT from never-compiled to compiling on
both idle and active workloads with bit-identical results. On active
workloads compiled regions are worth ~+30% steady-state over blocks-only
on S31 mosaico (81.7 vs 73.4 Minsn/s measured *including* 7 s compile in
the 6 emu-s window; ≈1.6x vs step-interpreter) and +19% on P4 LCD35.
On hello fixtures the JIT effect is inside run-to-run variance because
the guest is idle-dominated.

## Browser achieved emu-rate (FE wt, dialog speed, pace-store Δsim/Δwall)

Method mirrors `perf-throttle-2026-12-16`: own vite in the FE worktree,
real Simulation Speed dialog (F1 → preset), ≥10 s steady window after
simMs ≥ 12000 settle, served wasm sha verified per phase. Load1 during
cells 5-16 (shared host; single-window variance ±40% — treat pre/post
hello deltas as noise-band, not JIT attribution).

| chip | @1x post | @2x pre (pinned) | @2x post (fixed) | throttleprof ref @2x pre |
|---|---|---|---|---|
| esp32s31 hello | 0.501 | 0.316 | 0.351 / repeat 0.540 (load1 5-9) | 0.439 |
| esp32p4 hello | 0.464 | 0.477 | 0.320 | 0.388 |
| esp32 classic | — | not re-measured* | — | 1.329-1.387 |

\* Classic sketch-compile boot stayed blank in the wt vite across three
attempts (backend :5000 up, FIXEDBIN cells fine) — environment issue in
the wt, not the engine. Classic regression evidence: diff touches only
`riscv-rv32` (Xtensa path byte-identical) + Node census identical
(338 compiles, §above). One early post cell was discarded when
MemAvailable fell to 1,142 MiB under sibling pressure (pace/wall
divergence) and rerun.

**Criteria verdict:** PASS bar ≥1.0x achieved at 2x for P4/S31 is **not
met on hello fixtures** (0.32-0.54x). Precisely why: with JIT provably
on (Node census on the identical wasm+host logic; active-workload
coverage 86% of block entries on S31), hello achieved rate remains
bounded by per-slice machine/device overhead in wasm — Node *uncapped*
hello is only 0.63-0.71x (S31) / 0.63-0.83x (P4) before any FE pump cost.
What the rtspeed/mosaico-speed lanes must still deliver is the
slice-overhead cut in the wasm machine loop (their EX133 deferral,
sibling-reported native S31 hello 1.71x → 9.4x uncapped at `c67017cf`):
repinned to the browser that raises the hello ceiling by roughly the
same factor, which is the missing ~2-3x. JIT coverage remaining on
active S31: 11% of gate entries still warming at HOT=256, 3.2% not-whole
(budget cuts); interpreter share on active workloads is otherwise the
residue the profile was designed to step (translating accesses, hwlp).

## Gates run

- `cargo test --release -p riscv-rv32`: 100 passed, 0 failed.
- `cargo clippy --release -p riscv-rv32 --all-targets -- -D warnings`: clean.
- Bridge rebuild from `cd2cbc1c` (`. ./tools/wasm-rustflags.sh && cargo
  build --release --target wasm32-unknown-unknown -p esp32sim-wasm`,
  `wasm-opt -O3 -g`): sha256 `7471e70d…`, bit-identical on rebuild.
- FE `npm run build` in wt-fe-wasmjit: green (33.7 s); `dist/` deleted,
  `public/version.json` noise reverted. No FEATURES.md edits (either repo).
- Memory rule: heavy phases at MemAvailable ≥4096 MiB (two readings) +
  PSI memory-full avg10 ≤2 (observed ≤0.14); one cell ran under the
  ≥3 GiB small-task rule at 3,156 MiB with PSI-full 0.00 (logged, pace/wall
  agreed). Hard floor 2,048 MiB never crossed by kept measurements.
  Load1 reported per cell above (5-25 across phases; timing conclusions
  are variance-banded accordingly). Mesa: `Mesa Intel(R) Graphics
  (RPL-S)`, OpenGL 4.6 (glxinfo); headless Chromium. Disk kept ≥6.3G free.
- Backend :5000 relaunched detached after crash (left running);
  gateway :5030 not needed for these cells; wt vite :5319 killed and
  confirmed down; no orphan Chromium left by this lane.

## Repro

```sh
# Node census (engine tree, ROMs via ESP32SIM_ROM_DIR or ~/.espressif):
node jit-census.mjs <bridge.wasm> s31 10 jitOn     # pinned: compiled 0
node jit-census.mjs <fixed.wasm>  s31 10 jitOn     # fixed:  compiled 409, same insns
node jit-census.mjs <bridge.wasm> s31act 6 jitOn   # mosaico A/B + jitOff
node jit-census.mjs <bridge.wasm> p4act 6 jitOn
# Browser: FE wt vite + scratch spec pattern (pace-store deltas,
# dialog-set speed) as in perf-throttle-2026-12-16; swap pinned/fixed
# bridge wasm in the wt public/wasm only, verify served sha256.
```
