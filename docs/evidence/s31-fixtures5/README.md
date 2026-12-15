# ESP32-S31 FIXEDBIN stimulus fixtures #5 — RMT (TX+RX) + PCNT + MCPWM (built + native-booted)

Branch `agent/s31-fixtures5`. Worktree created from `md` at `40f25f8f`;
mid-lane the branch was fast-forwarded to `md` tip `0405d5d6` (includes
`a450b67e` VHCI buffer fix, `8b9622be` ADC-cont drain, `1b3540d8` BLE
mode-offset-180, repin-19 wasm `2096f870`) so all final boots ran on the
corrected baseline CLI. In `40f25f8f..0405d5d6`, `esp32s31/src/counters.rs`
and `pads.rs` (the RMT/PCNT/MCPWM models these guests exercise) are
unchanged; the range touches `soc.rs` (4 lines) + `bus.rs` (ADC drain).
All three fixtures **BUILT + BOOTED PASS** natively (0 exceptions each).
No engine files changed (`cargo test -p esp32s31 --lib`: 334 passed).
FE copies placed uncommitted (below); main lane commits them.

## Environment and gates (observed values)

- Disk: 16G free at worktree creation, ~14.3 GiB across build-script
  per-fixture gates (script aborts <6 GiB), 12.4 GiB at last build.
- RAM (lane rule ≥4096 MiB ×2 readings, load1 ≤12, floor 2048): first
  poll found 2013–2259 MiB / load1 16.9 — waited in the 2048–4096 band;
  launches at e.g. 8325/6461 MiB load1 ≤9.6 (first build), 6948/6271
  load1 ≤11.8 (RMT), 7585/7230 load1 ≤7.6 (final RMT rebuild),
  7193/7001 load1 4.7 (lib test). PSI full avg10 stayed <1.
