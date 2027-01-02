---
name: run-firmware
description: Boot and run a real ESP32-family firmware image in esp32sim — choose the chip/binary, locate the mask ROM, load bootloader+partition-table+app (or a merged flash image), bound the run with --max-seconds/--timeout/--exit-on, script input, and collect console, display, audio and flash outputs. Use whenever asked to run, boot, smoke-test or reproduce an ESP firmware in this emulator.
---

# Run firmware in esp32sim

This engine is one CLI (`esp32sim`) for every chip. It boots the chip's own mask ROM, then the real
bootloader and app — do not patch firmware to run it. Every flag below exists in
`cli/src/lib.rs` (`parse()`); the exhaustive table is `docs/guides/CLI.md`.

## 1. Pick the chip and binary

- Default chip is **S3** (`cli/src/main.rs` calls `run_cli("s3")`), so bare `esp32sim` is `--chip s3`.
- Aliases: `esp32` (classic), `s3`/`esp32s3`, `c3`/`esp32c3`, `c6`/`esp32c6`, `c5`, `h2`, `c61`,
  `h21`, `h4`, `p4`/`esp32p4`, `s31`.
- Convenience binaries (same code, preset chip): `esp32sim-c3`, `esp32sim-c5`, `esp32sim-c6`,
  `esp32sim-p4`, `esp32sim-s31`. There is **no** `-esp32`/`-h2`/`-s3` binary — use `esp32sim --chip …`.
- Build once: `cargo build --release` (binaries land in `target/release/`).

## 2. Make the mask ROM findable

The ROM ELF is Espressif's and is not in git. Either pass `--rom path/to/<chip>_rom.elf`, set
`ESP32SIM_ROM_DIR` to a directory of them, or install into
`~/.espressif/tools/esp-rom-elfs/*/`. Download all with:

```sh
tools/fetch-rom-elfs.sh .tmp-vitest/roms      # then export ESP32SIM_ROM_DIR=$PWD/.tmp-vitest/roms
```

Committed copies used by the web build already live in `web/wasm/fw/`
(`esp32s3_rev0_rom.elf`, `esp32c3_rev3_rom.elf`, `esp32c6_rev0_rom.elf`, `esp32_rev300_rom.elf`,
`esp32p4_rev0_rom.elf`, `esp32p4_rev300_rom.elf`, `esp32s31_rev0_rom.elf`).

## 3. Load images (pick one layout)

Three-image boot (the normal IDF/Arduino layout): bootloader at `0x0`, partition table at `0x8000`,
app at `0x10000`:

```sh
target/release/esp32sim --chip c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader build/bootloader/bootloader.bin \
  --ptable build/partition_table/partition-table.bin \
  --app build/your_app.bin \
  --elf build/your_app.elf \
  --max-seconds 10
```

Merged dump instead of three files:

```sh
target/release/esp32sim --chip c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --flash-image merged-flash.bin --max-seconds 10
```

`--boot app` skips ROM/bootloader and jumps the app directly to `0x10000` (useful when no ROM is
available). Add data partitions with repeatable `--flash-at 0xOFFSET=file.bin`.

## 4. Bound and observe the run

Always give a bound — `--max-seconds S` counts **emulated** time and makes the run return.

- `--exit-on "TEXT"` — stop **0** when the console prints TEXT (matched across fragments); exits **1**
  if the run ends without it. Verified today on the committed C3 hello.
- `--timeout 30s` — **wall-clock** bound; exits **124** (`500ms`, `5s`, `6.5s`, `2m`, bare = seconds).
- `--script actions.txt` — timed button/GPIO/touch/UART/ADC actions (`docs/cli.md` "Action scripts").
- `--inject "hello\n" --inject-on ">"` — UART0 input, paired by position.
- `--console usb|uart0|both|all|none` and `--console-prefix` choose the output streams.
- Save artifacts at exit: `--tft-png screen.png`, `--gram-png gram.png`, `--wav out.wav`.
- Keep guest flash changes across runs with `--flash-file board.bin` (atomic save at exit / SIGTERM);
  `--flash-out final.bin` dumps one run without changing what was loaded.

Exit statuses: `0` normal / `--exit-on` hit; `1` `--exit-on` missed or flash-save failure; `2` usage
or setup error; `124` wall timeout; `130` after a signal that saved `--flash-file`.

## 5. A command that runs from this checkout today

This is the README quick-start and was re-verified on branch `md` (exit 0, WAV + PNG written):

```sh
FW=web/wasm/fw/public
target/release/esp32sim --boot rom --rom web/wasm/fw/esp32s3_rev0_rom.elf \
  --bootloader $FW/atech-bootloader.bin --ptable $FW/atech-ptable.bin \
  --app $FW/atech-firmware.bin --script $FW/atech-script1.txt \
  --wav .tmp-vitest/out.wav --tft-png .tmp-vitest/tft.png --max-seconds 5
```

A minimal RISC-V check (also verified: `--exit-on` hit = 0, miss = 1, timeout = 124):

```sh
FW=web/wasm/fw/public
target/release/esp32sim-c3 --boot rom --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader $FW/c3-hello-bootloader.bin --ptable $FW/c3-hello-ptable.bin \
  --app $FW/c3-hello_world.bin --exit-on "Hello world" --timeout 30s
```

## 6. When something fails early

- `no <chip>_rom.elf found` → pass `--rom` or set `ESP32SIM_ROM_DIR`.
- `unknown arg --…` → the flag is not in this fork's parser; check `docs/guides/CLI.md` (not every
  upstream/esp-emu flag exists — e.g. there is no `--gdb` or `--strap-mode`).
- Image rejected for chip/revision → the bootloader/app was built for another target; rebuild for the
  selected `--chip` (P4 has rev `<3` and `≥3` image checks).
- No guest logs from an IDF app while ROM/bootloader logs appear → the app console is on
  USB-Serial/JTAG; retry with `--console both`.
- For chip-specific behavior and board models, read `FEATURES.md` and the matching `docs/esp32*.md`.
