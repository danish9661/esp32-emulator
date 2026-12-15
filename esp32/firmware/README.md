# Classic ESP32 firmware

- `esp32-eth-classic.bin`, `esp32-eth-classic-merged.bin`: ESP-IDF
  v5.5.4 `examples/ethernet/basic` built for `esp32` with
  `tools/eth-classic/sdkconfig.defaults` (internal EMAC, LAN87xx
  PHY), by `tools/build-eth-fixtures.sh`. Merged offsets
  (bootloader 0x1000, partition table 0x8000, app 0x10000) are from
  the build's `flasher_args.json`. Native boot proof (Link Up, no
  IP without a relay) and hashes:
  `docs/evidence/eth-fixtures/README.md`.
