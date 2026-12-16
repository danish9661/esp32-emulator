# ESP32-C61 ADC continuous (DIGI/DMA) fixture — built + native-booted PASS

Branch `agent/c61-adccont-fixture` (base `md` @ `3960a930`). New IDF
guest `tools/c61-adccont/` + build script `tools/build-c61-adccont.sh`
+ merged/app bins in `esp32c61/firmware/`, booted natively seeded
(`--adc-raw 1=1234`) and unseeded. **Continuous verdict: PASS both
boots** — first DMA frame delivered (`bytes=256`, `valid=64`), guest
reaches `C61_ADC_DONE`, 0 exceptions. No engine files changed.

## Existing-guest check (why a new guest)

`tools/c61-core/main/main.c` `stage_adc()` (lines 90-118) proves ADC
**one-shot only**: `adc_oneshot_new_unit` + `ADC_CHANNEL_0` (GPIO1,
atten DB_12) ×3 reads + delete. There is no `adc_continuous` stage in
that guest, so the deliverable is a new dedicated guest, not
boot-proofing of an existing stage. (That is also why the c61-core
9-lane FEATURES row shows one-shot ✅ / continuous ⏳.)

## S31 precedent this guest mirrors

`tools/s31-adc/main/main.c` (fixtures#4, `docs/evidence/s31-fixtures4/`):
one-shot ADC1_CH0 ×3 + delete unit, then continuous 1-pattern
20 kHz TYPE1-request, 256-byte conv frames, ≤8 reads × 500 ms,
cumulative `ADC_DIGI_STATS samples=… valid=… min=… max=… sum=…`.
Its native continuous was drain-blocked at the time (8×
`ADC_CONT_READ err=0x107 bytes=0`); the FE cell later passed after
the S31 drain fix (repin-19, `esp32sim-s31-fixtures4.spec.js` ADC
cell: `bytes=256`, `STATS valid=64 min=max=1234 sum=78976`).
This C61 guest keeps that proven shape and token format (prefix
`C61_`, plus `eof=` — see Tokens). C61 continuous passes natively
on the first build because it rides the cloned C6 DIGI path
(below), not the S31 LP-GDMA path.

## Engine contract (verified first, IDF v5.5.4 headers)

- **Channel map** (`soc/esp32c61/include/soc/adc_channel.h:8-19`):
  ADC1_CH0=GPIO1, CH1=GPIO3, CH2=GPIO4, CH3=GPIO5. (The lane brief's
  example "ADC1 ch2 GPIO3" does not exist on C61; CH1=GPIO3.)
  Guest uses **CH0=GPIO1**: mirrors the S31 continuous guest
  (ADC1_CH0) and the c61-core one-shot stage (CH0/GPIO1, already
  LIVE), and GPIO1 is not a boot-strap pad (straps GPIO3/4/8/9,
  `esp32c61/src/periph.rs` `STRAP_PINS`), so a later FE stimulus on
  GPIO1 cannot flip the reset strap word. GPIO1 is in the FE
  runner's C61 `adcPins [1,3,4,5]` and in the engine `adc_set_raw`
  accept set `{1,3,4,5}` (`esp32c61/src/soc.rs` `adc_set_raw`).
- **Caps** (`soc/soc_caps.h:75-92` esp32c61): 1 ADC unit, 4 channels,
  `SOC_ADC_ATTEN_NUM=4`, `SOC_ADC_DIGI_MAX_BITWIDTH=12`,
  `SOC_ADC_DIGI_RESULT_BYTES=4`, DMA supported. Attenuation is
  therefore **DB_12** for both one-shot and the DIGI pattern (the
  S31 guest's DB_0 was cap-forced there, `ATTEN_NUM=1`; DB_12 also
  matches c61-core one-shot and the proven C3/C6 continuous shape).
  `bit_width = SOC_ADC_DIGI_MAX_BITWIDTH` (=12, non-zero as IDF 5.5
  requires).
- **Model** (`esp32c61/src/periph.rs` `SarAdc::new_c61` →
  `esp-periph/src/sar_adc.rs`): C61 reuses the C6 DIGI layout —
  CTRL `+0x0`, CTRL2 `+0x4` (TIMER_EN/TIMER_TARGET), PATT_TAB
  `+0x18`, DATA `+0x2c`, INT_ENA/RAW/ST/CLR `+0x40..0x4c`,
  DMA_CONF `+0x50` (EOF_NUM [15:0], `apb_saradc_reg.h:667-677`) —
  with the C61 pin table in `adc_pin()` (ch0→GPIO1). Conversions
  paced by TIMER_TARGET pack type2 words (C61/C6 branch at
  `sar_adc.rs` digi_emit: channel [16:13], no unit field → guest
  parses `unit=0`) into a 16-word FIFO; the bus drains it into the
  GDMA IN channel of trigger 8 (`GDMA_TRIG_PERIPH_ADC0`,
  `esp32c61/src/bus.rs` `adc_dma_step`), framed by EOF_NUM
  (`digi_eof_num()`). Frame/EOF semantics per
  `esp_adc/adc_continuous.h` ("each time driver sees an interrupt
  event, one Conversion Frame is generated"): 256-byte frame =
  64 results of 4 bytes.
- **Native stimulus**: CLI `--adc-raw 1=1234` seam, same approach
  as the S31 native boot (`--adc-raw 42=1234`): a seeded count is
  what the guest reads back verbatim on both paths. Unseeded, the
  undriven pad converts through the same analog seam (model
  default code 0 observed below) and frames still flow.

## Guest (committed): `tools/c61-adccont/`

`c61_adccont` IDF app, one-shot stage then continuous stage, every
stage continues on error (no abort). Tokens (all newline-terminated,
machine-checkable):

```text
C61_ADC_BOOT
C61_ADC_ONESHOT_UNIT err=0x0
C61_ADC_ONESHOT_CHAN err=0x0
C61_ADC_ONESHOT i=<0..2> err=… raw=…
C61_ADC_ONESHOT_DEL err=…
C61_ADC_CONT_NEW err=…            (max_store_buf_size=1024, conv_frame_size=256)
C61_ADC_CONT_CFG err=…            (1 pattern: atten DB_12, CH0, UNIT_1, bw=MAX; 20 kHz; SINGLE_UNIT_1; TYPE1 requested)
C61_ADC_CONT_START err=…
C61_ADC_CONT_READ i=… err=… bytes=…
C61_ADC_DIGI_PARSE err=… n=…
C61_ADC_DIGI_SAMPLE j=<0..3> unit=… chan=… raw=… valid=…
C61_ADC_DIGI_STATS samples=… valid=… min=… max=… sum=… eof=…
C61_ADC_CONT_STOP err=…
C61_ADC_CONT_DEINIT err=…
C61_ADC_DONE
```

`eof=` counts successful `adc_continuous_read` returns (one return
== one conversion frame == one EOF_NUM boundary delivered to the
driver pool). Like the S31 guest, the read loop stops once
`total >= 16`, i.e. after the first 64-result frame — this is a
first-frame proof by design, so `eof=1` is the expected terminal
value, while the emulator's own interrupt total (stop line below)
shows interrupts firing throughout the run.

## Build (recipe + SHAs)

```sh
export IDF_PATH=~/esp-idf-v5.5.4   # IDF v5.5.4 checkout at the pin below
. "$IDF_PATH/export.sh"
tools/build-c61-adccont.sh        # pin 735507283d5b2f9fb363a1901172dbd9e847945d (v5.5.4)
```

(Script requires `IDF_PATH` exported from the v5.5.4 checkout at
that pin; it verifies HEAD itself.) Script: owns-copy build under
`.tmp-vitest/projects/c61-adccont` with `ninja -j2`, logs in
`.tmp-vitest/logs/c61-adccont-build.log`, flasher offsets read from
the build's `flasher_args.json` and verified before merge
(**bootloader `0x0`**, partition table `0x8000`, app `0x10000`,
mode `dio`, freq `80m`, size `4MB` — C61 bootloader is at 0x0, not
0x2000), build dir deleted after merge. Gates in-script: disk
abort below 3072 MiB free (re-checked after build); RAM proceeds
only at MemAvailable ≥4096 MiB on two consecutive readings with
PSI memory-full avg10 ≤2 (load1 logged every reading; hard floor
2048 MiB; bounded wait then BLOCKED-env).

Observed first build: disk 6246 → 6391 MiB avail; RAM readings
6060/5765 MiB, load1 17.17/18.35, PSI full avg10 0.04/0.01.

| artifact | sha256 | bytes |
|---|---|---|
| `esp32c61/firmware/c61-adccont.bin` (app) | `5c74d82d09ae5ba569dbeb43f50d0c2fb564d7632663bb87b37ed40cf255c914` | 210720 |
| `esp32c61/firmware/c61-adccont-merged.bin` | `f170d19560144a0ebfd3bb2eb433dd5140532e68ff5355be76db4c8dbbd7621c` | 276256 |
| bootloader (in merged) | `1555eb1995e90170315647818ae714ab8bdcb8ed26ea2a83a1b2ca7f4f772f9e` | — |
| partition table (in merged) | `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820` | — |

## Native boots (the proof)

There is no `esp32sim-c61` bin target at `md` (`cli/Cargo.toml`
bins: `esp32sim`, `-c3`, `-c6`, `-p4`, `-s31`, `-c5`); the
c61-core-proven path is the generic binary with `--chip c61`
(`cli/src/lib.rs` `"c61" | "esp32c61"` arm). Built fresh in this
worktree's scratch target (`CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target`,
`CARGO_BUILD_JOBS=2`, 3m23s; pre-existing unreachable-pattern
warnings only). ROM: FE `public/firmware/esp32c61_rev100_rom.elf`
sha256 `c4ee94d3a8e335da4ef5f30a8a1ebb9691e639f1c773f484e9ba721aa1557c2e`.
A merged-image copy is booted (`--flash-image` is written back at
exit), keeping the committed bins' build hashes.

```sh
cp esp32c61/firmware/c61-adccont-merged.bin .tmp-vitest/boot-flash.bin
<wt>/.tmp-vitest/cargo-target/release/esp32sim --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash.bin --board none --console uart0 \
  --no-dump --adc-raw 1=1234 --max-seconds 15   # seeded boot
# unseeded boot: same command without --adc-raw, fresh copy
```

Full stdout boots committed beside this README
(`c61-adccont-boot-seeded.stdout.txt`,
`c61-adccont-boot-unseeded.stdout.txt`): ROM banner
`ESP-ROM:esp32c61-eco3-20250228`, `boot:0xf (SPI_FAST_FLASH_BOOT)`,
2nd-stage bootloader (IDF v5.5.4, DIO 80MHz 4MB, app at 0x10000) →
guest. Seeded guest lines verbatim:

```text
C61_ADC_BOOT
C61_ADC_ONESHOT_UNIT err=0x0
C61_ADC_ONESHOT_CHAN err=0x0
C61_ADC_ONESHOT i=0 err=0x0 raw=1234
C61_ADC_ONESHOT i=1 err=0x0 raw=1234
C61_ADC_ONESHOT i=2 err=0x0 raw=1234
C61_ADC_ONESHOT_DEL err=0x0
C61_ADC_CONT_NEW err=0x0
C61_ADC_CONT_CFG err=0x0
C61_ADC_CONT_START err=0x0
C61_ADC_CONT_READ i=0 err=0x0 bytes=256
C61_ADC_DIGI_PARSE err=0x0 n=64
C61_ADC_DIGI_SAMPLE j=0 unit=0 chan=0 raw=1234 valid=1
C61_ADC_DIGI_SAMPLE j=1 unit=0 chan=0 raw=1234 valid=1
C61_ADC_DIGI_SAMPLE j=2 unit=0 chan=0 raw=1234 valid=1
C61_ADC_DIGI_SAMPLE j=3 unit=0 chan=0 raw=1234 valid=1
C61_ADC_DIGI_STATS samples=64 valid=64 min=1234 max=1234 sum=78976 eof=1
C61_ADC_CONT_STOP err=0x0
C61_ADC_CONT_DEINIT err=0x0
C61_ADC_DONE
```

Stop line (seeded): `[emu] stop: Halted — 2400000000 insns …
emulated 15.000s (2400000000 cycles); 0 exceptions, 1522 interrupts`.

Unseeded (floating pad) differs only in codes:
`C61_ADC_ONESHOT … raw=0` ×3 and
`C61_ADC_DIGI_STATS samples=64 valid=64 min=0 max=0 sum=0 eof=1`,
same `bytes=256` first frame, `C61_ADC_DONE`, 0 exceptions,
1522 interrupts. The DIGI→GDMA→driver-pool drain, EOF framing and
parse all complete natively on C61 — no pinpoint needed.

## Environment gates (observed values)

Lane rule: heavy phases only at MemAvailable ≥4096 MiB on two
readings + PSI full avg10 ≤2 (load1 guidance ≤12 — every launch
below exceeded it under parallel-lane load and proceeded on
memory+PSI, load reported honestly).

- Spawn: MemAvailable 3980864 kB (~3887 MiB), load1 21.40, PSI
  full avg10 0.00, disk 7.7G avail → poll (45 s intervals).
- IDF build gate pass (polls 4-5): 7815/7532 MiB, load1
  17.26/15.85, PSI 0.04/0.14. In-script readings above; disk
  6246→6391 MiB.
- Cargo build gate pass: 4752/6123 MiB (two readings 45 s apart),
  load1 17.26/15.03, PSI 1.05/0.01, disk 6465 MiB.
- Seeded boot readings: 6670 then 5135 MiB (10 s apart), load1
  ~16.9/17.5, PSI 0.32. Unseeded boot: 5903 MiB, PSI 0.10.
- CARGO_BUILD_JOBS=2 and `ninja -j2` throughout; all scratch under
  `<wt>/.tmp-vitest/` (IDF project copy, cargo target, boot flash
  copies), deleted at lane end.

## FE cell recipe (for the FE lane — copy left uncommitted)

Uncommitted copy: FE `public/firmware/esp32c61-adccont-fixture.bin`
= engine `esp32c61/firmware/c61-adccont-merged.bin`, sha256
`f170d195…7621c` (identical, verified). Mirror the S31 fixtures#4
FE ADC cell (`esp32sim-s31-fixtures4.spec.js`):

- Machine `esp32c61`, ROM `esp32c61_rev100_rom.elf`
  (`c4ee94d3…c2e`), merged asset at offset 0
  (`/firmware/esp32c61-adccont-fixture.bin`), flash 4 MiB,
  board `esp32c61` (bare module, `flashMb=4`, `adcPins [1,3,4,5]`
  in the runner CHIP_CONFIG).
- Stimulus (deterministic tier): bridge-probe first —
  `esp32sim_bridge_adc_set(emu, 1, 1234)` rc=0 (GPIO1 is in
  `adcPins`, so `adcGpio` admits it) — then boot. Expect verbatim:
  `C61_ADC_ONESHOT … raw=1234` ×3, `C61_ADC_CONT_READ i=0 err=0x0
  bytes=256`, `C61_ADC_DIGI_PARSE err=0x0 n=64`,
  `C61_ADC_DIGI_SAMPLE j=0 unit=0 chan=0 raw=1234 valid=1`,
  `C61_ADC_DIGI_STATS samples=64 valid=64 min=1234 max=1234
  sum=78976 eof=1`, `C61_ADC_CONT_STOP/DEINIT err=0x0`,
  `C61_ADC_DONE`.
- Stimulus (pot tier, optional): wire `openhw-potentiometer`
  SIG→GPIO1, 3V3→pot:1, GND→pot:2 (S31-cell shape; GPIO1 is
  non-strap so the pot cannot disturb boot mode) and pump
  `esp32sim_bridge_adc_set(emu, 1, raw)` per tick. If the pot
  calibration reproduces 1234, assert the exact tokens above;
  otherwise assert the invariant tier: `bytes=256`, `n=64`,
  `valid=64`, `eof=1`, `unit=0 chan=0`, `min==max==first raw`,
  `sum == 64*raw`, samples inside the proven mid-rail band
  800..3200. Do not assert `raw=1234` from an uncalibrated pot.
- Unseeded baseline (no stimulus): `raw=0` one-shot ×3 and
  `STATS … valid=64 min=0 max=0 sum=0 eof=1` (native-proven above).

## Verification

- `sh -n tools/build-c61-adccont.sh` clean; build script verifies
  the IDF pin and every merged offset from `flasher_args.json`
  before merging (printed `flasher_args offsets OK: bootloader
  0x0 partition-table 0x8000 app 0x10000`), SHA-256 of
  app/bootloader/ptable/merged printed per build.
- Native boots: seeded and unseeded both reach `C61_ADC_DONE`
  from the committed merged bin, 0 exceptions each (verbatim
  above; full stdout beside this README).
- No engine (`esp32c61/`, `esp-periph/`, `cli/`) files changed —
  this lane is guest + build script + bins + evidence only
  (`git status` clean outside those paths after commit).
- Scratch confined to `<wt>/.tmp-vitest/` during the lane and
  deleted whole at the end; the committed tree carries only
  `tools/c61-adccont/`, `tools/build-c61-adccont.sh`,
  `esp32c61/firmware/c61-adccont{,-merged}.bin` (force-added past
  the `*.bin` ignore, as with prior fixture bins) and this
  evidence dir.
