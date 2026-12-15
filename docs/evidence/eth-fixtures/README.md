# IDF Ethernet example fixtures — classic EMAC + P4 GMAC (built + native-booted)

Branch `agent/eth-fixtures` (base md `40f25f8f`, which includes the
Ethernet fixes `cb7b81b4`). Pristine ESP-IDF v5.5.4
`examples/ethernet/basic` (`735507283d5b2f9fb363a1901172dbd9e847945d`)
built for classic ESP32 and ESP32-P4 with only a per-target
`sdkconfig.defaults` overlaid (LAN87xx PHY — no source patch).
Merged images committed in `esp32/firmware/` and
`esp32p4/firmware/`; FE copies placed **uncommitted** in the FE
checkout at `public/firmware/esp32-eth-classic-fixture.bin` /
`esp32-eth-p4-fixture.bin` (+ draft `esp32-eth-NOTICE.txt`) for
main-lane review/commit. No FE spec, FEATURES, or engine files
changed. Scratch (IDF build copies, cargo target) lived only under
this worktree's `.tmp-vitest/` and is deleted at lane end; full
boot stdouts are committed beside this README.

Update (stretch, same lane): the ESP32-S31 variant was also
built from IDF v6.1 `examples/ethernet/basic`
(`tools/eth-s31/`, `tools/build-eth-s31.sh`, merged
`61457b30…` in `esp32s31/firmware/`) — built clean, boot
BLOCKED-engine (misaligned load at GMAC+0x46 in app_main MAC
init). See the S31 stretch section below; its FE copy is placed
uncommitted and marked BLOCKED in the NOTICE.

## Environment and gates (observed values)

Lane start: MemAvailable 7849792 kB (~7665 MiB), load1 4.51,
disk 16G avail (`df -h`), 14630 MiB (`df -P`) by first build.
Memory rule applied throughout (heavy phases launched at
MemAvailable >=4096 MiB on two readings, load1 <=12; the build
script additionally gates ninja on RAM >=5120 MiB and load1 <=12
with a bounded 20 min wait, logging every check):

- Classic build run 1 waited inside the script through
  load1 14-16 / RAM dips to 2868 MiB (other lanes) and passed at
  6631 MiB load1 10; that run then failed at merge (esptool op
  spelling, below) after producing app `cf16a837…`. Run 2 (after
  the `merge_bin` probe fix) failed on esptool 4.14 flag spelling
  (`--flash_mode`, verified with dummy files). Run 3 passed at
  6367 MiB load1 11, disk 14330 MiB.
- P4 build passed at 6337 MiB load1 10, disk 14333 MiB (script
  gates), after external polls showed compliant windows
  (e.g. 7485 MiB load1 11.73).
- Disk never approached the 6 GiB abort: 14303-14630 MiB across
  all script disk gates.
- CLI for boots: first attempt reused the sperte shared target
  and failed in `esp32s3` (`missing field vhci_buffer`) — that
  target holds another lane's uncommitted `esp-soc` (`Abi` with
  `vhci_buffer`); this tree's `esp-soc/src/ble/vhci.rs:33` `Abi`
  has no such field and the s3 initializer matches it. Rebuilt
  with a clean worktree-local target (`CARGO_BUILD_JOBS=2`,
  2m17s, exit 0) at gates 8550/8361 MiB load1 9.29/8.94.
  **Engine sources at md `40f25f8f` compile clean; do not reuse
  the polluted shared target for boot proofs.**

IDF toolchain (cached in `~/.espressif`, reused): xtensa
esp-14.2.0_20260121, riscv32 esp-14.2.0_20260121, python env
`idf5.5_py3.14_env` (Python 3.14.7), esptool 4.14.0. ROMs:
`esp32_rev0_rom.elf` sha256
`bef39889393de40d7ae8dcf1cfe0bba32435a96a0b6ec35839724a9fddd6049f`
(20241011 set), `esp32p4_rev0_rom.elf` sha256
`948f2c7d108d04a9c3a982f9c1c498fb17f2c4a68abc51f87782592034d7ce44`,
`esp32p4_rev300_rom.elf` sha256
`90e723f71fe4701adee7e40bfab6971d8ecf5e356f4d5a81e77743248abc3a97`
(20260528 set).

