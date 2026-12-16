# ESP32-C61 SDIO-slave packet-echo fixture — built + native init/RX-wait PASS, transfer proof = FE cell (recipe below)

Branch `agent/c61-sdio-fixture` (base `md` `f5c6dbe6`). One IDF
(not Arduino) ESP32-C61 app, `tools/c61-sdio/`, built with ESP-IDF
v5.5.4 (`735507283d5b2f9fb363a1901172dbd9e847945d`, target
`esp32c61`) into app + merged flash images in
`esp32c61/firmware/` (`c61-sdio.bin`, `c61-sdio-merged.bin`), via
`tools/build-c61-sdio.sh`. Full native serial: `boot-run.log`
beside this README. No engine code, FEATURES, or FE-spec changes in
this lane; the FE bin copy (below) is left **uncommitted** in the
FE tree for the FE lane. (Privacy: the ROM path in `boot-run.log`
is normalized to `<FE>`; no other redaction.)

## Guest adaptation (from the proven classic guest)

Classic source of record: FE
`public/firmware/esp32-sdio-slave-NOTICE.txt` (classic ESP32
SDIO-slave echo, IDF v5.5.4, "adapted from IDF
`examples/peripherals/sdio/slave`"), proven end to end by FE
`tests/e2e/esp32-sdio-slave.spec.js`. `tools/c61-sdio/main/main.c`
is that source with only the header comment changed (provenance +
C61 sourcing notes); the code, flow, and tokens are verbatim:

- `sdio_slave_initialize` in **packet mode**
  (`SDIO_SLAVE_SEND_PACKET`, `send_queue_size=11`,
  `recv_buffer_size=128`, `BUFFER_NUM=16` DMA buffers, `event_cb`
  writes reg0=0 on event 0) — packet mode like the c61-sec
  fixture's SDIO stage (`tools/c61-sec/main/main.c` `stage_sdio`,
  which also passes on this engine: `SDIO6_INIT err=0x0 mode=packet
  queue=4 recv=256` / `C61_SDIO_START err=0x0` /
  `C61_SDIO_DEINIT done`, see `docs/evidence/c61-sec-fixture/`).
  The classic guest leaves `.timing` zero-initialised =
  `SDIO_SLAVE_TIMING_PSEND_PSAMPLE` (`hal/sdio_slave_types.h:30-35`
  in IDF v5.5.4), the same value c61-sec passes explicitly.
- Per host packet: `printf("SDIO_SLAVE_RX len=%d\n")`, an
  `ESP_LOG_BUFFER_HEXDUMP` at INFO of each received buffer (the
  classic guest's first-bytes view; there is no checksum token in
  the classic format — mirrored exactly, none invented), echo via
  `sdio_slave_send_queue`, then
  `printf("SDIO_SLAVE_ECHO_SENT len=%d\n")`, drain finished sends
  back to the receive queue, loop.
- No deinit/DONE exit: the classic flow is an infinite echo loop
  (the FE runner stops the emulator); adding a single-exchange
  deinit would deviate from the proven flow and could drop the
  echo before `slc_take` drains it.

C61 support checks (IDF v5.5.4 local tree, verified this lane):
`SOC_SDIO_SLAVE_SUPPORTED=1` on esp32c61
(`components/soc/esp32c61/include/soc/soc_caps.h:62`); the IDF
slave example lists `ESP32 | ESP32-C5 | ESP32-C6 | ESP32-C61`
(`examples/peripherals/sdio/slave/README.md`).

## Build recipe (reproduce) + verdict

```
. ~/esp-idf-v5.5.4/export.sh
tools/build-c61-sdio.sh
```

Build **PASS** first attempt. Script gates (both logged): disk
abort below 2560 MiB free (`BLOCKED-disk`, re-checked after the
build — this lane ran at 3335 MiB pre-build / 3262 MiB post-build,
below build-c61-sec.sh's 6144 MiB gate, hence the lower gate with
the scratch tree deleted after merge); RAM wait (bounded 20 min)
for MemAvailable ≥4096 MiB on two consecutive readings with PSI
full avg10 ≤2 (observed 9524/9098 MiB, PSI 0.18/0.06, load1
14.14/14.08 — above the ≤12 guidance, non-blocking per lane rule
since memory/PSI pass). Build runs in `.tmp-vitest/projects/
c61-sdio` with `ninja -j2`; the build dir is deleted after the
merge (`.tmp-vitest/projects/` empty afterwards). Merged offsets
come from the build's `flasher_args.json` (verified present):
bootloader `0x0`, partition table `0x8000`, app `0x10000`, mode
`dio`, freq `80m`, size `4MB` (note bootloader at `0x0` on C61,
not the classic `0x1000`).

