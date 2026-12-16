# Browser speed re-measure on pin 3dd85acb (repin-29) — S31 and P4 (2026-12-16)

Lane `wt-fe-btc29` (FE branch `agent/s31-btc-cell`), spec
`tests/e2e/esp32sim-browser-speed.spec.js` (committed to FE md `d6c696c9`).
Fe-run log verbatim: `speed-run.log` in this directory (copied from
`/home/danish1075/Documents/simulator/wt-fe-btc29/.tmp-vitest/logs/speed-run.log`).

Question: after the S31 block-JIT gate fix (`65bbeebe`: `!translating(Load)`
instead of `!privileged`) and the tick-budget scaling fix (FE `45d055ee`),
does the browser keep up with the wall clock at the 1× and 2× Simulation
Speed presets on the repin-29 bridge (`3dd85acb…`, engine `e963d90`)?

Method: achieved emu-rate = ΔsimMs/ΔwallMs from the runner's
`__simPaceByBoard` telemetry over steady ≥10 s windows after a JIT-settle
wait (`simMs ≥ 12000`), speed set through the real UI (F1 → Simulation
Speed → preset), 2 reps per speed, median = mean of 2. Workloads are the
fixed hello firmwares: S31 `/firmware/esp32s31-hello-flash.bin`, P4
`/firmware/esp32p4-hello-flash.bin`. Test asserts only finiteness/sanity
(loaded-box convention); the PASS/FAIL verdict line is the lane bar ≥1.0×
at 2× request.

## Results (verbatim from `speed-run.log`)

| Chip | Served wasm sha | Firmware sha | @1× reps | @1× median | @2× reps | @2× median | Verdict (bar ≥1.0× @2×) |
|---|---|---|---|---|---|---|---|
| ESP32-S31 | `3dd85acb1ae5145d77abeb0e4d129276227fa7910db34220a0a9149fd3fe0b6f` | `a3f5eddf095002bf9d07b12aeaa7789ba76c736d08a73283763a9214c49ff70a` | 0.9929, 0.9952 | **0.994×** | 1.2733, 1.2638 | **1.269×** | **PASS** |
| ESP32-P4 | same | `bf0c7d207301e86a3c5c8edacdeba20538910839f4ac2ed728fba5dbf94da7d1` | 0.9919, 1.0001 | **0.996×** | 1.2212, 1.2199 | **1.221×** | **PASS** |

Conditions: loadavg at cell start 4.11 (S31) / 3.47 (P4) ∈ [3.0, 4.1]
(≤12 timing-valid, no low-end load pin); Chromium RSS ≈1.73 GiB (S31) /
1.62 GiB (P4); test durations 1.0 min each. The third cell in the spec
(ESP32 classic, compiled delay-loop sketch) had its speed cell started
(`BROWSERSPEED_SERVED esp32` logged) and was interrupted before a result
line; not part of this evidence. Prior post-cap-fix classic measurement
remains 1.33–1.39× @2× (pre-repin-29 pin bb8199dd,
`docs/evidence/perf-throttle-2026-12-16/README.md`).

## Interpretation

- Both chips now achieve **≥1.0× at the 2× preset** in the browser and
  ≈1.00× at 1× (pacing holds the request rate; wasm hello has enough
  headroom that the 2× request is the cap, 1.22×/1.27× achieved).
- Supersedes the pre-repin-29 browser numbers quoted in FEATURES.md
  (S31 0.44×, P4 0.39× @2× on pin bb8199dd) — those predate repin-29's
  S31 JIT gate fix (`65bbeebe`, S31 previously never entered the block
  JIT in any build) and the tick/CLIC/chunk512 fixes carried in the same
  pin. The earlier "browser hello rates remain slice/idle-bound" note
  described that pre-fix pin and is now historical for S31/P4 hello.
- Scope: hello firmware only (fixed binaries, idle-dominated). This is
  not a browser measurement of the heavy S31 mosaico / P4 scintilla
  workloads; the native heavy-basis speed rows are unchanged and separate.

## Row-ready footnote draft (for main lane)

browser measured on repin-29 pin 3dd85acb (fixed hello firmwares, 2 reps,
≥10 s windows, load1 3.0–4.1): S31 0.99× @1× / 1.27× @2× (PASS ≥1.0×),
P4 1.00× @1× / 1.22× @2× (PASS); classic post-cap-fix 1.33–1.39× @2×
(pre-repin pin bb8199dd); `perf-browser-speed` evidence.