## Engine contracts the guests are written against (verify-first, pin tree)

- **PHY model**: both classic (`esp32/src/eth.rs`) and P4
  (`esp32p4/src/eth.rs`) present LAN8720A PHYID1/2
  `0x0007`/`0xc0f1` behind Clause-22 MDIO at any PHY address
  (phy-addr field ignored), link seeded up
  (`phy_link: true`), BMSR link + autoneg-complete composed from
  the host seam. Hermetic driver-sequence tests replicate the IDF
  `lan87xx` init (detect addr, pwrctl, BMCR reset, OUI `0x1F0` /
  model `0x0F` check, ANAR, autoneg) and TX->host / RX->guest
  descriptor paths: classic
  `driver_init_sequence_reset_mdio_link_tx_rx`, P4
  `driver_init_sequence_mdio_link_tx_rx` +
  `driver_sequence_idf_rmw_phy_writes_and_link_tx_rx`.
- **Guest-config consequence**: the example default PHY (IP101)
  driver rejects this PHY ID (`wrong chip ID`: OUI `0x90C3`,
  model 5 expected). LAN87xx is therefore a required config
  choice, not a preference. Generic 802.3 would also pass the
  ID check but LAN87xx matches the modelled PHY exactly.
- **Seams (FE)**: wasm `esp32sim_ethernet_phy_link(emu, up)` and
  `esp32sim_ethernet_relay(emu, enabled)`
  (`wasm/src/ethernet.rs`); link is seeded up, relay defaults
  off. The native CLI has **no** ethernet-relay flag, so native
  boots prove init/link only — DHCP completion is an FE-lane
  proof through the gateway relay.
- **Classic EMAC**: fixed RMII pins (MDC 23 / MDIO 18 defaults),
  RMII clock input mode (GPIO0) per the example CI configs; the
  model does not gate on RMII clock pins.
- **P4 GMAC**: IDF v5.5 drives it through the same `esp_eth`
  EMAC driver, RMII interface, example-default pins MDC 31 /
  MDIO 52 / RST 51 (`ETH_ESP32_EMAC_DEFAULT_CONFIG` for P4).
  The IDF 5.5.4 default P4 build is **rev>=3.1** (guest log:
  `efuse_init: Min chip rev: v3.1`), i.e. ECO5 ROM + rev>=3
  model. Pairing it with the rev<3 ROM faults in the bootloader
  (below) — the CLI normally selects the ROM from the bootloader
  header; these boots gave the ROM explicitly.

## Guests (committed)

- `tools/eth-classic/` (`sdkconfig.defaults` + README): internal
  EMAC, `CONFIG_EXAMPLE_ETH_PHY_LAN87XX=y`, MDC 23, MDIO 18,
  RST 5, PHY addr 1, `CONFIG_ETH_PHY_INTERFACE_RMII=y`,
  `CONFIG_ETH_RMII_CLK_INPUT=y`.
- `tools/eth-p4/` (`sdkconfig.defaults` + README): internal
  EMAC, LAN87xx, MDC 31, MDIO 52, RST 51, PHY addr 1, RMII.
  (No `ETH_RMII_CLK_INPUT`: that symbol depends on
  `IDF_TARGET_ESP32` only; the P4 default clocks RMII at GPIO50.)
- `tools/build-eth-fixtures.sh`: fixtures#4 conventions (IDF pin
  check, `flasher_args.json` offset verification before merge,
  merged bins per chip, `ONLY=eth-classic|eth-p4`, build dir
  deleted after merge, logs in `.tmp-vitest/logs/`) with gates:
  disk >=6 GiB before each fixture and after each merge, RAM
  >=5120 MiB + load1 <=12 bounded 20 min, `ninja -j2`. Merge
  offsets/flash settings are read from each build's
  `flasher_args.json`; esptool op/flag spelling is probed
  (4.x `merge_bin --flash_mode` vs 5.x `merge-bin
  --flash-mode`) — runs 1-2 failed on exactly this and are
  recorded above.

