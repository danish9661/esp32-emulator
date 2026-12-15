# ESP32-S31 FIXEDBIN stimulus fixtures #2 (touch / DAC latch / LEDC / timers+WDT / PSRAM / camera-probe)

Built from ESP-IDF v6.1 sources on branch `agent/s31-fixtures2` (base `75adb3bf`,
md tip at lane start), boot-proved natively with the `esp32sim-s31` CLI (shared-target
release binary built from this worktree, JOBS=2). Full guest serials are the
`*.stdout.txt` files beside this README; marker lines are quoted verbatim below.
No engine files were changed; four pinpoint divergences are flagged in place.

## Ladder verdicts

| Rung | Fixture | Native verdict |
|---|---|---|
| 1 | Touch (`s31-touch`) | Bare-register PASS (`TOUCH_DONE`, untouched pads stable at 1000 counts). IDF driver BLOCKED: `touch_sensor_new_controller` fails because the RTC_FAST clock frequency reads 0 in the engine clk-tree (pinpoint below). Host seam BLOCKED: S31 `SocBus` does not override `has_touch_pad`/`set_touch_input`, so `--script touchpad` is rejected for a real S31 touch GPIO. |
| 2 | DAC latch (`s31-dac`) | PASS: SINTX latch readbacks exact (`DAC_LATCH1 dc1=0x800 dc2=0x123`). ADC2 oneshot readback works (raw=0 undriven); the DAC latch is not fed into the SARADC analog inputs (pinpoint). IDF `dac_oneshot` driver cannot build at the pin (no S31 `dac_ll.h`). |
| 3 | LEDC (`s31-ledc`) | PASS: IDF driver, `ledc_get_freq=5000` exact, DUTY_R = 512<<4 exact, duty-change-end IRQ set. |
| 4 | Timers/WDT (`s31-timers`) | `esp_timer` PASS (10 ticks in 1050 ms). Task-WDT bite BLOCKED: MWDT `advance_xtal` has no caller in the tick path, so the watchdog never counts (pinpoint). |
| 5 | PSRAM (`s31-psram`) | PASS on `--board coreboard1`: IDF found the 16 MiB die (MR2 density `0x05`), built-in memory test OK, guest first/last-word RW exact. |
| 6 | Camera probe (`s31-cam`) | Driver EXISTS at the pin (`SOC_LCDCAM_CAM_SUPPORTED=1`, DVP sources compile for esp32s31). Minimal init PASS: `esp_cam_new_dvp_ctlr` + `esp_cam_ctlr_enable` both `err=0x0` (`CAM_DONE`). Frame capture not attempted: no SCCB sensor/DVP signal source; CAM_CTRL stays 0 until start. Row verdict candidate for the main lane: driver-present/init-PASS, capture fixture-blocked (not N/A-by-absence). |

## Environment and gates (observed values)

- Disk: 12G free at lane start, 11G after the IDF clone, 9.8G before builds,
  8.3G at cargo test. Gate ≥8G satisfied throughout.
- RAM (`free -m` available): cargo CLI build started at 5087 MiB (33 MiB under
  the 5120 gate; completed cleanly in 2m55s, no OOM — recorded honestly);
  fixtures build script gate printed 5969 MiB; cargo test 6744 MiB.
- IDF clone (scratch only, removed after evidence capture) — same recipe as
  lane #1 (`docs/evidence/s31-fixtures/README.md`), then
  `bash .tmp-vitest/esp-idf/install.sh esp32s31` to complete the v6.1 env
  (riscv32-esp-elf esp-15.2.0_20251204 already present):
  shallow fetch of pin `fff9895c82d744c7237be8847347bdd1b07c6643`, submodules
  depth-1 jobs-4.
