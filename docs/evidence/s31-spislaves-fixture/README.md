# ESP32-S31 bridge SPI-slave guest fixture (MCP3008 / MFRC522 / NRF24 / CC1101)

Built + native-booted on branch `agent/s31-spi-slaves-fixture`
(worktree `wt-esp32-s31spislave` from `md` at `1b77f798`): **BUILT +
BOOTED PASS** natively with all stages `err=0x0` and MISO floating at
`0xFF` (no bridge slave attachable in the CLI — audit below), reaching
`SPISLAVE_DONE`, 0 exceptions, GP-SPI2 9 transfers. Exact register
values are the FE cells' proof (synchronous slaves registered by the
runner per wired component); per-device circuit recipes below mirror
`esp32-spi-slaves-chips.spec.js` shapes on the proven S31 SDSPI pins.
No engine files changed, no FEATURES flips, no push. FE copy placed
uncommitted; main lane commits it.

## Environment and gates (observed values)

- Disk: 5.9–5.5 GiB free at lane start (other lanes active; fell to
  5.5 GiB, recovered to 11 GiB mid-lane when another lane freed
  space, 10360 MiB at merge). The fixtures#6 6 GiB gate assumed a
  fresh IDF fetch; this lane reused a survivor tree (below), so
  `tools/build-s31-spislaves.sh` gates at 2560 MiB instead.
- RAM (lane rule: MemAvailable ≥4096 MiB twice + PSI memory full
  avg10 ≤2; load1 logged, not gated — parallel-lane load ran
  19–31 all lane, reported honestly, never hidden): lane-start
  readings 6203744 / 5678484 KiB (PSI full 0.00), pre-build
  6145216→6014312 KiB (PSI full 0.01→0.00, load1 ≈23), rebuilt-copy
  build 6153464→5384172 KiB (PSI full 0.01→0.00, load1 ≈31→27),
  pre-boot 4217600→4286536 KiB (PSI full 0.02, load1 ≈31→28).
  One mid-lane dip to 4091012 KiB (<4096) was waited out without
  launching. Never below the 3072 MiB pause line at a launch.
- IDF: pin `fff9895c82d744c7237be8847347bdd1b07c6643` (v6.1). Lane
  survivors checked first: `wt-esp32-s31fix5/.tmp-vitest`,
  `wt-esp32-s31fix6/.tmp-vitest` and `wt-esp32-s31fix7/.tmp-vitest`
  held no IDF tree (deleted by prior lanes);
  `~/.espressif/frameworks` held no IDF source. Survivor found:
  `wt-esp32-s31cam/.tmp-vitest/idf-src` at the exact pin (360 MiB,
  BT/coex/phy submodule dirs empty). First build attempt against it
  auto-initialised those submodules *into that survivor tree* and
  then failed on the nested openthread mbedtls submodule
  (`fatal: Unable to find current revision in submodule path
  'components/openthread/openthread/third_party/mbedtls/repo'`,
  recorded verbatim in the lane log). The survivor (now completed
  to 2.0 GiB by that auto-init) was copied into this worktree's
  `.tmp-vitest/idf-src`, the nested submodule repaired there
  (`submodule update --init --depth 1 third_party/mbedtls/repo` →
  `e185d7fd…`), and the rebuild passed. Toolchain reused from
  `~/.espressif`: riscv32-esp-elf esp-15.2.0_20251204, python env
  `idf6.1_py3.14_env`, manual env per the fixtures#3/#6 lanes.
  ROM `esp32s31_rev0_rom.elf` from FE `public/firmware/`, sha256
  `a52ad7513deb656a910a5740125f1cce2c7941f11ce57213b7b43aea93d5ab87`.
- CLI: `esp32sim-s31` from the main tree target
  (`sperte/esp32sim/target/release/esp32sim-s31`, sha256
  `f229bad1b5420e708cbc3a54bffa77bab17e81de82373894d66a27eebf573bd3`,
  built Dec 15 20:28 from `md` `1b77f798` — the same commit this
  worktree branched from; no engine files differ).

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
cells with components prove exact values, exactly as the other
chips' `MCP3008:512` cells do. No S31-specific gating exists in the
slave path (engine proof:
`spi_slave_mcp3008_s31_per_byte_manual_cs_windows_rearm_framing`,
GP-SPI2 @0x2038f000, manual-CS windows re-arm on release).

## Guest (committed): tools/s31-spislaves/

