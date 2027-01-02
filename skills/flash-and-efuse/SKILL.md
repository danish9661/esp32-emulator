---
name: flash-and-efuse
description: Flash and inspect emulated ESP32 flash/eFuses with stock esptool/espefuse over the emulator's raw TCP UART (--uart-tcp socket:// plus --strap download mode), or manage flash images directly (--flash-image/--flash-file/--flash-out/--flash-at) and load provisioned eFuse state (--efuse-regs). Contains the exact esptool v5 commands verified today (flash-id, read-flash, write-flash with hash verify, espefuse summary, and persistence through --flash-file) and the strap values per chip. There is no --strap-mode flag; this engine takes the raw GPIO_STRAP value.
---

# Flash and eFuse workflows

Two distinct jobs live here:

1. **Manage the flash array the emulator boots** — image files, persistence and data partitions
   (no esptool needed).
2. **Drive the ROM download protocol with stock esptool/espefuse** over `--uart-tcp`, exactly like a
   board on a serial port.

All flags are real parser arms; the esptool flow below was re-verified on branch `md` with
esptool/espefuse v5.3.1 and the release `esp32sim-c3` binary.

## 1. Flash images without esptool

Normal development still uses the three images at their offsets:

```sh
esp32sim-c3 --boot rom --bootloader build/bootloader/bootloader.bin \
  --ptable build/partition_table/partition-table.bin --app build/app.bin
```

- `--flash-image merged.bin` — one whole-flash dump at offset 0 (Intel HEX also accepted).
- `--flash-at 0x310000=spiffs.bin` — add/replace a partition image at a hex offset (repeatable).
- `--flash-file board.bin` — **persistent** flash: loaded when the file already holds an image,
  seeded from `--flash-image` when not, and written back atomically at exit and on SIGINT/SIGTERM.
  The file is exactly `--flash-mb` bytes; a shorter file is padded with `0xff`, a longer one is
  refused. NVS, Wi-Fi credentials, otadata and filesystems therefore survive between runs.
- `--flash-out final.bin` — dump the final array of any run without affecting what was loaded.
- `--flash-mb N` sets the geometry (and the JEDEC size the firmware reads); `--flash-octal` is the
  S3 octal-flash model.

Verified persistence: esptool wrote 4096 bytes at `0x300000` into a run started with
`--flash-file persist2.bin`; after `kill -TERM <emu>` the process exited 130, printed
`[emu] flash: wrote 4194304 bytes to persist2.bin`, and the bytes at `0x300000` in the file
matched the written pattern.

## 2. Start the emulator in UART download mode

`--uart-tcp HOST:PORT` bridges **UART0** raw to TCP. With the strapping pins set for download boot,
the mask ROM's UART download protocol is reachable on that socket. There is **no `--strap-mode`**
here (that is esp-emu's chip-independent mode flag): esp32sim takes the **raw GPIO_STRAP** value
via `--strap`.

From `docs/cli.md` (IDF v5.5.4 `boot_mode.h`):

| Chip(s) | `--strap` for UART download boot |
| --- | --- |
| ESP32-S3, ESP32-C3, ESP32-C6, ESP32-P4 | `0x2` |
| classic ESP32 | `0x3` |
| ESP32-S31 | don't guess: omitted strap defaults to `0x10` (SPI fast flash boot); check `docs/esp32s31.md`/TRM before forcing download |

Start it (keep this process running in one terminal; port `0` lets the OS pick a port and the
chosen address is printed as `[emu] UART0 on tcp ...`):

```sh
target/release/esp32sim-c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --flash-mb 4 --strap 0x2 \
  --uart-tcp 127.0.0.1:5555
```

Notes verified in code/docs:

- The socket is **raw** — use pyserial's `socket://`, never `rfc2217://` (telnet negotiation would
  be fed to the ROM).
- The socket has no DTR/RTS, so esptool cannot reset the chip into the bootloader itself: always
  pass `--before no-reset --after no-reset` (esptool 4.x: `no_reset`).