- Builds: `idf.py --preview set-target esp32s31` then `ninja -j2 -C build`
  (see `tools/build-s31-fixtures2.sh`; per-fixture logs under
  `.tmp-vitest/logs/`). Rebuild any fixture with:
  ```sh
  . $IDF_PATH/export.sh   # IDF v6.1 at the pin above
  sh tools/build-s31-fixtures2.sh   # writes esp32s31/firmware/s31-{touch,dac,ledc,timers,psram,cam}{,.bin,-merged.bin}
  ```
  Build-fix rounds used: dac 2 (component `esp_driver_adc`→`esp_adc`,
  `ADC_RTC_CLK_SRC_DEFAULT`→`ADC_DIGI_CLK_SRC_DEFAULT`, plus atten enum
  `ADC_ATTEN_DB_12`→`ADC_ATTEN_DB_0` after first boot), cam 2
  (`esp_driver_gpio` REQUIRES, `xclk_freq` must be nonzero). All other
  fixtures built first-try.

## Fixture images (committed, `esp32s31/firmware/`)

App offsets follow the repo convention (bootloader 0x2000, ptable 0x8000, app
0x10000), verified from each build's flasher args. Every build's bootloader was
byte-identical to the lane-#1 hello set (`961c63ad…`, including the PSRAM build
— octal-PSRAM boot init is compiled into the S31 bootloader unconditionally and
config-gated at runtime) and its partition table byte-identical to the pin
(`7f00b6c0…`); merged images are `esptool --chip esp32s31 merge-bin
--flash-mode dio --flash-freq 80m --flash-size 2MB 0x2000 <bootloader>
0x8000 <ptable> 0x10000 s31-<fix>.bin`. All images ≤ 2 MiB (largest merged
284640 B). Sources: `tools/s31-{touch,dac,ledc,timers,psram,cam}/`.

| File | Bytes | SHA-256 |
|---|---|---|
| `s31-touch.bin` | 205968 | `b851b82a7eb79f89785962c0540f3599a7fb0e224eefe11d7bcbb3899167d0b2` |
| `s31-touch-merged.bin` | 271504 | `2c0ff13f25172f465c05f70ea3d70819ec0406ac2548898c50ac94e81137b6f6` |
| `s31-dac.bin` | 197936 | `84c111b3524e039d52cd5a01f7711cc2512cc3ad7ca7f72c30643327d9a87e1f` |
| `s31-dac-merged.bin` | 263472 | `eab8ad9378072ba6d672712a42740fdc805e6f787d6449d653a2615a1dec6e58` |
| `s31-ledc.bin` | 201632 | `36f2fa3be627dbf3231e9308955d3bc41d0bda0b63cb2b59d4f52f230aa65106` |
| `s31-ledc-merged.bin` | 267168 | `0cd93f6eb4a3e2faf14a3758c7b57c738e3ecb7261e78b773924af9113ccb55e` |
| `s31-timers.bin` | 187072 | `647902a791d9d29b2a65bfac0b131090f3b53dfd84b4fb927086a2d09f69f009` |
| `s31-timers-merged.bin` | 252608 | `db0b535271d09e62f6b9e322e4164ab0b7f4c6a92a6e7b01f135577dc33f838` |
| `s31-psram.bin` | 202128 | `e9d41d0d9184326a1ab86da054f98b4aa916ba69e8a9958313867e1d3dcb640a` |
| `s31-psram-merged.bin` | 267664 | `652c8a434c95997657740139452d7f6c084d54fd7d124af8a113fc3cae72e083` |
| `s31-cam.bin` | 219104 | `d991643785fc0500d3110a2a9c25420072c31e148b4b29387b02c2f983ab81c8` |
| `s31-cam-merged.bin` | 284640 | `d79c7f48aed7856568830da490e78e4b25ffb3ec6c289e404b0483581756a616` |

Boot shape for every proof below (ROM `esp32s31_rev0_rom.elf`
`a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`):
`esp32sim-s31 --flash-image esp32s31/firmware/s31-<fix>-merged.bin --boot rom
--rom <rom> --console uart0 --max-seconds N` (+ `--board coreboard1` for PSRAM).

## Rung 1 — Touch (`tools/s31-touch/main/main.c`)

Driver section adapts IDF `examples/peripherals/touch_sensor/touch_sens_basic`
(v3 HW: 3 sample configs, channels 0/1 = GPIO6/GPIO7 per
`esp_hal_touch_sens/esp32s31/include/hal/touch_sensor_channel.h`), capturing
error codes instead of aborting; bare-register section writes TOUCH_AON MUX1
mask, pulses MUX0 START_FORCE (bit31), reads TOUCH_SENS STATUS_n/CHN_STATUS
(offsets mirror `esp32s31/src/analog_sensors.rs` TouchS31).

