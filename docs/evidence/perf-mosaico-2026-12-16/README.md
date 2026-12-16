# ESP32-S31 Mosaico speedfix: 0.38x-class active workload, root causes (2026-12-16)

Branch `agent/s31-mosaico-speed` on `md` @ `f4c7f3d1` (descendant of `f5c6dbe6`). Private
factory dump unavailable (below); the measured workload is the public Mosaico demo the
profiling smoke used, plus S31 hello and the S31 Wi-Fi station fixture — the S31 speed matrix.

## Workloads and repro

The `s31-mosaico` entry of `docs/evidence/rv32-blocks/cpu_pairs.py` needs `$S31_FLASH_IMAGE`
(a private factory flash dump) and `$S31_USB_HOST`. Search of `~/Documents` (all `*mosaico*`
files, flash images >8 MiB, env references in-tree): the dump is **genuinely unavailable in
this environment** — only the public `s31-mosaico-demo` firmware and `s31-mosaico-board`
fixture exist, there is no S31 Linux image in tree, and `S31_FLASH_IMAGE`/`S31_USB_HOST` are
unset. The 0.38x smoke number (6 emulated s in 15.7 s wall, core0 1920000000 + core1
1905595456 insns) reproduces exactly on the public demo (same stop line at `--max-seconds 6`),
so it is the primary workload:

```
esp32sim-s31 --rom $ROMDIR/esp32s31_rev0_rom.elf --boot rom --board mosaico --flash-mb 16 \
  --imu-motion 1 --no-dump --console usb \
  --bootloader web/wasm/fw/public/s31-mosaico-demo-bootloader.bin \
  --ptable web/wasm/fw/public/s31-mosaico-demo-ptable.bin \
  --app web/wasm/fw/public/s31-mosaico-demo.bin --max-seconds 10
```