- While the socket is open the run is paced to real time (`--uart-tcp` implies `--realtime`).
- UART0 no longer appears on stdout; the USB-Serial/JTAG console still does. Use `--uart1-tcp` for
  a second raw UART (addresses must differ unless using `:0`).
- `--exit-on`, `--timeout`, `--inject` and the TCP bridges are unavailable with `--cooja`/`--coproc`.

## 3. Run esptool / espefuse (second terminal)

These exact forms were run against the socket above with `--chip esp32c3`; change the `--chip`
value for the target and the strap/ROM accordingly.

```sh
# Identify and read flash state
python3 -m esptool --port socket://127.0.0.1:5555 --chip esp32c3 \
  --before no-reset --after no-reset flash-id

python3 -m esptool --port socket://127.0.0.1:5555 --chip esp32c3 \
  --before no-reset --after no-reset read-flash 0x10000 0x10000 app-readback.bin

# Write an image (the normal flashing operation)
python3 -m esptool --port socket://127.0.0.1:5555 --chip esp32c3 \
  --before no-reset --after no-reset write-flash \
  0x0     build/bootloader/bootloader.bin \
  0x8000  build/partition_table/partition-table.bin \
  0x10000 build/app.bin

# eFuse summary
python3 -m espefuse --port socket://127.0.0.1:5555 --chip esp32c3 summary
```

Observed today: `flash-id` reported manufacturer `20`, device `4016`, 4 MB; `read-flash` returned
the bytes; `write-flash` compressed, wrote, and `Hash of data verified.`; `espefuse summary`
printed MAC, wafer version and fuse tables. The v5 stub worked on this machine (esptool 5.3.1).
`docs/cli.md` records that the default stub can fault on C3/S3 with some versions (notably the
esptool 4.12 bundled with IDF 5.5): if a stub command crashes the emulated ROM, rerun with
`--no-stub`. esptool v5 keeps the stub alive between commands; the next command can reuse it.

## 4. Make esptool writes survive

By default the ROM/esptool writes modify only the run's flash array: nothing is saved at exit
unless you also pass `--flash-file`:

```sh
target/release/esp32sim-c3 --boot rom --rom …/esp32c3_rev3_rom.elf \
  --flash-mb 4 --strap 0x2 --uart-tcp 127.0.0.1:5555 \
  --flash-file board.bin
# …esptool write-flash… then stop the emulator with SIGTERM/SIGINT (or its bound)
```

The signal handler finishes the atomic write (exit 130 on signal). A second run with the same
`--flash-file` boots what was flashed. Without `--flash-file`, use `--flash-out after.bin` to keep
a one-shot snapshot instead.

## 5. Provisioned eFuse state without burning

`--efuse-regs dump.txt` loads a host-side register dump at boot. Lines are
`hex_address: hex_word hex_word …` (the classic `0x3ff5a000` eFuse base is normalized
automatically; other chips use their own base, e.g. C6/H2 `0x600b0800`, C5/C61 `0x600b4800`,
H21 `0x600b4000`, H4 `0x600b1800`). The log confirms
`[emu] loaded N efuse words from …`. This is the supported way to reproduce flash-encryption /
secure-boot / key-block state for a run; it is **not** an espefuse burn and does not modify a
file. `--mac` separately sets the MAC the eFuses report.

## 6. Troubleshooting

- esptool cannot connect → confirm the printed `[emu] UART0 on tcp …` address/port and that no
  second client is attached (one client at a time; the next waits).
- No SYNC response → wrong strap value for the chip; the chip may be booting flash instead of the
  download ROM. Verify against the table and `docs/cli.md`.
- Garbage at the start → a client used `rfc2217://`; switch to raw `socket://`.
- Write succeeds but next run loses it → no `--flash-file`; see step 4.
- `--uart-tcp` refused together with `--cooja`/`--coproc` → those protocols own the run loop;
  flash a normal chip run instead.
