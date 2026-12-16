# S31/P4 realtime speed: engine lane (research + P4 deferral application)

Branch `agent/s31-p4-realtime-speed`, rebased onto `md` @ `af0c6f4f` (which already
carries the mosaico lane's `ec46d43c`, the p4speed lane's `0e80f0db`/`644e3c2d`/
`e60d7d47`/`0760fb2c`, and speed2x's `52d9f88a` `--speed`). This lane's net-new
commits are only the P4 deferral application and the shared `defer_stop`
coverage/JIT-gate deltas; everything else is integrated by the rebase (verified:
`git diff <old-tip> md` over `esp-periph/src/clic.rs`, `esp32p4/src/bus.rs`,
`esp32p4/src/periph.rs` is empty — the landed picks are content-identical to the
cherry-picks this branch briefly carried and dropped).
Host: Linux x86_64, 13th Gen Intel Core i5-13450HX (16 logical CPUs), kernel 7.2.9.
Ownership split (main-lane directive): S31 execution core (interpreter/JIT/
predecode for mosaico-active) = mosaico-speed Phase 2; this lane = P4 application
+ transferable research + shared wins proven on P4.

## Criterion (user directive): achieved >= 1.0x at a 2x throttle request

Native `--speed` pacing subtracts speed only; achieved-at-2x saturates at uncapped
throughput. Measured below with the landed knob (`--speed 2`), labels explicit.

| Chip / workload | Uncapped pre (md `45b3321f`) | Uncapped post (md tip + this lane) | Achieved @2x request (measured) | vs >=1.0 bar |
|---|---|---|---|---|
| P4 hello_world 30 s | 1.331x | **26.597x** | **2.00x** (30 s in 15.0 s wall) | PASS |
| P4 scintilla LCD35 7 s | 0.708x | **2.182x** | **1.55x** (7 s in 4.52 s; pacing granularity below uncapped) | PASS |
| S31 hello_world 30 s | 1.913x | **12.693x** | **2.00x** (30 s in 15.0 s wall) | PASS |
| S31 mosaico demo active 10 s | 0.329x | **0.787x** (runs 0.66–0.83) | **0.69x** (10 s in 14.6 s; saturates at uncapped) | **FAIL — open** |

All ABBA rows gate-valid (load1 4.7–6.1, MemAvailable 4219–7071 MiB per run, in
`abba.jsonl` scratch receipt; medians of 3 alternating pairs). Insn counts and
stdout SHA-256 identical base↔post in every pair (below). Decomposition of the
stack delta (landed siblings, their receipts): mosaico Phase 1 paired 2.2x
demo / 5.7x hello / 9.6x wifi; p4speed chunk ABBA on their stack P4 hello10s
user 5.71→1.06 s. This lane's pre-landing isolation measurement (md `45b3321f`
binary ± P4 `IDLE_CHUNK` 512 only, load 13–17): P4 hello30 user 34.11→3.73 s,
elapsed 34.38→3.76 s — the chunk change that landed as `0760fb2c`.

Remaining FAIL is mosaico-active: post-fix samples are ~50% interpreted-block
execution and x86_64 has no JIT backend (`jit: 0 compiled` on every run here).
That backend is the identified lever (mosaico Phase 2 owns the decision; a
shared `riscv-rv32` backend would serve P4 identically).

## Research: ranked techniques (behavior/technique reference; no upstream code copied)

Sources: Espressif `esp-emulator` release notes v1.2.0/v1.3.0 (binary-only
distribution), QEMU TCG developer documentation (*Translator Internals*:
direct block chaining `goto_tb`/`exit_tb`, `lookup_and_goto_ptr`, TB cache and
SMC invalidation, physically-indexed caches), this tree's catalog
(`docs/experiments.md` EX265 decoded blocks, EX269 RV32 JIT regions,
EX270 code versions on C3/C6/P4, EX249 fetch/decode inlining — its per-pc
decode memo was a measured negative, EX001/EX002 Xtensa blocks/native JIT,
EX133 virtual quanta, EX177 round batching).

