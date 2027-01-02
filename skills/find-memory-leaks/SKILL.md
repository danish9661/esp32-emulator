---
name: find-memory-leaks
description: Investigate firmware memory growth or suspected leaks under esp32sim. Important limitation verified in cli/src/lib.rs: this CLI has NO heap-allocation/leak-tracking flag (no --heap, --malloc, --leak). This skill covers what the emulator can honestly provide today — symbolized call tracing of malloc/free, block/function profiling, coverage to find untested cleanup paths, watchpoints on guest state, long bounded soak runs and persistent-flash checks — plus the guest-side ESP-IDF/heap instrumentation that actually diagnoses leaks, and OS-level checks for leaks in the Rust emulator itself.
---

# Find memory leaks (honest scope)

**There is no emulator-side heap tracker.** The parser in `cli/src/lib.rs` has no `--heap`,
`--malloc`, `--heap-trace` or `--leak` flag (all unknown arguments exit 2; checked with grep over
`cli/src` and the full flag set). The emulator does not model the guest heap as allocations — it
models the guest's RAM and executes the guest's own allocator code. A flag that "finds leaks"
would be invented; do not claim one exists.

What you *can* do today is split the problem: locate the growth in the guest with guest-side heap
instrumentation, use the emulator's observers to correlate it with code paths, and use OS tools if
the concern is the emulator process itself.

## 1. Guest-side heap telemetry (the real leak detector)

The leak decision belongs to firmware code running on the emulated chip. Build the firmware with
ESP-IDF heap diagnostics and read their output on the console:

- `heap_caps_get_free_size(MALLOC_CAP_DEFAULT)` / `heap_caps_get_minimum_free_size(...)` sampled
  every N seconds or after each operation cycle — a monotonic drop in free memory across repeated
  cycles is the leak signal.
- `heap_caps_print_heap_info(MALLOC_CAP_8BIT)` for per-region totals.
- IDF heap tracing (`CONFIG_HEAP_TRACING`, standalone or to-host) records alloc/free call sites;
  run that firmware in the emulator like any other and collect its report over the console or
  `--uart-tcp`.
- For Arduino, `ESP.getFreeHeap()` / `ESP.getMinFreeHeap()` on the same cadence.

Run it as a bounded soak so the report is deterministic:

```sh
target/release/esp32sim --chip c3 --boot rom \
  --rom web/wasm/fw/esp32c3_rev3_rom.elf \
  --bootloader build/bootloader/bootloader.bin \
  --ptable build/partition_table/partition-table.bin \
  --app build/your_app.bin --elf build/your_app.elf \
  --max-seconds 300 --exit-on "LEAK_REPORT_DONE" --timeout 360s
```

Drive the repeating operation with a `--script` (button presses, `uart0` commands, touch) so
each cycle is identical. Save the transcript and graph the reported free-heap samples.

## 2. Correlate with allocation calls using `--trace-fn`

With the **ELF** passed via `--elf`, the function tracer can log every allocator call and its
caller. Prefixes match symbol names, so scope them tightly:

```sh
target/release/esp32sim … --elf build/your_app.elf \
  --trace-fn malloc --trace-fn free --trace-fn calloc --trace-fn realloc \
  --max-seconds 60 2> .tmp-vitest/alloc-trace.txt
```

Caveats, stated honestly:

- This logs **calls and arguments**, not live block ownership; matching alloc/free counts by
  caller is a manual or post-processing job (the format includes the caller address/symbol).
- A prefix also matches internal symbols (`malloc_internal`, `heap_caps_malloc`, …); use an exact
  name with a trailing `$`, e.g. `--trace-fn malloc$`, or trace the application wrappers
  (`--trace-fn my_alloc --trace-fn my_free`).
- Output is large; bound with `--max-seconds` and redirect stderr to a file.

## 3. Find which code paths actually run

A leak needs a path that allocates without freeing. Use coverage and profiling on the soak run:

```sh
… --elf build/your_app.elf \
  --coverage-file .tmp-vitest/blocks.txt \
  --profile-blocks
```

- `--coverage-file` writes one `addr symbol` line per reached block start; the exit report prints
  `[coverage] N block starts in M functions`. Compare a baseline cycle vs many cycles to see which
  cleanup/teardown functions are never reached.
- `--profile-blocks` prints the top functions by block-path time (full speed; names from the ELF).
  A routine whose cumulative time grows each cycle is a candidate for an ever-growing list/queue.
- `--watch ADDR` stops when a specific word changes — useful for a known list head/count or a
  heap-metadata field whose growth you want to inspect with `--peek`.

## 4. Separate heap growth from flash/NVS growth

Guest flash is not heap, but firmware often accumulates state in NVS/filesystems. Run the same
`--flash-file state.bin` across sessions and inspect the final image with `--flash-out`:

```sh
… --flash-file .tmp-vitest/board.bin     # first runs persist NVS/filesystem writes
… --flash-out .tmp-vitest/final.bin      # snapshot without changing the loaded file
```

The file is exactly `--flash-mb` bytes; a growing *used* portion inside a fixed file is guest
data accumulation, not an emulator leak.

## 5. If you suspect the emulator (host process) itself

The flags above say nothing about the Rust host. Check the native process with ordinary Linux
tooling on a long run:

```sh
/usr/bin/time -v target/release/esp32sim … --max-seconds 120   # Maximum resident set size
# or: heaptrack target/release/esp32sim … ; heaptrack_print heaptrack.*.gz | less
```

Compare RSS at equal emulated checkpoints over repeated identical runs. Host-side growth is an
emulator bug — report it with the command line, chip, git revision and the RSS samples; do not
"fix" it by adding guest flags that do not exist.

## 6. What a credible leak report contains

The firmware's own free-heap series (with the sampling code), the deterministic `--script` and
`--max-seconds` used, the `--trace-fn` allocator log or coverage diff that implicates the
allocating path, the ELF/build config, and — if host memory was measured — RSS numbers from
`/usr/bin/time -v` or heaptrack.