| Artifact | Size | SHA-256 |
|---|---|---|
| `c61_sdio.bin` (app) | 182784 B (`0x2ca00`) | `9c2fad1c43e130a021cab5c02b5e7da40a486a727bb0b345333035cf04ad4710` |
| `bootloader.bin` | 26192 B (`0x5650`) | `1555eb1995e90170315647818ae714ab8bdcb8ed26ea2a83a1b2ca7f4f772f9e` |
| `partition-table.bin` | 3072 B | `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820` |
| `c61-sdio-merged.bin` | 248320 B | `92c78eb24697736f8fa8f4cc0edc7e0517dad3c7e420a0216b2ebc4eed655b20` |

App ELF SHA (boot banner): `fe463c0cf…` (truncated by ESP-IDF log).
Token strings verified present in the app bin (`strings`):
`SDIO_SLAVE_READY`, `SDIO_SLAVE_RX len=%d`,
`SDIO_SLAVE_ECHO_SENT len=%d`, `slave ready`.

## Native proof — CLI ceiling: init/start + RX-wait (no CLI host attach)

CLI check first: `grep -rn slc cli/src/` = **0 hits**;
`grep -rn sdio cli/src/` returns only the C6-coproc stop-stats
lines (`cli/src/lib.rs:587,592`). The CLI has **no**
`slc_host_push`/SDIO-host injection flag, so — per the lane
prescription — the native ceiling is guest init/start plus RX-wait
(the guest blocks polling `sdio_slave_recv_packet(non_blocking)`
with no host packet), and the browser/FE cell is the transfer
proof (recipe below; wasm arm `esp32c61_bus` already landed,
`d4efe6c9`, FE pin `bb8199dd`).

CLI built fresh in this worktree's scratch target
(`CARGO_TARGET_DIR=<wt>/.tmp-vitest/cargo-target`,
`CARGO_BUILD_JOBS=2`, build gate readings 6398900/6691936 kB
MemAvailable, PSI full avg10 0.02/0.01, load1 9.19/10.14):

```
cp esp32c61/firmware/c61-sdio-merged.bin .tmp-vitest/boot-flash.bin
esp32sim --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash.bin --board none --max-seconds 15
```

(A copy is booted because `--flash-image` is written back at exit;
the committed merged bin keeps its build hash.) Gate at the run:
MemAvailable 6725048 kB, PSI full avg10 0.00, load1 14.05
(honest: above the ≤12 guidance; memory/PSI pass).

**Verdict: PASS at the init ceiling, 0 exceptions.** Verbatim
(full log in `boot-run.log`):

```
ESP-ROM:esp32c61-eco3-20250228
Build:Feb 28 2025
rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
I (27) boot: Loaded app from partition at offset 0x10000
I (37) app_init: Project name:     c61_sdio
I (37) app_init: App version:      c61-sdio-1
I (37) app_init: ESP-IDF:          v5.5.4
I (38) main_task: Calling app_main()
SDIO_SLAVE_READY
I (38) sdio_slave_echo: slave ready

[emu] stop: Halted — 2400000000 insns in 62.2s wall = 38.6 Minsn/s; emulated 15.000s (2400000000 cycles); 0 exceptions, 2999 interrupts
core0: pc=0x408028ee   mtvec=0x40800003 mcause=0x80000013 mepc=0x408028ee mstatus=0x00001889 insns=2400000000
```

