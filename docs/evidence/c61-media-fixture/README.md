# ESP32-C61 media IDF fixtures — I2S (BLOCKED-engine) + SD-over-SPI + USB Serial/JTAG

Branch `agent/c61-media-fixtures` (base `md` `1b77f798`, the repin-24
pick). Three IDF v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`,
target `esp32c61`) guests in `tools/c61-{i2s,sdspi,usj}/`, built by
`tools/build-c61-media-fixtures.sh` (generalizes the c61-core script)
into `esp32c61/firmware/c61-{i2s,sdspi,usj}{,-merged}.bin`. Guest
tokens match the FE spec bodies in
`tests/e2e/esp32sim-c61-media.spec.js` exactly (that spec is the
contract; its header recipes pin the sample rates and pins below).

| Fixture | Built | Native boot verdict |
|---|---|---|
| `c61-usj` | yes | **PASS** — all spec tokens, payload on slot 0 under `--console both` |
| `c61-sdspi` | yes | **PASS-init (native ceiling)** — dialogue completes cleanly, `SD_BAD:9999` verbatim (no card natively; the FE sd-card cell proves sectors) |
| `c61-i2s` | yes | **BLOCKED-engine** — IDF init/enable PASS, TX write + RX read both `err=0x107` timeout: C61 GDMA v2 register layout is not modelled (filed below, no engine edits in this lane) |

No FE spec, FEATURES, or push changes in this lane. FE copies of the
merged images are placed uncommitted (below) for the main lane.

## Environment and gates (observed values)

- Worktree `wt-esp32-c61media` created from `md` `1b77f798`.
- Disk: 10478 MiB free at lane start; in-script gate (abort <6144 MiB,
  re-checked after every fixture) read 10304→10290 (i2s),
  10298→10256 (sdspi), 10257→9893 MiB (usj); 11351 MiB after the CLI
  build (sibling lanes freed space meanwhile; never below 6 GiB).
- RAM (lane rule: launch at MemAvailable ≥4096 MiB on two readings
  with PSI memory full avg10 ≤2; load1 ≤12 is guidance only and does
  not block a launch meeting the memory gates; pause new phases
  below 3072 MiB): lane start 4560 MiB, PSI full avg10 0.00, load1
  26.09 (sibling storm, reported honestly). Build gates passed at
  5427/4114 MiB PSI 0.14/0.05 (i2s), 4192/4223 PSI 0.17/0.06 (sdspi);
  the usj gate waited through 3601/3506/3858 MiB readings and passed
  at 6008/6295 PSI 0.72/0.38. A later dip to 2170 MiB paused the CLI
  build until 5588/4938 MiB PSI 0.06/0.02. Boot gate 4966/4603 MiB
  PSI 0.01. Load1 stayed 23–31 throughout (sibling storms).
- IDF: local tree `~/esp-idf-v5.5.4` (HEAD verified against the pin),
  built out-of-tree in this worktree's `.tmp-vitest/projects/`
  (deleted after each merge); `ninja -j2`. ROM:
  `esp32c61_rev100_rom.elf` from the FE checkout, sha256
  `c4ee94d3a8e335da4ef5f30a8a1ebb9691e639f1c773f484e9ba721aa1557c2e`.
- CLI: built worktree-local (`CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target`,
  `CARGO_BUILD_JOBS=2`, 4m02s, 1.5 GiB max RSS) — the main-tree binary
  (21:36) predates the C61 boot-chain fix `864f1210`, so it was not used.
- Merged offsets read from each build's `flasher_args.json` (verified
  present before merging): **bootloader `0x0`**, partition table
  `0x8000`, app `0x10000`, mode `dio`, freq `80m`, size `4MB`; esptool
  merge spelling probed (`merge_bin` underscore on this toolchain).
  Bootloader `1555eb19…` and partition table `7f00b6c0…` on every
  build (same pins as c61-core).

## Build recipe (reproduce)

```
. ~/esp-idf-v5.5.4/export.sh
tools/build-c61-media-fixtures.sh            # all three
ONLY=c61-i2s tools/build-c61-media-fixtures.sh   # one fixture
```

## Guests and FE-cell mapping

### `tools/c61-i2s/` (`c61_i2s`) — one bin, TX stage then RX stage

FE cells `i2s-tx` (MAX98357 on BCK4/WS5/DOUT6) and `i2s-rx` (INMP441
on BCK4/WS5/SD6) load the same `esp32c61-i2s-fixture.bin`. The stages
are sequential simplex `i2s_std` channels (not one duplex channel)
because GPIO6 is DOUT on the TX board and DIN on the RX board and
the FE recipes use different rates; this mirrors the s31-i2s
fixture's TX-then-RX boot order.

- TX: master 44.1 kHz/16-bit/stereo, Philips slots, BCK=GPIO4
  WS=GPIO5 DOUT=GPIO6; 16×64-byte writes. Tokens (FE body asserts
  `I2S_READY`, `NEW:1`, `INIT:1`, `EN:1`, `I2S_FRAMES_SENT`; header
  recipe also `W:64`): `I2S_READY`, `NEW:%d`, `INIT:%d`, `EN:%d`,
  `W:%d`, `I2S_FRAMES_SENT` (the last two only on a fully successful
  write loop), plus `C61I_TX_* err=0x…` detail lines.
- RX: master 16 kHz/16-bit/stereo, `dma_desc_num=6`/`dma_frame_num=64`,
  BCK=GPIO4 WS=GPIO5 DIN=GPIO6, slot mask both. Reads repeatedly and
  scans a sliding window (7-word tail carried across reads) for the
  mic idle pattern `4660,-2345,22136,4369,-30000,30000,-1,1`
  (0x1234/0xf6d7/0x5678/0x1111/-30000/30000/-1/1). Tokens:
  `MIC_RX_READY`, `MIC_NEW:%d`, `MIC_INIT:%d`, `MIC_EN:%d`,
  `MIC_RX_OK:<PATTERN>` on an exact match, plus `C61I_RX_FIRST8:`
  verbatim on the first data read and a bounded 120-attempt scan
  (`C61I_RX_NOMATCH`) so a native silence boot still terminates.

Native verdict: **BLOCKED-engine** (see fault below). Init/enable of
both stages return `err=0x0`; the TX write and every RX read time out
(`err=0x107`), so `I2S_FRAMES_SENT` / `MIC_RX_OK:` are correctly
absent — the FE live bodies will fail the same way on this pin until
the engine GDMA layout fault is fixed and repinned. Do not wire the
FE cells green on this binary.

### `tools/c61-sdspi/` (`c61_sdspi`)

Raw SD dialogue on GP-SPI2_HOST (SPI2_HOST), manual CS GPIO8 held
across each whole CMD24/CMD17 frame (the engine slave's `sd_exec`
state machine discards a partial CMD24 block at CS release,
`wasm/src/host_bridge.rs` `cs_released`). Pins are the C61 GP-SPI2
native set (`soc/spi_pins.h`: CLK6 MOSI7 MISO2 CS8) — the spec
recipe's CLK=6/MOSI=7/MISO=2/CS=8. Byte-wise polling transfers
(same reason as c61-core's SPI2 stage: no DMA on this engine)
mirror the proven FE `sdCode`: idle clocks, CMD0 (retry loop),
CMD8, CMD55/CMD41 loop, CMD58, CMD24 write block 1 (bytes `i&0xFF`,
data-response + busy poll), CMD17 read block 1 byte-exact.

Tokens: `SD_READY`, `R0:%X`, `R8:%X`, `R41:%X`, `R58:%X`, `SD_INIT`,
`R24:%X`, `DR:%X`, `SD_WROTE`, `R17:%X`, `TOK:FE` (or `TOK:%02X` on a
non-FE token), `SD_BAD:<n>`, `SD_DONE`, plus `SDSPI_*` detail lines.
FE cell `sdspi` asserts `SD_INIT`, `TOK:FE`, `SD_BAD:0`, `SD_DONE`.

Native verdict: dialogue completes cleanly (0 exceptions); with no
card natively every response reads `0xff` and the guest prints
`TOK:FF` / `SD_BAD:9999` verbatim — the expected native ceiling
(the s31-sdspi fixture boots identically). The FE `openhw-sd-card`
component (kind 5 on hosts 2+3) is the sector proof.

### `tools/c61-usj/` (`c61_usj`)

Register-TX guest at `DR_REG_USB_SERIAL_JTAG_BASE 0x6000F000`
(`reg_base.h:21`; EP1 +0x0, EP1_CONF +0x4 WR_DONE bit0/DATA_FREE
bit1, INT_RAW +0x8 IN_EMPTY bit3, INT_ENA +0x10, CONF0 +0x18 in
`usb_serial_jtag_reg.h`) — the same offsets as C6/C5/H2 in the FE
usbserial cell, mirroring `tools/s31-usj` token-for-token. Clock
gate first: `PCR_USB_DEVICE_CONF` at `DR_REG_PCR_BASE 0x60096000`
(`reg_base.h:40`) + 0x80 = `0x60096080` (`pcr_reg.h:975-999`:
USB_DEVICE_CLK_EN bit0 default 1, RST_EN bit1, READY bit2 RO);
read/modify/write sets CLK_EN and clears RST_EN (printed as
`USJ_PCR_INIT`/`USJ_PCR`). Then `INT_ENA=(1<<2)|(1<<3)`, `CONF0=1`,
stage `"USJ-HELLO-42"` into EP1, `EP1_CONF=1` (WR_DONE). FE cell
`usj` asserts `C61_USJ_READY`, `USJ_CONF0:00000001`, `USJ_FREE:1`,
`USJ_TXDONE:1`, `USJ_DONE` (recipe also `USJ_RAW:<hex>`).

Native verdict: **PASS** — every token verbatim (below).

## Native boots (the proof)

```
cp esp32c61/firmware/c61-<fix>-merged.bin .tmp-vitest/boot-flash-<fix>.bin
esp32sim --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash-<fix>.bin --board none \
  --console uart0 --max-seconds 30 --exit-on <DONE token>
