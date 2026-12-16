# ESP32-S31 firmware

`tools/fetch-s31-firmware.sh` builds the images here from source with ESP-IDF v6.1
(`fff9895c82d7`) and checks their pinned SHA-256s. They are committed (CI has no IDF v6.1 to
build them; the script verifies them, and rebuilds them when a hash does not match).

- `s31-hello-*`: IDF's `hello_world` with `tools/s31-hello/sdkconfig.defaults`. See
  `docs/evidence/s31-upstream/README.md`.
- `s31-wifi-*`: `examples/c6-wifi-station` with `tools/s31-wifi/` (no display, console on USB
  Serial/JTAG, the emulator's virtual access point `esp32sim` / `esp32sim-pass` and no other
  credentials). Booted by `wifi_station_s31_mosaico` in `cli/tests/goldens.rs`.
- `s31-mosaico-board.bin`: `examples/mosaico-board` (its bootloader and partition table are
  `s31-wifi-bootloader.bin` and `s31-hello-ptable.bin`, byte for byte). Booted by
  `mosaico_board_s31` in `cli/tests/goldens.rs`.
- `s31-wifi_softap.bin`: `examples/wifi-softap` with `tools/s31-softap/sdkconfig.defaults` (16 MB
  flash, console on USB Serial/JTAG, the example's own access point `esp32sim-ap` /
  `esp32sim-pass` and no other credentials); its bootloader and partition table are
  `s31-wifi-bootloader.bin` and `s31-hello-ptable.bin`, byte for byte. Booted by
  `wifi_softap_s31_mosaico` in `cli/tests/goldens.rs`.
- `s31-sdmmc.bin`, `s31-sdspi.bin`, `s31-lcd.bin` (and their `s31-<fix>-merged.bin`):
  FIXEDBIN stimulus apps from `tools/s31-{sdmmc,sdspi,lcd}`, built by
  `tools/build-s31-fixtures.sh`; bootloader/partition table are the `s31-hello-*` set.
  See `docs/evidence/s31-fixtures/README.md` for native boot proof and FE-cell recipes.
- `s31-secread.bin`, `s31-espnow.bin`, `s31-usbhost.bin`, `s31-camcap.bin`,
  `s31-sleep.bin` (and their `s31-<fix>-merged.bin`): FIXEDBIN stimulus apps
  #3 from `tools/s31-{secread,espnow,usbhost,camcap,sleep}`, built by
  `tools/build-s31-fixtures3.sh` (merged images carry each build's own
  bootloader; partition table is the `s31-hello` pin). See
  `docs/evidence/s31-fixtures3/README.md` for native boot proof (sleep
  BLOCKED-engine on light-wake), ceilings, and FE-cell recipes.
- `esp32-eth-s31.bin`, `esp32-eth-s31-merged.bin`: IDF v6.1
  `examples/ethernet/basic` with `tools/eth-s31/sdkconfig.defaults`
  (generic PHY, YT8531 init off), built by `tools/build-eth-s31.sh`.
  Built clean; boot was BLOCKED-engine (misaligned load at GMAC+0x46
  in app_main EMAC init) until the sub-word GMAC lane fix on
  `agent/s31-misaligned-load` — native boot now reaches Ethernet
  Link Up. See `docs/evidence/eth-fixtures/README.md`
  (S31 stretch section + update).
- `lp-s31.bin`, `lp-s31-merged.bin`: ESP-IDF v6.1 (`fff9895c82d7`)
  `lp_core/lp_timer_interrupt` adapted (`tools/s31-lp`), built by
  `tools/build-lp-fixtures.sh` (offsets from `flasher_args.json`:
  0x2000/0x8000/0x10000). Boots on `esp32sim-s31` to `LP5_BOOT_S31` +
  banner, but the LP timer count never increments in the engine
  (guest-path BLOCKED-engine, 0 counts in 30 s emulated).
  `docs/evidence/lp-fixtures/README.md`.
