# Getting started with the guides

These pages are the short, task-oriented entry point for the `esp32sim` CLI in this fork. The
exhaustive flag reference is [CLI.md](CLI.md); the long-form manual is
[../cli.md](../cli.md). What each chip and peripheral actually supports is tracked in
[../../FEATURES.md](../../FEATURES.md).

## Install or build

Use a prebuilt binary from a release, or build from this checkout:

```sh
cargo build --release          # target/release/esp32sim + esp32sim-c3/c5/c6/p4/s31
```

You also need the chip's mask-ROM ELF, which Espressif licenses but the repo does not ship:

```sh
tools/fetch-rom-elfs.sh .tmp-vitest/roms
export ESP32SIM_ROM_DIR=$PWD/.tmp-vitest/roms
```

Copies already used by the web build are committed under `web/wasm/fw/`
(`esp32s3_rev0_rom.elf`, `esp32c3_rev3_rom.elf`, `esp32c6_rev0_rom.elf`, …).

## First run from this checkout

The README quick-start was re-verified on branch `md` (exit 0; WAV and PNG written):

```sh
FW=web/wasm/fw/public
target/release/esp32sim --boot rom --rom web/wasm/fw/esp32s3_rev0_rom.elf \
  --bootloader $FW/atech-bootloader.bin --ptable $FW/atech-ptable.bin \
  --app $FW/atech-firmware.bin --script $FW/atech-script1.txt \
  --wav .tmp-vitest/out.wav --tft-png .tmp-vitest/tft.png --max-seconds 5
```

For a smaller RISC-V check:

```sh
FW=web/wasm/fw/public
target/release/esp32sim-c3 --boot rom --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader $FW/c3-hello-bootloader.bin --ptable $FW/c3-hello-ptable.bin \
  --app $FW/c3-hello_world.bin --exit-on "Hello world" --timeout 30s
```

## Choose a chip

`esp32sim` defaults to `--chip s3`. Other chips: `esp32`, `c3`, `c5`, `c6`, `c61`, `h2`, `h21`,
`h4`, `p4`, `s31`. The `esp32sim-c3`, `esp32sim-c5`, `esp32sim-c6`, `esp32sim-p4` and
`esp32sim-s31` binaries are just presets. Some flags are chip-gated and the parser exits 2 with
the reason (for example Wi-Fi flags are refused on H2/H21/H4; `--wifi` belongs to the C6
co-processor in a P4 `--coproc` run).

## Task guides

- [CLI.md](CLI.md) — every `--flag` accepted by `cli/src/lib.rs`, one row each.
- [NETWORKING.md](NETWORKING.md) — virtual Wi-Fi AP/STA, NAT, pcap, port forwards.
- [FLASHING.md](FLASHING.md) — flash images, persistent flash file, esptool over TCP, eFuse state.
- [HOST-INTERFACES.md](HOST-INTERFACES.md) — UART TCP, action scripts, web server, socket boards,
  USB-host scripts and artifact files.
- [THREAD.md](THREAD.md) — 802.15.4/Thread/Zigbee and the Cooja path (C6/C5/H2/S31).
- [BROWSER.md](BROWSER.md) — the WASM build, npm package and bridge exports.

The same workflows are packaged as agent skills under
[`skills/`](../../skills/): `run-firmware`, `debug-firmware`, `find-memory-leaks`,
`profile-firmware`, `test-network-firmware`, `flash-and-efuse`.

## Rules that save time

- Always bound a run: `--max-seconds S` (emulated time) and/or `--timeout DUR` (wall clock).
- `--elf` wants an ELF with symbols, not the `.bin`; passing a `.bin` is a hard error.
- `--exit-on` matches the console text exactly (across fragmented output); missing it exits 1.
- Emulator diagnostics are stderr (`[emu] …`), guest console is stdout; `--log-file` redirects
  only the diagnostics.
- The full existing docs (`getting-started.md`, `quick-start.md`, `cli.md`, `boards.md`,
  `peripherals.md`, `wasm.md`, …) remain the deep reference; these guides only route to them.
