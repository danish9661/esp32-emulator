---
name: profile-firmware
description: Profile and measure firmware execution in esp32sim with the profilers that exist — --profile (top PCs), --profile-blocks (per-function time at full speed, ELF-symbolized), --irq-latency (interrupt raise-to-take cycles), --coverage/--coverage-file, plus --vcd/--buslog for timing context and the S3-only approximate-timing cost model. Includes exact verified commands and how to read the reports.
---

# Profile firmware

All flags below are parsed in `cli/src/lib.rs` and were run against the release binary on branch
`md` (C3 hello, 2 emulated seconds). The emulator reports **instruction/block statistics**, not
host `perf` samples; cycle-like numbers are modeled guest cycles unless a flag says otherwise.

## 1. Per-function profile (start here)

`--profile-blocks` attributes time from the block-execution path while keeping full execution
speed. Pass the app/bootloader ELF for names:

```sh
target/release/esp32sim-c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader web/wasm/fw/public/c3-hello-bootloader.bin \
  --ptable web/wasm/fw/public/c3-hello-ptable.bin \
  --app web/wasm/fw/public/c3-hello_world.bin \
  --elf build/your_app.elf \
  --profile-blocks --max-seconds 10
```

The exit report contains a `[profile-blocks] top 20 functions of N instructions (M blocks seen)`
section. Without symbols the entries are addresses. This is the low-overhead option for "where is
time going".

## 2. Top-PC histogram

`--profile` installs the PC histogram observer and prints `[profile] top 12 pcs of N
instructions`. It **single-steps** and keeps idle cores stepping, so an idle FreeRTOS guest
shows its `waiti`/idle loop as the hottest PC — that is expected, not a busy bug:

```sh
… --profile --max-seconds 10
```

Use it to find a hot loop's exact PC, then map it with the ELF (`addr2line -e build/app.elf
0x420…`) or the `[disasm …]` report.

## 3. Interrupt latency

```sh
… --irq-latency --max-seconds 10
```

Verified output sections:

- `[irq-latency] per core, line: taken, mean cycles, max cycles (raised -> taken)`
- `[irq] per core, cpu-int: count (peripheral sources mapped to it)`

This counts modeled cycles from an interrupt line appearing at a core to the core taking it, and
lists each CPU interrupt's count and the peripheral source IDs routed to it. Use it to check
routing and worst-case latency; it is not a measurement of real-silicon timing.

## 4. Coverage

```sh
… --coverage                       # summary only: [coverage] N block starts in M functions
… --coverage-file .tmp-vitest/cov.txt
```

The file gets one sorted `addr symbol` line per reached block start (20 537 lines for a 2 s C3
hello). Diff two runs to see which blocks a test/script reaches. The report and file are produced
at exit; the observer tracks exact block-entry PCs.

## 5. Timing context and waveforms

- `--vcd waves.vcd` — GPIO edges and interrupt lines as a VCD waveform with 1 ps units (613 lines
  for the 2 s C3 smoke run). Open in GTKWave; use for bit-banged protocol timing and IRQ ordering.
- `--buslog bus.txt` — bounded text log of GPIO edges plus decoded panel/SPI transactions; better
  than VCD for reading a display init sequence as text.
- `--trace` / `--trace-from N` — exact instruction stream when a profile points at a small region
  (see the debug-firmware skill).
- `--pwm PIN` and `--adc PIN` add steady-state PWM frequency/duty and the last ADC conversion to the
  exit report.

## 6. S3 approximate timing/cache model (not a profiler)

The `--approximate-timing`, `--approximate-memory CYCLES`, `--memory-contention` and
`--approximate-cache` flags enable the **approximate cost model** for the S3 (validation:
`validate_timing` requires S3; memory/cache require `--boot rom`). They model extra external-memory
and cache costs and print `[emu] approximate timing totals …`; the code itself warns accuracy is
unvalidated. Cache costs can be tuned with `ESP32SIM_CACHE_FILL` / `ESP32SIM_CACHE_WRITEBACK`
(cycle counts). Do not present these numbers as measured hardware latency.

## 7. Wall-clock throughput

The standard stop line already gives host performance:

```
[emu] stop: Halted — 320000000 insns in 11.9s wall = 26.9 Minsn/s; emulated 2.000s (320000000 cycles)
```

For reproducible host benchmarking across changes, use `tools/bench.py` / `tools/bench-goldens.sh`
and the methodology in `CONTRIBUTING.md` (median CPU time over identical instruction counts).
`--speed X` and `--realtime` change pacing, not the profile; leave them off for throughput work.

## 8. Practical workflow

1. `--profile-blocks --elf app.elf --max-seconds N` on a representative scripted workload.
2. If one function dominates, rerun with `--profile` to get the exact PC and `--disasm`/`addr2line`.
3. For interrupt-heavy behavior add `--irq-latency` and `--vcd` on the relevant GPIO.
4. Use `--coverage-file` to prove the benchmark actually exercised the target path.
5. Save the command, ELF git hash, `--max-seconds`, host load and the report — profile numbers are
   only comparable with the same firmware and workload.
