# ESP32-S31 DAC PDMA streaming — implemented user-directed with ASSUMED FIFO/EMPTY semantics (2026-12-16)

Lane: ENGINE, branch `agent/s31-dac-pdma-streaming` in worktree
`wt-esp32-dacpdma` (relocated from the main tree mid-lane at main-lane
request; main restored clean). Prior exhaustive negative:
`docs/evidence/s31-dac-pdma-2026-12-15/README.md` +
`docs/evidence/s31-recheck-2026-12-16/README.md` (DAC section) — FIFO
depth/width and the `PDMA_EMPTY` trigger level remain unsourced there
and still are (re-verified below). Per user directive 2026-12-16
overriding the documented-blocked status, PDMA streaming is now
implemented best-effort: every sourced mechanic is modelled as
sourced; the two unsourced facts are explicit assumptions (below).
The DAC register-latch (SINTX) path and DAC→ADC2 loopback are
unchanged; disabled-PDMA behavior is regression-tested.

## Sourced vs assumed — every FIFO/PDMA claim tagged

Re-fetched this lane at IDF master `f4af983252113df11271926ef5b845251592cf7d`
(raw files; `dac_reg.h` sha256 `72fe44443d…`, `dac_ll.h` sha256
`297b5e3d…`, both byte-identical to the 12-15/12-16 recheck hashes):

| Fact | Tag | Source (file:line) |
|---|---|---|
| PDMA_CFG +0x8: ALTER bit0, RESET_FIFO bit1 WT ("1:reset dac fifo"), TRANS bit2 | SOURCED | dac_reg.h:164-188 |
| PDMA_TIMER_CFG +0xc: TIMER_EN bit0 ("0:no data output"), TIMER_TARGET [24:1] default 2 | SOURCED | dac_reg.h:190-208 |
| DATA_OUTPUT_CFG +0x10: PAD0/PAD1_DATA_SEL (1=PDMA, 0=SINTX) | SOURCED | dac_reg.h:214-229 |
| PDMA_EMPTY INT_RAW bit31 exists, R/WTC/SS; description literally `need_des` | SOURCED (bit/access only) | dac_reg.h:396-406; dac_struct.h:322-330 |
| Caps: SOC_DAC_SUPPORTED 1, CHAN_NUM 2, HS_RESOLUTION 10, RESOLUTION 12 | SOURCED | soc_caps.h:28,169-171 |
| No DAC FIFO-length cap (only UART/LP-UART :513-514); no depth field anywhere | SOURCED (absence, re-verified) | soc_caps.h:513-514; dac_ll.h:568-573 (only `dac_ll_dma_reset_fifo`) |
| Samples are unshifted u16, 2 B/sample (resolution >8; no 16BIT_ALIGN shift on S31) | SOURCED | dac_continuous.c:503-522,584-592; dac_priv_common bitwidth rule (12-15 evidence) |
| ALTER: rotation unit = one sample, pad0 A C E / pad1 B D F; SIMUL: every sample to both pads | SOURCED | dac_types.h:64-74; dac_reg.h:164-168 (ALTER requires both DATA_SEL=1) |
| Data path LP-AHB GDMA TX, trigger DAC0=1 LP bus | SOURCED | gdma_channel.h:35,66; generic/dac_dma.c:112-115 |
| Start order: gdma_start first (fill FIFO), then `dac_ll_dma_enable_timer(true)` sets TIMER_EN+TRANS together | SOURCED | generic/dac_dma.c:180-188; dac_ll.h:546-555 |
| Completion via GDMA callbacks (on_trans_done/on_trans_total_eof), never the DAC interrupt | SOURCED | generic/dac_dma.c:133-136 |
| RESET_FIFO on DMA enable and disable | SOURCED | generic/dac_dma.c:170-178 |
| Output rate = HS_CLK / max(TARGET,1); TIMER_EN=0 → no output | SOURCED | dac_ll.h:528-539; dac_dma.c:68-92; dac_reg.h:194-196 |
| **FIFO depth** | **ASSUMED: 16 u16 samples** (`DAC_FIFO_DEPTH`, code comment `ASSUMED (unsourced): depth… (user-directed best-effort 2026-12-16)`) | no source exists |
| **PDMA_EMPTY trigger condition** | **ASSUMED: latched bit set by a timer pop that finds the FIFO empty (underrun), WTC-clearable via INT_CLR, re-asserted by the next underrun pop; outputs hold last code** | dac_reg.h:400-406 is `need_des`; no ll/driver helper |
| GDMA refill watermark | ASSUMED equivalent: refill is driven by FIFO space (top-up on GDMA arm, timer-enable writes, and each tick before/after pops). A hardware watermark compare is observationally equivalent for guests that consume the stream. | — |
| Timer pacing domain | ASSUMED approximation: one pop per TIMER_TARGET CPU cycles (dac_hs_clk domain not modelled; same documented approximation as the SARADC tick) | — |
| Odd trailing GDMA byte | ASSUMED: held as the low byte of the next u16 sample | — |
| Pop with no PDMA-selected pad | Model choice: sample is still consumed (FIFO drains), routed nowhere | — |