## Builds (2026-12-15)

| Fixture | Target | app sha256 | merged sha256 | bytes (app/merged) | merged offsets (flasher_args) |
|---|---|---|---|---|---|
| esp32-eth-classic | esp32 | `f74acf50…ddf9e9` | `ada122f5…ca33` | 321232 / 386768 | 0x1000 / 0x8000 / 0x10000, dio 40m 2MB |
| esp32-eth-p4 | esp32p4 | `5b86ddc4…ea8f2` | `480b9cd5…ac77` | 394096 / 459632 | 0x2000 / 0x8000 / 0x10000, dio 80m 2MB |

Bootloader sha256: classic `a5cdc3dc…51d94c3`, P4
`6025e815…080d19`; partition table identical in both builds
`7f00b6c0…c820` (the IDF default table). Note the bootloader
offset differs per chip (classic 0x1000, P4 0x2000) — both read
from `flasher_args.json`, not assumed. IDF app builds embed
build timestamps, so rebuilds produce different app/bootloader
hashes (observed across the three classic runs); the hashes
above are the committed bins.

## Native boots (clean-target CLI from this worktree)

Full stdout beside this README (`eth-classic-boot.stdout.txt`,
`eth-p4-boot.stdout.txt`, `eth-p4-rev0rom-boot.stdout.txt`).

Classic: `esp32sim --chip esp32 --flash-image
esp32/firmware/esp32-eth-classic-merged.bin --flash-mb 2 --boot
rom --rom …/esp32_rev0_rom.elf --board none --console uart0
--no-dump --max-seconds 30` (exit 0, emulated 30.000s). Guest
lines verbatim:

```text
I (82) esp_eth.netif.netif_glue: 24:6f:28:00:11:25
I (82) esp_eth.netif.netif_glue: ethernet attached to netif
I (182) eth_example: Ethernet Started
I (182) main_task: Returned from app_main()
I (182) eth_example: Ethernet Link Up
I (182) eth_example: Ethernet HW Addr 24:6f:28:00:11:25
```

