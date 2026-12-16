# S31 inline plain-memory loads/stores in compiled regions (2026-12-16)

Lane `agent/s31-inline-mem` on `md` @ `81ff3ff3` (worktree `wt-esp32-s31inline`;
the x86_64 JIT of `4987d1e4` is in this tree's content via squash `78bf4343` —
`git merge-base --is-ancestor 4987d1e4 md` is false, the code is present).
Mission: close the S31 Mosaico speed gap (~0.75–0.79× uncapped on the 30 s heavy
basis) via the documented Phase-2 remainder — inline plain-memory
loads/stores in compiled regions (bus fast-path beyond Xtensa-shaped
`fast_mem`) + region-exit reduction — and produce the complete native P4/S31
speed matrix on current `md`. Host: Linux x86_64, 16 logical CPUs, shared
with sibling lanes (gates per batch recorded in `results.json`;
`/usr/bin/time -v` per run, insns from the `[emu] stop:` line, stdout
SHA-256 of raw bytes). No push, no FEATURES edits (row drafts below).

**Verdict in one line:** the inline path is correct and taken (79% of loads,
67% of stores in compiled regions on Mosaico), but net ≈ neutral — Mosaico
uncapped +3.4% median over 6 ABBA pairs, S31 hello neutral, S31 wifi −3.5%,
P4 scintilla −5% with a P4 publisher (reverted in-tree). The remaining cost
is region entries (60.7M per 10 s, ~105 insns/entry), not helper calls.
Committed because it is correct, non-negative on the target workload, and
the documented next lever's infrastructure (same precedent as the
net-neutral x86_64 JIT backend); the harmful P4 part is reverted.

## Design (bus fast-path trait)

`emu-core::bus` gains, beside the Xtensa-shaped `FastMem` (TLB table):

- `InlineMem { ranges: [InlineRange; 4], loads_ok, stores_ok }`;
  `InlineRange { lo, span_r, span_w, ver_per_page, base, ver }` — guest
  `[lo, lo+span)` is host-contiguous at `base`; `ver` is where a store moves
  code versions (per-256-byte-page array, or the single word when
  `ver_per_page == 0`, or null to skip); span 0 in a direction disables it.
- `Bus::inline_mem()` (default empty), `Bus::inline_access_ok(addr, write)`
  (default false), `const Bus::HAS_INLINE_MEM` (default false; codegen for
  buses without it emits no inline checks at all).

Snapshot discipline (the correctness core):

- Taken once per dispatch in `Ctx::new` (`inline_mem()` + gate byte:
  bit0 loads, bit1 stores, seeded from `loads_ok`/`stores_ok`), held in
  `Ctx` for the region call. Backing vectors are never resized/moved during
  a dispatch (host setup resizes happen between dispatches, which re-take
  the snapshot — same contract as the existing `Ctx::pv`).
- The x86_64 backend emits, per load/store, before the existing helper
  call: gate-bit test → natural-alignment test → per-range
  `offset = addr − lo; span ≥ size && offset ≤ span − size` unsigned checks
  → host load/store via `[base+index]` encodings → direct
  `retired_count += 1` (pending counts stay exactly as the slow path leaves
  them, so both paths merge). Stores then bump code versions exactly as
  the bus does: the written 256-byte page, plus the previous page when the
  write reaches into its first three bytes — then fall into the same
  stale-code check the slow path falls through. Any miss (gate off,
  misaligned, out of every range, faulting) falls through to the unchanged
  `h_load`/`h_store` helper, traps and DEFER included.
- Helpers clear the gate for the rest of the dispatch on any access the
  bus rejects in `inline_access_ok`, and `h_exec` always clears it. So a
  snapshot is only used while nothing has changed its premises: device
  gates, MMU mappings and reservations change only through helper/Exec
  accesses (which clear it) or between dispatches (which re-snapshot).
  Tick/device progress cannot move mid-region (cooperative machine).
