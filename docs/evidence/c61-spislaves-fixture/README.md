# ESP32-C61 bridge SPI-slave guest fixture (MCP3008 / MFRC522 / NRF24 / CC1101)

Built + native-booted on branch `agent/c61-spislaves-fixture`
(worktree `wt-esp32-c61spislaves` from `md` at `3960a930`): **BUILT +
BOOTED PASS** natively with all stages `err=0x0` and MISO floating at
`0xFF` (no bridge slave attachable in the CLI — audit below), reaching
`SPISLAVE_DONE`, 0 exceptions, GP-SPI2 9 transfers. Exact register
values are the FE cells' proof (synchronous slaves registered by the
runner per wired component); per-device circuit recipes below mirror
`esp32sim-s31-spislaves.spec.js` shapes on the proven C61 SDSPI pins.
No engine files changed, no FEATURES flips, no push. FE copy placed
uncommitted; main lane commits it.

## Environment and gates (observed values)

- Disk: 7.7 GiB free at lane spawn; `tools/build-c61-spislaves.sh`
  gates at 3072 MiB (lane rule: abort `BLOCKED-disk` below 3 GiB).
  Observed 6810 MiB at build start, 6283 MiB pre-merge, 6405 MiB after.
- RAM (lane rule: MemAvailable ≥4096 MiB twice + PSI memory full
  avg10 ≤2; load1 logged, not gated — sibling load ran 16–22 all
  lane, reported honestly, never hidden): lane-start readings
  3958 MiB (PSI full 0.00, load1 21.40) → build gate 4141→5318 MiB
  (PSI full 0.02→0.04, load1 16.47→16.32) → boot gate 5068→4213 MiB
  (PSI full 0.09→0.14, load1 19.12→21.44). A mid-spawn dip to
  3275 MiB (PSI full 1.24) was waited out without launching; never
  below the 2048 MiB hard floor at any launch.
- IDF: local tree `~/esp-idf-v5.5.4` (HEAD verified
  `735507283d5b2f9fb363a1901172dbd9e847945d`, v5.5.4), built
  out-of-tree in this worktree's `.tmp-vitest/projects/`
  (deleted after merge); `ninja -j2`. ROM: `esp32c61_rev100_rom.elf`
  from the FE checkout, sha256
  `c4ee94d3a8e335da4ef5f30a8a1ebb9691e639f1c773f484e9ba721aa1557c2e`.
- CLI: main-tree `target/release/esp32sim` (sha256
  `166d5aaa3ebcbbef4fd2dc15cd2b94a0fe4f17eb30ddd3bb2aaa559ed59b7ae0`,
  mtime 2026-12-16 07:10 — built after `md` HEAD `3960a930`
  2026-12-16 07:02, so not stale; the C61 CLI is the generic binary
  with `--chip c61`, no separate `esp32sim-c61` binary exists).

## CLI bridge audit (why native boot is unconnected)

`cli/src/lib.rs` has **no `--spi-slave` option** (full option list
audited: `--chip/--rom/--boot*/--flash-*/--board/--device/--sd*/
--wifi/--net/--spi2-timing/…`). `--device` is S3-only
(`--board custom / --device require --chip s3`, line 159) and
I2C-board wiring, not SPI slaves; `--spi2-timing` is a timing model
flag only. Synchronous SPI slaves exist only behind the wasm bridge
ABI (`esp32sim_bridge_spi_slave_set`, kinds MFRC522=1 / NRF24=2 /
CC1101=3 / MCP3008=4 / SD=5 in `wasm/src/host_bridge.rs`,
`SpiSlave::exchange` keyed `(host,cs)`, CS-edge release in
`BridgeState::note_gpio_level`), consumed by FE runners. So the
native CLI boot necessarily records floating-MISO verbatim; the FE
cells with components prove exact values, exactly as the S31 fixture
lane recorded (`docs/evidence/s31-spislaves-fixture/README.md`).
One guest boot runs all four stages sequentially (not one boot per
device): stages never abort, so a single native boot records every
stage's master path, and each FE cell wires one slave and asserts
only its own stage's tokens.

## Guest (committed): tools/c61-spislaves/

`c61_spislaves`: IDF `spi_master` on SPI2_HOST (GP-SPI2), mode 0,
1 MHz (CPU polling, `max_transfer_sz` 16), manual CS GPIO held low
across each frame. Pins are the C61 GP-SPI2 native set
(`soc/spi_pins.h`: CLK6 MOSI7 MISO2 CS8) — the exact board pins
`tools/c61-sdspi` uses and the FE C61 SD-over-SPI cell wires
(`esp32sim-c61-media.spec.js` sdspi cell: `GPIO7→MOSI, GPIO2→MISO,
GPIO6→SCK, GPIO8→CS`), repurposed as a shared SPI bus. The guest is
token-for-token the S31 fixture (`tools/s31-spislaves/main/main.c`)
with only the header comment + pin defines adapted. Each stage
prints `err=0x…` + raw tx/rx hex and **continues on any value**; end
token `SPISLAVE_DONE`. Frames mirror the bridge `SpiSlave::byte()`
decoders:

