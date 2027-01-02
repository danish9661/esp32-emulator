---
name: debug-firmware
description: Debug a misbehaving ESP firmware under esp32sim using the flags that actually exist in this CLI — instruction trace, breakpoints, data watchpoints, memory peek/disassembly, function-call tracing, subsystem debug logs, register traces, exception stops, and the --no-jit interpreter oracle. Also states clearly there is NO GDB remote server in this build and gives the native substitutes and the hardware-diff workflow.
---

# Debug firmware in esp32sim

There is **no GDB/remote-stub flag** in this CLI: `--gdb` is an unknown argument
(verified in `cli/src/lib.rs`; `docs/evidence/esp-emulator-parity-engine/README.md` lists a GDB
server as absent). Debug with the built-in observers and logs below. Every flag here is a real
parser arm; the full list is `docs/guides/CLI.md`.

## 1. Get a bounded, symbolized run

Build the firmware with symbols and pass the ELF alongside the `.bin` images:

```sh
target/release/esp32sim-c3 --boot rom --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader build/bootloader/bootloader.bin \
  --ptable build/partition_table/partition-table.bin \
  --app build/your_app.bin --elf build/your_app.elf \
  --max-seconds 5 --log-file .tmp-vitest/run.log
```

`--elf` takes an **ELF**, not the flashed `.bin`; passing a `.bin` fails with
`elf symbols: "not an ELF file"`. `--log-file` moves emulator diagnostics off stderr while the
guest console stays on stdout.

## 2. Stop and inspect

- `--break 0x403cbf1a` — stop when PC reaches the address (repeatable; hex).
- `--watch 0x3fc90000` — stop when the 32-bit word at an address changes (initial value sampled
  before boot).
- `--peek 0x3fcd5820,16` — dump 16 words at an address **before and after** the run
  (`ADDR` alone defaults to 8 words; repeatable).
- `--disasm 0x403cbf10,20` — disassemble 20 instructions at an address in the exit report
  (default 16). Verified on the committed C3 hello: `--disasm 0x403cbf10,6` prints the bootloader
  code.
- `--stop-after-exceptions N` — stop after N CPU exceptions; the report prints the faulting PC,
  raw instruction, `epc1`/`exccause` and the last bus fault address/write flag.
- `--no-dump` suppresses the register dump if it is noise.

A fast way to find a valid address is the boot log itself: the second-stage bootloader prints
`load:0x403c…,len:…` and `entry 0x…`.

## 3. Trace execution

```sh
# Full per-instruction trace (address, disassembly, registers) -> redirect to a file; it is huge.
target/release/esp32sim-c3 … --trace --max-insns 200000 > .tmp-vitest/trace.txt 2>&1

# Start the trace only after instruction N.
… --trace-from 5000000 --max-seconds 5

# Log calls whose symbol starts with a prefix (append $ for exact); args and caller included.
… --elf build/your_app.elf --trace-fn app_main --trace-fn sensor_
```

`--trace` prints to stderr; on the C3 hello, 200000 scheduler units produced ~200k trace lines.
Bound it with `--max-insns` or `--max-seconds` and redirect.

## 4. Subsystem and bus logs

`--debug` takes a comma/space list of areas (repeatable), or set `ESP_EMU_DEBUG=…`:

```sh
… --debug wifi-frames,net          # 802.11 frames and virtual NAT/DHCP/DNS
… --debug i2c,spi                  # bus transactions
… --debug ieee802154               # C6/C5/H2 802.15.4 radio commands/events/DMA
… --debug mmio                     # every register access (very large)
… --debug rom                      # image/ROM loading
… --log-periph                     # first access to every unmodelled peripheral register
```

Other useful areas from `docs/cli.md`: `gdma`, `usb` (covers USB-Serial/JTAG and USB-OTG),
`sdmmc`, `sdio`, `aes`, `rsa`, `rt`. `--buslog bus.txt` writes a bounded, human-readable GPIO-edge
and decoded bit-banged-panel transaction log; `--vcd waves.vcd` writes GPIO/interrupt waveforms
(1 ps units) for a waveform viewer.

## 5. The interpreter oracle

If JIT output looks wrong, rerun the identical command with `--no-jit`. The JIT and interpreter
must agree; a divergence is an emulator bug. For RISC-V chips `RV32_JIT=0` disables decoded-block
compilation while keeping the block cache (slightly different from `--no-jit`, which runs no
blocks).

## 6. Compare against real silicon

The tree's hardware differential tooling is file-based, not a GDB stub:

- `--regtrace hw-trace.txt` (with `--regtrace-max N`, `--regtrace-from-pc 0x…`) writes the format
  `hw/compare.py` consumes; `hw/difftest.sh` / `hw/difftest-at.sh` drive a real S3 over
  USB-JTAG/OpenOCD + `gdb` and `hw/steptrace.py` records the hardware trace to compare.
- `--efuse-regs dump.txt` and `--strap 0x…`, `--reset-cause 0x…` reproduce the chip's boot state
  that `hw/` scripts read from hardware.

## 7. Serial interaction for reproduction

When the bug needs typed input, avoid `--script` conflicts: `--inject`/`--inject-on` are the
CLI-native chain (escapes `\n \r \t \\ \xNN`), or put `waituart0`/`uart0` lines in a
`--script` file. For a host program acting as a UART device (GPS/modem), bridge the port with
`--uart1-tcp 127.0.0.1:PORT` (UART0 stays on stdout); `--uart-tcp` moves the console itself to a
raw TCP socket.

## 8. What to collect for a bug report

Exact chip + board + git revision, the full command line, the guest ELF/binaries (or a pointer to
a committed demo), `--log-file` output, the console transcript, and — for execution bugs — a
`--trace-from`/`--break`-reduced trace or a `--regtrace` plus the `--no-jit` result. Never include
real Wi-Fi passwords or personal eFuse dumps without redaction.
