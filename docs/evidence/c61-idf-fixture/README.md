# ESP32-C61 IDF core-peripheral fixture — built + native-booted to guest main

Branch `agent/c61-idf-fixture` (base `md` `3a56b449`). One IDF
(not Arduino) ESP32-C61 app, `tools/c61-core/`, built with ESP-IDF
v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`, target
`esp32c61`) into app + merged flash images in
`esp32c61/firmware/` (`c61-core.bin`, `c61-core-merged.bin`), via
`tools/build-c61-fixture.sh`. This bypasses the Arduino blocker:
Arduino core 3.3.10–4.0.0 publishes no `esp32c61-libs` tool package,
so FE Arduino compiles for C61 fail at `bootloader_qio_80m.elf`;
IDF v5.5.4 carries full C61 SoC support in the local tree.

The merged image boots the engine end to end —
`ESP-ROM:esp32c61-eco3-20250228` (`boot:0xf (SPI_FAST_FLASH_BOOT)`,
strap fix on md) → 2nd-stage bootloader → guest `app_main` →
`C61_CORE_DONE`. Full serial + emu summary: `boot-run.log` beside
this README. No FE spec, FEATURES, or push changes in this lane.

## Guest token map (single app, sequential, never aborts early)

`C61_APP_START`, then per stage (prompt pin table: UART0 native
TX11/RX10 is the console; ADC1 CH0 = GPIO1 per
`soc/esp32c61/include/soc/adc_channel.h:8-9`; SPI2 native
CLK6/MOSI7/MISO2/CS8 per `soc/spi_pins.h`):

- UART1 echo attempt on TX26/RX27: write 14 bytes, read 0
  (`(none)`) — engine UART1 has no TX→RX loop, printed verbatim.
- GPIO22 output toggle+readback: level 0 → 0, level 1 → 1.
- ADC one-shot (`adc_oneshot`, ADC_UNIT_1 CH0/GPIO1): raw 0 ×3
  (no host `adc_set_raw` seed on the native CLI path).
- Temperature: bare decode at the C61 APB SARADC TSENS_CTRL
  (`0x6000E058`, `apb_saradc_reg.h:736`) prints `raw=0 ready=0
  ctrl=0x00418000 polls=1001`, `milli=-20520`; then the IDF
  `esp_driver_tsens` path prints its own errors verbatim
  (`temperature_sensor_install` → `C61_TEMP_IDF_INSTALL err=0x102`,
  "Out of testing range" — unseeded raw 0). `SOC_TEMP_SENSOR_SUPPORTED=1`
  on esp32c61 (`soc_caps.h:31`), so the driver exists; the bare
  decode is authoritative either way.
- I2C0 master (SCL12/SDA13) probe + transmit/receive at `0x68`
  (DS3231): `probe err=0x105`, `xfer err=0x103`, data `00 00 00` —
  no bridge regfile natively, NACK/timeout verbatim. The FE cell
  with the DS3231 component proves exact readback later.
- SPI2 master (CLK6/MOSI7/MISO2/CS8): `spi_device_polling_transmit`
  of `a55ac33c` → `err=0x0 rx=ffffffff` (no slave; engine logs
  `spi2: 1 transfers`). Polling (DMA disabled) on purpose: the
  engine's C61 GDMA is the cloned v1 set (silicon is GDMA v2), so a
  DMA-armed `spi_device_transmit` never completed in an earlier
  guest build; the polling path exercises the same GPSPI2 CMD/USR
  registers through the completion path the engine models.
- LEDC: timer 5 kHz/10-bit (`get_freq=5000`), channel config on
  GPIO24, duty 512 set+update, freq readback 5000.
- `C61_CORE_DONE`, then idle loop.

## Build recipe (reproduce)

```
. ~/esp-idf-v5.5.4/export.sh
tools/build-c61-fixture.sh
```

Script gates (both logged): disk abort below 6144 MiB free
(re-checked after build); RAM wait (bounded 20 min) for
MemAvailable ≥4096 MiB on two consecutive readings with load1
≤12. Build runs in `.tmp-vitest/projects/c61-core` with
`ninja -j2`, logs in `.tmp-vitest/logs/c61-core-build.log`;
build dir deleted after merge. Merged offsets are read from the
build's `flasher_args.json` (not assumed): **bootloader `0x0`**
(not 0x2000), partition table `0x8000`, app `0x10000`, mode
`dio`, freq `80m`, size `4MB`; esptool merge operation probed
(`merge_bin` underscore vs `merge-bin` dashed, eth-lane pattern).

Observed (final build): disk avail 7804 MiB at start, 7729 MiB
after; RAM gate passed at 6316/5778 MiB, load1 8.48/8.57.
First build attempt failed at the guest compile
(`gpio_get_input_level` not in the 5.5.4 driver API) — fixed to
`gpio_get_level` readback; second build (DMA `spi_device_transmit`)
compiled and merged but wedged at runtime (above); third build
(polling SPI) is the committed image.

SHAs (final build): app `c61_core.bin` =
`84c1a14d4905e82ab5f38625cfcf3024c6cd2a85f3635db18b21919f209787b1`
(279168 bytes), bootloader `1555eb19…` (same as first build —
unchanged sources), partition table `7f00b6c0…`, merged
`c61-core-merged.bin` =
`57396a273c08ae4ece35042e51ea16e06a736fd3b76a64516cfd4b4073c03438`
(344704 bytes).

## Native boot (the proof)

CLI built fresh in this worktree's scratch target
(`CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target`, jobs=2;
includes the three engine fixes below):

```
cp esp32c61/firmware/c61-core-merged.bin .tmp-vitest/boot-flash.bin
esp32sim --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash.bin --board none --max-seconds 5
```

(A copy is booted because `--flash-image` is written back at exit;
the committed merged bin keeps its build hash.) Verbatim chain:
ROM banner + `boot:0xf (SPI_FAST_FLASH_BOOT)` → bootloader
(`chip revision: v1.0`, `efuse block revision: v0.3`, SPI 80MHz
DIO 4MB, partition table, 5 app segments, `Loaded app from
partition at offset 0x10000`) → `cpu_start`/`app_init`
(`c61_core`, `c61-core-1`, IDF v5.5.4) → `C61_APP_START` …
`C61_CORE_DONE`; stop line: 800000000 insns, 0 exceptions,
510 interrupts, `[emu] spi2: 1 transfers`.

Boot needed three small, header-sourced engine fixes on this
branch (each was the next stall in sequence; without them the ROM
or bootloader never reaches the app):

1. **SPI_MEM AXI_ADDR_CTRL offset** (`esp32c61/src/periph.rs`,
   `SpiMemC61`): fifo-empty readback moved `0x170` → `0x178`
   (IDF v5.5.4 `spi_mem_c_reg.h:2238`; `0x170` is
   `SPI_MEM_AXI_ERR_ADDR` `:2194`). ROM `SPI_init` polled
   `SPI0+0x178` at `0x40027db0` forever. Same layout/fix as the
   C5's `SpiMemC5` arm.
2. **Cache operation-register offsets** (`Cache::read`): FREEZE
   `0x2c→0x28`, LOCK `0x88→0x84`, SYNC `0x98→0x94`,
   PRELOAD `0xd8→0xd4`, AUTOLOAD `0x134→0x130` (IDF v5.5.4
   `cache_reg.h:92,244,319,414,474`; DONE bits unchanged). ROM
   `Cache_Suspend_Autoload` polled AUTOLOAD_DONE at `+0x130`.
   This resolves the "five modelled operation registers kept
   cloned" deferred row in `esp32c61/C61-DELTA.md` for these arms.
3. **Efuse SYS2 seeding + core user counters**:
   `efuse_c61` now seeds `EFUSE_RD_MAC_SYS2_REG (+0x4c,
   efuse_reg.h:605ff)` — wafer [5:4]/[3:0], blk [12:11]/[10:8],
   FLASH_CAP [15:13], FLASH_VENDOR [18:16], PKG [28:26] — with
   wafer v1.0 at the call site (was C6-layout words at
   `+0x50/+0x54`, wafer v0.1), because the 2nd-stage bootloader
   (`efuse_hal_chip_revision`) read v0.0 and refused the app
   (`min_chip_rev_full` v1.0) in a reset loop. And
   `C61::new_core` sets `user_counters = true` (mirrors C5): the
   C61 has no `SOC_CPU_HAS_CSR_PC`, so IDF's
   `esp_cpu_get_cycle_count` reads CSR `cycle`
   (`rv_utils.h:106-108`) and `bootloader_fill_random` spun
   forever on `rdcycle` reading 0 after mapping segment 0.

## FE hand-off (uncommitted copy for the main lane)

`public/firmware/esp32c61-core-fixture.bin` in the FE checkout =
engine `esp32c61/firmware/c61-core-merged.bin`, sha256
`57396a27…` (identical, verified). Left uncommitted there for
the main lane to commit with its spec cell.

FE cell splitting recipe (for the main/FE lanes): boot the merged
fixture on the C61 machine and split assertions per stage —
console `ESP-ROM…boot:0xf` + bootloader lines + `C61_APP_START`;
GPIO readback `0/1`; ADC raw under a seeded `--adc-raw`-equivalent
bridge value (expect the seeded count verbatim, 3 reads); TSENS
under a seeded host temperature (bare `ready=1` + `raw`/`milli`
from the conversion, then IDF driver milli); I2C with the DS3231
component at `0x68` (probe `err=0x0`, xfer seeds BCD time bytes —
exact readback cell); SPI slave loopback/responder (rx echoes
or responder bytes instead of `ffffffff`); LEDC snapshot
(5000 Hz, duty 512/1023) via the pwm-output seam. UART1 echo
needs TX→RX wiring to assert the line; until then assert
`WRITE n=14` only.

## Verification

- `cargo test --release -p esp32c61` (scratch target, jobs=2):
  **192 passed, 0 failed, 3 ignored** (every suite `ok`).
- `cargo clippy --release -p esp32c61 --all-targets -- -D warnings`:
  clean.
- Native boot: `boot-run.log` (`C61_CORE_DONE`, 0 exceptions).
- Scratch (IDF build copies, cargo target, boot flash copy,
  traces) lived only under this worktree's `.tmp-vitest/` and is
  deleted at lane end.