| Stage | Frame (tx) | Decode | FE-exact token(s) |
|---|---|---|---|
| MCP3008 ×2 | `28 ff ff` (start + single-ended CH2) | code=(rx1<<2)\|(rx2>>6) | `MCP3008_1:512`, `MCP3008:512` (vref 3.3, ch2 1.65 V) |
| MFRC522 | `ee ff` VersionReg 0x37 read | rx[1] | `MFRC_VER:92` |
| MFRC522 | `02 0f` CommandReg 0x01 ← SoftReset, then `ee ff` again | rx[1] survives reset | `MFRC_RST_VER:92` |
| NRF24 | `00 ff` R_REGISTER CONFIG | rx[0]=STATUS, rx[1]=CONFIG | `NRF_STATUS:0e`, `NRF_CFG:08` |
| NRF24 | `07 ff` R_REGISTER STATUS | rx[1]=STATUS reg | `NRF_STAT07:0e` |
| CC1101 | `b1 ff` read VERSION 0x31 | rx[1] | `CC_VERSION:14` |
| CC1101 | `b5 ff` read MARCSTATE 0x35 | rx[1] | `CC_MARC:01` (IDLE) |

`tools/build-c61-spislaves.sh`: `tools/build-c61-media-fixtures.sh`
adapted to a single fixture (disk gate 3072 MiB / BLOCKED-disk, RAM
gate = ≥4096 MiB ×2 + PSI full avg10 ≤2 with load1 logged, bounded
30 min poll at 45 s cadence; flasher_args offsets verified before
merge, build dir deleted after merge).

## Results (2026-12-16)

Boot: `esp32sim --chip c61 --boot rom --rom <FE
esp32c61_rev100_rom.elf> --flash-image <scratch copy of merged>
--board none --console uart0 --max-seconds 30 --exit-on
SPISLAVE_DONE --no-dump` (exit 0; full stdout beside this README as
`c61-spislaves-boot.stdout.txt`). Verbatim guest lines — native
unconnected (MISO floats `0xFF`, codes decode the float verbatim):

```text
SPISLAVE_BOOT
SPISLAVE_BUS err=0x0
SPISLAVE_DEV err=0x0
MCP3_RDY
MCP3_RDY err=0x0 tx=28ffff rx=ffffff code=1023
MCP3_RDY err=0x0 tx=28ffff rx=ffffff code=1023
MCP3008_1:1023
MCP3008:1023
MFRC_VER err=0x0 tx=eeff rx=ffff ver=0xff
MFRC_VER:ff
MFRC_RST err=0x0 tx=020f rx=ffff
MFRC_RST_VER err=0x0 tx=eeff rx=ffff ver=0xff
MFRC_RST_VER:ff
NRF_CFG err=0x0 tx=00ff rx=ffff stat=0xff cfg=0xff
NRF_STATUS:ff
NRF_CFG:ff
NRF_STAT07 err=0x0 tx=07ff rx=ffff stat=0xff reg07=0xff
NRF_STAT07:ff
CC_VERSION err=0x0 tx=b1ff rx=ffff ver=0xff
CC_VERSION:ff
CC_MARC err=0x0 tx=b5ff rx=ffff marc=0xff
CC_MARC:ff
SPISLAVE_DONE
```

Engine stderr on the same boot: 0 exceptions, 15 interrupts,
6,684,728 insns, `spi2: 9 transfers` (2 MCP + 3 MFRC + 2 NRF + 2 CC,
as designed). Per-device native verdicts: every stage
PASS-as-master (err=0x0, frame clocked, bytes recorded); every value
`0xFF`-float, **not** a device readback — FE cells below prove the
exact values. No C61-specific fault found natively; the guest pin /
host config matches the proven `c61-sdspi` wiring exactly.

| Bin | sha256 | bytes |
|---|---|---|
| `esp32c61/firmware/c61-spislaves.bin` (app) | `4efe9d5216ed835d1e631ba39010d204ab5f1fb835bfab41a890248340e7ee18` | 207808 |
| `esp32c61/firmware/c61-spislaves-merged.bin` | `c0787d98536152c0d807dd5c4bf754381d5b5e7aa88e5a3410ab3d02dc751e45` | 273344 |

Bootloader `1555eb1995e90170315647818ae714ab8bdcb8ed26ea2a83a1b2ca7f4f772f9e`,
partition table `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820`
(same pins as c61-core/c61-media); flasher_args offsets verified
bootloader `0x0` / partition-table `0x8000` / app `0x10000` (dio,
80m, 4MB) before merge.

FE copy (uncommitted, main lane commits):
`OpenHW-studio-frontend/public/firmware/esp32c61-spislaves-fixture.bin`
sha256 `c0787d98536152c0d807dd5c4bf754381d5b5e7aa88e5a3410ab3d02dc751e45`
== engine merged ✓ (untracked `??` in the FE tree at lane end).

## FE-cell recipes (for the C61 Bridge SPI-slaves lane)