Hello (30 s): sibling-profiling argv with `esp32s31/firmware/s31-hello-{bootloader,ptable}.bin`
+ `s31-hello_world.bin`, `--flash-mb 16 --console uart0`. Wi-Fi: `s31-wifi-{bootloader,ptable}.bin`
+ `s31-wifi_station.bin` at `0x10000`, `--board mosaico --wifi ssid=esp32sim,psk=esp32sim-pass
--console usb --max-seconds 10` (the `esp32s31/tests/hello_golden.rs` fixture's CLI form).
Baseline binary: clean build of `f4c7f3d1` in a scratch worktree (the sibling lane's binary
was cleaned mid-lane; rebuilt byte-size identical). Fixed binary: this branch. All runs
`/usr/bin/time -v`; insns from the `[emu] stop` line; stdout SHA-256 of raw bytes.

Baseline reproduction (10 emu-s, loads 8.6–11.7 during): insns core0 3200000000 + core1
3185595456 every run, stdout identical, user 37.6–42.8 s (median ≈41 s at those loads),
rate 0.23–0.26x under load; quieter ABBA pairs below put uncontended user at ≈32–35 s
(≈0.29x). The smoke's 0.38x was a quieter-machine 6 s run.

## Decomposition (pre-fix binary, 10 emu-s each, loads recorded)

| Variant | User s | vs base | Note |
| --- | --- | --- | --- |
| base | 37.6 / 42.8 / 38.1 / 41.9 | — | median ≈41 (loads 8.6–11.7, noisy) |
| `--no-jit` | 65.5 | +60% | decoded-block interpreter is worth ~37% of base; native JIT compiles **0** blocks on x86_64 (`jit: 0 compiled` — backend is aarch64/wasm only, `riscv-rv32/src/jit.rs:215-238`) |
| `--console none` | 45.3 | ≈base | console volume is not a hotspot |
| `--imu-motion 0` | 28.4 | −30% | guest-path effect, not model cost: motion drives 69 vs 10 CO5300 RAMWR frames and 41628 vs 24906 interrupts; same insns. The motion latch itself is ~10 flops |
| `--psram-mb 0`, `--board none` | — | rc=2 | flags rejected on S31 / `--imu-motion` refused; no data |

gdb stack sampling (18 samples, pre-fix): exec 28%, tick 17%, idle/deadline machinery 28%,
pad sampling 11%, IRQ refresh 11% — no single hotspot; the machine loop runs 64-cycle
quanta (`QUANTUM` native 64, `esp-soc/src/machine.rs:202`) with a full device tick and IRQ
refresh per round, and idle rounds advance at most `IDLE_CHUNK = 64` cycles
(`esp32s31/src/soc.rs`, S31 trait) per tick. VQ (EX133) and round batching (EX177) exist but
default off natively (`vq_max`/`bb_max` = 1) and the RISC-V executor never consulted the
`Bus::defer_access` hooks (only Xtensa did), so they could not engage for S31 at all.

## Fixes (this branch)

1. **RISC-V deferral (shared-win candidate for the P4/C3/C6 lanes).** `emu-core` gains
   `StepKind::Deferred` (`emu-core/src/core.rs:62`); `riscv-rv32/src/exec.rs:114`
   `defer_stop` stops a load/store in front of a device access while the machine arms
   deferral (translated address for privileged cores, faulting translation proceeds);
   the block loop (`riscv-rv32/src/block.rs`, before `exec_insn_inline`) and the step
   fallback + `--no-jit` loop (`riscv-rv32/src/core.rs:49`) honor it uncounted. This makes
   EX133 virtual quanta and EX177 round batching engage on RISC-V exactly as on Xtensa.
   Hermetic test: `riscv-rv32/tests/blocks_differential.rs:418`.
2. **S31 bus deferral + default enable.** `defer_armed/defer_access/deferred`
   (`esp32s31/src/soc.rs:1837`), `can_defer/set_defer/take_deferred` (soc.rs:1091), an
   EX133 backstop counting any modelled access that executes while armed
   (`vq_backstop`, soc.rs:999; zero firings in all verification runs), and CLI defaults
   `vq_max=1024`/`bb_max=128` for S31 when the env vars are absent (`cli/src/lib.rs:1117`).
   Measured on the demo: 198853 VQ runs folding 9852012 quanta (~50/run), 95.8% stopping at
   a device register — the per-64-cycle round overhead was the [mosaico] cost.
3. **Masked pad sampling.** The per-tick matrix sampler resolved all 62 pins
   (`Pads::input_word`) on every tick (~10M ticks). It now samples only GPIO-matrix-routed
   pins (`in_mask`, rebuilt on FUNC_IN_SEL_CFG writes, newly routed pins rebaselined so no
   edge replays; `esp32s31/src/soc.rs:817,845`, `esp32s31/src/pads.rs:169` visibility).
   Post-VQ sampling showed pads at 40% of samples before this fix. Unit test:
   `matrix_sampling_covers_only_routed_pins_and_rebaselines_new_routes` (soc.rs tests).
4. **`IDLE_CHUNK` 64 → 512** (`esp32s31/src/soc.rs:62`). Idle rounds are already bounded by
   `next_deadline`/wake timers; the cap only throttled the skip (hello steady state was
   idle-round-bound, decaying 2.39x@10s → ~2.0x marginal as peripherals armed). 512 is the
   largest cap measured bit-identical on the demo: at 4096 and 1<<20 the demo's esp_timer
   ms stamps drift (+10 ms steps, sha `ddebed0c…`/`46808e8f…`) because progress-based
   wakeups (GDMA/I2C completion) have no deadline entry and present up to a chunk late.
   512 also matches the S3 bound.
5. **`next_deadline` always includes TIMG/LEDC alarms** (`self.timed_deadline()`
   ungated, soc.rs:1066): the timed bits follow stores, but a counting timer's alarm must
   bound an idle skip exactly or guest timers read late by up to a chunk.
6. `esp32s3/src/timing.rs:142` one-line match arm (`Deferred` ≡ `Idle`): compile-required
   by (1); the S3 cost-model path never arms deferral. Scope: unavoidable consequence of
   the shared enum, no S3 behavior change (wasm/native clippy -D clean).

Rejected after measurement: **S31 tick deferral** (S3-style pending/budget, implemented
then reverted): per-flush budget recomputation cost more than the saved ticks
(hello 19.9x → 4.5x), and cap 4096 broke demo stdout identity. Sibling-lane overlap in
`esp32s31/src/soc.rs`: the P4-speed lane's two micro-opts sit inside functions touched
here — systimer u128→u64 fast path (their `@@ -987`; in this branch the same code lives in
`next_deadline` soc.rs:1054) and tick board-ns u128→u64 (their `@@ -1636`, in `tick`) —
disjoint lines, trivial merge both ways.

## Results (ABBA, paired medians; loads in the receipt data)

| Workload | Base user s (rate) | Fixed user s (rate) | Speedup |
| --- | --- | --- | --- |
| mosaico demo 10 s | 39.5 (0.16–0.31x) | 20.9 median, 2.2x paired ratio (*) | **2.2x** |
| s31 hello 30 s | 17.50 (1.71x) | 3.07 (9.4–9.9x) | **5.7x** |
| s31 wifi station 10 s | 20.15 (0.46–0.54x) | 2.10 (4.4–4.9x) | **9.6x** |

(*) Mosaico ABBA ran at load1 11.8–19.9 (sibling lanes saturating; the ≤12 gate was met
only for the last pair) — absolute rates are depressed, the paired ratio (guest pairs
0.43/0.65/0.38/0.47, median 0.45) is the robust figure. Quietest fixed runs: 13.4 user-s
(load ~8, rate 0.74x) vs quietest baseline pairs ≈32–35 user-s. Hello/wifi pairs ran at
load 8.2–9.4. RSS unchanged (~75 MiB mosaico, ~58 MiB hello). Targets: hello ≥3x@30s **met**
(9.4x); mosaico ≥1x **not met** on this contended host (quiet-machine CPU rate ≈0.74x);
the remaining cost is interpreted-block execution (50% of post-fix samples) — there is no
x86_64 JIT backend (`jit: 0 compiled` before and after; aarch64-only, EX265's 2.96x was
measured on Apple silicon). That backend is the remaining lever for ≥1x/2x.

Identity (all ABBA runs): instruction counts identical per workload
(mosaico [3200000000, 3185595456], hello [9600000000, 9594213952] @30s, wifi
[3200000000, 3194028608]); stdout SHA-256 identical per workload; goldens unchanged and
passing (`mosaico_demo_s31`, `mosaico_board_s31`, `wifi_station_s31_mosaico` in
`cli/tests/goldens.rs`, incl. demo insns u64 + PNG sha). One disclosed delta: the demo
interrupt histogram shifts (total 41628 → 41625; core0 int4/src65 +119, core1 int0/src66
−122; wifi +1) — tick presentation moves by ≤512 cycles at quantum granularity under
VQ/batch/idle-bulk closes, so per-core tick counts shift while totals, insns and console
are unchanged. The EX133 backstop fired zero times (no device access executed at stale
device time).

## Low-end loaded supplement (post-fix only)

Fixed binary, `taskset -c 0,1`, 6 own `nice -n 10` hashlib workers pinned to cores 2–7 on a
host already at load1 ≈21 from sibling lanes (total load1 22–27 during; workers killed and
verified gone after; MemAvailable 5.2–6.1 GiB throughout, never near the 3072 MiB abort):
mosaico 10 s wall 37.45/34.46 s → **0.27–0.29x uncapped loaded** (user 33.8/33.4 s incl.
SMT/core sharing with unpinned sibling work, RSS ~76 MiB, insns/histogram as quiet fixed).
Answer: **no** — under this contention the fixed build does not sustain ≥1x realtime, and
uncapped-loaded 2.0x (a 2x throttle assumption) is not feasible here; the dominant term is
host contention from parallel lanes, not the emulator's own workers.

## Tests

`cargo test --release`: riscv-rv32 all pass (incl. new defer test, both jit on/off);
esp32s31 368 pass (incl. new mask test); emu-core/esp-soc pass; CLI goldens
`mosaico_demo_s31`/`mosaico_board_s31`/`wifi_station_s31_mosaico` pass with goldens
unchanged. Clippy `-D warnings`: esp32s31/riscv-rv32/emu-core/esp32s3 --all-targets pass;
wasm step (`esp32sim-wasm --features jit-tests`) passes. Pre-existing on base `f4c7f3d1`
(not this diff): `cli` lib-test does not compile (`rtc_epoch` referenced in tests, no such
field) and `esp32sim` lib carries 10 unreachable-pattern warnings in the chip dispatch.

## Limitations

Private factory dump unreachable (above), so the EX265 private-workload numbers (incl.
its histogram-identical claim) are not re-measured; the public demo is the stand-in the
smoke itself used. Mosaico ABBA early pairs ran above the load1 ≤12 timing gate (recorded
per run; paired ratios used). Host is x86_64: no native JIT backend exists for this host,
which caps mosaico at interpreted-block speed; hello/wifi targets are met regardless
because their cost was idle/tick machinery, now amortized.

## Phase 2 addendum: x86_64 JIT backend (correct, net-neutral on mosaico)

Re-profile of the Phase-1 build (42 gdb samples, mosaico active): exec 54.8% (block-loop
dispatch 23.8%, insn execution 16.7%, `defer_stop` checks 9.5%, lookup/build 4.8%),
memory bus+translate 14.2%, IRQ refresh 11.9%, tick ~7%, idle/deadline 2.4%. The exec
share is the ceiling Phase 1 left; x86_64 had no JIT backend at all (`jit: 0 compiled`).

Decision: port the aarch64 backend contract to x86_64 Linux (SysV): same shared
front-end (`kind()` classification, region building, `h_exec/h_load/h_store` helpers,
exit/status protocol), hand-emitted encodings, callee-saved register plan
(rbx=cpu, rbp=bus, r12=helpers, r13=ctx, r14=done, r15=code versions, REM on the stack).
Two protocol additions the a64 backend never needed (VQ was wasm-only until Phase 1):

- **Helper-side DEFER.** `h_load`/`h_store` answer a new `DEFER` status when the access
  is deferred (checked before `note_pc`, matching the interpreter); Exec-kind memory
  ops (AMO/LR/SC) get an `h_defer` pre-check in emitted code. The dispatch loop gates
  a64/wasm regions off while deferral is armed (they have no DEFER exit) — closing a
  latent hole Phase 1's `can_defer=true` would otherwise open for aarch64 S31.
- **Gate widened** from `!cpu.privileged` (profile-wide: S31/P4 never compiled anywhere)
  to `!cpu.translating(Load)`: M-mode code on privileged profiles compiles (helpers
  receive VA==PA only while untranslated; privilege changes mid-region exit via the
  block-ending Exec instructions that cause them).

Bugs the differential oracle caught and fixes applied: IMUL/CMOV operand-order encodings,
missing `cqo` before `idiv` (SIGFPE), REM slot clobbered by the Store kind stack argument
(region overran budget → hang — defer exits also returned END status instead of DEFER,
spinning the dispatch loop at zero progress; both fixed), RORI emitted with the ROL
digit. Coverage: `blocks_differential` 400 seeds × 4 kinds × 2 shapes with hot=1
(every block compiled, oracle-compared), a per-op edge-operand probe
(`x86_native_ops_match_the_interpreter_on_edge_operands`, asserts compilation actually
happened after a vacuous-probe false start on the privileged-profile core), and the
compiled deferral test now runs hot=1.

Measured (ABBA vs the Phase-1 binary, loads ~7): mosaico paired ratio ≈1.0x (user medians
12.7 → 12.9 s; 14864 regions compiled, 41 MiB JIT code; VQ runs fragment 199k → 1.45M
because regions exit at every CSR/Gone and STOP block, and that overhead plus per-access
helper calls on plain loads/stores eats the execution gain); hello 30 s unchanged
(≈2.5 user-s, ~12x class); wifi unchanged (≈2.0 user-s). RSS mosaico 76 → 124 MiB.
Instruction counts and stdout SHA-256 identical on all three (interrupts ±1–2 tick
presentation variance, as Phase 1). Loaded: 0.28–0.29x under load1 20–21 (6→12 own
workers + sibling load; killed and verified), same as Phase-1 loaded. Realtime-1x
spot-check saturates below 1x as expected while uncapped is <1.

Remaining headroom to 2x is not more codegen of ALU ops: compiled loads/stores still call
helpers per access (the a64 contract), and LVGL/copy loops are load/store-dense. The next
step is an inline plain-memory fast path in compiled code (needs a bus fast-path trait
beyond the current Xtensa-shaped `fast_mem`), plus fewer region exits. Until then the
backend is correct, differential-proven infrastructure at neutral speed on this host.

Phase-2 `esp32s31/src/soc.rs` hunk: `defer_access` fast path only (RAM/ROM range test
first) — disjoint from the p4speed lane's tick-arithmetic soc.rs work (landed as
89497cd0/785dd947 on their branch + uncommitted remainder) and from the Phase-1 hunks
already in `ec46d43c` on md; merge conflicts, if any, are confined to `defer_access`.
