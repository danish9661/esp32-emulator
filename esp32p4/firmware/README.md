# ESP32-P4 firmware

- `esp32-eth-p4.bin`, `esp32-eth-p4-merged.bin`: ESP-IDF v5.5.4
  `examples/ethernet/basic` built for `esp32p4` with
  `tools/eth-p4/sdkconfig.defaults` (internal EMAC/GMAC, LAN87xx
  PHY), by `tools/build-eth-fixtures.sh`. Merged offsets
  (bootloader 0x2000, partition table 0x8000, app 0x10000) are from
  the build's `flasher_args.json`. This is an IDF-default rev>=3.1
  image (ECO5 ROM / rev>=3 model required; the rev<3 ROM faults in
  the bootloader). Native boot proof and hashes:
  `docs/evidence/eth-fixtures/README.md`.
- `lp-p4.bin`, `lp-p4-merged.bin`: ESP-IDF v5.5.4
  `examples/system/ulp/lp_core/lp_timer_interrupt` adapted
  (`tools/lp-p4`), built by `tools/build-lp-fixtures.sh` (offsets from
  `flasher_args.json`: 0x2000/0x8000/0x10000). IDF-default rev>=3.1
  image: boots on the rev300 ROM to `LP5_BOOT_P4` + banner, but the LP
  timer count never increments in the engine (guest-path
  BLOCKED-engine, 0 counts in 30 s emulated).
  `docs/evidence/lp-fixtures/README.md`.
