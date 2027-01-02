# Engine audit vs Espressif esp-emulator v1.7.0 (2027-01-02)

Scope: items from the esp-emulator 1.4/1.5/1.6/1.7 release notes checked
against this tree. Verdicts are code-verified (file:line), not assumed.

## Already OK (evidence in tree)

- SD card clock timing (P4 timed bus): `esp-periph/src/sdmmc.rs` card-clock
  divider + `bus_ns`; P4 feeds decoded source (`esp32p4/src/periph.rs`),
  `--sd-timing` opt-in; tests in `esp-periph/tests/sdmmc.rs`.
  Gap remains: classic/S3/S31 reject `timed_bus` (no clock decode) — same
  limitation class as official for those chips' untimed SPI-mode path.
- UART RX timeout + FIFO threshold: `esp-periph/src/uart.rs` timeout math +
  tests; every chip calls `pace_input`/`input_deadline`. S31 intentionally
  models the timeout as a level while FIFO non-empty (documented).
- System timer monotonicity: counter only increments
  (`esp-periph/src/systimer.rs`); idle skip ticks once with the chunk.
- PIE sat/trunc on P4/S31: `riscv-rv32` semantics tests pass (11) +
  objdump_diff (9 passed, 2 external ignored).
- Sleep light/deep timer wake: ✅ all chips incl. C5/H2 in FEATURES.
  H2: `esp32h2/src/sleep.rs` (light resume + deep reboot cause 5, tests).
  C5: `esp32c5/src/sleep.rs` RTC-slow gated light sleep + wake path.
- Ethernet: ESP32/P4/S31 EMAC present; link-rate wire-time NOT modelled
  (frames complete in one `eth_step`) — documented gap, needs a
  scheduled-completion queue per chip (multi-chip feature, not a fix).
- LP core: C6 + S31 runners exist (S31 LP mailbox modelled).

## Fixed in this wave

- SPI single-pad MOSI/MISO loopback: shared `master_miso` helper
  (`esp-soc/src/board.rs`) wired to every GP-SPI completion site incl.
  classic ESP32; unit test covers data-phase echo + 0xFF tail.
- S31 SARADC paced gate accepts CONTINUE_MODE_EN as well as SCAN mode
  (`091e2090`, CI run 53255497632 was the only failure after goldens).

## Not audited / known gaps (honest)

- Crypto mode-level coverage (SHA modes per chip, AES-GCM P4/S31, ECC
  P-256/P-384, Key Manager/HUK, RSA operand clearing on reset, flash-enc
  >16MB tweak, S31 eFuse last-block burn): models exist
  (`esp-periph/src/sha.rs|aes.rs|rsa.rs`) but a line-level audit was not
  completed in this wave — needs a dedicated pass with IDF header cites.
- Secure Boot V1 coding schemes (3/4) on classic: claimed ✅ in FEATURES;
  burn-path parity not re-verified this wave.
- PMU/APM/PMS fault enforcement and ESP-TEE (C5/C6/H2): no matrix rows;
  enforcement depth varies per chip — audit pending.
- P4 media: MIPI DSI/CSI/ISP/H.264 encoder, JPEG+PPA on P4/S31 — not
  modelled (no FEATURES rows). Largest remaining engine item.
- Sleep wake sources beyond timer/GPIO (UART/EXT1/touch/LP-IO): partial
  per chip; official emulator lists the same gaps on most chips.

## Verification commands (this wave)

- `cargo check --workspace --tests` clean
- `cargo clippy -p esp32sim -p esp32sim-wasm -p esp-periph -p esp-soc --all-targets -- -D warnings` clean
- cli lib 83 passed; esp-periph sdmmc 31; spi_nand 4; usb 69; loopback 3