`s31_spislaves`: IDF `spi_master` on SPI2_HOST (GP-SPI2), mode 0,
1 MHz (CPU polling, `max_transfer_sz` 16), manual CS GPIO held low
across each frame. Pins reuse the proven `s31-sdspi` fixture wiring
(CLK 42, MOSI 36, MISO 51, CS 50 — the exact board pins the FE
SD-over-SPI cell wires); the engine S31 test registers CS=GPIO10 at
the register level, but dispatch is keyed by whichever GPIO the FE
circuit wires to the slave's CS, so CS50 is the FE-proven choice.
Each stage prints `err=0x…` + raw tx/rx hex and **continues on any
value**; end token `SPISLAVE_DONE`. Frames mirror the bridge
`SpiSlave::byte()` decoders:

| Stage | Frame (tx) | Decode | FE-exact token(s) |
|---|---|---|---|
| MCP3008 ×2 | `28 ff ff` (start + single-ended CH2) | code=(rx1<<2)\|(rx2>>6) | `MCP3008_1:512`, `MCP3008:512` (vref 3.3, ch2 1.65 V) |
| MFRC522 | `ee ff` VersionReg 0x37 read | rx[1] | `MFRC_VER:92` |
| MFRC522 | `02 0f` CommandReg 0x01 ← SoftReset, then `ee ff` again | rx[1] survives reset | `MFRC_RST_VER:92` |
| NRF24 | `00 ff` R_REGISTER CONFIG | rx[0]=STATUS, rx[1]=CONFIG | `NRF_STATUS:0e`, `NRF_CFG:08` |
| NRF24 | `07 ff` R_REGISTER STATUS | rx[1]=STATUS reg | `NRF_STAT07:0e` |
| CC1101 | `b1 ff` read VERSION 0x31 | rx[1] | `CC_VERSION:14` |
| CC1101 | `b5 ff` read MARCSTATE 0x35 | rx[1] | `CC_MARC:01` (IDLE) |

`tools/build-s31-spislaves.sh`: fixtures#6 script adapted (fixture
list, header, disk gate 2560 MiB for survivor reuse, RAM gate =
≥4096 MiB ×2 + PSI full avg10 ≤2 with load1 logged, bounded 20 min;
flasher_args offsets verified before merge, build dir deleted after
merge).

## Results (2026-12-15)

Boot: `esp32sim-s31 --board none --flash-image <scratch copy of
merged> --boot rom --rom <FE esp32s31_rev0_rom.elf> --console uart0
--no-dump --max-seconds 15` (exit 0; full stdout beside this README
as `s31-spislaves-boot.stdout.txt`). Verbatim guest lines — native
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

Engine stderr on the same boot: 0 exceptions, 3028 interrupts,
`GP-SPI2 9 transfers` (2 MCP + 3 MFRC + 2 NRF + 2 CC, as designed),
2 unmodelled storage registers (`0x205833cc/d0`, same benign class
as prior fixtures), 0 refused accesses. Per-device native verdicts:
every stage PASS-as-master (err=0x0, frame clocked, bytes recorded);
every value `0xFF`-float, **not** a device readback — FE cells below
prove the exact values.

| Bin | sha256 | bytes |
|---|---|---|
| `esp32s31/firmware/s31-spislaves.bin` (app) | `1da1efb43e1cb01dbea62c2ba7082e7ccf0a30bd6f58a619727d25015b6b3d18` | 232400 |
| `esp32s31/firmware/s31-spislaves-merged.bin` | `bbbc074b3dd647b5e265d3245e952ac2d299b4cf289dc9cc8006c0d9582d9d5e` | 297936 |

Bootloader `961c63ad6eacd77cf4887a90ecaf30f54cef245848a65b4daa092a39fa9c5f66`,
partition table `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820`
(same pins as fixtures#3–#6); flasher_args offsets verified
0x2000/0x8000/0x10000 before merge.

FE copy (uncommitted, main lane commits):
`OpenHW-studio-frontend/public/firmware/esp32s31-spislaves-fixture.bin`
sha256 `bbbc074b…d9582d9d5e` == engine merged ✓ (untracked `??` in
the FE tree at lane end).

## FE-cell recipes (for the S31 SPI-slave sweep lane)

Common shape (mirrors `esp32-spi-slaves-chips.spec.js` + the S31
SDSPI cell in `esp32sim-s31-fixtures.spec.js`): board component
`openhw-esp32s31` attrs `{firmware:'/firmware/esp32s31-spislaves-fixture.bin'}`,
code `// fixed IDF firmware (FIXEDBIN)`, needle `SPISLAVE_DONE`, one
slave per circuit wired on the guest bus (MOSI `board1:GPIO36`, SCK
`board1:GPIO42`, MISO `board1:GPIO51`, CS `board1:GPIO50`). The
runner's `wireBusBridges` derives `(host,cs=50)` from the CS/SCK
wires and registers the kind on both GP-SPI hosts 2 and 3, so the
guest's SPI2 frames dispatch synchronously. Each cell asserts only
its own stage's tokens (the other stages clock at the attached
slave and print verbatim garbage — by design, stages never abort):

