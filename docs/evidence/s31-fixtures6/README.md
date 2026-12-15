# ESP32-S31 FIXEDBIN stimulus fixtures #6 — I2S (TX+RX) + TWAI-FD + PARLIO TX (built + native-booted)

Branch `agent/s31-fixtures6`, worktree from `md` at `44f39d55`
(engine `md` ≥ `cce5ffa5` as required). **I2S and TWAI-FD BUILT +
BOOTED PASS** natively (0 exceptions, 0 task-WDT each). **PARLIO
BUILT; native boot PARTIAL / BLOCKED-engine**: the guest reaches
`PARLIO_EN:0` then hangs inside `parlio_tx_unit_transmit` — the
engine's deferred PARLIO DMA seam (analysis below, deterministic
across 2 boots). No engine files changed
(`cargo test -p esp32s31 --lib`: 336 passed). FE copies placed
uncommitted (below); main lane commits them. No push, no FEATURES
flips.

## Environment and gates (observed values)

- Disk: 12 GiB free at worktree creation, 11 GiB after the IDF
  depth-1 fetch, 9.7 GiB after submodules; build-script gates
  (abort <6 GiB, re-checked per fixture) read 9424 / 9119–9031 /
  9152–9002 MiB across the three fixture builds. Never below the
  6 GiB abort line.
- RAM (lane rule ≥4096 MiB ×2 readings, load1 ≤12, hard floor
  2048 MiB, pause <3072 MiB): lane start 9553/9571 MiB, load1 10.8.
  A mid-lane dip to 2244–2723 MiB was waited out without launching
  (polls 5377→6510→4451→2401→6587 MiB); launches at ≈6.5 GiB
  (I2S), 8360 MiB (TWAI rebuild — its in-script gate waited through
  load1 16.3→9.5 readings at 7693–9278 MiB before passing),
  8089 MiB (PARLIO — gate waited load1 12.85→9.99), 7372 MiB
  load1 8.5 (CLI build), 5769 MiB load1 8.8 (lib test).
  PSI memory full avg10 0.01 at lane end.
