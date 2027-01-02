# Test apps

This directory indexes the applications used to test `esp32sim`. The emulator's real regression
suite is **not** a collection of 30 hand-written apps here — it is the committed firmware plus the
bit-exact golden tests in [`../cli/tests/goldens.rs`](../cli/tests/goldens.rs). What lives here:

| Piece | Path | Role |
| --- | --- | --- |
| Release boot smoke (script) | [`../tools/smoke-boot.sh`](../tools/smoke-boot.sh) | One hello boot per chip, marker only; used by [`../.github/workflows/smoke.yml`](../.github/workflows/smoke.yml) after a release and runnable locally |
| Minimal IDF smoke app | [`smoke/`](smoke/) | A tiny target-agnostic IDF app you can build yourself; verified for `esp32c3` and `esp32` with ESP-IDF v5.5.4 |
| Per-chip hello projects | [`../examples/hello_world*`](../examples/) | The upstream IDF hello_world sources for every supported chip |
| Full example corpus | [`../examples/`](../examples/) | 49 IDF/Arduino projects covering WiFi, BLE, Thread, displays, sensors, storage, USB and cameras |
| Golden regression suite | [`../cli/tests/goldens.rs`](../cli/tests/goldens.rs), [`../tests/golden/`](../tests/golden/) | Committed firmware booted from the mask ROM; console text, instruction counts and audio hashes compared bit-for-bit |

## Run the suite

The golden tests need the mask ROM ELFs, which are not committed. The pinned fetch script
downloads and verifies them (same script CI uses):

```sh
tools/fetch-rom-elfs.sh roms

# Full golden suite, exactly as CI runs it (ignored tests included, developer-only external_* skipped):
ESP32SIM_ROM_DIR=$PWD/roms cargo test --release --workspace -- --include-ignored --skip external_

# One chip's hello golden:
ESP32SIM_ROM_DIR=$PWD/roms \
  cargo test --release -p esp32sim --test goldens hello_world_c3 -- --include-ignored
```

The faster marker-only boot smoke uses the same committed hello images and the release binaries:

```sh
cargo build --release --workspace
ESP32SIM_ROM_DIR=$PWD/roms tools/smoke-boot.sh all
# or one chip:
ESP32SIM_ROM_DIR=$PWD/roms tools/smoke-boot.sh c3
```

After a release, the **smoke** workflow installs the published `linux-x86_64` tarball and runs
the same six rows (see [`.github/workflows/smoke.yml`](../.github/workflows/smoke.yml)).

## Per-chip hello matrix

These are the rows `tools/smoke-boot.sh` and the post-release workflow run. The command lines
mirror the `hello_*` tests in `cli/tests/goldens.rs`.

| Chip | Smoke id / binary | Mask ROM (from `fetch-rom-elfs.sh`) | Committed firmware | Golden test |
| --- | --- | --- | --- | --- |
| ESP32 (classic Xtensa) | `esp32` / `esp32sim --chip esp32` | `esp32_rev300_rom.elf` | `web/wasm/fw/public/classic-hello-*.bin` | `hello_world_classic` |
| ESP32-S3 | `s3` / `esp32sim` | `esp32s3_rev0_rom.elf` | `web/wasm/fw/public/hello-{bootloader,ptable}.bin`, `hello_world.bin` | `hello_world_s3` (+ reboot/profiles) |
| ESP32-C3 | `c3` / `esp32sim-c3` | `esp32c3_rev3_rom.elf` | `web/wasm/fw/public/c3-hello-*.bin` | `hello_world_c3` (+ reboot) |
| ESP32-C6 | `c6` / `esp32sim-c6` | `esp32c6_rev0_rom.elf` | `web/wasm/fw/public/c6-hello-*.bin` | `hello_world_c6` (+ reboot) |
| ESP32-P4 | `p4` / `esp32sim-p4` | `esp32p4_rev0_rom.elf`; `esp32p4_rev300_rom.elf` for rev ≥ 3 | `web/wasm/fw/public/p4-hello-*.bin` | `hello_world_p4`, `_smp`, `_rev3`, `_rev3_smp` |
| ESP32-S31 | `s31` / `esp32sim-s31` | `esp32s31_rev0_rom.elf` | `esp32s31/firmware/s31-hello-*.bin` | `hello_s31_flash_16mb` (and the S31 board/demo goldens) |
| ESP32-C5 | no smoke row yet / `esp32sim-c5` | `esp32c5_rev100_rom.elf` | no committed hello image yet | none |

