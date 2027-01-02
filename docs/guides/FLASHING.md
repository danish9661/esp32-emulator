# Flashing and eFuse guide

Two ways to put code on the emulated chip: load image files directly at startup, or drive the
mask-ROM download protocol with real `esptool` over a TCP UART. The full copy-paste workflow with
verified output is the [`flash-and-efuse` skill](../../skills/flash-and-efuse/SKILL.md); the
flag-level reference is [CLI.md](CLI.md) and [../cli.md](../cli.md) "esptool over a socket".

## Direct image loading (no esptool)

```sh
# Three images at their standard offsets
esp32sim-c3 --boot rom --bootloader bl.bin --ptable pt.bin --app app.bin

# Or one whole flash dump / Intel HEX
esp32sim-c3 --boot rom --flash-image merged.bin

# Add a data partition image at a hex offset (repeatable)
esp32sim-c3 … --flash-at 0x310000=storage.bin
```

Persistence and snapshots:

- `--flash-file board.bin` — loads an existing image, and writes the whole flash array back
  atomically at exit and on SIGINT/SIGTERM (exit 130). Exactly `--flash-mb` bytes; shorter files
  are padded with `0xff`.
- `--flash-out final.bin` — one-shot dump of the run's final flash.
- `--flash-mb N`, `--psram-mb N`, `--flash-octal` (S3 WROOM-2) set geometry.

## esptool over `socket://`

`--uart-tcp HOST:PORT` puts UART0 on a raw TCP socket; `--strap` selects the boot mode. This fork
has **no `--strap-mode`** — `--strap` is the raw `GPIO_STRAP` value:

| Chip | Download-mode `--strap` |
| --- | --- |
| S3, C3, C6, P4 | `0x2` |
| classic ESP32 | `0x3` |

```sh
# terminal 1
target/release/esp32sim-c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --flash-mb 4 --strap 0x2 --uart-tcp 127.0.0.1:5555

# terminal 2 (no DTR/RTS on a socket -> no-reset)
python3 -m esptool --port socket://127.0.0.1:5555 --chip esp32c3 \
  --before no-reset --after no-reset flash-id
python3 -m esptool --port socket://127.0.0.1:5555 --chip esp32c3 \
  --before no-reset --after no-reset write-flash 0x10000 app.bin
python3 -m espefuse --port socket://127.0.0.1:5555 --chip esp32c3 summary
```

Verified on branch `md` with esptool/espefuse 5.3.1: `flash-id` (4 MB part), `read-flash`,
`write-flash` with hash verification, `espefuse summary`, and — when the emulator also ran with
`--flash-file` — the written bytes persisted to the file after SIGTERM. If the uploaded stub
faults (documented for some esptool 4.x versions), retry with `--no-stub`.

A socket has no reset lines: always pass `--before no-reset --after no-reset`, and use raw
`socket://`, not `rfc2217://`.

## eFuse state

- Read live values with `espefuse summary` over the same socket.
- Load provisioned state at boot from a host register dump with
  `--efuse-regs dump.txt` (`hexaddr: word word …`); the log reports how many words loaded. This is
  how flash-encryption / secure-boot key state is reproduced for a run — it is a loader, not a
  burner. `--mac xx:xx:…` sets the reported MAC.
- Modelling scope and secure-boot/flash-encryption behavior: [../../FEATURES.md](../../FEATURES.md)
  "Security".

## Related

- UART/TCP details and `--uart1-tcp`: [HOST-INTERFACES.md](HOST-INTERFACES.md), [../uart.md](../uart.md).
- Persistent-flash semantics (signals, atomic rename, size rules): [../cli.md](../cli.md).
