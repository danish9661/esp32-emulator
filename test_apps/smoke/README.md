# smoke — minimal boot-marker IDF app

A tiny, target-agnostic ESP-IDF application for booting a **self-built** image in `esp32sim`.
It prints one stable marker and then a 1 Hz heartbeat:

```text
ESP32SIM_SMOKE_OK target=esp32c3 cores=1 revision=4
smoke heartbeat 0
...
```

The automated post-release smoke does **not** build this app — it boots the committed
`hello_world` images with [`../../tools/smoke-boot.sh`](../../tools/smoke-boot.sh). This project is
for when you want to compile and run your own minimal firmware. For the full explanation of the
test suite, see [`../README.md`](../README.md).

## Build

```sh
. $HOME/esp-idf-v5.5.4/export.sh          # or your IDF v5.5.x install
cd test_apps/smoke
idf.py set-target esp32c3 build          # one target per build/ tree; set-target fullcleans
```

Products:

- `build/bootloader/bootloader.bin`
- `build/partition_table/partition-table.bin`
- `build/smoke.bin`

The same sources build for `esp32`, `esp32s3`, `esp32c3`, `esp32c6` and `esp32p4` (the targets the
committed hello matrix covers); nothing here is chip-specific.

## Boot it in the emulator

Fetch the mask ROM ELFs once (or use an ESP-IDF install's copy under
`~/.espressif/tools/esp-rom-elfs/<release>/`):

```sh
tools/fetch-rom-elfs.sh roms
```

Then, for the C3:

```sh
../../target/release/esp32sim-c3 \
  --rom roms/esp32c3_rev3_rom.elf --boot rom --flash-mb 4 \
  --bootloader build/bootloader/bootloader.bin \
  --ptable     build/partition_table/partition-table.bin \
  --app        build/smoke.bin \
  --max-seconds 5
```

You should see `ESP32SIM_SMOKE_OK target=esp32c3 ...` and the heartbeats, and the process exits 0
when guest time reaches the limit.

For other targets use the matching binary, ROM and flash size (the same flags
[`tools/smoke-boot.sh`](../../tools/smoke-boot.sh) uses for the committed hello images):

| Target | Binary | ROM file | Extra flags |
| --- | --- | --- | --- |
| `esp32` | `esp32sim --chip esp32` | `esp32_rev300_rom.elf` | `--board esp32dev --console uart0` |
| `esp32s3` | `esp32sim` | `esp32s3_rev0_rom.elf` | `--board none --console uart0` |
| `esp32c3` | `esp32sim-c3` | `esp32c3_rev3_rom.elf` | `--flash-mb 4` |
| `esp32c6` | `esp32sim-c6` | `esp32c6_rev0_rom.elf` | `--flash-mb 4` |
| `esp32p4` | `esp32sim-p4` | `esp32p4_rev0_rom.elf` (or `esp32p4_rev300_rom.elf` for rev ≥ 3) | `--flash-mb 2` |
| `esp32s31` | `esp32sim-s31` | `esp32s31_rev0_rom.elf` | `--flash-mb 16 --console uart0` |

A complete classic-ESP32 invocation:

```sh
../../target/release/esp32sim --chip esp32 \
  --rom roms/esp32_rev300_rom.elf --board esp32dev --boot rom --no-dump --console uart0 \
  --bootloader build/bootloader/bootloader.bin \
  --ptable     build/partition_table/partition-table.bin \
  --app        build/smoke.bin --max-seconds 5
```

## Verification status (this tree)

Verified on 2027-01-02 with ESP-IDF v5.5.4 (`~ /esp-idf-v5.5.4`) and the workspace's
`target/release` binaries:

- **`esp32c3`** — `idf.py set-target esp32c3 build` succeeded; `esp32sim-c3` booted the image from
  `esp32c3_rev3_rom.elf` and printed `ESP32SIM_SMOKE_OK target=esp32c3 cores=1 revision=4` plus
  heartbeats; exit 0.
- **`esp32` (classic Xtensa)** — `idf.py set-target esp32 build` succeeded; `esp32sim --chip esp32`
  booted it from `esp32_rev300_rom.elf` and printed
  `ESP32SIM_SMOKE_OK target=esp32 cores=2 revision=300`; exit 0.
  - Environment note: in that shell `export.sh` put the RISC-V toolchain on `PATH` but not the
    Xtensa one, so the build was run with
    `~/.espressif/tools/xtensa-esp-elf/esp-14.2.0_20260121/xtensa-esp-elf/bin` prepended. A normal
    IDF installation does not need this.

Not rebuilt locally for `esp32s3`, `esp32c6` or `esp32p4`; the source uses no target-specific APIs,
and the corresponding *committed* hello images for all six chips pass
`tools/smoke-boot.sh all` against the same release binaries.

## Layout

```text
CMakeLists.txt          # project(smoke), includes $IDF_PATH project.cmake
sdkconfig.defaults      # intentionally empty of target choices
main/CMakeLists.txt
main/smoke_main.c       # the marker + heartbeat app
```

`build/`, `sdkconfig` and `managed_components/` are local-only (see `.gitignore`).