- DEFER semantics: plain ranges never defer *by publisher contract*. S31
  plain memory never defers; the Exec-kind helpers keep their `h_defer`
  pre-check. P4 plain accesses defer while a progress device flies — its
  (reverted) publisher therefore only published while none did. `note_pc`
  is skipped for inline accesses: on S31/P4 it only sets diagnostic
  `cur_pc` (fault records, EX133 backstop print), which every following
  helper/Exec access re-notes, and dispatch notes `last_pc` at exit.

Publishers:

- **S31** (`esp32s31/src/soc.rs` SocBus + `bus.rs` snapshot): SRAM
  (rw, versions at `code_ver[0]`), LP RAM (rw, versions at
  `code_ver[SRAM_PAGES]`), mask ROM (read-only), and the longest
  contiguous PSRAM MMU run (rw when read/write-ready now and the cache
  data path is open; versions at the physical pages). All only while the
  APM routes nothing (the `memory()` fast path in `S31Bus::read/write`
  taken exactly then). Stores additionally only with no live LR
  reservation (an inline store cannot break both harts') and — wrapper
  condition — no pending `dev_dirty` refresh (a plain store must run
  `memory_written()` exactly then). `inline_access_ok` = `plain_memory`.
- **P4** (`esp32p4/src/bus.rs`): L2MEM cached/uncached, TCM, longest
  contiguous PSRAM run; loads only while no progress device flies under
  armed deferral; stores only with no reservation. **Measured harmful
  (−5% scintilla, below) and reverted in-tree** — P4 keeps the default
  empty snapshot; the trait/codegen remain for a future publisher.
- **FlatRam** (`emu-core`): whole RAM, single-word version bump. TestBus
  in `blocks_differential`: its RAM, per-page versions.

First-fixed-build bug found by ABBA (not shipped): the PSRAM inline run
rescanned up to 1024 MMU entries on *every* dispatch snapshot (60M
entries → 5× slowdown, insns identical). Fixed by caching the run
(`Cache::psram_run` dirtied by MMU/LP-control writes and PSRAM resize)
and short-circuiting the readiness gates when no run exists. The P4
publisher had the same scan; removing the publisher removed that too.

Region-exit census (scratch counters, reverted before commit; Mosaico
10 s, census binary): region entries **60,668,297** (~105 insns/entry),
exits END 58,207,577 / STOP 1,066,800 / DEFER 1,393,920 / TRAP 0 / LEAVE 0;
inline load hits 89,675,038 vs slow loads 24,104,874 (79% hit);
inline store hits 60,011,885 vs slow stores 29,692,338 (67% hit);
`jit: 19221 compiled, 55861 KB code` (census binary) vs baseline
`15007 compiled, 42424 KB`. Region exits are dominated by END transitions
(target outside the 24-block/4 KiB-page region, budget, or Gone CSR
blocks), i.e. entry overhead — pushes, dispatch lookup, snapshot, call —
not by loads. That is the remaining lever (see headroom).

## Per-file verdicts

| File | Verdict |
|---|---|
| `emu-core/src/bus.rs` | Trait extension (`InlineMem`/`InlineRange`, `inline_mem`, `inline_access_ok`, `HAS_INLINE_MEM`) + FlatRam publisher. Keep. |
| `riscv-rv32/src/jit.rs` | Ctx snapshot+gate, helper gate clearing, x86_64 inline emission (gate/alignment/range checks, host mem ops, version bumps, direct retire), `#[allow(too_many_arguments)]` on x86 `block()`. Keep. a64/wasm emit unchanged (gate ignored there; their regions stay gated off while deferral armed). |
| `riscv-rv32/src/block.rs` | Unchanged in final tree (scratch census reverted bit-exact; census binary sha differed, clean rebuild sha `d6ee319d…` reproduced the pre-census fixed binary). |
| `esp32s31/src/bus.rs` | `S31Bus::inline_snapshot` (SRAM/LP/ROM/PSRAM-run). Keep. |
| `esp32s31/src/soc.rs` | SocBus `inline_mem` (`dev_dirty` store condition) + `inline_access_ok`. Keep. |
| `esp32s31/src/cache.rs` | `data_path_open`, `psram_inline_run` + run cache/invalidation, `psram_ptr`. Keep. |
| `esp32p4/src/bus.rs` | Publisher **reverted in-tree**: scintilla ABBA with publisher 8.00/8.11 s user vs baseline 7.69/7.64 s (−5%, both pairs); without it pairs are mixed (≈baseline). Justification for having tried it: P4 is the shared backend's second consumer and the brief's transfer check; the numbers say no. |
| `riscv-rv32/tests/blocks_differential.rs` | TestBus publisher + RAM accesses exempted from the access-hash (plain RAM is side-effect-free memory+versions, both replicated inline; MMIO accesses still hashed with noted pc) + new `inline_plain_memory_edges_match_the_interpreter` (range/page/start/end boundaries, page-end halfword, unaligned helper path, fault just past RAM end; registers/RAM/versions/trap compared vs interpreter). Keep. |

## Baseline matrix on `md` @ `81ff3ff3` (before inline; binaries
`esp32sim-{p4,s31}` sha256 `c3728e88…`/`cc325f07…`)

