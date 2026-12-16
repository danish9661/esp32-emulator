# ESP32-C5 firmware

- `lp-c5.bin`, `lp-c5-merged.bin`: ESP-IDF v5.5.4
  `examples/system/ulp/lp_core/lp_timer_interrupt` adapted
  (`tools/lp-c5`), built by `tools/build-lp-fixtures.sh`. The LP
  program is the example's own lp_timer interrupt incrementing the
  shared `ulp_lp_timer_intr_count`; the HP main prints `LP5_BOOT_C5`,
  the example banner, each new `Interrupt count: N` once and
  `LP5_DONE_C5` at count 6. Merged offsets (bootloader 0x2000,
  partition table 0x8000, app 0x10000) are from the build's
  `flasher_args.json`. Native boot PASS (counts 1-6 strictly
  increasing) on `esp32sim-c5` with `esp32c5_rev0_rom.elf`:
  `docs/evidence/lp-fixtures/README.md`.
