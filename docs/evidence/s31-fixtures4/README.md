# ESP32-S31 FIXEDBIN stimulus fixtures #4 — temperature + ADC (built + native-booted, resume lane)

Branch `agent/s31-fixtures4` (tip `3bf6672c`; sources lane base
`25ce5aa0`). Sources lane (abd2b359 / 3bf6672c): guest sources + build
script + this evidence only, builds BLOCKED-disk. **Resume lane
(2026-12-15, this update)**: disk gate met (~19G free), IDF v6.1
shallow-fetched into this worktree's scratch only, both fixtures built
(`ninja -j2`), merged, and booted natively with a CLI built from this
worktree (shared target, `CARGO_BUILD_JOBS=2`); temp additionally
booted seeded via a new ignored harness test. One guest fix applied
(ADC continuous attenuation, below). No engine files changed
(`cargo test -p esp32s31 --lib`: 326 passed). Scratch (IDF fetch tree,
project dirs, logs, ROM copy) deleted at lane end; bins + boot serials
committed here and in `esp32s31/firmware/`.

## Environment and gates (observed values)

Sources lane: disk 4.5G→2.9G free, avail stayed 2957–3036 MiB below the
3277 MiB (3.2G) gate → builds not started; IDF scratch (679M) deleted,
volume back to 3.3G. RAM gate would have passed; disk was binding.