Exit rc=0. No `SDIO_SLAVE_RX`/`SDIO_SLAVE_ECHO_SENT` tokens —
expected: no host packet exists on the CLI path. The guest is
parked in its RX-wait loop at the budget stop (`pc=0x408028ee`,
app segment on SRAM at `0x40800000`), not hung in init:
`sdio_slave_initialize` + buffer registration +
`sdio_slave_set_host_intena` + `sdio_slave_start` all completed
before `SDIO_SLAVE_READY` (the classic guest only prints READY
after `ESP_ERROR_CHECK` on every one of those calls).

Supplementary engine-level transfer corroboration (same commit,
scratch target, gate MemAvailable 7892452 kB, PSI 0.00, load1
9.81): `cargo test -p esp32c61 --lib sdio` — **14 passed; 0
failed**, including `bridge_packets_cross_both_links_whole`,
`host_to_slave_fills_buffers_and_hands_them_back`,
`slave_to_host_descriptors_go_back_at_eof` and
`bridge_push_queue_refuses_like_classic`
(`esp32c61/src/sdio/tests.rs`). This is unit-level bus proof, not
guest-DMA proof; the guest-level transfer proof is the FE cell.

## Register divergence check (C61 vs the engine's C6-written shared core)

**None found; no engine edit needed or made.** Sourced comparison
this lane (IDF v5.5.4 local tree vs `esp-periph/src/sdio.rs`):

- Bases: C61 `soc/esp32c61/register/soc/reg_base.h:25-27` —
  `DR_REG_HINF_BASE 0x60016000`, `DR_REG_SLC_BASE 0x60017000`,
  `DR_REG_HOST_BASE 0x60018000` (HOST spelled `DR_REG_HOST_BASE`,
  not C6's `DR_REG_SLCHOST_BASE`). Engine mount
  `esp32c61/src/periph.rs:845-847` blocks `0x16/0x17/0x18` ==
  `0x60016000/0x60017000/0x60018000` — identical values (its
  comment cites IDF v5.5.3 C6 `reg_base.h:35-37`; line numbers
  only, values unchanged).
- SLC offsets: programmatic offset extraction over both
  `sdio_slc_reg.h` files (98 `_REG` defines each) shows **identical
  offsets** C6 vs C61; only macro-name prefixes differ
  (`SDIO_SLC0TOKEN0_REG` → `SDIO_SLC_SLC0TOKEN0_REG` etc.). Key
  doorbell/token/length offsets — `TOKEN0 0x60`
  (`esp32c61/.../sdio_slc_reg.h:2216`), `TOKEN1 0x64` (`:2257`),
  `LEN_CONF 0xf4`, `LENGTH 0xf8`, `RX_LINK 0x3c`, `TX_LINK 0x44`,
  `INTVEC_TOHOST 0x5c`, `RX_DSCR_CONF 0xa8` — match the engine
  core (`esp-periph/src/sdio.rs:157-160`).
- SLCHOST offsets: both `sdio_slc_host_reg.h` files (65 `_REG`
  defines each) identical offsets; `TOKEN_RDATA 0x44`,
  `INT_RAW 0x50`, `PKT_LEN 0x60`, `CONF_W7 0x8c`, `INT_CLR 0xd4`
  match `esp-periph/src/sdio.rs:177-178`. C61 macro prefix is
  `SDIO_SLC_HOST_SLC0HOST_*` on `DR_REG_HOST_BASE`.
- HINF resets: `DEVICE_ID_FN1` default 26214 (`0x6666`),
  `USER_ID_FN1` default 146 (`0x92`), `SDIO_VER` default 562
  (`0x232` at [23:12]) — identical in the C6 and C61
  `sdio_hinf_reg.h`, matching engine `CFG_DATA0_RESET` /
  `CFG_DATA1_RESET` (`esp-periph/src/sdio.rs:185-187`). C61 HINF
  has 18 `_REG` defines vs C6's 21 (missing C6-only
  `HINF_SDIO_SLAVE_ECO_{LOW,HIGH,CONF}` at `0xa4/0xa8/0xac`);
  the IDF driver init path does not touch them, and the native
  boot above passes init/start without them.
- `hal/esp32c61/include/hal/sdio_slave_ll.h` vs the C6 copy:
  hunks inspected are SPDX-year and struct-field renames only
  (`slcconf0`→`slc_conf0`, `host->conf`→`host->slc_host_conf`,
  …), no offset or semantic change; the passing native
  init/start is the empirical corroboration.