- IDF: shallow fetch of pin `fff9895c82d744c7237be8847347bdd1b07c6643`
  (v6.1, same as fixtures#2–#5) + submodules into
  `.tmp-vitest/idf-src` only, HEAD verified, deleted at lane end.
  Toolchain in `~/.espressif` verified first, reused: riscv32-esp-elf
  esp-15.2.0_20251204, python env `idf6.1_py3.14_env`; manual env
  per the fixtures#3/#5 resume lane (`export.sh` bypassed). ROM
  `esp32s31_rev0_rom.elf` from FE `public/firmware/`, sha256
  `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`
  (same pin as fixtures#5).
- CLI: built worktree-local (shared target cross-reuses artifacts
  between worktrees — fixtures#5 lesson), JOBS=2, 1m50s.
- Builds: 4 successful merges (one TWAI rebuild after a guest-side
  format fix, below), every one with `flasher_args.json` offsets
  verified (0x2000 bootloader / 0x8000 partition-table / 0x10000
  app) before merge. Bootloader `961c63ad…` and partition table
  `7f00b6c0…` on every build (same pins as fixtures#3/#4/#5).

## Engine contracts the guests are written against (verify-first, pin tree)

- **I2S** (`esp32s31/src/bus.rs` `i2s_tx`/`i2s_rx`, `esp_periph::I2s`
  v2 model; I2S0 base 0x2038_7000, HP_SYS_CLKRST TX/RX clock words
  `I2S_TX_CLOCK`/`I2S_RX_CLOCK`): TX frames pace out of the
  AHB-GDMA OUT channel bound to I2S0 triggers 1–4; RX frames pace
  into the IN channel (triggers 5–8). `receive_input` delivers
  silence (zero samples) by default when no stimulus is pushed
  (`esp-periph/src/i2s.rs` test "silence by default, both slots") —
  that is exactly what the native RX read below returns. soc/bus
  tests `i2s0_transmits_through_the_ahb_gdma` (16 kHz recovered)
  and `i2s0_receives_through_the_ahb_gdma`.
- **TWAI-FD** (`esp32s31/src/periph.rs` `TwaiS31` over the shared
  `esp_periph::TwaiFd`, PCR gate `TWAIN_CTRL0` bits APB_CLK_EN|CLK_EN;
  bases 0x2039_4000/0x2039_5000): bus test
  `twai_fd_both_controllers_mmio_loopback_tx_and_peer_rx` proves
  HAL init/start, ILBP loopback FD frame round-trip through
  RX_DATA, and that loopback frames never reach the `take_tx`
  wire seam. The IDF node driver sets ILBP from
  `flags.enable_loopback` (esp_twai_onchip.c) — the guest uses
  loopback+self-test, so native self-reception does not need the
  wasm can-dispatch seam (absent for S31 today; follow-up below).
- **PARLIO** (`esp32s31/src/parlio.rs`, base 0x2038_e000, gate
  HP_SYS_CLKRST `PARLIO_TX_CTRL0` 0x2058_70a0, TX_EOF source 118):
  the module docs state the deferred seam plainly — transactions
  complete at MMIO boundaries *when the FIFO is already staged*,
  and DMA staging is deferred because the S31 AXI-GDMA in-trigger
  for PARLIO is not wired. The IDF driver stages via GDMA, so the
  guest cannot complete a transmit natively (proof below).

## Guests (committed)

- `tools/s31-i2s/` (`s31_i2s`): duplex standard I2S0, master,
  16 kHz/16-bit/stereo (`I2S_STD_CLK_DEFAULT_CONFIG(16000)`,
  MSB slot default), pins per the IDF i2s_std example S31 block
  (BCLK GPIO2, WS GPIO3, DOUT GPIO4, DIN GPIO5). TX writes one
  256-frame sine-table buffer (1024 bytes); RX enables and reads
  1024 bytes, printing the result verbatim. Tokens: `I2S6_BOOT`,
  `I2S6_NEW/TX_INIT/RX_INIT/TX_ENABLE/TX_WRITE/TX_OK/RX_ENABLE/
  RX_READ/RX_OK/TX_DISABLE/RX_DISABLE/DEL`, `I2S6_DONE`.
- `tools/s31-twai/` (`s31_twai`): `twai_new_node_onchip` (the v6.1
  name for the task's `twai_node_new_onchip` shape), TX GPIO4 /
  RX GPIO5, arbitration 1 Mbit/s, FD data 5 Mbit/s
  (`data_timing` set), `enable_loopback` + `enable_self_test`,
  tx queue 10, fail-retry 3. One FD frame id 0x123, 20-byte
  payload `i*3+5`, `dlc=twaifd_len2dlc(20)=11`, `fdf=1`, `brs=0`;
  tx/rx done callbacks counted, RX via `on_rx_done` +
  `twai_node_receive_from_isr` into a static frame. Tokens:
  `TWAI6_BOOT/NEW/CB_REG/ENABLE/TX/TX_WAIT/RX_WAIT/RX/RX_OK/
  DISABLE/DEL`, `TWAI6_DONE`.
- `tools/s31-parlio/` (`s31_parlio`): TX unit mirroring the
  working-chip C6 guest in FE `esp32sim-parlio.spec.js` (8-bit
  bus GPIO4..11, clk GPIO12, valid GPIO13, 1 MHz,
  `shift_edge=NEG`, queue 4, max transfer 64, burst 16), payload
  `{0xA5,0x3C,0xFF,0x00}` = 32 payload bits, on-trans-done
  callback counted. Token vocabulary byte-compatible with that
  cell (`PARLIO_START`, `PARLIO_NEW:%d`, `PARLIO_EN:%d`,
  `PARLIO_TX:%d`, `PARLIO_WAIT:%d`, `PARLIO_DONE`) plus distinct
  `PARLIO6_*` lines. TX-only: the engine RX unit is storage only
  (parlio.rs), so no RX guest this lane (recipe note below).
- `tools/build-s31-fixtures6.sh`: fixtures#5 script verbatim
  except the fixture list and header (pin check, flasher_args
  offset verification before merge, `ONLY=`, build dir deleted
  after merge, disk ≥6 GiB per fixture, RAM ≥4096 MiB ×2 with
  load1 ≤12, bounded 20 min wait).

## Results (2026-12-15)

Boots: `esp32sim-s31` from this worktree (scratch target),
`--flash-image esp32s31/firmware/s31-<fix>-merged.bin --boot rom
--rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console
uart0 --no-dump --max-seconds 15`. Full stdout committed beside
this README as `s31-<fix>-boot.stdout.txt`.

| Fixture | app sha256 | merged sha256 | bytes (app/merged) | Verdict |
|---|---|---|---|---|
| s31-i2s | `6cdb9d4b…f7e99ae7` | `4f6cc5b0…3bbb9b` | 231968 / 297504 | **BUILT + BOOTED PASS** (TX_OK 256 frames, RX read err=0 zeros) |
| s31-twai | `7e53b9ba…1557818b` | `2a61e2ad…c9c14e` | 219920 / 285456 | **BUILT + BOOTED PASS** (FD loopback TX+RX_OK) |
| s31-parlio | `668626cd…539b75` | `6e0a4167…a205b92b3cf9` | 220112 / 285648 | **BUILT; boot PARTIAL / BLOCKED-engine** at `parlio_tx_unit_transmit` (NEW/EN OK) → **FIXED** by the `agent/s31-parlio-gdma` follow-up below (same bin boots to `PARLIO_DONE`) |

Verbatim boot serials (guest lines):

I2S (0 exceptions, 0 task-WDT, `I2S6_DONE` reached; engine stderr
summary: `I2S0 TX 964 frames at 16000 Hz, RX 1928 bytes to DMA` —
run-on counts past the guest's 256/1024 because the channels stay
enabled until disable while the emulator keeps pacing):
```text
I2S6_BOOT
I2S6_NEW err=0x0 tx=1 rx=1
I2S6_TX_INIT err=0x0
I2S6_RX_INIT err=0x0
I2S6_TX_ENABLE err=0x0
I2S6_TX_WRITE err=0x0 bytes=1024 frames=256
I2S6_TX_OK frames=256 bytes=1024
I2S6_RX_ENABLE err=0x0
I2S6_RX_READ err=0x0 bytes=1024 frames=256 w0=0x0000 w1=0x0000 w2=0x0000 w3=0x0000
I2S6_RX_OK bytes=1024
I2S6_TX_DISABLE err=0x0
I2S6_RX_DISABLE err=0x0
I2S6_DEL err=0x0
I2S6_DONE
```
RX native = init+enable+read-call lines exactly as shown: the
read succeeds with silence zeros because the engine RX seam has
no stimulus pushed (`receive_input` default). That is the
documented native behaviour, not captured audio — see the FE
recipe for the mic stimulus seam.

TWAI (0 exceptions, 0 task-WDT):
```text
TWAI6_BOOT
TWAI6_NEW err=0x0
TWAI6_CB_REG err=0x0
TWAI6_ENABLE err=0x0
TWAI6_TX err=0x0 id=0x123 len=20 dlc=11 fdf=1
TWAI6_TX_WAIT err=0x0 tx_cb=1
TWAI6_RX_WAIT taken=1 rx_cb=1
TWAI6_RX id=0x123 len=20 dlc=11 fdf=1 data=05080b0e1114171a
TWAI6_RX_OK id=0x123 len=20
TWAI6_DISABLE err=0x0
TWAI6_DEL err=0x0
TWAI6_DONE
```
Native proof = node enable/TX/RX via the CLI engine `TwaiFd`
registers with internal loopback self-reception (id + DLC-data
round-trip, payload `05 08 0b 0e 11 14 17 1a…` = `i*3+5`). The
wasm can-dispatch arm for S31 does not exist yet (per the c5-can
lane note), so no board-peer TX/RX is proven here — follow-up
lane below.

PARLIO (deterministic on 2 boots; last guest line `PARLIO6_ENABLE`,
then task-WDT dumps at guest 5064 ms / 10064 ms with main spinning;
no `PARLIO_TX` line ever prints):
```text
PARLIO_START
PARLIO6_BOOT
PARLIO_NEW:0
PARLIO6_NEW err=0x0
PARLIO6_CB_REG err=0x0
PARLIO_EN:0
PARLIO6_ENABLE err=0x0
```
Engine stderr on the same boot: 1 unmodelled storage register
(`0x20587098=0x3`) and refused accesses dominated by
`0x2038e024x1597584164` — ST (TX_READY) reads spinning at
1.59 billion. Mechanism (IDF v6.1 `parlio_tx.c`):
`parlio_tx_do_transaction` (called synchronously from
`parlio_tx_unit_transmit` when the FSM starts the transaction)
does `gdma_start(...)` at :537 then spins
`while (parlio_ll_tx_is_ready(hal->regs) == false);` at :539
waiting for DMA-staged FIFO data. On the S31 engine the AXI-GDMA
in-trigger for PARLIO is not wired (parlio.rs deferred seam), so
the FIFO never stages and TX_READY never sets; additionally the
driver disables the TX core clock before that spin and the
engine model gates the whole PARLIO register file (ST reads
refused-zero, hence the refused count). This is the same hang
signature as the blocked C5 cell in FE `esp32sim-parlio.spec.js`
(`PARLIO_NEW:0`/`PARLIO_EN:0` then transmit never returns). Not
guest-fixable: no IDF PARLIO TX mode bypasses GDMA staging.
Engine follow-up: wire PARLIO as an AHB-GDMA in-trigger on
`S31Bus` (the I2S trigger pattern) so `gdma_start` actually fills
the TX FIFO; then this committed bin should complete unchanged.

**Follow-up (2026-12-15, branch `agent/s31-parlio-gdma`): FIXED.**
PARLIO TX DMA staging is wired on the AXI-GDMA (not AHB): S31 puts
PARLIO0 on the AXI bus at trigger 3
(`SOC_GDMA_TRIG_PERIPH_PARLIO0`, IDF v6.1 esp_hal_dma/esp32s31
`gdma_channel.h:30,62`; the driver allocates `gdma_new_axi_channel`,
`parlio_priv.h:94`, connects `GDMA_TRIG_PERIPH_PARLIO` 0,
`parlio_tx.c:145-146`). `S31Bus::stage_parlio_dma` gathers the
trigger-3 OUT chain into the TX FIFO at AXI-GDMA writes (65535-byte
FIFO cap, OUT_DSCR_ERR on overflow — the C6 `stage_parlio_dma`
semantics), and TX_EOF_GEN_SEL=1 (DMA-EOF, which S31 supports,
`parlio_ll_s31.h:30`; driver `parlio_tx.c:524`) completes over the
staged FIFO. Config/status accesses are now served with the TX
clock gated — the driver gates it around `gdma_start`
(`parlio_tx.c:501-557`: FIFO reset :504, TX_READY spin :539,
TX_START :541, clock re-enable :543) — with `clock_hz` still
blocking completion while gated. Hermetic proof:
`parlio_tx_dma_stages_fifo_and_eofs_in_dma_eof_mode` (pre-fix FAIL
verbatim: `left: [] right: [165, 60, 255, 0]` — FIFO never staged;
post-fix PASS) + `unrelated_axi_channel_does_not_stage_parlio`.
Native proof: this committed bin, unchanged, boots to completion
(full stdout `s31-parlio-boot-post.stdout.txt` beside this README;
0 exceptions, no refused ST reads):
```text
PARLIO_TX:0
PARLIO6_TX err=0x0 bytes=4 bits=32 data=a53cff00
PARLIO6_TX_OK
PARLIO_WAIT:0
PARLIO6_WAIT err=0x0 cb=1
PARLIO6_DISABLE err=0x0
PARLIO6_DEL err=0x0
PARLIO_DONE
PARLIO6_DONE
```
`cargo test --release -p esp32s31 --lib`: 339 passed;
`cargo clippy --release -p esp32s31 --all-targets -- -D warnings`:
clean. The FE recipe below is ungated by this fix (cell can assert
`PARLIO_DONE`); RX stays storage-only as before.

Guest fixes during the lane (both guest-side, no engine changes):
1. TWAI: first boot already looped the frame back
   (`TWAI6_RX … dlc=11 data=05080b0e…`) but printed `len=64`
   (the caller capacity handed to `twai_node_receive_from_isr`)
   and the `TWAI6_RX_OK` memcmp gate compared against that
   capacity, so RX_OK did not print. Fixed to derive payload
   length from the FD DLC (`twaifd_dlc2len`); rebuild + boot
   then PASS verbatim above. An earlier TWAI compile also failed
   `-Werror=format` on the fdf field (`PRIu32` vs int) — fixed
   with an explicit cast.
2. None for I2S/PARLIO (first builds compiled; PARLIO hang is
   the engine seam above, root-caused in the driver source).

## FE copies (uncommitted; main lane commits)

| FE path (`OpenHW-studio-frontend/public/firmware/`) | sha256 | == engine merged |
|---|---|---|
| `esp32s31-i2s-fixture.bin` | `4f6cc5b0…3bbb9b` | `s31-i2s-merged.bin` ✓ |
| `esp32s31-twai-fixture.bin` | `2a61e2ad…c9c14e` | `s31-twai-merged.bin` ✓ |
| `esp32s31-parlio-fixture.bin` | `6e0a4167…a205b92b3cf9` | `s31-parlio-merged.bin` ✓ |

Plus uncommitted draft `esp32s31-fixtures6-NOTICE.txt` beside
them (same format as the fixtures5 NOTICE, full shas + the
PARLIO/TWAI-dispatch caveats). Full sha256s:
i2s merged `4f6cc5b04cbc343d97d47c4d69a3d35c91fe62ae3349170ed9224fd87e3bbb9b`,
twai merged `2a61e2ade17c899802ef7c566b5fc7b46fb30273b76712c1b89cd2df10c9c14e`,
parlio merged `6e0a4167572065e41a11916621fe96a1cd564380dbeefd20dfcae205b92b3cf9`.

## FE-cell recipes (for sweep lanes post-build)

Common shape: machine ESP32-S31, ROM `esp32s31_rev0_rom.elf`,
console UART0, merged asset at offset 0
(`esp32s31-<fix>-fixture.bin`), flash 2 MiB, board `none` unless
the circuit below applies.

- **I2S** (candidate `esp32sim-i2s-s31`): TX proof needs no board
  stimulus — assert `I2S6_TX_WRITE err=0x0 bytes=1024 frames=256`,
  `I2S6_TX_OK frames=256`, `I2S6_DONE`. RX stimulus recipe: a mic /
  audio-feed component wired to DIN GPIO5 feeding the engine RX
  seam (`soc.rs i2s_input()` → `I2s::rx_input`, the same seam the
  other chips' mic stimulus / `--mic-wav` feed), or an audio
  source component; then assert `I2S6_RX_READ err=0x0 bytes=1024`
  with `w0..w3` non-zero (natively they are the silence zeros
  shown above). Optional TX observation: audio-sink/analyser
  component on BCLK GPIO2 / WS GPIO3 / DOUT GPIO4.
- **TWAI-FD** (candidate `esp32sim-twai-s31`): assert
  `TWAI6_ENABLE err=0x0`, `TWAI6_TX_WAIT err=0x0 tx_cb=1`,
  `TWAI6_RX_WAIT taken=1 rx_cb=1`,
  `TWAI6_RX id=0x123 len=20 dlc=11 fdf=1 data=05080b0e1114171a`,
  `TWAI6_RX_OK`, `TWAI6_DONE` — all proven natively via internal
  loopback, no board peer needed. **Follow-up lane (FE/wasm
  dispatch):** the S31 arm of the host can-dispatch does not
  exist yet (intentionally absent per the c5-can lane note);
  wiring `TwaiS31.fd.take_tx()`/`receive()` through the dispatch
  ABI (the C5 `TwaiFd` pattern) would let a board CAN-peer
  component answer on TX GPIO4 / drive RX GPIO5. Note a loopback
  guest frame by design never reaches `take_tx` (bus.rs test), so
  a peer-proof variant needs a normal-mode (non-loopback) guest
  or a second node — do not assert wire TX from this bin.
- **PARLIO** (candidate `esp32sim-parlio-s31`, gated): do **not**
  assert `PARLIO_DONE`/`PARLIO6_DONE` on S31 FE yet — the cell
  will hang after `PARLIO_EN:0` exactly like the blocked C5 cell
  until the engine AHB-GDMA in-trigger for PARLIO lands (analysis
  above). Once that seam exists, this committed bin needs no
  rebuild: assert the C6 vocabulary `PARLIO_START`,
  `PARLIO_NEW:0`, `PARLIO_EN:0`, `PARLIO_TX:0`, `PARLIO_WAIT:0`,
  `PARLIO_DONE` (+ `PARLIO6_TX_OK`/`PARLIO6_WAIT`/`PARLIO6_DONE`),
  with a logic-analyser / display component on GPIO4..13
  observing the `{0xA5,0x3C,0xFF,0x00}` byte stream at 8-bit
  width. RX: TX-only this lane; an RX fixture needs the engine
  RX-unit model first (registers are storage only today), then
  a `parlio_rx` guest (IDF `parlio_rx` example shape: RX unit +
  GDMA in, pulse/analyser source on the data pins).

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> agent/s31-fixtures6   # or reuse this worktree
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
ONLY=s31-i2s    sh tools/build-s31-fixtures6.sh
ONLY=s31-twai   sh tools/build-s31-fixtures6.sh
ONLY=s31-parlio sh tools/build-s31-fixtures6.sh
# 3. CLI (worktree-local target) + boots:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bin esp32sim-s31
cp <FE>/public/firmware/esp32s31_rev0_rom.elf .tmp-vitest/
./.tmp-vitest/cargo-target/release/esp32sim-s31 \
  --flash-image esp32s31/firmware/s31-i2s-merged.bin --boot rom \
  --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0 --no-dump --max-seconds 15
# (twai/parlio identical with their merged bins)
# 4. Baseline check:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo test -p esp32s31 --lib    # 336 passed here
```

## Verification (this lane)

- `sh -n tools/build-s31-fixtures6.sh` clean; 4 merges each
  verified `flasher_args.json` offsets 0x2000/0x8000/0x10000
  before merging.
- Boots: I2S + TWAI reached their `*_DONE` tokens from the
  committed merged binaries, 0 exceptions / 0 task-WDT (verbatim
  above). PARLIO deterministic PARTIAL x2 boots (same last token
  `PARLIO6_ENABLE`, driver-source root cause above); full stdout
  beside this README.
- `cargo test -p esp32s31 --lib` (worktree-local target, JOBS=2):
  **336 passed, 0 failed** (no engine files changed; count grew
  334→336 via `md` advances since fixtures#5).
- FE copies sha256-verified equal to the engine merged bins;
  left uncommitted in the FE tree with a NOTICE draft.
- Scratch confined to `<worktree>/.tmp-vitest/` and deleted whole
  at lane end (IDF fetch tree, project dirs, logs after copying
  boots, ROM copy, cargo target). Tree clean after commit
  (firmware bins force-added past the `*.bin` ignore, as with
  fixtures#2–#5).