Resume lane (2026-12-15): disk **18114 MiB avail at worktree creation**
(`df -P`, 19G `df -h`), 16913–17211 MiB across the build script's
per-fixture disk gates (≥3277 MiB), **17228 MiB after scratch cleanup**
(other lanes active throughout; the volume moved both ways). Script
RAM gate ≥5120 MiB bounded 20 min: temp build 5901 MiB, ADC builds
8133 / 7436 MiB, no waits needed inside the script. Lane memory rule
(launch heavy phases at MemAvailable ≥4096 MiB on two readings,
load1 ≤12, PSI full avg10 ≤2): temp build waited out load1 15.52/14.16
polls, launched at 5829/5881 MiB load1 ≤11.65 PSI 0.00; ADC build at
4747/8100 MiB; CLI cargo at 5766/5823 MiB load1 ≤8.82; seeded-temp test
at 9247/8743 MiB; lib test at 8957/10246 MiB; clippy at 5706/8645 MiB.
IDF: shallow fetch of pin `fff9895c82d744c7237be8847347bdd1b07c6643`
(v6.1, same as fixtures#2/#3) + submodules into
`.tmp-vitest/idf-src` only (678M, HEAD verified `fff9895c…`), deleted
again at lane end. Toolchain in `~/.espressif` verified first, reused:
`riscv32-esp-elf-gcc` esp-15.2.0_20251204, python env
`idf6.1_py3.14_env` (Python 3.14.7), gdb under
`riscv32-esp-elf-gdb/17.1_20260402`; manual env per the fixtures#3
resume lane (`export.sh` bypassed). ROM for boots:
`esp32s31_rev0_rom.elf` sha256
`a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`
(sperte `.tmp-vitest/esp-roms/` copy; `~/.espressif/tools/esp-rom-elfs/20260528/`
copy identical).

## Engine contracts the guests are written against (verify-first, pin tree)

- **TSENS** (`esp32s31/src/analog_sensors.rs` TsensS31): base
  `0x20818000`, CTRL OUT[7:0] / READY bit8 / INT_EN bit12 / POWER_UP
  bit22 / CLK_DIV default 6, INT_RAW bit0 on POWER_UP rising edge.
  READY asserts only when POWER_UP is set **and a host temperature was
  seeded** (`SocBus::temp_set`, `soc.rs:1301`); unseeded reads raw=0,
  ready=0 forever. Transfer factors sourced for S31 itself:
  `components/esp_hal_ana_conv/esp32s31/include/hal/temperature_sensor_ll.h:37-39`
  = 0.4386 / 27.88 / 20.52 (re-verified at the pin this lane).
  `SOC_TEMP_SENSOR_SUPPORTED=1`
  (`soc/esp32s31/include/soc/soc_caps.h:53`), so `esp_driver_tsens`
  builds for this target at the pin.
- **Seams**: wasm `esp32sim_bridge_temp_set(emu, millidegrees)`
  (`wasm/src/host_bridge.rs:1851`, rc 0; S31 rc=0 asserted at :4215) and
  `esp32sim_bridge_adc_set(emu, pin, raw)` (`host_bridge.rs:1819`).
  Native CLI: `--adc-raw PIN=N` **exists** (`cli/src/lib.rs:336`, `raw ≤ 4095`
  enforced) but there is **no temp flag** — native temp boots prove the
  unseeded baseline only; the seeded path is bridge/FE-only or the
  harness test below.
- **SARADC** (`SarAdcS31`, same file): ADC1_CH0 = GPIO42 … ADC2_CH7 =
  GPIO57; one-shot lands `{channel[21:17], data[16:0]}` in
  DATA_STATUS +0x40/+0x44 with INT_RAW SARn_DONE. Engine test
  `adc_set_raw_feeds_the_saradc_guest_reads` (`soc.rs:2194`): seed
  GPIO42=1234 → guest-visible data == 1234. Continuous: paced `tick`
  steps (TIMER_EN + CONTINUE_MODE_EN) fill a 16-word FIFO the bus drains
  into the LP-AHB-GDMA IN channel (trigger 0), framed by EOF_NUM —
  this lane proves the drain does **not** deliver frames (below).
  `SOC_ADC_DIGI_RESULT_BYTES=4`, `SOC_ADC_DIGI_MAX_BITWIDTH=17`
  (soc_caps.h:157-159), and `SOC_ADC_ATTEN_NUM=1` (soc_caps.h:149 —
  only `ADC_ATTEN_DB_0` is a valid DIGI pattern attenuation at the pin).

## Guests (committed)

- `tools/s31-temp/` (`s31_temp`): bare-register TSENS decode first
  (power-up write, bounded READY poll, raw + integer millidegrees at
  offset 0: `milli = (4386*raw - 205200)/10`), then the IDF
  `esp_driver_tsens` path (`__has_include` + `CONFIG_SOC_TEMP_SENSOR_SUPPORTED`
  guarded; iterations print err verbatim). Tokens:
  `TEMP_BOOT`, `TEMP_CTRL_INIT=… INT_RAW_INIT=… WAKEUP_INIT=…`,
  `TEMP_RAW raw=… ready=… ctrl=… polls=…`, `TEMP_C milli=…`,
  `TEMP_INT_RAW=… WAKEUP_CTRL=…`, `TEMP_IDF_INSTALL/ENABLE/i=/DISABLE/UNINSTALL`
  (or `TEMP_IDF_SKIPPED`), `TEMP_DONE`.
- `tools/s31-adc/` (`s31_adc`): IDF one-shot ADC1_CH0 ×3, delete unit,
  then continuous (1-pattern, 20 kHz, TYPE1) with up to 8 reads × 500 ms,
  `adc_continuous_parse_data`, cumulative min/max/sum stats. Tokens:
  `ADC_BOOT`, `ADC_ONESHOT_UNIT/CHAN err=…`, `ADC_ONESHOT i=… err=… raw=…`,
  `ADC_ONESHOT_DEL err=…`, `ADC_CONT_NEW/CFG/START err=…`,
  `ADC_CONT_READ i=… err=… bytes=…`, `ADC_DIGI_PARSE err=… n=…`,
  `ADC_DIGI_SAMPLE j=… unit=… chan=… raw=… valid=…`,
  `ADC_DIGI_STATS samples=… valid=… min=… max=… sum=…`,
  `ADC_CONT_STOP/DEINIT err=…`, `ADC_DONE`.
- `tools/build-s31-fixtures4.sh`: fixtures#3 conventions (pin check,
  `flasher_args.json` offset verification 0x2000/0x8000/0x10000 before
  merge, merged bins to `esp32s31/firmware/`, `ONLY=` per fixture) with
  gates: disk ≥3277 MiB re-checked before each fixture and after each
  merge, RAM ≥5120 MiB bounded 20 min. Each fixture's build dir is
  deleted after its merge (logs kept in `.tmp-vitest/logs/` during the
  lane).

## Resume-lane results (2026-12-15)