## FE cell recipe (transfer proof — for the FE lane)

Clone FE `tests/e2e/esp32-sdio-slave.spec.js` (classic) with two
changes: board type `openhw-esp32c61`, firmware
`/firmware/esp32c61-sdio-fixture.bin` (the uncommitted copy below;
the FE lane commits it with its NOTICE/spec). Everything else —
host mechanism, packet, asserts — is already chip-generic:

- Circuit: `{ id: 'board1', type: 'openhw-esp32c61', attrs: { firmware: '/firmware/esp32c61-sdio-fixture.bin' } }`
  + pin-less `{ id: 'sdio1', type: 'openhw-sdio-host', attrs: { packet: 'OPENHW-SDIO-PING' } }`, no wires.
  The runner (`esp32sc-runner.ts` `startSdioHost`, pre-boot) attaches
  `esp32sim_bridge_slc_host_push`/`_take` to the host component by
  type with **no chip gate**; on the C61 the bridge dispatch hits
  the `esp32c61_bus` arm (`wasm/src/host_bridge.rs:1135-1145,
  1719` — landed `d4efe6c9`, in FE pin `bb8199dd`).
- Run: `OpenHWE2E.run({ forMs: 120000, serialNeedle: 'SDIO_SLAVE_ECHO_SENT', selectTelemetry: ['board1','sdio1'], telemetryMode: 'detail' })`.
- Asserts (identical to classic spec): serial contains
  `SDIO_SLAVE_READY`, `SDIO_SLAVE_RX len=16`,
  `SDIO_SLAVE_ECHO_SENT len=16`; host truth `state==='echo'`,
  `lastRxText==='OPENHW-SDIO-PING'`, `echoMatch===true`,
  `lastRxLen===16`, `r4Hex==='0xa0ff8000'`; component state
  `lastRxText`/`lastRxLen=16`/`echoMatch`, `packetsReceived>=1`,
  `packetsSent>=1`. (Classic seam split carries over: CMD5/CCCR
  `r4Hex` is the host component's bookkeeping; the packet echo
  itself is real guest DMA over the two bridge queues. The guest
  may emit one 1-byte `0x00` init frame first, as on classic —
  hence `packetsReceived>=1` with the **last** packet asserted
  byte-exact.)

## FE bin copy (uncommitted, sha-verified)

`OpenHW-studio-frontend/public/firmware/esp32c61-sdio-fixture.bin`
= byte copy of `esp32c61/firmware/c61-sdio-merged.bin` (the FE
fixture pattern, cf. `esp32c61-sec-fixture.bin` ==
`c61-sec-merged.bin`), left **untracked** (`??`) in the FE tree
for the FE lane to commit with its spec/NOTICE:

```
92c78eb24697736f8fa8f4cc0edc7e0517dad3c7e420a0216b2ebc4eed655b20  esp32c61/firmware/c61-sdio-merged.bin
92c78eb24697736f8fa8f4cc0edc7e0517dad3c7e420a0216b2ebc4eed655b20  OpenHW-studio-frontend/public/firmware/esp32c61-sdio-fixture.bin
```

## Lane gates (honest)

| Phase | MemAvailable | PSI full avg10 | load1 | Disk free |
|---|---|---|---|---|
| spawn | 5526404 kB | 0.00 | 9.71 | 3.4 GiB |
| guest build script readings | 9524/9098 MiB | 0.18/0.06 | 14.14/14.08 | 3335→3262 MiB |
| CLI build gate | 6398900/6691936 kB | 0.02/0.01 | 9.19/10.14 | 3311 MiB |
| native run | 6725048 kB | 0.00 | 14.05 | — |
| unit tests | 7892452 kB | 0.00 | 9.81 | →2741 MiB after |

No reading below the 4096 MiB heavy-phase threshold; PSI ≤2 on
every passing reading; load1 exceeded the ≤12 guidance at the
guest build and native run and is reported as observed (lane rule:
launch anyway when MemAvailable ≥4096 MiB + PSI pass). Scratch
(`.tmp-vitest/` incl. cargo target + boot copy) deleted before
commit; build tree was already deleted by the build script.