Native boot verbatim (`touch-boot.stdout.txt`, `--max-seconds 12`):

```text
E (72) esp_clk_tree: esp_clk_tree_src_get_freq_hz(127): freq shouldn't be 0, calibration failed
E (72) touch: s_touch_convert_to_hal_config(152): get clock frequency failed
E (72) touch: touch_priv_config_controller(204): parse the configuration failed due to the invalid configuration
E (72) touch: touch_sensor_new_controller(95): Failed to configure the touch controller
TOUCH_DRV new_controller err=0xffffffff
TOUCH_DRIVER_BAD stage=new_controller
TOUCH_AON_MUX0=0x20000000 MUX1=0x00000000
TOUCH_CHN_STATUS_INIT=0x000f0000 INT_RAW_INIT=0x00000000
TOUCH_REG rep=0 pad0=1000 pad1=1000 chn=0x00008002 int_raw=0x0000000b
TOUCH_REG rep=1 pad0=1000 pad1=1000 chn=0x00008002 int_raw=0x0000000b
TOUCH_REG rep=2 pad0=1000 pad1=1000 chn=0x00008002 int_raw=0x0000000b
TOUCH_ALL chn=0x0000ffff int_raw=0x0000000b pad0=1000 pad14=1000
TOUCH_DONE
```

Pinpoints (flagged, not fixed):