- IDF: shallow fetch of pin `fff9895c82d744c7237be8847347bdd1b07c6643`
  (v6.1, same as fixtures#2/#3/#4) + submodules into
  `.tmp-vitest/idf-src` only, HEAD verified, deleted at lane end.
  Toolchain in `~/.espressif` verified first, reused: riscv32-esp-elf
  esp-15.2.0_20251204, python env `idf6.1_py3.14_env`; manual env per
  the fixtures#3 resume lane (`export.sh` bypassed). ROM sha256
  `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`.
- CLI provenance: a shared-target build was attempted first and failed
  `E0063 missing field vhci_buffer in Abi` — the shared target held an
  `esp_soc` artifact from the s31-vhci-buffer lane (field added there,
  absent at `40f25f8f`), reused across worktrees. No shared artifacts
  were touched; the CLI was built into this worktree's scratch target
  instead (1m49s at `40f25f8f`, rebuilt 2m12s at `0405d5d6`), JOBS=2.
- Builds: 9 successful merges (`s31-rmt` ×7 incl. guest-fix rebuilds,
  `s31-pcnt`, `s31-mcpwm`), every one with `flasher_args.json` offsets
  verified (0x2000 bootloader / 0x8000 partition-table / 0x10000 app)
  before merge. Every build's bootloader `961c63ad…` and partition
  table `7f00b6c0…` (same pins as fixtures#3/#4).

## Engine contracts the guests are written against (verify-first, pin tree)

- **RMT** (`esp32s31/src/counters.rs` + `esp_periph::Rmt`, base
  `0x20355000`, `RMT_SIG_IN0/OUT0_IDX 246`, gpio_sig_map.h:496-497):
  TX completion delivers the decoded frame to every board pin the
  matrix routes the channel to (`soc.rs deliver_rmt_frames`, invert
  honoured). RX channels sample their routed matrix inputs once per
  bus tick (`route_level` over FUNC_IN_SEL_CFG words in unmodelled
  storage, SIG_IN_SEL bit9); the model packs from the first edge and
  finishes at the idle threshold or `rx_lim`
  (`esp_periph/src/rmt.rs tick_rx`; soc.rs test
  `rmt_rx_pulse_packs_a_symbol_and_ends`: last high duration == thres).
  IDF register offsets at the pin match the engine S3-map (CH4CONF0
  +0x30, RAM +0x800) — verified against `rmt_reg.h`.
- **PCNT** (`counters.rs` Pcnt over `esp_periph::Pcnt`, PCNT0 base
  `0x20389000`): `soc.rs matrix_edges_step` replays pad-input changes
  into the matrix pulse/control inputs once per tick; PCNT0 ch0 pulse
  signal 141 (gpio_sig_map.h:291), NEG/POS mode + H_LIM as in the soc
  test `pcnt_counts_matrix_pulses_to_the_high_limit`.
- **MCPWM** (`counters.rs` + shared `esp_periph` Mcpwm): compare
  latches at the wrap (generator update on TEZ), pin follows
  duty>0, compare IRQ on source 14 (soc.rs test
  `mcpwm_compare_latches_at_wrap_and_drives_the_pin`: prescale 159,
  period 19999, cmp 1500 → duty 4915/65535 at 50 Hz). The model
  exposes duty, not a waveform.
- **Pad loopback (the stimulus seam both PCNT and RMT-RX use)**:
  `Pads::sample` returns a driven pad's own output level when the
  IO_MUX input is enabled (`output.or(host)`), so a guest that owns a
  pin as OUTPUT+INPUT and toggles its output register feeds the
  matrix inputs routed from that same pin. The IDF drivers cooperate:
  `pulse_cnt.c` and `rmt_rx.c` only func-select + input-enable +
  matrix-connect the pin, never clearing the output enable.

## PCNT stimulus design decision

Native boot has no board, so there is no external pulse source. The
guest therefore self-pulses: it configures GPIO8 as GPIO output+input
(idle high) *before* `pcnt_new_channel`, then drives 7 low/high
cycles with `gpio_set_level` (200 µs half-periods, far above the
tick-replay granularity). The counter sees its own edges through the
pad as above → `PCNT_COUNT count=7`. The FE cell's real circuit is
the external source (slide-switch / pulse component wired to GPIO8);
the guest tokens are identical either way. Same decision for RMT RX
(GPIO6 bit-banged by a helper task while main waits on the RX-done
semaphore; FE drives GPIO6 from a board pulse source or a wired TX
pin). Guest-side races found and fixed en route are in the RMT
section below; none were engine defects.

## Guests (committed)

- `tools/s31-rmt/` (`s31_rmt`): TX channel GPIO4, 10 MHz resolution,
  bytes encoder (bit0 1×4/0×8, bit1 1×8/0×4, MSB first), payload
  `{0x80,0x00}`, done callback counted; then RX channel GPIO6 at
  1 MHz with the pad-loopback pulse script and a done-callback →
  semaphore wait (IDF v6.1 `rmt_receive` is non-blocking — it arms
  and returns; three boots pinned this plus two scheduling races:
  a 30 ms/100 ms pre-pulse delay overshooting the 20 ms idle window,
  and a busy-waiting pulse task finishing before main armed).
  Tokens: `RMT_BOOT`, `RMT_TX_CH/CB_REG/ENABLE/ENC/SEND/WAIT`,
  `RMT_RX_PINCFG/CH/SEL/CB_REG/ENABLE/TASK/RECV/WAIT/COUNT/SYM`,
  diag `RMT_RX_PROBE1/2`, `RMT_RX_RAW`, `RMT_RX_RAM`, `RMT_RX_STATUS`,
  `RMT5_DONE`.
- `tools/s31-pcnt/` (`s31_pcnt`): unit group 0, limits −100/+100,
  channel on GPIO8, edge INCREASE/HOLD, level KEEP/KEEP, 7 self-pulses.
  Tokens: `PCNT_BOOT/PINCFG/UNIT/CHAN/EDGE_ACT/LEVEL_ACT/ENABLE/
  START/CLEAR/PULSES_DRIVEN/COUNT/STOP/DISABLE/DEL_CHAN/DEL_UNIT`,
  `PCNT5_DONE`.
- `tools/s31-mcpwm/` (`s31_mcpwm`): timer group 0 up-count, 1 MHz,
  period 20000 (50 Hz); operator (gen-action update on TEZ);
  comparator 1500 → runtime update 750; generator GPIO4 actions
  HIGH-on-empty / LOW-on-compare (servo shape per IDF
  `mcpwm_servo_control` example). Tokens: `MCPWM_BOOT/TIMER/OPER/
  CONNECT/CMPR/CMP_SET/GEN/GEN_ACT_TMR/GEN_ACT_CMP/TIMER_EN/
  TIMER_START/PERIOD/RUN_MS/CMP2_SET/RUN2_MS/DEL_*`, `MCPWM5_DONE`.
- `tools/build-s31-fixtures5.sh`: fixtures#4 conventions (pin check,
  flasher_args offset verification before merge, `ONLY=`, build dir
  deleted after merge) with this lane's gates: disk ≥6 GiB before
  each fixture, RAM ≥4096 MiB ×2 readings with load1 ≤12 (bounded
  20 min wait built in).

## Results (2026-12-15)

Boots: `esp32sim-s31` from this worktree (scratch target),
`--flash-image esp32s31/firmware/s31-<fix>-merged.bin --boot rom
--rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0
--no-dump --max-seconds 15/10/10`. Full stdout committed beside this
README as `s31-<fix>-boot.stdout.txt`.

| Fixture | app sha256 | merged sha256 | bytes (app/merged) |
|---|---|---|---|
| s31-rmt | `436140ee…455d67` | `9b835a10…a87802` | 239712 / 305248 |
| s31-pcnt | `46b838a5…cfd192` | `ac17de10…947` | 202880 / 268416 |
| s31-mcpwm | `e56c0a86…aba0` | `478db8b2…1883` | 207040 / 272576 |

| Fixture | Verdict |
|---|---|
| RMT | **BUILT + BOOTED PASS** (TX wait+callback, RX 3 symbols). |
| PCNT | **BUILT + BOOTED PASS** (`count=7` == pulses driven). |
| MCPWM | **BUILT + BOOTED PASS** (all stages 0x0, both compares). |

Verbatim boot serials (guest lines):

RMT (0 exceptions, `RMT5_DONE` reached):
```text
RMT_BOOT
RMT_TX_CH err=0x0
RMT_TX_CB_REG err=0x0
RMT_TX_ENABLE err=0x0
RMT_TX_ENC err=0x0
RMT_TX_SEND err=0x0 bytes=2
RMT_TX_WAIT err=0x0 cb=1
RMT_TX_DEL_ENC err=0x0
RMT_TX_DISABLE err=0x0
RMT_TX_DEL_CH err=0x0
RMT_RX_PINCFG err=0x0
RMT_RX_CH err=0x0
RMT_RX_SEL sig=246 cfg=0x00000206
RMT_RX_SEL sig=247 cfg=0x00000000
RMT_RX_SEL sig=248 cfg=0x00000000
RMT_RX_SEL sig=249 cfg=0x00000000
RMT_RX_CB_REG err=0x0 sem=1
RMT_RX_ENABLE err=0x0
RMT_RX_TASK created=1
RMT_RX_RECV err=0x0
RMT_RX_PROBE1 lvl=0
RMT_RX_PROBE2 lvl=1
RMT_RX_WAIT taken=1 cb=1 num=3
RMT_RX_RAW i=0 w=0x8081005a
RMT_RX_RAW i=1 w=0x802800a0
RMT_RX_RAW i=2 w=0xce200051
RMT_RX_RAM w0=0x8081005a w1=0x802800a0 w2=0xce200051 w3=0x00000000
RMT_RX_STATUS=0x000600c3
RMT_RX_COUNT n=3
RMT_RX_SYM i=0 l0=0 d0=90 l1=1 d1=129
RMT_RX_SYM i=1 l0=0 d0=160 l1=1 d1=40
RMT_RX_SYM i=2 l0=0 d0=81 l1=1 d1=20000
RMT_RX_DISABLE err=0x0
RMT_RX_DEL_CH err=0x0
RMT5_DONE
```
RX script (nominal, widened ×20 from 3/5/8/2/4/3 µs because the
emulator samples RX levels once per tick chunk — single-digit µs
pulses fall between samples): low 60, high 100, low 160, high 40,
low 80, high 60, hold. Received: middle pair exact (160/40), last
low 81≈80, last high closes at the 20000-tick idle threshold
(theory = soc.rs test). First pair runs long (90/129) because the
two probe printfs sit inside it; assert it loosely or not at all.

PCNT (0 exceptions):
```text
PCNT_BOOT
PCNT_PINCFG err=0x0
PCNT_UNIT err=0x0
PCNT_CHAN err=0x0
PCNT_EDGE_ACT err=0x0
PCNT_LEVEL_ACT err=0x0
PCNT_ENABLE err=0x0
PCNT_START err=0x0
PCNT_CLEAR err=0x0
PCNT_PULSES_DRIVEN n=7
PCNT_COUNT err=0x0 count=7
PCNT_STOP err=0x0
PCNT_DISABLE err=0x0
PCNT_DEL_CHAN err=0x0
PCNT_DEL_UNIT err=0x0
PCNT5_DONE
```

MCPWM (0 exceptions):
```text
MCPWM_BOOT
MCPWM_TIMER err=0x0
MCPWM_OPER err=0x0
MCPWM_CONNECT err=0x0
MCPWM_CMPR err=0x0
MCPWM_CMP_SET err=0x0 cmp=1500
MCPWM_GEN err=0x0 gpio=4
MCPWM_GEN_ACT_TMR err=0x0
MCPWM_GEN_ACT_CMP err=0x0
MCPWM_TIMER_EN err=0x0
MCPWM_TIMER_START err=0x0
MCPWM_PERIOD period_ticks=20000 res_hz=1000000 freq_hz=50 cmp_ticks=1500 pulse_us=1500
MCPWM_RUN_MS=250
MCPWM_CMP2_SET err=0x0 cmp=750 pulse_us=750
MCPWM_RUN2_MS=100
MCPWM_DEL_GEN err=0x0
MCPWM_DEL_CMPR err=0x0
MCPWM_DEL_OPER err=0x0
MCPWM_TIMER_STOP err=0x0
MCPWM_TIMER_DISABLE err=0x0
MCPWM_DEL_TIMER err=0x0
MCPWM5_DONE
```

Guest fixes during the lane (all guest-side, no engine changes):
1. RMT `duration0/1` printf casts (int bitfields vs `%lu`).
2. RX initial framing assumed a blocking `rmt_receive`; IDF v6.1 is
   non-blocking → done-callback + semaphore (boot 3 pinpointed via
   `RMT_RX_PROBE*` printing after channel deletion).
3. Pulse-task synchronisation: flag set immediately before arming +
   tick-independent delays (two earlier races, above).

## FE copies (uncommitted; main lane commits)

| FE path (`OpenHW-studio-frontend/public/firmware/`) | sha256 | == engine merged |
|---|---|---|
| `esp32s31-rmt-fixture.bin` | `9b835a10…a87802` | `s31-rmt-merged.bin` ✓ |
| `esp32s31-pcnt-fixture.bin` | `ac17de10…947` | `s31-pcnt-merged.bin` ✓ |
| `esp32s31-mcpwm-fixture.bin` | `478db8b2…1883` | `s31-mcpwm-merged.bin` ✓ |

## FE-cell recipes (for sweep lanes post-build)

Common shape: machine ESP32-S31, ROM `esp32s31_rev0_rom.elf`, console
UART0, merged asset at offset 0 (`esp32s31-<fix>-fixture.bin`), flash
2 MiB, board `none` unless the circuit below applies.

- **RMT** (candidate `esp32sim-rmt-s31`, shape of the working-chip
  `rmt-chips` cells): NeoPixel/LED-strip component on GPIO4 receives
  the TX frame (16 symbols from `{0x80,0x00}` at 10 MHz: bit1 =
  800 ns high/400 ns low, bit0 = 400/800). Assert `RMT_TX_WAIT
  err=0x0 cb=1`. RX: pulse-source component (or a TX pin wired to
  GPIO6) drives low 60 µs, high 100 µs, low 160 µs, high 40 µs,
  low 80 µs, then idle high; assert `RMT_RX_WAIT taken=1 cb=1 num=3`
  and symbols 1–2 exactly, symbol 2's high == idle cap. Do not assert
  symbol 0's widths tightly (probe printfs stretch them natively;
  on-board they should read 60/100 — tolerance either way).