Complete native set: uncapped ×3, `--realtime` ×2, `--speed 2` ×2 per
workload (Mosaico/hello/wifi/P4-hello at 10 emu-s, scintilla at 30 emu-s).
This batch ran at MemAvailable ≈3.3–3.6 GiB (**noisy gate**, load1 ≈4.5,
PSI full avg10 0.0; ranges are tight — label: noisy batch per brief).
ABBA batches after it ran gate-clean (MemAvail ≥4.1 GiB ×2, load1 ≤12,
PSI ≤2, per-run samples in `results.json`).

| Workload | Uncapped median (range) | Realtime achieved | Achieved @ `--speed 2` | Insns | Stdout sha |
|---|---|---|---|---|---|
| S31 mosaico 10 s | **1.083×** (1.075–1.088) | 0.786× | 0.867× | 6,385,595,456 | `1af7151e…` |
| S31 hello 10 s | **16.39×** (16.13–16.39) | 0.997× | 1.988× | 6,398,072,256 | `dd20f888…` |
| S31 wifi 10 s | **6.58×** (6.58–6.62) | 0.971× | 1.980× | 6,394,028,608 | `7022bc0c…` |
| P4 hello 10 s | **28.57×** (27.78–28.57) | 1.000× | 2.000× | 3,600,000,000 | `db6c8bcf…` |
| P4 scintilla 30 s | **3.736×** (3.713–3.871) | 0.999× | 1.933× | 21,581,153,280 | `1f817a6f…` |

10 s vs 30 s basis note: on the 30 s heavy basis of
`perf-p4s31-heavy-2026-12-16` (md `51b3fec4`), S31 mosaico uncapped was
0.75× and wifi 9.4×; the 10 s window includes proportionally more boot.
Both bases are honest; row drafts below give both.

## ABBA vs baseline (fixed tree; insns + stdout identical everywhere)

Mosaico uncapped, 6 interleaved pairs (ABBA2 under load ~5 + ABBA3 quiet):
user B `[9.26, 9.15, 9.53, 9.35, 9.18, 9.48]`, F `[9.02, 9.82, 8.87, 8.95,
9.34, 9.06]` → pair ratios F/B `[0.974, 1.073, 0.931, 0.957, 1.017, 0.956]`,
**median ratio 0.966 (+3.4%)**, medians B 9.31 s / F 9.04 s user.
Fixed-binary spot rates after final rebuild: mosaico uncapped **1.110×**
(10 s). Fixed mosaico realtime ×2: 0.714/0.753× achieved, `--speed 2` ×2:
0.792/0.794× (pacing saturates below uncapped ~1.09× as on baseline —
realtime-mode user rises on *both* trees from extra block builds under
pacing; the inline gain does not show in realtime mode).

| Workload | B user (s) | F user (s) | Verdict |
|---|---|---|---|
| s31-mosaico 10 s uncapped | median 9.31 (6 pairs) | median 9.04 | **+3.4%** median pair ratio |
| s31-hello 10 s uncapped | 0.61 / 0.60 | 0.59 / 0.61 | neutral (idle-dominated) |
| s31-wifi 10 s uncapped | 1.52/1.49/1.50/1.52 | 1.55/1.56/1.58/1.56 | **−3.5%** consistent (4/4 pairs) |
| p4-hello 10 s uncapped | 0.36 / 0.35 | 0.36 / 0.36 | neutral |
| p4-scintilla 30 s, **with P4 publisher** | 7.69 / 7.64 | 8.00 / 8.11 | **−5% both pairs → publisher reverted** |
| p4-scintilla 30 s, publisher reverted | 7.40 / 7.81 | 7.73 / 7.63 | mixed ≈ baseline (within noise) |