The prebuilt images the goldens boot are committed under
[`../web/wasm/fw/public/`](../web/wasm/fw/public/) (and
[`../esp32s31/firmware/`](../esp32s31/firmware/) for the IDF v6.1 S31 builds). Some larger or
third-party images are fetched by `tools/fetch-*.sh` instead; the golden file comments say which.

## The `examples/` corpus

Every directory below is a real IDF/Arduino project with its own README. They are the library of
potential test apps; only a subset currently has automated goldens (the hello family above plus
WiFi station, BLE server/advertiser, SD/USB, P4 hosted, display-panel and other tests in
`goldens.rs`). Example sources are not built by CI; the goldens boot prebuilt, pinned images.

| Example | Upstream title (from its README) |
| --- | --- |
| [`arduino-busy-poll`](../examples/arduino-busy-poll/) | Arduino busy-poll and `delay()` |
| [`ble-two-link-conn`](../examples/ble-two-link-conn/) | BLE two-simultaneous-link fixture (ESP32-C3 full mode) |
| [`ble-tx-power`](../examples/ble-tx-power/) | BLE TX-power fixture |
| [`ble-tx-power-classic`](../examples/ble-tx-power-classic/) | BLE TX-power classic fixture |
| [`ble-tx-power-classic-conn`](../examples/ble-tx-power-classic-conn/) | BLE TX-power classic connected-link fixture |
| [`ble-tx-power-conn`](../examples/ble-tx-power-conn/) | BLE TX-power connected-link fixture |
| [`c3-ble-advertiser`](../examples/c3-ble-advertiser/) | C3 BLE advertiser |
| [`c3-ble-server`](../examples/c3-ble-server/) | C3 BLE GATT server |
| [`c6-radio-dashboard`](../examples/c6-radio-dashboard/) | C6 radio dashboard |
| [`c6-wifi-station`](../examples/c6-wifi-station/) | C6 WiFi station |
| [`classic-camera`](../examples/classic-camera/) | Classic ESP32 public-driver camera fixture |
| [`crypto-tls`](../examples/crypto-tls/) | Wi-Fi and TLS accelerator fixture |
| [`custom-aht`](../examples/custom-aht/) | AHT10 / AHT21 custom board |
| [`custom-bmp180`](../examples/custom-bmp180/) | BMP180 on a custom ESP32-S3 board |
| [`custom-bmp3`](../examples/custom-bmp3/) | BMP388 / BMP390 on a custom ESP32-S3 board |
| [`custom-cardkb2`](../examples/custom-cardkb2/) | CardKB2 on a custom ESP32-S3 board |
| [`custom-ili9341-spi`](../examples/custom-ili9341-spi/) | ILI9341 over hardware SPI on a custom ESP32-S3 board |
| [`custom-pcf8523`](../examples/custom-pcf8523/) | PCF8523 on a custom ESP32-S3 board |
| [`custom-pn532`](../examples/custom-pn532/) | PN532 on a custom ESP32-S3 board |
| [`custom-sht2x`](../examples/custom-sht2x/) | SHT2x family on a custom ESP32-S3 board |
| [`custom-tcs34725`](../examples/custom-tcs34725/) | TCS34725 on a custom ESP32-S3 board |
| [`custom-tmp102`](../examples/custom-tmp102/) | TMP102 and MAX30205 on a custom ESP32-S3 |
| [`cyd-touchtest`](../examples/cyd-touchtest/) | CYD touch test |
| [`esp-hosted-p4`](../examples/esp-hosted-p4/) | ESP-Hosted: an ESP32-P4 with an ESP32-C6 co-processor |
| [`etm-gptimer-gpio`](../examples/etm-gptimer-gpio/) | ETM proof fixture (GPTimer ↔ GPIO capture/toggle) |
| [`hello_world`](../examples/hello_world/) | Hello World Example (generic target; the committed S3 hello image) |
| [`hello_world-c3`](../examples/hello_world-c3/) | IDF hello_world for the ESP32-C3 |
| [`hello_world-c6`](../examples/hello_world-c6/) | IDF hello_world for the ESP32-C6 |
| [`hello_world-classic`](../examples/hello_world-classic/) | Classic ESP32 hello (also PlatformIO) |
| [`hello_world-p4`](../examples/hello_world-p4/) | IDF hello_world for the ESP32-P4 (single/dual core, rev <3 and rev ≥3) |
| [`micropython-ble`](../examples/micropython-ble/) | MicroPython BLE on esp32sim |
| [`mosaico-board`](../examples/mosaico-board/) | ESP-Mosaico board bring-up (keys, motor, IMU, magnetometers) |
| [`mosaico-demo`](../examples/mosaico-demo/) | ESP-Mosaico demo: a compass on the round AMOLED |
| [`s3-ble-candle`](../examples/s3-ble-candle/) | S3 BLE candle |
| [`schematik-tdisplay`](../examples/schematik-tdisplay/) | Schematik T-Display |
| [`sd_card-p4`](../examples/sd_card-p4/) | IDF sd_card (SDMMC) for the ESP32-P4 |
| [`sd_card-p4-sectors`](../examples/sd_card-p4-sectors/) | IDF sd_card (SDMMC) with long sector transfers, for the ESP32-P4 |
| [`thread-ot`](../examples/thread-ot/) | Real Thread (OpenThread) firmware proof on the ESP32-C6 |
| [`ttgo-tdisplay`](../examples/ttgo-tdisplay/) | LilyGO TTGO T-Display: spot prices in MicroPython |
| [`twai-loopback`](../examples/twai-loopback/) | TWAI (CAN) loopback fixture |
| [`ulanzi-tc001`](../examples/ulanzi-tc001/) | Ulanzi TC001 · AWTRIX 3 in the emulator |
| [`usb_msc-p4`](../examples/usb_msc-p4/) | IDF tusb_msc (SD card) for the ESP32-P4 |
| [`usb-sd-s3`](../examples/usb-sd-s3/) | USB-OTG and SDMMC on the ESP32-S3 (stock IDF examples) |
| [`waveshare-c6-lcd147`](../examples/waveshare-c6-lcd147/) | Waveshare ESP32-C6-LCD-1.47 — the IEEE 802.15.4 energy scanner |
| [`waveshare-cam`](../examples/waveshare-cam/) | Waveshare ESP32-S3-CAM-OV5640 in the emulator |
| [`waveshare-lcd4b`](../examples/waveshare-lcd4b/) | Waveshare ESP32-S3-Touch-LCD-4B energy panel |
| [`wifi-apsta`](../examples/wifi-apsta/) | WiFi AP+STA |
| [`wifi-softap`](../examples/wifi-softap/) | WiFi SoftAP |
| [`wifi-station`](../examples/wifi-station/) | IDF WiFi station — specimen for WiFi emulation |
| [`xiao-esp32c6`](../examples/xiao-esp32c6/) | Seeed Studio XIAO ESP32-C6 — user LED and BOOT button |