Builds: `ONLY=s31-<fix> sh tools/build-s31-fixtures4.sh` per fixture
(temp first, smaller; ADC built twice — see fix below). Every build's
bootloader is `961c63ad…` and partition table `7f00b6c0…` (same pins
as fixtures#3). Merged offsets verified vs `flasher_args.json`
(0x2000 bootloader / 0x8000 partition-table / 0x10000 app) before every
merge: `flasher_args offsets OK` printed for both fixtures. Boots:
`esp32sim-s31` built from this worktree (shared target, JOBS=2, 2m05s),
`--flash-image esp32s31/firmware/s31-<fix>-merged.bin --boot rom
--rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0
--no-dump`; temp `--max-seconds 10`, ADC `--adc-raw 42=1234
--max-seconds 15`. Full stdout boots committed beside this README as
`s31-<fix>-boot.stdout.txt`.

| Fixture | app sha256 | merged sha256 | bytes (app/merged) |
|---|---|---|---|
| s31-temp | `b7d7d831…0563` | `9bdc8b39…e891` | 193696 / 259232 |
| s31-adc | `e88704eb…4cf06` | `d8d9d49c…dc60` | 226496 / 292032 |

Verify-first / resume fixes:
- **ADC continuous attenuation (guest fix)**: first build booted to
  `E (65) adc_continuous: adc_continuous_config(515): invalid pattern
  attenuation` + `ADC_CONT_CFG err=0x102` (guest used
  `ADC_ATTEN_DB_12`; `SOC_ADC_ATTEN_NUM=1` at the pin accepts only
  `ADC_ATTEN_DB_0`, `adc_continuous.c:515`). Guest changed to
  `ADC_ATTEN_DB_0`, rebuilt (app `60457ace…` superseded by `e88704eb…`
  above); booted serial below is the fixed build.
- **Temp IDF driver**: `temperature_sensor_install` returns err `0x102`
  (`temperature_sensor_choose_best_range(82): Out of testing range`)
  seeded and unseeded alike — range selection rejects before any read.
  Bare decode remains authoritative; no guest change.

| Fixture | Verdict |
|---|---|
| Temp | **BUILT + BOOTED PASS** (unseeded baseline native; seeded PASS via harness test). |
| ADC | **BUILT + BOOTED; one-shot PASS, continuous BLOCKED-drain** (reads time out, no frames). |

Verbatim boot serials (guest lines; full stdout beside this README):

Temp, native CLI unseeded (0 exceptions, `TEMP_DONE` reached):
```text
TEMP_BOOT
TEMP_CTRL_INIT=0x00019400 INT_RAW_INIT=0x00000000 WAKEUP_INIT=0x003fc000
TEMP_RAW raw=0 ready=0 ctrl=0x00419000 polls=1001
TEMP_C milli=-20520
TEMP_INT_RAW=0x00000000 WAKEUP_CTRL=0x003fc000
E (61) temperature_sensor: temperature_sensor_choose_best_range(82): Out of testing range
E (61) temperature_sensor: temperature_sensor_install(171): Cannot select the correct range
TEMP_IDF_INSTALL err=0x102
TEMP_DONE
```

Temp, seeded 37500 mC via harness test
`external_s31_temp_guest_seeded_boots` (`esp32s31/tests/s31_temp_guest.rs`,
ignored `external_*`, `SocBus::temp_set(37500)` before ROM boot, merged
bin at offset 0; full console in `s31-temp-seeded-boot.stdout.txt`):
```text
TEMP_BOOT
TEMP_CTRL_INIT=0x00019484 INT_RAW_INIT=0x00000000 WAKEUP_INIT=0x003fc000
TEMP_RAW raw=132 ready=1 ctrl=0x00419184 polls=1
TEMP_C milli=37375
TEMP_INT_RAW=0x00000001 WAKEUP_CTRL=0x003fc000
TEMP_IDF_INSTALL err=0x102
TEMP_DONE
```
(Seeded expectations met exactly: raw 132 = round(58.02/0.4386),
milli 37375. IDF install still 0x102, above.)

ADC, native CLI `--adc-raw 42=1234` (0 exceptions, `ADC_DONE` reached):
```text
ADC_BOOT
ADC_ONESHOT_UNIT err=0x0
ADC_ONESHOT_CHAN err=0x0
ADC_ONESHOT i=0 err=0x0 raw=1234
ADC_ONESHOT i=1 err=0x0 raw=1234
ADC_ONESHOT i=2 err=0x0 raw=1234
ADC_ONESHOT_DEL err=0x0
ADC_CONT_NEW err=0x0
ADC_CONT_CFG err=0x0
ADC_CONT_START err=0x0
ADC_CONT_READ i=0 err=0x107 bytes=0
ADC_CONT_READ i=1 err=0x107 bytes=0
ADC_CONT_READ i=2 err=0x107 bytes=0
ADC_CONT_READ i=3 err=0x107 bytes=0
ADC_CONT_READ i=4 err=0x107 bytes=0
ADC_CONT_READ i=5 err=0x107 bytes=0
ADC_CONT_READ i=6 err=0x107 bytes=0
ADC_CONT_READ i=7 err=0x107 bytes=0
ADC_CONT_STOP err=0x0
ADC_CONT_DEINIT err=0x0
ADC_DONE
```
Continuous pinpoint: after the attenuation fix, NEW/CFG/START all
succeed and STOP/DEINIT succeed, but **no frames arrive** — all 8
reads time out (`ESP_ERR_TIMEOUT 0x107`, `bytes=0`), so no
`ADC_DIGI_PARSE`/`STATS` lines. The stall is the LP-AHB-GDMA IN drain
into the IDF driver pool (engine side), not the guest.

## FE-cell recipes (for sweep lanes post-build)

Common shape: machine ESP32-S31, ROM `esp32s31_rev0_rom.elf`, console
UART0, merged asset at offset 0 (`s31-<fix>-merged.bin`), flash 2 MiB,
board `none`.

- **Temperature** (candidate `esp32sim-temp-s31`): call
  `esp32sim_bridge_temp_set(emu, 37500)` (rc 0) before boot completes.
  Expect `TEMP_RAW raw=132 ready=1`, `TEMP_C milli=37375`,
  `TEMP_INT_RAW=0x00000001`, `TEMP_DONE` (all proven natively above).
  Do **not** assert `TEMP_IDF … milli`: IDF install returns `0x102`
  seeded and unseeded (range selection) — bare lines are authoritative.
  Unseeded baseline: `raw=0 ready=0 milli=-20520`.
- **ADC** (candidate `esp32sim-adc-s31`): seed with
  `esp32sim_bridge_adc_set(emu, 42, 1234)`. Expect `ADC_ONESHOT …
  raw=1234` ×3 and `ADC_DONE`. Do **not** assert continuous stats:
  the drain is proven blocked natively (8× `ADC_CONT_READ err=0x107
  bytes=0` after CFG/START succeed); keep the cell at the oneshot
  stage and record the continuous pinpoint from the boot serial.

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> agent/s31-fixtures4   # or reuse this worktree
# 1. IDF v6.1 fetch (scratch only; ~678M, toolchain already cached):
git init .tmp-vitest/idf-src
git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 4
# 2. Manual env (fixtures#3 resume lane; export.sh demands absent tools):
export IDF_PATH=$PWD/.tmp-vitest/idf-src
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1
export ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
# 3. Build (disk/RAM gates in-script):
ONLY=s31-temp sh tools/build-s31-fixtures4.sh
ONLY=s31-adc  sh tools/build-s31-fixtures4.sh
# 4. Native boots (shared-target release CLI, JOBS=2), ROM sha a52ad751…:
cp <sperte>/.tmp-vitest/esp-roms/esp32s31_rev0_rom.elf .tmp-vitest/
esp32sim-s31 --flash-image esp32s31/firmware/s31-temp-merged.bin --boot rom \
  --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0 --no-dump --max-seconds 10
esp32sim-s31 --flash-image esp32s31/firmware/s31-adc-merged.bin --boot rom \
  --rom .tmp-vitest/esp32s31_rev0_rom.elf --board none --console uart0 --no-dump \
  --adc-raw 42=1234 --max-seconds 15
# 5. Seeded-temp native proof: esp32s31/tests/s31_temp_guest.rs (done):
S31_ROM_ELF=.tmp-vitest/esp32s31_rev0_rom.elf \
  cargo test -p esp32s31 --release --test s31_temp_guest -- --ignored
# 6. Verify untouched baseline:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<shared> CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
```

## Verification (resume lane)

- `sh -n tools/build-s31-fixtures4.sh` clean (sources lane; script
  unchanged this lane); every build's `flasher_args.json` offsets
  verified in-script before merge (0x2000/0x8000/0x10000 OK ×3 builds).
- Boots: temp (unseeded CLI + seeded harness) and ADC (seeded CLI)
  all reached their `TEMP_DONE`/`ADC_DONE` tokens from the committed
  merged binaries, 0 exceptions each (verbatim above). ADC
  continuous: no frames (8× timeout) — drain blocked, pinpointed.
- `cargo test -p esp32s31 --lib` (shared target, JOBS=2):
  **326 passed, 0 failed** (no engine files changed).
  `cargo clippy -p esp32s31 --test s31_temp_guest -- -D warnings`:
  clean. Seeded harness test: 1 passed.
- Scratch confined to `<worktree>/.tmp-vitest/` during the lane and
  deleted whole at the end (IDF fetch tree 678M, project dirs, logs,
  ROM copy); volume after cleanup 17228 MiB avail. Tree clean after
  commit (firmware bins force-added past the `*.bin` ignore, as with
  fixtures#2/#3 bins).