- **PCNT** (candidate `esp32sim-pcnt-s31`, shape of
  `pcnt-mcpwm-chips`): pulse-generator/slide-switch component on
  GPIO8; guest self-pulses natively, but on the board the component
  is the stimulus of record — assert `PCNT_COUNT err=0x0 count=7`
  and `PCNT5_DONE` (guest drives the same pin; component expected
  counts must be reconciled with the guest's own 7 pulses — prefer
  asserting the token, or remove the guest drive in a board variant).
- **MCPWM** (candidate `esp32sim-mcpwm-s31`, `pcnt-mcpwm-chips`
  shape): servo component on GPIO4. Assert all stage tokens 0x0,
  `MCPWM_PERIOD … freq_hz=50 cmp_ticks=1500`, `MCPWM_CMP2_SET …
  cmp=750`, `MCPWM5_DONE`. Note the engine MCPWM model drives pin
  duty>0 as a level, not a 50 Hz waveform — a servo-rotation
  assertion needs waveform modelling beyond this fixture; assert
  pin-high-after-wrap + tokens here.

## Secondary peripherals (no builds this lane — recipes/blocked notes)

All are `SOC_*_SUPPORTED=1` at the pin (`soc_caps.h`: TWAI :45,
PARLIO :48, USB_OTG :51, I2S :63, SPI slave HD :337), so the IDF
drivers build for esp32s31; each needs its own fixture lane.
Precise first-probe shapes (guest + stimulus + expected tokens):