- **MCP3008** (`openhw-mcp3008`, attrs `{vref:'3.3', ch2:'1.65'}`):
  wires `GPIO36→DIN, GPIO42→CLK, GPIO51→DOUT, GPIO50→CS,
  3V3→VDD, 3V3→VREF, GND.1→GND`. Assert `MCP3_RDY err=0x0`,
  `MCP3008_1:512`, `MCP3008:512`, `SPISLAVE_DONE`; optionally state
  `channel=2 code=512` as in the other chips' cells.
- **MFRC522** (`openhw-mfrc522`): wires `GPIO36→MOSI, GPIO42→SCK,
  GPIO51→MISO, GPIO50→SDA, 3V3→3V3, GND.1→GND` (+ RST: the Arduino
  cells drove RST high from a sketch GPIO; this guest has no RST
  pin and bridge registration does not use RST — wire RST to a
  steady rail or leave to the component default, FE lane confirms
  the JS model's state expectations). Assert `MFRC_VER:92`,
  `MFRC_RST_VER:92`, `SPISLAVE_DONE`.
- **NRF24L01** (`openhw-nrf24l01`): wires `GPIO36→MOSI, GPIO42→SCK,
  GPIO51→MISO, GPIO50→CSN, 3V3→VCC, GND.1→GND` (+ CE: unwired/stay
  low — register reads answer regardless of CE in the bridge
  model). Assert `NRF_STATUS:0e`, `NRF_CFG:08`, `NRF_STAT07:0e`,
  `SPISLAVE_DONE`.
- **CC1101** (`openhw-cc1101`): wires `GPIO36→MOSI, GPIO42→SCK,
  GPIO51→MISO, GPIO50→CSN, 3V3→VCC, GND.1→GND`. Assert
  `CC_VERSION:14`, `CC_MARC:01`, `SPISLAVE_DONE`.

Un-skip shape for `esp32-spi-slaves-chips.spec.js`'s S31 test: the
skip's stated blocker ("no committed SPI-master FIXEDBIN firmware")
is removed by this fixture; the cell needs the fixed-firmware
circuit above instead of a compiled sketch (no S31 Arduino board).

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> -b agent/s31-spi-slaves-fixture md   # or reuse
# IDF v6.1: canonical fetch (scratch only), or reuse a survivor tree
# at the pin read-only/copy as this lane did (see Environment):
git init .tmp-vitest/idf-src
git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 4
export IDF_PATH=$PWD/.tmp-vitest/idf-src
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1
export ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
sh tools/build-s31-spislaves.sh
# Native boot (unconnected MISO floats 0xFF — CLI has no spi-slave attach):
<esp32sim-s31> --board none --flash-image esp32s31/firmware/s31-spislaves-merged.bin \
  --boot rom --rom <FE>/public/firmware/esp32s31_rev0_rom.elf \
  --console uart0 --no-dump --max-seconds 15
```

## Verification (this lane)

- `sh -n tools/build-s31-spislaves.sh` clean; one successful merge
  with `flasher_args.json` offsets 0x2000/0x8000/0x10000 verified
  before merging (scripts's own check + printed shas above).
- Native boot from the committed merged binary reached
  `SPISLAVE_DONE`, 0 exceptions / 0 task-WDT (verbatim above, full
  stdout `s31-spislaves-boot.stdout.txt` beside this README);
  stderr `GP-SPI2 9 transfers` matches the 9 designed frames.
- No engine files changed (`git status` shows only
  `tools/s31-spislaves/`, `tools/build-s31-spislaves.sh`,
  `esp32s31/firmware/s31-spislaves{,-merged}.bin`,
  `docs/evidence/s31-spislaves-fixture/`), so no cargo test/clippy
  baseline was run (fixture-only lane; boot+build are the proofs).
- FE copy sha256-verified equal to the engine merged bin; left
  uncommitted (`??`) in the FE tree.
- Scratch confined to `<worktree>/.tmp-vitest/` (IDF copy, project
  build dir, logs, boot flash copy) and deleted whole at lane end
  after copying the boot stdout; tree clean after commit (firmware
  bins force-added past the `*.bin` ignore, as with fixtures#2–#6).
  Note: the first build attempt's IDF auto-init completed missing
  submodules inside the *survivor* lane's scratch tree
  (`wt-esp32-s31cam/.tmp-vitest/idf-src`, untracked scratch there);
  the nested-submodule repair was done only in this lane's copy.