When a TRM DAC chapter (ch.58 is still "[to be added later]") or an ll
helper publishes the depth and the EMPTY level, only the two ASSUMED
rows change: `DAC_FIFO_DEPTH` (analog_sensors.rs) and the underrun
latch in `DacS31::pop_one`. The refill space/watermark equivalence
should be revisited then too.

## Implementation

- `esp32s31/src/analog_sensors.rs` `DacS31`: u16 FIFO queue (depth 16,
  ASSUMED), `push_bytes` byte pairing, `tick` pops (TIMER_EN+TRANS
  gate, TARGET interval, cap 64/call), SIMUL/ALTER routing to
  `pdma_out[pad]`, `adc_feed_volts` extended so a PDMA-selected pad
  feeds its last popped code (SINTX-selected pads unchanged),
  RESET_FIFO clears queue/pending/phase, PDMA_EMPTY latch (ASSUMED).
  BLOCKED doc rewritten to implemented-with-assumptions; audit history
  kept below it.
- `esp32s31/src/bus.rs`: `dac_dma_step` tops the FIFO from the
  LP-AHB-GDMA OUT channel on trigger 1 (bounded DescriptorWalk,
  OUT_DONE/OUT_EOF/OUT_TOTAL_EOF + AUTO_WRBACK, cyclic chains wrap);
  `dac_step` = refill → pops → refill → loopback resync. Hooks: LP-DMA
  writes (gdma_start), DAC writes (timer-enable step), SoC tick while
  the PDMA timer runs (`soc.rs`).
- Guest: `tools/s31-dacpdma/` raw-register stimulus replicating the
  master driver sequence (the driver needs master; the guest builds
  against the v6.1 pin tree, whose `dac_reg.h`/GDMA offsets were
  verified against the pin headers — trigger DAC0=1 at
  gdma_channel.h:35 pin, LP OUT offsets 0x50/0x58/0x194/0x1b8 in
  lp_ahb_dma_reg.h pin). Build: `tools/build-s31-dacpdma.sh` (btc-lane
  partial-clone recipe; pin `fff9895c…`).

## Hermetic tests (written first; pre-fix FAIL verbatim)

Pre-fix (tests inserted, engine untouched), `cargo test -p esp32s31 --lib dac_pdma`:

```text
error[E0599]: no method named `dac_step` found for struct `bus::S31Bus` in the current scope
   --> esp32s31/src/analog_sensors.rs:948:13
    |
948 |         bus.dac_step(2);
    |             ^^^^^^^^ method not found in `bus::S31Bus`
error: could not compile `esp32s31` (lib test) due to 8 previous errors
```

Post-fix (same run, wt):

```text
running 2 tests
test analog_sensors::tests::dac_pdma_alter_rotates_and_simul_drives_both_pads ... ok
test analog_sensors::tests::dac_pdma_streams_u16_table_to_adc2_loopback ... ok
test result: ok. 2 passed; 0 failed
```

- `dac_pdma_streams_u16_table_to_adc2_loopback`: GDMA-first arm, u16
  table `[0x000,0x400,0x800,0xfff,0x123]` streams sample-by-sample to
  ADC2_CH0 through the loopback; OUT_DONE|OUT_EOF|OUT_TOTAL_EOF;
  underrun pop raises PDMA_EMPTY + `irq()`; INT_CLR clears; next
  underrun re-asserts; output holds last code.
- `dac_pdma_alter_rotates_and_simul_drives_both_pads`: ALTER routes
  A→pad0, B→pad1, C→pad0 (holds on the other pad); SIMUL drives both
  pads with one sample.
- Regression (PDMA disabled = latch path unchanged): existing
  `dac_output_register_latches_and_reads_back`,
  `dac_sintx_latch_feeds_adc2_oneshot`,
  `dac_sintx_latch_feeds_adc2_continuous_and_tracks` all pass.

Suites (wt, `CARGO_BUILD_JOBS=2`, isolated `CARGO_TARGET_DIR`):
`cargo test -p esp32s31 --lib` → **343 passed, 0 failed**;
`cargo clippy -p esp32s31 --all-targets -- -D warnings` → clean.

## Native guest proof (verbatim)

Guest build gate readings: MemAvailable 7,882,564 / 7,971,608 KiB
(two readings), PSI full avg10 0, load1 22.8 (logged; launched per
rule — memory+PSI pass), disk 6,519 MiB avail. Merged image sha256
`d0f6251aa10f7b247d25a4b9d3deb9cb99706ab84b32cd21a0e9c1bd61cd6fc9`.