```

(A copy is booted because `--flash-image` is written back at exit.)
Full stdout committed beside this README
(`c61-<fix>-boot.stdout.txt`, USJ also `-both`). Every boot chain:
`ESP-ROM:esp32c61-eco3-20250228`, `boot:0xf (SPI_FAST_FLASH_BOOT)` →
bootloader (`chip revision: v1.0`, SPI 80MHz DIO 4MB, `Loaded app
from partition at offset 0x10000`) → `cpu_start` (160 MHz) →
`app_main`. 0 exceptions on all four boots.

USJ (`--console uart0`; 63,897,662 insns, 43 interrupts):

```
C61_USJ_READY
USJ_PCR_INIT:00000004
USJ_PCR:00000005
USJ_CONF0:00000001
USJ_FREE:1
USJ_TXDONE:1
USJ_RAW:00000008
USJ_DONE
C61_USJ_DONE
```

USJ (`--console both`): the `USJ-HELLO-42` EP1 payload surfaces once
on serial slot 0 interleaved with UART0 (`USJ-HELLO-42SJ_CONF0:00000001`
verbatim in `c61-usj-boot-both.stdout.txt`) — the console merge
proof, same shape as s31-fixtures7. Assert the uart0 tokens in
cells; treat the both-interleave as transport evidence only.

SD-SPI (25,886,720 insns, 19 interrupts, `[emu] spi2: 16603 transfers`):

```
SD_READY
SDSPI_BUS err=0x0 host=2 clk=6 mosi=7 miso=2
SDSPI_DEV err=0x0 cs=8
R0:FF
SDSPI_CMD0 R1=0xff
R8:FF
SDSPI_CMD8 R1=0xff R7=ffffffff
R41:FF
SDSPI_ACMD41 R1=0xff
R58:FF
SDSPI_CMD58 R1=0xff OCR=ffffffff
SD_INIT
R24:FF
SDSPI_CMD24 R1=0xff
DR:FF
SDSPI_CMD24_DR resp=0xff
SD_WROTE
R17:FF
SDSPI_CMD17 R1=0xff
TOK:FF
SDSPI_TOKEN=0xff
SD_BAD:9999
SDSPI_BAD=9999 init=0 tok=0xff
SD_DONE
```

I2S (4,003,332,156 insns, 2,624 interrupts; exit-on `C61I_DONE`):

```
C61I_BOOT
I2S_READY
C61I_TX_NEW err=0x0 handle=1
NEW:1
C61I_TX_INIT err=0x0
INIT:1
C61I_TX_ENABLE err=0x0
EN:1
C61I_TX_WRITE err=0x107 bytes=0 frames=0
W:0
C61I_TX_DISABLE err=0x0
C61I_TX_DEL err=0x0
MIC_RX_READY
C61I_RX_NEW err=0x0 handle=1
MIC_NEW:1
MIC_INIT:1
C61I_RX_ENABLE err=0x0
MIC_EN:1
C61I_RX_READ attempt=0 err=0x107 bytes=0
MIC_READ:0:0
... (identical timeout on all 120 attempts) ...
C61I_RX_NOMATCH attempts=120 first8_shown=0
C61I_RX_DISABLE err=0x0
C61I_RX_DEL err=0x0
C61I_DONE
```

## Engine fault filed: C61 GDMA v2 layout vs `AhbLayout::C6` clone (I2S BLOCKED)

Report-only in this lane (no engine edits). Mechanism, verified
against the pin tree:

- `esp32c61/src/periph.rs:654,923` mounts the GDMA as
  `GdmaAhb::new(AhbLayout::C6, …)` (AHB v1), while IDF v5.5.4
  declares GDMA version 2 for this chip
  (`soc_caps.h:151 SOC_AHB_GDMA_VERSION 2U`, `:153` 2 pairs/group;
  `esp32c61/C61-DELTA.md:90` already records the clone as deferred).
- The IDF `esp_driver_i2s` (via `esp_gdma`) therefore programs v2
  registers — whole-word `LINK_ADDR` + low LINK control bits
  (`ahb_dma_reg.h`) — which the C6-layout adapter misdecodes, so no
  channel ever becomes `running` with `peri_sel=3`.
- The bus pumps require exactly that binding:
  `esp32c61/src/bus.rs:870` `out_channel_for(3)` (TX) and `:920`
  `in_channel_for(3)` (RX), i.e. `running && peri_sel==3`
  (`esp-periph/src/gdma.rs:130-133`). With no bound channel the
  descriptor chains never walk, OUT_EOF/IN_SUC_EOF never fire, and
  both `i2s_channel_write` and `i2s_channel_read` return
  `ESP_ERR_TIMEOUT (0x107)` — the verbatim guest lines above.
- The engine's native tests stay green because they poke the shared
  channel structs directly (`peri_sel`/`running`/`desc`), bypassing
  the register layout: `cargo test --release -p esp32c61 --test
  i2s_tx --test i2s_rx` on this HEAD: **3 passed** (see Verification).
- Suggested engine-lane fix (not applied here): audit the C61
  `ahb_dma_reg.h` against `AhbLayout::C5` (`esp-periph/src/gdma/ahb.rs`)
  — sampled offsets already match the C5 header exactly
  (`OUT_INT_ENA_CH0 +0x38`, `MISC_CONF +0x64`, `IN_PERI_SEL_CH0 +0xa0`,
  `OUT_PERI_SEL_CH0 +0x100`, `IN_LINK_ADDR_CH0 +0x3ac`,
  `OUT_LINK_ADDR_CH0 +0x3b8`) — verifying LINK bit positions and the
  2-pairs-per-group channel count, then switch `GdmaC61` to the v2
  layout, repin, and re-run this fixture: expected `W:64` +
  `I2S_FRAMES_SENT` (TX cell) and `MIC_RX_OK:4660,-2345,…` (RX cell).

The `W (35) clk: esp_perip_clk_init() has not been implemented yet`
warning appears in all boots including the PASS ones; it is not
causal here.

## Binaries (app / merged, sha256)

| Fixture | app bytes / sha256 | merged bytes / sha256 |
|---|---|---|
| c61-i2s | 204368 `33e378532e1366fbef87056de1ebc6f1b3808b5577bf708faac17b828a1fb73d` | 269904 `941721e4dfbcb58a0973769a16f4829d3e7ba3ff6e8e2cd8036be5f4408963a5` |
| c61-sdspi | 207696 `eb42db2c3af634c2e4f6e41386b100c757111676a524eac5b94126d183a4ee03` | 273232 `5ca700d2d985f1b8e0ddf52302e5c3c978ee61f3766c251ca1477e17ace98ebb` |
| c61-usj | 172912 `95c71a1f01a1830d09e5e60ae78349e406f2766e51263b38f0fe7b6def94e35f` | 238448 `c207839675a0ed4835624a1932cc5a868e39f05b47b22e8a13b2b95cf0ebcbda` |

Engine-side: `esp32c61/firmware/c61-{i2s,sdspi,usj}{,-merged}.bin`
(committed here). FE copies (merged image, **uncommitted** in the FE
checkout for the main lane to commit with its spec cells,
sha256-verified identical to the engine merged bins above):
`public/firmware/esp32c61-{i2s,sdspi,usj}-fixture.bin`. The FE
census regexes match these names (`/i2s/i`, `/sd/i`,
`/(usj|usb[-_]?serial)/i` against `c61` names), which un-skips the
spec bodies: `usj` should go live-green on this pin, `sdspi` needs
the sd-card component cell, and `i2s-tx`/`i2s-rx` stay red until the
GDMA v2 engine fix + repin above.

## Verification

- Builds: 3 successful merges, `flasher_args.json` offsets verified
  per build (bootloader `0x0` / ptable `0x8000` / app `0x10000`).
- Native boots: USJ PASS (all tokens + `--console both` payload),
  SD-SPI clean completion at the native ceiling (`SD_BAD:9999`),
  I2S BLOCKED-engine (`err=0x107` TX/RX, filed above) — 0 exceptions
  on every boot; full stdout beside this README.
- `cargo test --release -p esp32c61 --test i2s_tx --test i2s_rx`
  (scratch target, jobs=2): **3 passed, 0 failed** — confirms the
  register-struct-level I2S model works and isolates the fault to
  the GDMA register-layout adapter.
- Scratch (IDF build copies, cargo target, boot flash copies) lived
  only under this worktree's `.tmp-vitest/` and is deleted at lane end.
