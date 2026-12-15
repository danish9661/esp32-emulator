# ESP32-S31 FIXEDBIN stimulus fixtures #4 — temperature + ADC (sources ready, builds BLOCKED-disk)

Branch `agent/s31-fixtures4`, base `25ce5aa0` (md tip at lane start).
Worktree `wt-esp32-s31fix4`. This lane commits guest sources + build
script + this evidence only: **no builds or boots ran — disk gate failed**
(see Environment). No engine files changed. Main lane copies bins to FE
later, after a resume lane builds them (checklist below).

## Environment and gates (observed values)

- Disk (`df -h /home`, 167G volume, other lanes building throughout):
  **4.5G free at lane start** → 4.2G / 4.1G during the IDF fetch → **2.9G
  after fetch**. Bounded rebound poll (11 checks × 45s): avail stayed
  2957–3036 MiB, never reaching this lane's 3277 MiB (3.2G) gate → builds
  not started. Reclaimable scratch analysed: submodule `.git/modules`
  was 82M (main `.git` 150M must stay for the script's HEAD check) —
  pruning it still leaves ~3.10G < gate, and a build phase needs
  ~300M transient on top. After the BLOCKED verdict the lane deleted its
  whole IDF scratch (679M), returning the volume to 3.3G.
- RAM (`free -m` available): 443 MiB at the first check (other lanes
  mid-build) → recovered to 7924–9278 MiB during the poll. The ≥5120 MiB
  RAM gate would have passed; **disk was the binding gate**.
- IDF: shallow fetch of pin `fff9895c82d744c7237be8847347bdd1b07c6643`
  (v6.1, same as fixtures#2/#3) + submodules into this worktree's
  `.tmp-vitest/esp-idf` only (679M, HEAD verified `fff9895c…`), deleted
  again at lane end (recipe in Resume checklist). No surviving v6.1 tree
  was found in any prior lane's scratch (all cleaned). The on-disk
  `~/esp-idf-v5.5.4` tree (73550728…) has **no `components/soc/esp32s31`**
  — verified unusable for S31 targets. Toolchain
  `esp-15.2.0_20251204` riscv32 + gdb and python env
  `idf6.1_py3.14_env` already in `~/.espressif` (checked first, not
  re-fetched). ROM for boots: `esp32s31_rev0_rom.elf` sha256
  `a52ad7513deb…ab87` (sperte `.tmp-vitest/esp-roms/` copy, same as
  fixtures#3).

## Engine contracts the guests are written against (verify-first, pin tree)

- **TSENS** (`esp32s31/src/analog_sensors.rs` TsensS31): base
  `0x20818000`, CTRL OUT[7:0] / READY bit8 / INT_EN bit12 / POWER_UP
  bit22 / CLK_DIV default 6, INT_RAW bit0 on POWER_UP rising edge.
  READY asserts only when POWER_UP is set **and a host temperature was
  seeded** (`SocBus::temp_set`, `soc.rs:1301`); unseeded reads raw=0,
  ready=0 forever. Transfer factors **now sourced for S31 itself**:
  `hal/esp32s31/temperature_sensor_ll.h:37-39` = 0.4386 / 27.88 / 20.52
  (identical triple; closes the "re-verify against S31 headers" caveat
  in the engine doc). `SOC_TEMP_SENSOR_SUPPORTED=1`
  (`soc/esp32s31/include/soc/soc_caps.h:53`), so `esp_driver_tsens`
  builds for this target at the pin.
- **Seams**: wasm `esp32sim_bridge_temp_set(emu, millidegrees)`
  (`wasm/src/host_bridge.rs:1851`, rc 0; S31 rc=0 asserted at :4149) and
  `esp32sim_bridge_adc_set(emu, pin, raw)` (`host_bridge.rs:1819`).
  Native CLI: `--adc-raw PIN=N` **exists** (`cli/src/lib.rs:336`, applied
  :1427) but there is **no temp flag** (`grep '"--temp' cli/src/lib.rs`
  empty) — native temp boots prove the unseeded baseline only; the
  seeded path is bridge/FE-only (or a harness test, below).
- **SARADC** (`SarAdcS31`, same file): ADC1_CH0 = GPIO42 … ADC2_CH7 =
  GPIO57; one-shot lands `{channel[21:17], data[16:0]}` in
  DATA_STATUS +0x40/+0x44 with INT_RAW SARn_DONE. Engine test
  `adc_set_raw_feeds_the_saradc_guest_reads` (`soc.rs:2194`): seed
  GPIO42=1234 → guest-visible data == 1234. Continuous: paced `tick`
  steps (TIMER_EN + CONTINUE_MODE_EN) fill a 16-word FIFO the bus drains
  into the LP-AHB-GDMA IN channel (trigger 0), framed by EOF_NUM —
  end-to-end drain into the IDF driver pool is **unproven**; the adc
  fixture's serial is the evidence either way.
  `SOC_ADC_DIGI_RESULT_BYTES=4`, `SOC_ADC_DIGI_MAX_BITWIDTH=17`
  (soc_caps.h:157-159); IDF APIs used (`adc_oneshot_*`,
  `adc_continuous_new_handle/config/start/read/stop/deinit`,
  `adc_continuous_parse_data`, `adc_oneshot_del_unit`) all grep-verified
  in the pin tree.

## Guests (committed, uncompiled — first resume build may surface fixes)

- `tools/s31-temp/` (`s31_temp`): bare-register TSENS decode first
  (power-up write, bounded READY poll, raw + integer millidegrees at
  offset 0: `milli = (4386*raw - 205200)/10`), then the IDF
  `esp_driver_tsens` path (`__has_include` + `CONFIG_SOC_TEMP_SENSOR_SUPPORTED`
  guarded; iterations print err verbatim). Tokens:
  `TEMP_BOOT`, `TEMP_CTRL_INIT=… INT_RAW_INIT=… WAKEUP_INIT=…`,
  `TEMP_RAW raw=… ready=… ctrl=… polls=…`, `TEMP_C milli=…`,
  `TEMP_INT_RAW=… WAKEUP_CTRL=…`, `TEMP_IDF_INSTALL/ENABLE/i=/DISABLE/UNINSTALL`
  (or `TEMP_IDF_SKIPPED`), `TEMP_DONE`.
  Expected seeded (37500 mC → raw8 = round(58.02/0.4386) = 132):
  `TEMP_RAW raw=132 ready=1`, `TEMP_C milli=37375`. Unseeded native:
  `raw=0 ready=0`, `milli=-20520`, polls=1000.
- `tools/s31-adc/` (`s31_adc`): IDF one-shot ADC1_CH0 ×3, delete unit,
  then continuous (1-pattern, 20 kHz, TYPE1) with up to 8 reads × 500 ms,
  `adc_continuous_parse_data`, cumulative min/max/sum stats. Tokens:
  `ADC_BOOT`, `ADC_ONESHOT_UNIT/CHAN err=…`, `ADC_ONESHOT i=… err=… raw=…`,
  `ADC_ONESHOT_DEL err=…`, `ADC_CONT_NEW/CFG/START err=…`,
  `ADC_CONT_READ i=… err=… bytes=…`, `ADC_DIGI_PARSE err=… n=…`,
  `ADC_DIGI_SAMPLE j=… unit=… chan=… raw=… valid=…`,
  `ADC_DIGI_STATS samples=… valid=… min=… max=… sum=…`,
  `ADC_CONT_STOP/DEINIT err=…`, `ADC_DONE`.
  Expected seeded (`--adc-raw 42=1234`): one-shot `raw=1234` ×3;
  continuous stats min/max ≈ 1234 **iff** the GDMA drain works —
  timeouts surface as `ADC_CONT_READ err=0x107` (ESP_ERR_TIMEOUT)
  with `bytes=0`, which pinpoints the drain, not the guest.
- `tools/build-s31-fixtures4.sh`: fixtures#3 conventions (pin check,
  `flasher_args.json` offset verification 0x2000/0x8000/0x10000 before
  merge, merged bins to `esp32s31/firmware/`, `ONLY=` per fixture) with
  this lane's gates: disk ≥3277 MiB re-checked before each fixture and
  after each merge, RAM ≥5120 MiB bounded 20 min. Each fixture's build
  dir is deleted after its merge (tight-disk lane; logs kept in
  `.tmp-vitest/logs/`).

## FE-cell recipes (for sweep lanes post-build)

Common shape: machine ESP32-S31, ROM `esp32s31_rev0_rom.elf`, console
UART0, merged asset at offset 0 (`s31-<fix>-merged.bin`), flash 2 MiB,
board `none`.

- **Temperature** (candidate `esp32sim-temp-s31`): call
  `esp32sim_bridge_temp_set(emu, 37500)` (rc 0) before boot completes.
  Expect `TEMP_RAW raw=132 ready=1`, `TEMP_C milli=37375`,
  `TEMP_INT_RAW=0x00000001`, `TEMP_IDF … milli≈37375` (driver deltaT
  path may shift the last digits — bare lines are authoritative),
  `TEMP_DONE`. Unseeded baseline: `raw=0 ready=0 milli=-20520`.
- **ADC** (candidate `esp32sim-adc-s31`): seed with
  `esp32sim_bridge_adc_set(emu, 42, 1234)`. Expect `ADC_ONESHOT …
  raw=1234` ×3 and `ADC_DONE`. Assert continuous stats
  (`ADC_DIGI_STATS valid>0`) **only if** the resume native boot proves
  the drain; otherwise keep the cell at the oneshot stage and record
  the continuous pinpoint from the boot serial.

## Resume checklist (when disk ≥3.2G free with build headroom, i.e. ≳4G)

```sh
git worktree add <wt> agent/s31-fixtures4   # or reuse this worktree
# 1. IDF v6.1 fetch (scratch only; ~679M, toolchain already cached):
git init .tmp-vitest/esp-idf
git -C .tmp-vitest/esp-idf remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/esp-idf fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/esp-idf checkout FETCH_HEAD
git -C .tmp-vitest/esp-idf submodule update --init --depth 1 --jobs 4
# 2. Manual env (fixtures#3 resume lane; export.sh demands absent tools):
export IDF_PATH=$PWD/.tmp-vitest/esp-idf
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
# 5. Seeded-temp native proof (optional, if FE needs more than the bridge
#    test): an ignored external_* harness test under esp32s31/tests/
#    driving SocBus::temp_set(37500) + the merged bin (pattern:
#    esp32p4/tests/usbhost_guest_repro.rs) asserting TEMP_RAW raw=132.
# 6. Verify untouched baseline:
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<shared> CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
```

## Verification (this lane)

- `sh -n tools/build-s31-fixtures4.sh` clean.
- API names grep-verified in the pin tree (listed under Engine
  contracts); guest token vocabulary follows fixtures#3.
- Builds/boots **not run** (BLOCKED-disk above): sources are
  uncompiled, bins absent. Scratch deleted (`.tmp-vitest/` removed;
  volume back to 3.3G at lane end); tree clean after commit.