Boot: `esp32sim-s31 --flash-image s31-dacpdma-merged.bin --boot rom
--rom esp32s31_rev0_rom.elf (20260528) --console uart0 --max-seconds 60`
(guest then idles in vTaskDelay, so the run ends by timeout; no
exception/abort in output):

```text
DACPDMA_START
DACPDMA_SEQ i=0 code=0x000
DACPDMA_SEQ i=1 code=0x400
DACPDMA_SEQ i=2 code=0x800
DACPDMA_SEQ i=3 code=0xfff
DACPDMA_SEQ i=4 code=0x123
DACPDMA_SEQ i=5 code=0x321
DACPDMA_SEQ i=6 code=0x222
DACPDMA_SEQ i=7 code=0x111
DACPDMA_STREAM n=8 first=0x000 last=0x111 crc=0x0e542535 gdma_raw=0xb dac_int_raw=0x80000000
DACPDMA_DONE
```

The raw-register guest (RESET_FIFO → GDMA arm trigger 1 → TIMER_EN+
TRANS, master driver order) streams its 8-entry table through PDMA;
ADC2_CH0 loopback readback reproduces the table in order;
`gdma_raw=0xb` (DONE|EOF|TOTAL_EOF), `dac_int_raw=0x80000000`
(PDMA_EMPTY latched at underrun). First guest attempt stopped at n=1
(terminated on GDMA TOTAL_EOF, which only means chain→FIFO); fixed to
terminate on PDMA_EMPTY + final sample, rebuilt, PASS above.

Engine build gates for the release CLI: MemAvailable 6,861,476 /
7,212,736 KiB, PSI 0, load1 ~16–20 (sibling lanes), disk ≥6.4 GiB.

## FE follow-up recipe (browser cell)

Replicate the native guest shape inside the existing esp32-dac
browser spec family (`esp32-dac.spec.js` raw-register stimulus +
loopback readback): add an S31 variant that (1) arms LP-GDMA OUT
trigger 1 with a u16 table descriptor, (2) sets DAC PDMA_TIMER_CFG
TARGET + TIMER_EN and PDMA_CFG TRANS, (3) loopback-reads ADC2_CH0
over ticks and asserts the distinct-code sequence equals the table,
and (4) checks PDMA_EMPTY (INT_RAW bit31) after drain. Run serially
per AGENTS.md e2e rules; cite this ASSUMED depth/EMPTY framing in the
spec comment so a future silicon-docs update touches one place.

**Done 2026-12-16 (FE md):** implemented in
`tests/e2e/esp32sim-sweepd3.spec.js` ("S31 DAC PDMA streaming: 8 u16
codes in order via LP-GDMA+ADC2 loopback, gdma_raw=0xb
dac_int_raw=0x80000000") with fixture
`public/firmware/esp32s31-dacpdma-fixture.bin` (rebuilt byte-identical
to the merged sha256 below from IDF v6.1 pin `fff9895c`; NOTICE
beside it) and the ASSUMED FIFO/PDMA_EMPTY comment at the cell. PASS
serially (`--workers=1`, `LIBGL_ALWAYS_SOFTWARE=1`) on repin-30 wasm
pin `696796cd69a0bf609516efe0b588d7f7c87971a469942856533c39132780434d`,
verdict `ok:true pass:true`, serial contains the verbatim native proof
line; S31 DAC matrix cell flipped ✅.

## Reproduce

```sh
# hermetic
CARGO_BUILD_JOBS=2 cargo test -p esp32s31 --lib dac
CARGO_BUILD_JOBS=2 cargo clippy -p esp32s31 --all-targets -- -D warnings
# native guest (partial-clone pin tree; see tools/build-s31-dacpdma.sh header)
git init -q .tmp-vitest/idf-src && git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src sparse-checkout init --cone
git -C .tmp-vitest/idf-src sparse-checkout add components tools
git -C .tmp-vitest/idf-src fetch --filter=blob:none --depth=1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout -q FETCH_HEAD
export IDF_PATH=$PWD/.tmp-vitest/idf-src IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
sh tools/build-s31-dacpdma.sh .tmp-vitest/dacpdma-out
CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target cargo build --release -p esp32sim --bin esp32sim-s31
.tmp-vitest/cargo-target/release/esp32sim-s31 --flash-image .tmp-vitest/dacpdma-out/s31-dacpdma-merged.bin --boot rom --rom $HOME/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf --console uart0 --max-seconds 60
```

Scratch (idf-src 2.3 GiB after submodule auto-init, project build,
cargo target, header fetch) deleted after extraction; disk guard
(abort <3 GiB) held throughout (≥6.4 GiB free at every checkpoint).