- **I2S** (`esp_driver_i2s`, I2S0): TX-only std/P26 mode, 16 kHz/16-bit,
  write a known sine/ramp buffer via `i2s_channel_write`, read back
  nothing — proof = write returns full bytes + TX-done callback;
  board side = audio sink component on BCLK/WS/DOUT pins.
- **TWAI** (`esp_driver_twai`): node-API single-filter TX of a fixed
  FD frame + RX from a board CAN peer component; print tx err + rx
  id/data. (C5 TWAI-FD already proven on its own model; S31 needs
  its register map checked first.)
- **PARLIO** (`esp_driver_parlio`): TX unit 8-bit parallel out of a
  fixed byte pattern on GPIO8..15, proof = tx done + board logic
  analyser component sees the byte stream.
- **USB device** (OTG, `esp_driver_usb_serial_jtag` is not OTG —
  use tinyusb device class or IDF CDC-ACM): enumerate-only fixture
  printing `usb_dwc` setup tokens; needs a virtual host in the
  board model — likely blocked on harness support, probe first.
- **SPI slaves** (SPI2/SPI3 slave HD): guest slave queues a fixed
  response, board SPI-master component clocks it out; proof =
  slave `spi_slave_receive` bytes match. Engine spi2/spi3 models
  exist in soc.rs tick — verify slave-mode register coverage first.

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> agent/s31-fixtures5   # or reuse this worktree
# 1. IDF v6.1 fetch (scratch only; toolchain already cached):
git init .tmp-vitest/idf-src
git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 4
# 2. Manual env + build (gates in-script):
export IDF_PATH=$PWD/.tmp-vitest/idf-src
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1
export ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
ONLY=s31-rmt   sh tools/build-s31-fixtures5.sh
ONLY=s31-pcnt  sh tools/build-s31-fixtures5.sh
ONLY=s31-mcpwm sh tools/build-s31-fixtures5.sh
# 3. CLI (worktree-local target; shared target cross-reuses esp_soc
#    artifacts between divergent worktrees — see above) + boots:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bin esp32sim-s31
cp <sperte>/.tmp-vitest/esp-roms/esp32s31_rev0_rom.elf .tmp-vitest/
./.tmp-vitest/cargo-target/release/esp32sim-s31 \
  --flash-image esp32s31/firmware/s31-rmt-merged.bin --boot rom \
  --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0 --no-dump --max-seconds 15
# (pcnt/mcpwm identical with their merged bins, --max-seconds 10)
# 4. Baseline check:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo test -p esp32s31 --lib    # 334 passed here
```

## Verification (this lane)

- `sh -n tools/build-s31-fixtures5.sh` clean; 9 merges each verified
  `flasher_args.json` offsets 0x2000/0x8000/0x10000 before merging.
- Boots: RMT (TX+RX), PCNT, MCPWM all reached their `*_DONE` tokens
  from the committed merged binaries, 0 exceptions each (verbatim
  above; full stdout beside this README).
- `cargo test -p esp32s31 --lib` (worktree-local target, JOBS=2):
  **334 passed, 0 failed** (no engine files changed; count grew
  326→334 via the mid-lane `md` fast-forward's new tests).
- Scratch confined to `<worktree>/.tmp-vitest/` and deleted whole at
  lane end (IDF fetch tree, project dirs, logs after copying boots,
  ROM copy, cargo target). Tree clean after commit (firmware bins
  force-added past the `*.bin` ignore, as with fixtures#2/#3/#4).