1. **Amortize device time (EX133 virtual quanta + EX177 round batching).**
   esp-emu 1.2.0: "the interpreter does less work around each instruction"
   (CoreMark ~2.5x C3, ~2x P4); 1.3.0: unused peripheral blocks "cost nothing
   per tick", repeated IRQ levels skipped (CoreMark −17% host insns on P4).
   Locally: per-64-cycle round overhead was ~50% of mosaico host time and
   ~65% of P4 hello samples (profiles below). **Landed for S31 (mosaico lane);
   implemented for P4 in this lane (Fix 1).**
2. **Deadline-bounded idle chunks (`IDLE_CHUNK` 64→512).** Rounds already stop
   at `next_deadline`/wake timers; the cap bounds only progress-based
   completions without a deadline entry. Largest bit-identical cap measured
   by both sibling lanes (4096+ drifts mosaico esp_timer stamps — mosaico
   receipt). **Landed on md (`0760fb2c`);** this lane's pre-landing
   measurement above corroborates.
3. **Skip repeated interrupt-refresh work** (esp-emu 1.3.0 "repeated interrupt
   levels are skipped"). Local: P4 tick returns line-moved (`644e3c2d`),
   `ClicCore::set_input` early-out (`e60d7d47`). **Landed.**
4. **Decoded-block cache (predecode once)** — already in tree (EX265/EX270):
   ≤32-insn blocks, 64K direct-mapped entries, per-page code versions; worth
   ~37% on mosaico vs `--no-jit` (mosaico decomposition). esp-emu's stripped
   binary shows the same idea at instruction grain (EX270). Remaining
   headroom: mosaico core0 built 721,275 blocks/10 s pre-fix (direct-mapped
   collisions on a >128 KiB footprint) → 2-way set-assoc or larger table;
   `decode_block` calls `code_page` 2×/insn. Est. 5–10% busy. **Not
   implemented here** (S31 Phase-2 territory; shared-code candidate).
5. **Interpreter block chaining (QEMU `goto_tb` analogue).** QEMU patches a
   direct branch's jump slot to the destination TB (same-page only), falling
   back to `lookup_and_goto_ptr`/main loop. Interpreter analogue: cache the
   successor `Entry` per block, validated by pc + page versions. Our loop has
   only the self-branch case (`again`). Est. 3–8% busy (per ~5-insn block).
   **Not implemented** — profiles show exec+bus, not lookup, dominating busy
   samples. Candidate for Phase 2.
6. **x86_64 JIT backend.** Ours compiles regions on AArch64/WASM only
   (`jit.rs` `AVAILABLE=false` elsewhere; EX269 −23.4% CPU on AArch64 mosaico,
   EX270 CoreMark P4 15.36→5.38 s on AArch64). Unicorn is QEMU-TCG (same
   design point). Structural lever for mosaico ≥1x; large/high-risk codegen.
   **Research only here** (Phase 2 owns it; P4 consumes the same backend).
7. **Direct host FP path** (esp-emu 1.2.0, ~2x FP): ours already executes FP
   in the interpreter match (`fpu.rs`); scintilla is integer C. Low here.

Not retried (catalog negatives): per-pc decode memo (EX249), Xtensa two-block
chaining (EX033), self-backedge chaining (EX034), S31 tick deferral
(mosaico lane: implemented, reverted — recomputation beat savings).

## Current-state map (x86_64 host)

- Predecode: `riscv-rv32::block` (EX265) as above; no-version buses and
  translating fetches fall to per-insn fetch+decode+`step_outcome`.
- JIT: tier-0 block interpreter; tier-1 regions (EX269, `RV32_JIT_HOT`=32
  native) exist **only on AArch64/WASM**. On x86_64: **0% of executed
  instructions JIT-compiled on every chip** (`jit: 0 compiled` in all reports
  here); block-interpreted where the bus versions code (S31/P4/C3/C6/C5).
- Dispatch: one table lookup per block; interrupt test per block
  (`irq_acts`); `block_break` per instruction; self-loop `again` fast path.

## Profiles (gdb attach sampling, md `45b3321f` binaries)

- P4 hello30 (37 samples): ~65% idle path — `after_round` (idle branch) →
  `refresh_lines` → `ClicCore::set_input`/`candidate`. Root: unconditional
  tick-dirty refresh every 64-cycle round + tiny idle chunks.
- S31 hello30 (20 samples): idle path — `next_deadline` u128 divisions,
  `rates()` per tick, rtc u128 math (addressed by landed `0e80f0db`).
- S31 mosaico10 md (46 samples): pads sampling (sibling-masked post-fix),
  `exec_insn_inline`+`block::run` ~22%, block builds (721k/121k), rtc u128.
  Post-Phase-1 (their stacks): interpreted blocks ~50% of remaining.
- P4 scintilla: both cores busy; md 0.708x — round machinery + interpreted
  execution (BB/VQ amortization is Fix 1's contribution, stacks above).

## This lane's net-new fixes (on md tip `af0c6f4f`)

1. **P4 EX133 deferral** — `esp32p4/src/bus.rs`: `defer_mmio`/`mmio_deferred`;
   `defer_access` defers any non-plain access (peripheral window, holes;
   `plain_memory` mirrors `resolve` ranges incl. the uncached alias) and any
   access while a progress device is in flight (`progress_active` mirrors
   the `devices()` gates: SPI exec, UART busy, RMT done, ADC-DMA, SPI2-DMA,
   AES-DMA, EMAC, I2S, USB, SD-timed, ETM, LP core awake) so a multi-quantum
   run cannot span a DMA-like completion unseen. `esp32p4/src/soc.rs`:
   `can_defer/set_defer/take_deferred`. `cli/src/lib.rs` `setup_p4`: VQ/BB
   floors 1024/128 (env still wins), mirroring `setup_s31`. Hermetic test
   `bus::tests::defer_access_armed_periph_and_progress_device`.
2. **`defer_stop` op coverage** — `riscv-rv32/src/exec.rs` on top of landed
   `ec46d43c`: `Flw`/`Fsw`, Zcmp `CmPush`/`CmPop*` (sp-relative), PIE memory
   ops (base = `cpu.get(rs1)`, matching `pie.rs`) now defer; the landed hook
   covered scalar integer + atomics only.
3. **JIT defer gate** — `riscv-rv32/src/block.rs`: compiled regions are not
   entered while deferral is armed (their load/store helpers cannot defer);
   required for correctness on non-privileged P4 regions (AArch64), no-op on
   x86_64/S31-privileged.

## Identity (insn counts + stdout SHA-256, base↔post)

- P4 hello30: [10800000000, 0] / `3d24ec4a…` identical in every ABBA pair and
  at `--speed 2`.
- P4 scintilla7: [2520000000, 2501153280] (total = golden pin 5,021,153,280),
  stdout `4b621929…` identical base↔post; WAV/PNG = golden pins (functional
  runs with `--wav`/`--tft-png`, md and post byte-identical).
- S31 hello30: [9600000000, 9594213952] / `e84178d1…` identical (ABBA pairs).
- S31 mosaico10: [3200000000, 3185595456] / `70ef8bce…` identical;
  interrupt total 41623–41625 vs md 41628 — the documented presentation
  shift (mosaico receipt; EX133 backstop zero firings there).

## Overlap map for main-lane harvest

| File/hunk | This lane | Other lane | Note |
|---|---|---|---|
| `esp32p4/src/bus.rs` deferral state/predicates/test | **net-new** | p4speed tick-return (landed `644e3c2d`) | disjoint regions; rebased clean |
| `esp32p4/src/soc.rs` can_defer trio | **net-new** | chunk 512 landed `0760fb2c` | disjoint lines |
| `cli/src/lib.rs` setup_p4 floors | **net-new** | mosaico setup_s31 floors (landed), speed2x `--speed` (landed) | different functions |
| `riscv-rv32/src/exec.rs` defer_stop coverage | **delta on landed hook** | mosaico Phase 2 edits same file in its wt | small hunk at `defer_stop` match arms; take both (theirs may add more classes) |
| `riscv-rv32/src/block.rs` JIT defer gate | **net-new 1 line** | mosaico Phase 2 same file | conflict risk ≈0 (one condition clause) |
| `esp32s31/**`, `esp-periph/src/clic.rs` | untouched (landed equivalents verified byte-identical) | mosaico/p4speed (landed) | nothing to harvest |

## Tests

- Targeted suites (`--include-ignored --skip external_`): riscv-rv32, esp32p4
  (incl. new deferral test), esp32s31, emu-core, esp32s3 — all pass.
- esp-periph `timer_rtc_regressions`: **2 failures pre-existing on clean md
  `af0c6f4f`** (`rtc_watchdog_interrupt_stage_sets_the_documented_raw_bit`,
  `rtc_watchdog_layouts_protect_feed_and_reset_at_their_own_offsets`) —
  reproduced with this lane's changes stashed; not this diff.
- Clippy `-D warnings`: esp32p4 + riscv-rv32 `--all-targets` clean. esp32sim
  lib has 10 pre-existing unreachable-pattern errors at `cli/src/lib.rs:490`
  (chip dispatch, documented on base by the mosaico lane) — untouched here.
- Full workspace suite (CI form `--include-ignored --skip external_`):
  cannot complete on md tip `af0c6f4f` — `esp32sim` lib-test does not compile
  (`rtc_epoch` field / `load_action_script`, reproduced with this lane's
  changes stashed; known since the mosaico lane's base). Targeted suites
  above are the verdict for this diff.
- Goldens (`-p esp32sim --test goldens`, scintilla/mosaico/hello/wifi filter):
  6 passed, 4 failed — **byte-identical result with this lane's changes
  stashed** (pre-existing on clean md: rev3/smp hello pins and the scintilla
  fixture, whose bins are not fetched into this worktree; run via the main
  tree's bins above, insns/WAV/PNG equal the pins). `mosaico_demo_s31`,
  `mosaico_board_s31`, `wifi_station_s31_mosaico`, `hello_world_p4` pass.

Salvage note: the first workspace run on the pre-rebase tree was terminated
by this lane during the md rebase (exit 143, zero test-result lines — no
verdict either way); superseded by the run recorded above.

## Remaining headroom (for Phase 2 / main lane)

- x86_64 JIT backend (above) — the mosaico ≥1x lever; shared-code, P4-ready.
- Block-table associativity + `decode_block` `code_page` dedup (721k builds).
- Successor-`Entry` chaining in the interpreter loop (QEMU `goto_tb` analogue).
- P4 `progress_active` is all-or-nothing: while any progress device flies,
  every access defers. If scintilla-class profiling shows VQ stopping early,
  refine per-device buffer ranges (needs the deadline audit first).
- C3/C6/C5 buses still lack `can_defer` (hook exists, defaults off).

## Proposed `docs/experiments.md` row (main lane files it)

New EX (materially differs from EX265/EX269/EX270 by chip-mechanism pairing):
"P4 EX133 deferral (`defer_access` = non-plain ∨ progress-active) + VQ/BB
defaults, `defer_stop` extended to FP/Zcmp/PIE, JIT gated off while armed;
scintilla insns/WAV/PNG = golden pins; ABBA hello 1.33→26.6x, scintilla
0.71→2.18x, mosaico (stack) 0.33→0.79x — x86_64 JIT backend remains the
mosaico lever. Receipt: evidence/perf-rtspeed-2026-12-16."