- **Driver clock**: `esp_driver_touch_sens/hw_ver3/touch_version_specific.c:152`
  reads `SOC_MOD_CLK_RTC_FAST` via `esp_clk_tree_src_get_freq_hz`; the engine
  clk-tree returns 0 for absent clocks (`esp32s31/src/clocks.rs:97` "Returns
  absent clocks as zero"), so `new_controller` fails ESP_FAIL. Once RTC_FAST
  calibration is modelled, the driver path (FSM START_FORCE + IRQ wait) should
  run — the model's measurement completes synchronously on START_FORCE and
  sets SCAN_DONE|DONE|INACTIVE (`int_raw=0xb` above).
- **Host seam**: `esp32s31/src/soc.rs` `SocBus` does not override
  `has_touch_pad`/`set_touch_input` (trait defaults refuse/no-op,
  `esp-soc/src/soc.rs:273-275`), although `TouchS31::set_touch_input(pad 0..15)`
  works at unit level (`analog_sensors.rs:414`, tested at :731). Verbatim CLI:
  `--script` with `0 touchpad 6 1` → `script: line 1: GPIO 6 has no capacitive
  touch pad on this chip`, exit 2 (`touch-script.stdout.txt`). The wasm bridge
  has the same shape (`esp32sim_bridge_touch_set` returns 1 when
  `!has_touch_pad`, `wasm/src/host_bridge.rs:1737`). S31 pad→GPIO map for the
  fix: channel n = GPIO 6+n (`touch_sensor_channel.h` esp32s31).

## Rung 2 — DAC latch (`tools/s31-dac/main/main.c`)

Bare-register latch (PAD_CFG XPD bits 1/8, DATA_OUTPUT_CFG=0 SINTX select,
SINTX_DATA DC_1/DC_2 — `dac_reg.h` esp32s31) + IDF `esp_adc` oneshot on
ADC2_CH0 (GPIO50, `ADC_ATTEN_DB_0`; `ADC_ATTEN_DB_12` is rejected by the S31
driver). PDMA streaming not attempted (engine-blocked, `analog_sensors.rs`
DacS31 BLOCKED dossier).

Native boot verbatim (`dac-boot.stdout.txt`):

```text
DAC_DATE=0x00250619 INT_RAW_INIT=0x00000000
DAC_PAD_CFG=0x00000102 DATA_OUTPUT_CFG=0x00000000
DAC_LATCH1 val=0x00123800 dc1=0x800 dc2=0x123
DAC_LATCH2 val=0x00fff000 dc1=0x0 dc2=0xfff
DAC_LATCH3 val=0x00000800
ADC2_UNIT err=0x0
ADC2_CHAN err=0x0
ADC2_RAW i=0 err=0x0 raw=0
ADC2_RAW i=1 err=0x0 raw=0
ADC2_RAW i=2 err=0x0 raw=0
DAC_DONE
```

Pinpoints:

- **No DAC→ADC feed**: `SarAdcS31` conversions consult only host analog
  inputs (`analog_sensors.rs:140` `analog.convert(pin, …)`); `DacS31::sintx_dc`
  (`:343`) is never consulted, so ADC2_CH0 reads the undriven pad (0) despite
  DC_1=0x800 latched. (Classic ESP32 feeds DAC into ADC2 pads via the analog
  seam comment in `esp-periph/src/analog.rs:48`.) A loopback cell needs that
  wire modelled; until then expect `ADC2_RAW … raw=0`.
- **Driver absent at pin**: `esp_hal_ana_conv/esp32s31/` ships only
  `adc_ll.h` + `temperature_sensor_ll.h` (no `dac_ll.h`), while
  `esp_driver_dac/dac_oneshot.c:79` calls `dac_ll_update_output_value(...)` —
  the oneshot driver cannot link for esp32s31 at `fff9895c`. The register
  latch written here is the storage that call would program post-pin.

## Rung 3 — LEDC (`tools/s31-ledc/main/main.c`)

IDF `esp_driver_ledc`: LOW_SPEED timer0, 10-bit, 5000 Hz (`LEDC_AUTO_CLK`),
channel 0 on GPIO10, duty 0→512 + update. Readbacks at LEDC0 0x20392000
(TIMER0_CONF 0xa0, CNT 0xa4, CH0 DUTY 0x08 / DUTY_R 0x10, INT_RAW 0xc0).

Native boot verbatim (`ledc-boot.stdout.txt`):

```text
LEDC_TIMER_CFG err=0x0 get_freq=5000
LEDC_CH_CFG err=0x0
LEDC_SET_DUTY err=0x0
LEDC_UPDATE_DUTY err=0x0
LEDC_TIMER0_CONF=0x0000fa0a res=10 clk_div_q8=2000 pause=0
LEDC_TIMER0_CNT_A=0x00000134
LEDC_TIMER0_CNT_B=0x00000134
LEDC_CH0_CONF0=0x00000004 CONF1=0x00000000 DUTY=0x00002000 DUTY_R=0x00002000
LEDC_INT_RAW=0x00000010
LEDC_DONE
```

Notes: `res=10`, `clk_div_q8=2000` (divisor 7.8125) ⇒ host snapshot freq =
src_hz·256/2000/1024; the driver chose the divisor for its source clock and
`ledc_get_freq` returns exactly 5000. DUTY_R `0x2000` = 512<<4 ✓; INT_RAW
bit4 = DUTY_CHNG_END_CH0 ✓ (plain update sets it via the model's fade
completion, `esp32s31/src/ledc.rs`). CNT_A==CNT_B is exact, not a freeze:
the samples are 20 ms apart = 100 PWM periods at 5 kHz, and CNT=0x134≠0
proves the counter runs. FE mirror: `pwm_output(GPIO10)` should report
5000 Hz and duty 512/1023 ≈ 32768/65535 (`wasm/src/host_bridge.rs:1665,1677`
bridge freq/duty).

## Rung 4 — Timers/WDT (`tools/s31-timers/main/main.c`)

`esp_timer` periodic 100 ms (ESP_TIMER_TASK), count over 1050 ms; then (first
boot only, gated by RTC_NOINIT `boot_count`) `esp_task_wdt_init(500 ms,
trigger_panic)` + `esp_task_wdt_add(NULL)` + 900 ms busy spin
(`CONFIG_ESP_TASK_WDT_EN=y`, `CONFIG_ESP_TASK_WDT_INIT=n`).

Native boot verbatim (`timers-boot.stdout.txt`, `--max-seconds 15`):

```text
TIMERS_BOOT count=1
TIMER_CREATE err=0x0
TIMER_START err=0x0
TIMER_COUNT after_1050ms=10
TWDT_INIT err=0x0
TWDT_ADD err=0x0
TWDT_ARM spinning_900ms
TWDT_NOT_BITTEN
```

Pinpoint: the MWDT model (`esp32s31/src/mwdt.rs`, `advance_xtal:75`) is
unit-tested but nothing calls it — `Periph::advance_xtal`
(`esp32s31/src/periph.rs:250`) has no caller in `bus.rs`/`soc.rs` tick paths
(only the reset check at `soc.rs:897` reads `wdt.reset`), and the module doc
states explicit-XTAL processing is unsupported. Elapsed stays 0, so no stage
fires regardless of spin length. Wiring XTAL ticks (CPU cycles × 40 MHz/CPU_HZ)
into the per-tick path closes this; the fixture then prints the IDF panic
`Task watchdog got triggered…`, reboots, and on boot 2 prints
`TIMERS_REBOOTED`/`TIMERS_DONE` (RTC_NOINIT retention across the TWDT reset
is itself unproven until then).

## Rung 5 — PSRAM (`tools/s31-psram/main/main.c`)

`CONFIG_SPIRAM=y` + `CONFIG_SPIRAM_MODE_OCT=y` (the only mode choice in
`esp_psram/esp32s31/Kconfig.spiram`); boot-init default on. `esp_psram.h` at
v6.1 has no `esp_psram_get_start()` — the fixture probes
`esp_psram_get_size()` and RW-tests the window base `0x50000000`
(`SOC_IRAM_PSRAM_ADDRESS_LOW`, `soc/ext_mem_defs.h`).

Native boot verbatim (`psram-boot.stdout.txt`, `--board coreboard1`):

```text
I (31) oct_psram: vendor id    : 0x0d (AP)
I (32) oct_psram: density      : 0x05 (128 Mbit)
I (137) esp_psram: Found 16MB PSRAM device
I (138) esp_psram: Speed: 200MHz
I (329) esp_psram: SPI SRAM memory test OK
I (360) esp_psram: Adding pool of 16384K of PSRAM memory to heap allocator
PSRAM_PROBE size=16777216 start=0x50000000
PSRAM_RW v0=0xdead0001 v1=0xbeef0002 vlast=0xcafe0003
PSRAM_FOUND size=16777216 mib=16 OK
PSRAM_DONE
```

The coreboard1 preset (`BoardInputs::function_coreboard_1`,
`esp32s31/src/soc.rs:250`: 16 MiB + MR2 mode `[0x0c,0x0d,0xdd,0x80,0x20,5]`)
is exactly what IDF's octal probe decodes (density 0x05 = 128 Mbit). Note
`--board coreboard1` also selects 16 MiB flash in the CLI; the merged image
is tagged `--flash-size 2MB` but loads by offset, so the 2 MiB-tagged image
boots fine on the 16 MiB board flash.

## Rung 6 — Camera probe (`tools/s31-cam/main/main.c`)

Audit: `SOC_LCDCAM_CAM_SUPPORTED=1` (`soc_caps.h:38` esp32s31) and
`esp_driver_cam/CMakeLists.txt` compiles `dvp/src/esp_cam_ctlr_dvp_gdma.c` +
`esp_cam_ctlr_dvp_cam.c` under that cap — the DVP driver exists for S31 at
the pin (the `esp_video`/CSI path is P4-only). Minimal attempt:
`esp_cam_new_dvp_ctlr` (320×240 RGB565, `pin_dont_init=1`, `xclk_freq`
20 MHz — the driver rejects 0 even with pin_dont_init) + `esp_cam_ctlr_enable`,
with LCDCAM CAM_CTRL/CAM_CTRL1 readbacks (0x20396000+0x04/0x08). No SCCB
sensor init, no start/receive: without a sensor there is no PCLK/VSYNC, and
the CLI's `--cam-image/--cam-stream` flags are refused on S31
(`cli/src/lib.rs` setup_s31 flag list).

Native boot verbatim (`cam-boot.stdout.txt`):

```text
CAM_CTRL_INIT=0x00000000 CAM_CTRL1_INIT=0x00000000
CAM_NEW err=0x0 handle=0x2f07b2f8
CAM_CTRL_AFTER_NEW=0x00000000 CAM_CTRL1_AFTER=0x00000000
CAM_ENABLE err=0x0
CAM_CTRL_AFTER_EN=0x00000000 CAM_CTRL1_AFTER_EN=0x00000000
CAM_DONE
```

CAM_CTRL reads 0 after create/enable: the driver programs CAM_CTRL at
start/receive time (and the model's `cam_ctrl` storage only latches writes,
`esp32s31/src/lcdcam.rs:256,275`), so init-side proof is the err codes.
Capture verdict for the main lane: **driver-present, init PASS, capture
fixture-blocked** (needs a sensor model or DVP signal injection + GDMA-out
frame path proof) — recommend the FEATURES row stay ⏳ fixture-blocked with
this evidence rather than N/A.

## FE-cell recipes (for sweep lanes post-repin)

Common shape (mirrors lane #1): machine kind ESP32-S31, ROM
`esp32s31_rev0_rom.elf`, console UART0, files `{bootloader:
s31-hello-bootloader.bin, ptable: s31-hello-ptable.bin, app: s31-<fix>.bin}`
— or the single merged asset (`s31-<fix>-merged.bin` at offset 0) where the
harness takes one flash image. Flash 2 MiB except PSRAM (board coreboard1).

- **Touch** (candidate `esp32sim-touch-s31`): board `none`, no attrs today —
  the host `touch_set` seam refuses S31 pins (pinpoint rung 1), so the cell
  can only assert the baseline: `TOUCH_REG … pad0=1000`, `TOUCH_DONE`.
  Host-driven variant (after the seam lands, pad = GPIO 6+chan): expect the
  touched pad to read 300 and `int_raw` bit2 (ACTIVE) set instead of bit3.
- **DAC latch** (candidate `esp32sim-dac-s31`): board `none`, no attrs.
  Expect `DAC_LATCH1 … dc1=0x800 dc2=0x123`, `DAC_DONE`; `ADC2_RAW … raw=0`
  until the DAC→ADC feed is modelled (then ≈2048 at DC_1=0x800/4095 scale…
  exact code is a model choice for that lane to pin).
- **LEDC** (candidate `esp32sim-ledc-s31`): board `none`; assert via bridge
  `pwm_freq/pwm_duty` on GPIO10: 5000 Hz, duty ≈512/1023 (32768/65535
  rounding per `ledc_pwm_snapshot`, `esp32s31/src/soc.rs:645`), plus serial
  `LEDC_DONE`.
- **Timers/WDT** (candidate `esp32sim-timers-s31`): board `none`. Expect
  `TIMER_COUNT after_1050ms=10`; TWDT bite currently blocked — cell should
  assert `TWDT_NOT_BITTEN` (documents the unwired MWDT) until the tick pump
  lands, then flip to the panic + `TIMERS_REBOOTED` expectation.
- **PSRAM** (candidate `esp32sim-psram-s31`): board `coreboard1` (16 MiB
  flash + MR2 PSRAM preset). Expect `Found 16MB PSRAM device`,
  `PSRAM_FOUND size=16777216 mib=16 OK`, `PSRAM_DONE`.
- **Camera probe** (candidate `esp32sim-cam-s31`): board `none`, no attrs.
  Expect `CAM_NEW err=0x0`, `CAM_ENABLE err=0x0`, `CAM_DONE`. Do not assert
  frames.

## Verification

```sh
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<shared target> CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
# test result: ok. 316 passed; 0 failed; 0 ignored   (md tip base 75adb3bf;
# lane #1's 313 baseline was its older base — no engine files changed here)
```

No engine files were modified (`git status` shows only `tools/s31-*`,
`tools/build-s31-fixtures2.sh`, firmware bins, and this evidence; bins are
force-added past the `esp32s31/firmware/*.bin` ignore, as in lane #1).
Scratch (`.tmp-vitest/`: IDF clone+env, project builds, logs) was removed
after capture; rebuild per the commands above.