Common shape (mirrors `esp32sim-s31-spislaves.spec.js` +
`esp32-spi-slaves-chips.spec.js`): board component
`openhw-esp32c61` attrs `{firmware:'/firmware/esp32c61-spislaves-fixture.bin'}`,
code `// fixed IDF firmware (FIXEDBIN)`, needle `SPISLAVE_DONE`, one
slave per circuit wired on the guest bus (MOSI `board1:GPIO7`, SCK
`board1:GPIO6`, MISO `board1:GPIO2`, CS `board1:GPIO8`). The runner's
`wireBusBridges` derives `(host,cs=8)` from the CS/SCK wires and
registers the kind on both GP-SPI hosts 2 and 3, so the guest's SPI2
frames dispatch synchronously. Each cell asserts only its own
stage's tokens (the other stages clock at the attached slave and
print verbatim garbage — by design, stages never abort):

- **MCP3008** (`openhw-mcp3008`, attrs `{vref:'3.3', ch2:'1.65'}`):
  wires `GPIO7→DIN, GPIO6→CLK, GPIO2→DOUT, GPIO8→CS, 3V3→VDD,
  3V3→VREF, GND.1→GND`. Assert `MCP3_RDY err=0x0`,
  `MCP3008_1:512`, `MCP3008:512`, `SPISLAVE_DONE`.
- **MFRC522** (`openhw-mfrc522`): wires `GPIO7→MOSI, GPIO6→SCK,
  GPIO2→MISO, GPIO8→SDA, 3V3→3V3, 3V3→RST` (steady high; guest has
  no RST pin, bridge registration ignores RST — same choice as the
  live S31 cell), `GND.1→GND`. Assert `MFRC_VER:92`,
  `MFRC_RST_VER:92`, `SPISLAVE_DONE`.
- **NRF24L01** (`openhw-nrf24l01`): wires `GPIO7→MOSI, GPIO6→SCK,
  GPIO2→MISO, GPIO8→CSN, 3V3→VCC, GND.1→GND` (CE unwired/low —
  register reads answer regardless of CE in the bridge model).
  Assert `NRF_STATUS:0e`, `NRF_CFG:08`, `NRF_STAT07:0e`,
  `SPISLAVE_DONE`.
- **CC1101** (`openhw-cc1101`): wires `GPIO7→MOSI, GPIO6→SCK,
  GPIO2→MISO, GPIO8→CSN, 3V3→VCC, GND.1→GND`. Assert
  `CC_VERSION:14`, `CC_MARC:01`, `SPISLAVE_DONE`.

Spec shape for the FE lane (`esp32sim-c61-spislaves.spec.js` or a
C61 section alongside the S31 file): copy the S31 spec's
`probeBridge` / `runFixture` / `DEVICES` structure with board type
`openhw-esp32c61`, fixture path/sha/bytes above, pins 7/6/2/8,
`PINNED_WASM_SHA256` parsed live from `esp32sim-chips.spec.js`,
`C61SPI_ONLY=probe|mcp3008|mfrc522|nrf24|cc1101` env filter,
`--workers=1`. The S31 spec's MCP3008 JS-model-state caveat applies
here too: assert the guest's own rx/code tokens, log JS state only
(the later stages clock garbage through the wired slave model).

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> -b agent/c61-spislaves-fixture md   # or reuse
. ~/esp-idf-v5.5.4/export.sh
sh tools/build-c61-spislaves.sh
# Native boot (unconnected MISO floats 0xFF — CLI has no spi-slave attach):
cp esp32c61/firmware/c61-spislaves-merged.bin .tmp-vitest/boot-flash.bin
<esp32sim> --chip c61 --boot rom \
  --rom <FE>/public/firmware/esp32c61_rev100_rom.elf \
  --flash-image .tmp-vitest/boot-flash.bin --board none \
  --console uart0 --max-seconds 30 --exit-on SPISLAVE_DONE --no-dump
```

## Verification (this lane)

- `sh -n tools/build-c61-spislaves.sh` clean; one successful merge
  with `flasher_args.json` offsets 0x0/0x8000/0x10000 verified before
  merging (script's own check + printed shas above).
- Native boot from the committed merged binary reached
  `SPISLAVE_DONE`, 0 exceptions (verbatim above, full stdout
  `c61-spislaves-boot.stdout.txt` beside this README); stderr
  `spi2: 9 transfers` matches the 9 designed frames.
- No engine files changed (`git status` shows only
  `tools/c61-spislaves/`, `tools/build-c61-spislaves.sh`,
  `esp32c61/firmware/c61-spislaves{,-merged}.bin`,
  `docs/evidence/c61-spislaves-fixture/`), so no cargo test/clippy
  baseline was run (fixture-only lane; boot+build are the proofs).
- FE copy sha256-verified equal to the engine merged bin; left
  uncommitted (`??`) in the FE tree.
- Scratch confined to `<worktree>/.tmp-vitest/` (project build dir,
  logs, boot flash copy) and deleted whole at lane end after copying
  the boot stdout; tree clean after commit (firmware bins
  force-added past the `*.bin` ignore, as with c61 fixtures).