Identity (mandatory gate, passed everywhere): per-workload insns and
stdout SHA-256 identical baseline↔fixed in every ABBA pair and mode
(mosaico 6,385,595,456 / `1af7151e…`; s31-hello 6,398,072,256 /
`dd20f888…`; s31-wifi 6,394,028,608 / `7022bc0c…`; p4-hello 3,600,000,000 /
`db6c8bcf…`; scintilla 21,581,153,280 / `1f817a6f…`).

Loaded supplement (fixed, after ABBA): `taskset -c 0,1` + 12 own
`nice -n 10` hashlib workers on cores 2–13, pre-run MemAvail 7301 MiB /
load1 4.97, mid-run load1 5.62; mosaico 10 s in **10.34 s wall = 0.97×
uncapped loaded** (user 10.22 s, RSS ~137 MiB class, insns/sha identical);
workers killed and verified gone (the one `pgrep` hit was this lane's own
command line). The emulator at normal priority on free cores 0–1 is barely
contended by nice'd workers — read as "loaded proxy does not collapse it",
not as a low-end-core measurement.

## Tests, goldens, gates

- `cargo test --release -p riscv-rv32 -p emu-core -p esp32s31 -p esp32p4`:
  all pass, incl. `blocks_differential` 11/11 (400 seeds × kinds × 2
  shapes, `hot=1` every block compiled, new inline-edge test) and both
  jit on/off oracle comparisons. esp32s31 lib 344 passed, esp32p4 lib 99.
- Goldens (exact, `--include-ignored`): `mosaico_demo_s31` (insns + PNG),
  `hello_s31_flash_16mb`, `wifi_station_s31_mosaico`, `hello_world_p4`,
  `scintilla_p4_lcd35` (insns/WAV/PNG pins) — **5/5 pass**. (Substring
  filter also matched `hello_world_p4_rev3{,_smp}`/`hello_world_p4_smp`,
  which fail in this worktree because their fetched firmware bins are
  absent here — pre-existing environment gap, untouched by this diff.)
- Clippy `-D warnings --all-targets`: `emu-core`, `riscv-rv32`,
  `esp32s31`, `esp32p4` clean (one `too_many_arguments` allow added on the
  x86 `block()` emitter, which gained the `has_inline` parameter).
- Builds: isolated `CARGO_TARGET_DIR=<wt>/.tmp-vitest/target`,
  `CARGO_BUILD_JOBS=2`; Compiling paths verified in-tree
  (`/home/danish1075/Documents/simulator/wt-esp32-s31inline/…`).
  Baseline binaries were built from the same `md` tip before edits;
  fixed binaries rebuilt after final tree (S31 sha `1d89e02f…` — differs
  from the ABBA2 build only via the shared CLI lib after the P4 revert;
  spot-checked 1.110× post-rebuild).
- Timing gates: baseline matrix batch labelled noisy (MemAvail <4096 MiB,
  load/PSI fine, tight ranges); all ABBA3/ABBA4 batches gate-clean
  (MemAvail ≥4096 MiB ×2 sampled per run in `results.json`, load1 ≤12,
  PSI full avg10 ≤2). Disk guard: ≥4.7 GiB free throughout (abort <3 GiB
  never approached); targets deleted at lane end.

## Remaining headroom to 2× (mosaico)

Uncapped 10 s is ~1.09× fixed; 2× would need wall ≈5.0 s (−44%). Census
says loads/stores through compiled regions are 203M of 6.39B guest insns
and the inline checks cost ≈ what helper calls cost at these widths — no
further load/store lever reaches 44%. The costs that remain, census-first:

1. **Region entries: 60.7M per 10 s (~105 insns each).** Entry =
   dispatch lookup + `jit_code` slot + snapshot + SysV call prologue/
   epilogue. Levers: longer regions (MAX_BLOCKS 24 → more, cross-page
   targets), chaining END transitions back into regions without leaving
   (budget/version re-checks already emitted inline), cheaper entry
   (cache the snapshot per bus with generation invalidation instead of
   rebuilding per dispatch; skip `Ctx` copy when gate is 0).
2. **Gone exits at CSR/Exec blocks** (58.2M END exits are mostly
   transitions/Gone). A region that re-tests the interrupt predicate
   after an Exec helper (its inputs change only there) could continue;
   needs a per-CSR-class proof, not done here.
3. **Cheaper inline checks**: SRAM is pow2-aligned — a mask-compare fast
   path for range 0 (2 instructions vs ~10), and pending-count retire
   instead of the direct `retired_count` RMW on every inline access.
4. **Flash-window data reads** (S31 rodata): not published (no snapshot
   slot left; ROM range could trade places). PSRAM snapshot exists but
   the demo argv runs no PSRAM, so it is unexercised by mosaico.

## Row-ready cell drafts (for main lane; no FEATURES edit here)

Speed rows (achieved rates; 10 s basis this lane, 30 s heavy basis from
`perf-p4s31-heavy-2026-12-16` where noted):

- **ESP32-S31 @1x:** `0.79×` achieved realtime on mosaico demo @10 s
  (baseline matrix; fixed batch 0.73× — pacing path unchanged). 30 s
  heavy basis: `0.56×`. Wi-Fi fixture same build: `0.97–1.00×`.
  Draft cell: `0.79×@1x (mosaico 10s; 0.56× on 30s heavy basis; wifi fixture 1.00×)`.
- **ESP32-S31 @2x:** uncapped `1.08–1.11×` on mosaico @10 s (inline
  +3.4% ABBA median); 30 s heavy basis `0.75×` pre-inline (inline does
  not change the basis materially). Draft cell:
  `1.09×@2x (mosaico 10s uncapped; 0.75× 30s heavy; hello 16.4×, wifi 6.6× @10s)`.
- **ESP32-P4 @1x:** scintilla `1.00×` realtime @30 s (0.999× median);
  hello `1.00×`. Draft cell: `1.00×@1x (scintilla heavy)`.
- **ESP32-P4 @2x:** scintilla uncapped `3.74×` @30 s on this host
  (prior md-tip singles 2.85× under sibling load — host variance);
  achieved @ `--speed 2` `1.93×`. Draft cell:
  `3.7×@2x-request uncapped / 1.93× achieved (scintilla heavy; hello 28.6× @10s)`.

Busy-row note: busy-MIPS rows (`perf-busy-mips`, boot+run basis) are
unaffected at the precision of those rows — hello uncapped rates here
(S31 16.4×, P4 28.6× @10 s) bracket the busy-basis numbers; inline is
neutral on hello (idle-dominated) and +3% on active code, so no busy cell
changes are proposed from this lane. If main lane re-bases busy rows on
active workloads, S31 active (mosaico) is ≈695 Minsn/s aggregate
(6.39B insns / 9.2 s wall, census run) — quote with the basis.

## Repro

```sh
# worktree root; bins built per-tree into isolated targets (see results.json)
python3 docs/evidence/perf-s31-inline-2026-12-16/perf-matrix.py \
  --bins <binsdir> --out <out.json> --workloads s31-mosaico \
  --label <label>   # uncapped x3 + realtime x2 + --speed 2 x2 per workload
CARGO_TARGET_DIR=<wt>/.tmp-vitest/target cargo test --release \
  -p riscv-rv32 --test blocks_differential
```

Machine during measurements: 16-core x86_64 host shared with sibling
lanes; per-run gate samples (MemAvailable/PSI/load1) are in
`results.json`. Lane was interrupted twice by harness restarts; all
scratch JSONs/bins survived on disk and binaries were sha256-verified
before reuse. Salvaged vs redone: baseline matrix completed pre-restart;
ABBA mosaico redone whole post-cache-fix (pre-fix `abba-mosaico-f*` JSONs
in scratch are labelled STALE in `results.json` and excluded).