No PHY/MDIO stall, no wrong-chip-ID, no exception dump in the
serial; the run idles to the 30 s limit after `app_main`
returns (the example's normal shape).

P4 (rev300 ROM): `esp32sim-p4 --flash-image
esp32p4/firmware/esp32-eth-p4-merged.bin --flash-mb 2 --boot
rom --rom …/esp32p4_rev300_rom.elf --board none --console uart0
--no-dump --max-seconds 15` (exit 0, emulated 15.000s,
0 exceptions). Guest lines verbatim:

```text
I (80) esp_eth.netif.netif_glue: 30:ed:a0:00:11:22
I (80) esp_eth.netif.netif_glue: ethernet attached to netif
I (180) eth_example: Ethernet Started
I (180) main_task: Returned from app_main()
I (180) eth_example: Ethernet Link Up
I (180) eth_example: Ethernet HW Addr 30:ed:a0:00:11:22
```

P4 with the rev<3 ROM (pinpoint, **bootloader-stage, not
Ethernet**): same image + `esp32p4_rev0_rom.elf` faults at guest
t=249 ms with `Guru Meditation Error: Core 0 panic'ed (Load
access fault)` (`PC 0x4ffaf126`, `MTVAL 0x19`) right after
`I (249) boot: Multicore bootloader`, before any partition/app
log. Cause: the image is rev>=3.1 (see above) and the ECO0 ROM
pairing is wrong; the rev300 ROM boots the identical bin clean.

### No-IP pinpoint (both chips, native CLI)

Neither boot prints an IP line (`eth ip:` /
`Ethernet Got IP Address` / `ETHIP:`). This is expected, not a
guest stall: the example brings the netif up (DHCP client
starts implicitly), but the native CLI has no Ethernet relay /
gateway — `relay` defaults off in the models and there is no
CLI flag to enable it — so DHCPOFFERs never arrive and lwIP
stays silent at info level. Link Up proves the full
MAC-init/MDIO/autoneg/driver-start sequence against the models;
TX-frame emission and RX descriptor delivery are proven by the
hermetic eth unit tests cited above, and end-to-end DHCP is the
FE gateway cell's proof (recipes below).

| Fixture | Verdict |
|---|---|
| Classic EMAC | **BUILT + BOOTED PASS** (Started + Link Up + HW Addr; no IP natively — no relay in CLI, pinpointed above). |
| P4 GMAC (rev>=3) | **BUILT + BOOTED PASS** (Started + Link Up + HW Addr, 0 exceptions). Rev<3 ROM pairing faults in bootloader — cell must use rev>=3/ECO5. |

## S31 stretch (built; boot BLOCKED-engine)

After the classic+P4 commit (`136f5536`), gates re-met (7374 MiB,
load1 7.2, disk 14093 MiB) and the stretch was attempted
time-boxed. IDF v6.1 pin `fff9895c…` shallow-fetched into scratch
(679M, HEAD verified, deleted at lane end). The v6.1 example is
restructured (single `main/`, generic PHY built in, S31 default
interface = RGMII header config, `EXAMPLE_ETH_PHY_YT8531_INIT`
default-on for S31). Guest: `tools/eth-s31/` (SMI 5/6, RST 7,
addr 1, YT8531 init **off** — the modelled PHY is the LAN8720A
choice, not the board YT8531), built by
`tools/build-eth-s31.sh` (manual v6.1 env per fixtures#4).

Build: app sha256 `1157db0b…a3536` (364224 B), bootloader
`a343fcfa…5de5f`, partition table `7f00b6c0…c820`, merged
sha256 `61457b30…eeff08f` (429760 B), offsets from
`flasher_args.json` 0x2000/0x8000/0x10000, dio 80m 2MB — in
`esp32s31/firmware/esp32-eth-s31{,-merged}.bin`.

Boot (`esp32sim --chip s31 … --rom esp32s31_rev0_rom.elf
a52ad751…`, 20 s emulated; excerpt in
`eth-s31-boot.stdout.txt`): reaches `app_main()` then panics
deterministically on every boot, reboot loop ~0.55 s guest:

```text
I (74) main_task: Calling app_main()
Guru Meditation Error: Core  0 panic'ed (Load address misaligned). Exception was unhandled.
MEPC    : 0x4000f652  RA      : 0x4000f7f0  SP      : 0x2f013f10
A0      : 0x20350000 (GMAC base)  ...
MCAUSE  : 0x00000004  MTVAL   : 0x20350046 (GMAC+0x46)
```

Pinpoint: the fault is the first EMAC MAC-init access in
`app_main` (no `eth_example` line precedes it), at GMAC+0x46 —
inside the emacaddr0high/low pair (+0x40/+0x44,
`emac_mac_struct.h:222-223` in the v6.1 tree) — executed as a
misaligned 32-bit load that the engine's RISC-V core traps
(MCAUSE 4) and the guest HAL evidently expects to complete.
Classic (Xtensa) and P4 boots do not hit this (different HAL
struct/codegen). This is an engine-side gap (misaligned
peripheral-load handling on the S31 RISC-V core/bus), not a
guest config issue: the faulting access is in MAC-address
register init, before interface datapath setup, so an RMII
variant was not retested (it would hit the same MAC-init path).
Verdict: **S31 BUILT, BOOT BLOCKED-engine** (pinpoint above).
The bin is committed so the FE S31 cell can land as soon as the
engine lane fixes misaligned loads; an FE copy is placed
uncommitted but marked BLOCKED in its NOTICE — do not wire the
cell until the fix boots Link Up natively.

Update (`agent/s31-misaligned-load`, base `f2128552`): FIXED-engine.
Disassembly of the committed app bin at MEPC `0x4000f652` is
`lhu a5, 0x46(a0)` — a naturally 2-aligned 16-bit load, not a
misaligned word load. IDF v6.1 `emac_ll_get_addr`
(`components/esp_hal_emac/esp32s31/include/hal/emac_ll.h:399-407`
at pin `fff9895c`) extracts the four bytes of the plain
(non-volatile) `emacaddr0low` word
(`components/soc/esp32s31/register/soc/emac_mac_struct.h:223`)
with four reads, and GCC narrows the `>>16`/`>>24` extracts to
that LHU at +0x46 plus an LBU at +0x47. The S31 bus rejected
every non-32-bit GMAC access as `Fault::Misaligned`. The GMAC
branches of `read_modelled`/`write_modelled`
(`esp32s31/src/bus.rs`) now lane-extract/merge naturally
aligned sub-word accesses via `wifi::read_sized`/`write_sized`
(the P4/C6 `periph_read` precedent); truly misaligned accesses
still trap. Regression test
`subword_gmac_loads_return_the_guest_mac_bytes` (pre-fix:
`Err(Misaligned)` on the +0x46 LHU). Native boot of the
identical merged bin (20 s emulated, 0 exceptions) now reaches
MAC init and Link Up — full serial in
`eth-s31-postfix-boot.stdout.txt`:

```text
I (604) esp_eth.netif.netif_glue: 12:20:30:40:50:61
I (704) eth_basic_example: Ethernet Started
I (704) main_task: Returned from app_main()
I (704) eth_basic_example: Ethernet Link Up
I (704) eth_basic_example: Ethernet HW Addr 12:20:30:40:50:61
I (704) eth_basic_example: Ethernet Speed: 100Mbps, full duplex
```

No IP natively (no CLI relay, as classic/P4 above). The FE S31
cell may be wired by the main lane once this fix merges.

## FE-cell recipes (for main-lane wiring; no cells changed here)

Common shape: merged asset at offset 0, flash 2 MiB, console
UART0, board `none`, enable relay
(`esp32sim_ethernet_relay(emu, 1)`) and link up
(`esp32sim_ethernet_phy_link(emu, 1)`) before/at boot, gateway
answers DHCP.

- **Classic** (candidate `esp32sim-eth-classic`): machine ESP32,
  ROM `esp32_rev0_rom.elf` (`bef39889…`). Expect
  `Ethernet Started`, `Ethernet Link Up`, `Ethernet HW Addr
  24:6f:28:00:11:25`, then on gateway DHCP:
  `esp_netif_handlers: eth ip: …`, `Ethernet Got IP Address`,
  `ETHIP:<gw-assigned>` (do not assert the address itself).
  Assets already placed uncommitted:
  `public/firmware/esp32-eth-classic-fixture.bin` (`ada122f5…`).
- **P4** (candidate `esp32sim-eth-p4`): machine ESP32-P4
  **rev>=3**, ROM `esp32p4_rev300_rom.elf` (`90e723f7…`, ECO5).
  Expect `Ethernet Started`, `Ethernet Link Up`,
  `Ethernet HW Addr 30:ed:a0:00:11:22`, then the ETHIP block as
  above. Do **not** run this image on the rev<3 model/ROM: it
  faults in the bootloader (pinpoint above). Asset:
  `public/firmware/esp32-eth-p4-fixture.bin` (`480b9cd5…`).
- **S31** (candidate `esp32sim-eth-s31`, **engine fix on
  `agent/s31-misaligned-load` — wire after main-lane merge**):
  machine ESP32-S31, ROM
  `esp32s31_rev0_rom.elf` (`a52ad751…`), asset
  `public/firmware/esp32-eth-s31-fixture.bin` (`61457b30…`,
  placed uncommitted + marked blocked in its NOTICE — main lane
  to unblock on merge). Native proof (see S31 update above):
  Started + Link Up + HW Addr `12:20:30:40:50:61`, 100Mbps full
  duplex, 0 exceptions; on gateway DHCP expect the same ETHIP
  block as classic/P4.

## Resume checklist (executed this lane; kept for rebuilds)

```sh
git worktree add <wt> -b agent/eth-fixtures md   # this lane: wt-esp32-ethfix
# 1. Manual env (IDF v5.5.4 cached toolchain; export.sh bypassed):
export IDF_PATH=$HOME/esp-idf-v5.5.4
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf5.5_py3.14_env
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/xtensa-esp-elf/esp-14.2.0_20260121/xtensa-esp-elf/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-14.2.0_20260121/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
# 2. Build (disk/RAM/load gates in-script):
ONLY=eth-classic sh tools/build-eth-fixtures.sh
ONLY=eth-p4      sh tools/build-eth-fixtures.sh
# 3. Native boots (clean-target CLI; NOT the sperte shared target
#    — it currently holds another lane's uncommitted esp-soc):
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=$PWD/.tmp-vitest/cargo-target \
  CARGO_BUILD_JOBS=2 cargo build --release -p esp32sim --bin esp32sim --bin esp32sim-p4
B=.tmp-vitest/cargo-target/release
$B/esp32sim --chip esp32 --flash-image esp32/firmware/esp32-eth-classic-merged.bin \
  --flash-mb 2 --boot rom --rom ~/.espressif/tools/esp-rom-elfs/20241011/esp32_rev0_rom.elf \
  --board none --console uart0 --no-dump --max-seconds 30
$B/esp32sim-p4 --flash-image esp32p4/firmware/esp32-eth-p4-merged.bin \
  --flash-mb 2 --boot rom --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32p4_rev300_rom.elf \
  --board none --console uart0 --no-dump --max-seconds 15
# 4. FE copies (uncommitted; main lane commits after review):
cp esp32/firmware/esp32-eth-classic-merged.bin <FE>/public/firmware/esp32-eth-classic-fixture.bin
cp esp32p4/firmware/esp32-eth-p4-merged.bin    <FE>/public/firmware/esp32-eth-p4-fixture.bin
cp esp32s31/firmware/esp32-eth-s31-merged.bin  <FE>/public/firmware/esp32-eth-s31-fixture.bin
# 5. S31 stretch (v6.1): fetch pin into scratch, manual env, build, boot:
git init .tmp-vitest/idf-src && git -C .tmp-vitest/idf-src remote add origin https://github.com/espressif/esp-idf.git
git -C .tmp-vitest/idf-src fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
git -C .tmp-vitest/idf-src checkout FETCH_HEAD
git -C .tmp-vitest/idf-src submodule update --init --depth 1 --jobs 4
export IDF_PATH=$PWD/.tmp-vitest/idf-src
export IDF_PYTHON_ENV_PATH=$HOME/.espressif/python_env/idf6.1_py3.14_env
export ESP_IDF_VERSION=6.1 ESP_ROM_ELF_DIR=$HOME/.espressif/tools/esp-rom-elfs/20241011
export PATH=$IDF_PYTHON_ENV_PATH/bin:$HOME/.espressif/tools/riscv32-esp-elf/esp-15.2.0_20251204/riscv32-esp-elf/bin:$IDF_PATH/tools:$PATH
sh tools/build-eth-s31.sh
$B/esp32sim --chip s31 --flash-image esp32s31/firmware/esp32-eth-s31-merged.bin \
  --boot rom --rom ~/.espressif/tools/esp-rom-elfs/20260528/esp32s31_rev0_rom.elf \
  --board none --console uart0 --no-dump --max-seconds 20   # BLOCKED-engine, see S31 section
```

## Verification (this lane)

- `sh -n tools/build-eth-fixtures.sh` clean; every build's
  `flasher_args.json` offsets verified in-script before merge
  (classic 0x1000/0x8000/0x10000 dio/40m/2MB, P4
  0x2000/0x8000/0x10000 dio/80m/2MB).
- Boots: classic and P4(rev300) both reached `Ethernet Link Up`
  + HW Addr from the committed merged binaries (serials above,
  full stdout beside this README); P4/rev0-ROM bootloader fault
  isolated to ROM/revision pairing. No IP natively (no CLI
  relay) — pinpointed, not a stall.
- No engine files changed (fixtures/config/script/evidence
  only). Eth unit-test baseline on the clean target
  (`cargo test -p esp32 -p esp32p4 --lib -- eth`, JOBS=2):
  esp32 **32 passed**, esp32p4 **25 passed**, 0 failed; S31
  stretch: `cargo test -p esp32s31 --lib -- eth`: **23 passed**.
- S31 stretch: build clean (offsets verified in-script), boot
  BLOCKED-engine pinpointed above (misaligned load GMAC+0x46 in
  app_main MAC init, reboot loop); bin committed for the
  post-fix FE cell.