## CoreMark and WPA3 stations

There is intentionally **no** `coremark/` or `wpa3_sta/` placeholder yet. Neither project exists
in `examples/`, and an empty directory or an unbuilt copy would be decoration, not a test. Add one
only when all of the following are true:

1. The app builds with a named ESP-IDF version (the repo standard is v5.5.4; S31 uses v6.1).
2. It boots under the matching `esp32sim-*` binary from the fetched mask ROM and prints a stable
   marker/result line (CoreMark's `CoreMark 1.0 ... Correct operation validated.`; the WPA3
   station's join/DHCP/ping lines).
3. Its firmware is either committed like the hello images, or fetched and checksum-pinned by a
   `tools/fetch-*.sh` script.
4. It is wired into `cli/tests/goldens.rs` (bit-exact) or `tools/smoke-boot.sh` (marker-only), so
   CI actually runs it.

For a WPA3 station specifically, first confirm the emulator's WiFi model implements the SAE
handshake the image negotiates; a WPA2-only virtual AP cannot validate WPA3.

## Adding another smoke app

1. Put its sources under `test_apps/<name>/` as a normal IDF project (`CMakeLists.txt`, `main/`).
2. Build and boot it locally for the target, as in [`smoke/README.md`](smoke/README.md).
3. Prefer reusing a project already in `examples/` and adding its firmware to the golden/smoke
   harness over duplicating it here.
