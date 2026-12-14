# ESP32-S31 FIXEDBIN stimulus fixtures (SDMMC / SD-over-SPI / LCD)

Built from ESP-IDF v6.1 sources on branch `agent/s31-fixtures` (base `34825441`),
boot-proved natively with the `esp32sim-s31` CLI (shared-target release binary built
from this worktree, JOBS=2). Full guest serials are the `*.stdout.txt` files beside
this README; the marker lines are quoted verbatim below.

## Ladder verdicts

| Rung | Fixture | Native verdict |
|---|---|---|
| 1 | IDF v6.1 clone + toolchain | PASS (pin `fff9895c82d744c7237be8847347bdd1b07c6643`) |
| 2 | `hello_world` sanity build + boot | PASS (`Hello world!` on UART0) |
| 3 | SDMMC stimulus (`s31-sdmmc`) | PASS native with CLI `--sd` card on slot 0 (`SDMMC_DONE`) |
| 4 | SD-over-SPI stimulus (`s31-sdspi`) | Guest PASS / attach BLOCKED natively: no SPI-slave SD on the native S31 CLI, MISO reads `0xff`, guest prints `SDSPI_BAD` after completing all transfers. TOK path is proven in-engine (`wasm/src/host_bridge.rs` `spi_slave_sd_init17_24_and_wild_sector_rejected`) and is the browser-cell recipe below. |
| 5 | LCD stimulus (`s31-lcd`) | PASS native register readbacks (`LCD_DONE`, 13/13 OK) |

Engine divergences found are flagged in place; none were fixed (no engine files changed).

## Environment and gates (observed values)

- Disk: 22G free at lane start, 20G before the IDF clone, 18G after toolchain
  install, 17G at resume. Gate ≥8G satisfied throughout.
- RAM (`free -m` available): 9123 MiB at first check; 5819 MiB before the hello
  build; the fixtures build script's gate printed 5478 MiB; SD-SPI v2 rebuild
  6752 MiB; cargo test 6227 MiB. All build phases started ≥5120 MiB (the script
  waits, bounded 20 min, otherwise stops `BLOCKED-env`). One pre-gate attempt at
  3913 MiB failed on guest `printf` format errors (fixed with `PRIx32`), not OOM.
- IDF clone (scratch only, removed after evidence capture):

  ```sh
  git init .tmp-vitest/esp-idf
  git -C .tmp-vitest/esp-idf remote add origin https://github.com/espressif/esp-idf.git
  git -C .tmp-vitest/esp-idf fetch --depth 1 origin fff9895c82d744c7237be8847347bdd1b07c6643
  git -C .tmp-vitest/esp-idf checkout FETCH_HEAD
  git -C .tmp-vitest/esp-idf submodule update --init --depth 1 --jobs 4
  bash .tmp-vitest/esp-idf/install.sh esp32s31   # python env idf6.1_py3.14_env, riscv32-esp-elf esp-15.2.0_20251204 (IDF v6.1 tools.json recommended; the pre-existing esp-14.2.0 was not used)
  ```

- Builds: `idf.py --preview set-target esp32s31` then `ninja -j2 -C build`
  (see `tools/build-s31-fixtures.sh`; per-fixture logs were under
  `.tmp-vitest/logs/`). Rebuild any fixture with:

  ```sh
  . $IDF_PATH/export.sh   # IDF v6.1 at the pin above
  sh tools/build-s31-fixtures.sh   # writes esp32s31/firmware/s31-{sdmmc,sdspi,lcd}.bin
  ```

## Rung 2 — hello sanity

Fresh build of the script's `hello_world` with `tools/s31-hello/sdkconfig.defaults`
(`ninja -j2`, 577 steps). Sizes match the committed pins exactly; hashes differ
from the pins except the partition table (toolchain in the original build env
differs from IDF v6.1's recommended esp-15.2.0_20251204):

| File | Bytes | SHA-256 (this build) | Pinned (`fetch-s31-firmware.sh`) |
|---|---|---|---|
| bootloader | 22160 | `961c63ad6eacd77cf4887a90ecaf30f54cef245848a65b4daa092a39fa9c5f66` | `d60f6fac…` |
| partition-table | 3072 | `7f00b6c042a89b15b0cac534f82ed988caf29278ff5700b0c511eb1b5bb7c820` | `7f00b6c0…` (identical) |
| hello_world app | 156848 | `6b9c368a95db7cd322ee13af455d35508d86b27f23e91d7f3ac0cf14bc99e3dc` | `6b965db0…` |

Boot (ROM `esp32s31_rev0_rom.elf`, offsets 0x2000/0x8000/0x10000, `--console uart0`,
`--max-seconds 3`), verbatim excerpt (`hello-boot.stdout.txt`):

```text
ESP-ROM:esp32s31-20251218
rst:0x1 (POWERON),boot:0x10 (SPI_FAST_FLASH_BOOT)
I (5) boot: ESP-IDF fff9895c 2nd stage bootloader
I (57) cpu_start: GPIO 59 and 58 are used as console UART I/O pins
I (58) main_task: Calling app_main()
Hello world!
This is esp32s31 chip with 2 CPU core(s), WiFi/BLE, 802.15.4 (Zigbee/Thread), silicon revision v0.0, 2MB external flash
Restarting in 10 seconds...
```

## Fixture images (committed, `esp32s31/firmware/`)

App offsets follow the repo convention (bootloader 0x2000, ptable 0x8000, app
0x10000). The bootloader/partition table are the committed `s31-hello-*` set:
every fixture build's bootloader was byte-identical to the hello build's
(`961c63ad…` with this toolchain) and its partition table byte-identical to the
pin (`7f00b6c0…`), so no per-fixture bootloader copies are committed. Merged
images are `esptool --chip esp32s31 merge-bin --flash-mode dio --flash-freq 80m
--flash-size 2MB 0x2000 s31-hello-bootloader.bin 0x8000 s31-hello-ptable.bin
0x10000 s31-<fix>.bin` (also boot-proved for SDMMC via `--flash-image`).

| File | Bytes | SHA-256 |
|---|---|---|
| `s31-sdmmc.bin` | 187968 | `72bbd4ed4bbc7a690e581b33ca657412969ba473f3e1c8323093f0305780772b` |
| `s31-sdmmc-merged.bin` | 253504 | `3c8ce2ade0a4cd2beab17c1c87a1ae3234776110ca3c70066c71fbca94e1424d` |
| `s31-sdspi.bin` | 232080 | `9195f3ecd813db6a379f97e3ef6593b2b4ae037e320f6132d384b1f920b30e22` |
| `s31-sdspi-merged.bin` | 297616 | `15e6f8bcedd3073ede6ee772260240a55b1a4f901819d865f5207887dc0c2b4c` |
| `s31-lcd.bin` | 187568 | `ec70055ebe3c1eb70af7ec23b1116b1cde50c2651a425b708cffee3b6a3f89df` |
| `s31-lcd-merged.bin` | 253104 | `5db89159944f0e4263cfa47e275f4f16de6b810a760ca5870382363ff8205563` |

Sources: `tools/s31-sdmmc/`, `tools/s31-sdspi/`, `tools/s31-lcd/` (each
`main/main.c` + `sdkconfig.defaults` mirroring `tools/s31-hello/`).

## Rung 3 — SDMMC (`tools/s31-sdmmc/main/main.c`)

Bare-register sequence (the IDF `sdmmc` driver example exists but its
interrupt/clock-divisor path is not needed to prove the identified sequence;
offsets mirror the engine proofs cited in the source). Base `0x20342000`
(`reg_base.h:10`), clock word `0x205870c0` bit 0 (HP_SYS_CLKRST
SDIO_HOST_CTRL0, `esp32s31/src/periph.rs:44`), CMD bits START 31 / RESP 6 /
RESP_LONG 7 / DATA 9 (`esp-periph/src/sdmmc.rs`). Card attached natively:
CLI `--sd <img>` → `SocBus::attach_sd_card` slot 0 (`esp32s31/src/soc.rs:1070`,
untimed bus). Card image used: 16 MiB sparse, sector 0 = bytes `i % 251`
(SHA-256 `ab434b22ae796107380fd1fa72ac67f0c59f9ba99c7cd0b3bc7696a9c4293292`;
regenerate with `truncate` + that pattern — the engine synthesizes CID/CSD
from image size, data blocks come from image bytes).

Native boot verbatim (`sdmmc-boot.stdout.txt`, `--max-seconds 10`):

```text
SDMMC_VERID=0x5432270a CDETECT=0x00000000
SDMMC_CMD0 RINTSTS=0x00000004
SDMMC_CMD8 RESP0=0x000001aa RINTSTS=0x00000004
SDMMC_ACMD41 OCR=0xc0ff8000 tries=2 RINTSTS=0x00000004
SDMMC_CMD58 OCR=0xc0ff8000 RINTSTS=0x00000104
SDMMC_CMD2 CID=0x17018113 0x10e1c08b 0x494d5344 0x00455353
SDMMC_CMD3 RCA=0xe624 RESP0=0xe6244500
SDMMC_CMD9 CSD=0x0a400039 0x001f7f80 0x53590000 0x400e0032
SDMMC_CMD7 RESP0=0x00000700 RINTSTS=0x00000004
SDMMC_CMD17 DATA_OVER=1 RINTSTS=0x0000000c DESC0=0x0000000c BUF0=0x03020100 BUF1=0x07060504 BUF2=0x0b0a0908 BUF3=0x0f0e0d0c
SDMMC_DONE
```

CLI stderr: `[emu] SD card: … 32768 blocks (SDHC), serial e1c08b17 … on slot 0`
and `esp32s31: SDMMC 12 commands (1 unanswered), 512 bytes read`.
Divergence notes (flagged, not fixed):

- `SDMMC_CMD58 … RINTSTS=0x00000104` sets RTO (bit 8) alongside CMD_DONE and
  the engine counts 1 unanswered command, yet OCR reads correctly
  (`0xc0ff8000`). Pinpoint: CMD58 response handling in the shared model
  (`esp-periph/src/sdmmc.rs` command run path / card CMD58 reply). Guest-visible
  effect: none on values; a strict driver polling RINTSTS error bits would see RTO.
- Follow-up (2026-12-14, `agent/sdmmc-cmd58`): resolved as not a bug — no
  engine behavior change. In SD mode index 58 is not READ_OCR: that R3
  meaning is SPI-only (SD spec §7.3.1.3; IDF `sdmmc_init_ocr` sends CMD58
  only `if (host_is_spi)`, taking the OCR from ACMD41's R3). On the SD bus
  CMD58 is the optional class-11 READ_EXTR_MULTI (adtc/R1/data, SCR
  CMD_SUPPORT bit 35, §4.7.4/§5.7.2.4), which this card does not implement
  (CSD CCC `0x535` = classes 0, 2, 4, 5, 8, 10; SCR advertises only CMD23),
  so CMD58 is unanswered and CMD3's R6 (`0xe6244500`) reports
  ILLEGAL_COMMAND once. The printed OCR was ACMD41 residue in RESP0 (the
  host leaves RESP0 untouched on NoResponse): sending CMD58 right after
  CMD8 leaves `0x1aa` there instead. Pinned by
  `cmd58_in_sd_mode_times_out_and_resp0_keeps_the_previous_response`
  (`esp-periph/tests/sdmmc.rs`); CMD2/3/7/13 and CMD17 proceed normally.
- `CDETECT=0x00000000` printed at reset release (slot-present bits read 0);
  commands still complete on slot 0.

## Rung 4 — SD-over-SPI (`tools/s31-sdspi/main/main.c`)

IDF `spi_master` on SPI2_HOST (CPU mode, ≤32-byte chunks), manual CS GPIO
(SPI2 pins per `esp32s31/src/board.rs`: CLK 42, MOSI 36, MISO 51, CS 50).
CS is held across the CMD17 frame + token reads — the framing the browser
slave re-arms on (`wasm/src/host_bridge.rs` CS-edge notes). Dialogue mirrors
`spi_slave_sd_init17_24_and_wild_sector_rejected` there.

Native boot verbatim (`sdspi-boot.stdout.txt`, `--board none`): the native
S31 CLI has no SPI-slave SD device (`SpiSlave` exists only in the wasm
bridge; `NoBoard` MISO reads `0xff`), so every stage reads `0xff` and the
guest prints `SDSPI_BAD`. The guest driver itself completes cleanly —
CLI stderr `GP-SPI2 263 transfers`, 0 exceptions, no hang:

```text
SDSPI_CMD0 R1=0xff
SDSPI_CMD8 R1=0xff R7=ffffffff
SDSPI_CMD55 R1=0xff
SDSPI_ACMD41 R1=0xff
SDSPI_CMD58 R1=0xff OCR=ffffffff
SDSPI_CMD17 R1=0xff
SDSPI_TOKEN=0xff BAD
SDSPI_BAD init=0 tok=0xff
```

Expected browser serials with the slave attached (from the in-engine unit
test values): `SDSPI_CMD0 R1=0x01`, `SDSPI_CMD8 R1=0x01 R7=000001aa`,
`SDSPI_ACMD41 R1=0x00`, `SDSPI_CMD58 R1=0x00 OCR=40ff8000`,
`SDSPI_TOKEN=0xfe TOK`, `SDSPI_DONE` (data block 0 of the slave's zeroed
8 MiB image reads as zeroes).

## Rung 5 — LCD (`tools/s31-lcd/main/main.c`)

Bare-register LCDCAM init + readback. Base `0x20396000`, clock word
`0x2058714c` (APB|SYS = `0b101`). Offsets/fields mirror
`esp32s31/src/lcdcam.rs` (IDF v6.1 `lcd_cam_reg.h`): CLOCK 0x00, USER 0x14,
MISC 0x18 bit 3 (S31 RGB_MODE_EN position), timing 0x1c/0x20/0x24/0x28,
FIRST/LATTER_CMD_VAL 0x2c/0x30, INT_ENA 0x64.

Native boot verbatim (`lcd-boot.stdout.txt`): gated read 0, `LCD_DATE=0x02504210`
(38814224), then 13/13 readbacks `OK` (CLOCK `0xc0000803`, VERTICAL
`0x0153013f`, HORIZONTAL `0x020f01df`, BLANK `0x0013002d`, RGB_CTRL
`0x00020001`, MISC `0x00000008`, FIRST_CMD `0x11`, LATTER_CMD `0x00`,
USER_NOSTART `0x84000000`, USER_I80 `0x8c080000`, USER_RGB `0x08080000`,
USER_RESET `0x00000000`, INT_ENA `0x00000002`), ending `LCD_DONE`.
Note: CLI stderr reports 1 refused access at `0x2039602c` (write `0x0`) —
a boot-time gated write by IDF init while the clock gate is off
(`esp32s31/src/lcdcam.rs` clock gate); guest readbacks are unaffected.
Follow-up (2026-12-14, `agent/sdmmc-cmd58`): benign by design, no fix.
`0x2039602c` is LCD_FIRST_CMD_VAL; the S31 bus turns a gated-off
`Prohibited` into a dropped, counted write with no guest fault
(`esp32s31/src/bus.rs` `refusal_only` path), the value `0` equals that
register's reset default, and IDF writes the real command value only
after enabling `APB_CLK_EN` — exactly as silicon drops register writes
while the APB clock is gated. A gate bypass would diverge from that
model (cf. the SDMMC clock-gate test in `esp32s31/src/sdmmc.rs`).

## FE-cell recipes (for sweep lanes post-repin)

Common shape (mirrors the `s3` cells and the `web/wasm/fw/*.json` triples):
machine kind ESP32-S31, ROM `esp32s31_rev0_rom.elf`, flash 2 MiB, console
UART0, files `{bootloader: s31-hello-bootloader.bin, ptable:
s31-hello-ptable.bin, app: s31-<fix>.bin}` — or the single merged asset
(`s31-<fix>-merged.bin` at offset 0) where the harness takes one flash image.

- **SDMMC** (suggested cell `esp32sim-sdmmc-s31`): board `none` (bare/devkit
  inputs); attrs: SD card image via load kind 8 (`LoadKind::SdCard`,
  `wasm/src/machine.rs` — attaches on slot 0 on S31). Any image ≥1 MiB works
  (CID/CSD synthesized from size; RCA fixed `0xe624` by the card model).
  Expect: `SDMMC_CMD8 RESP0=0x000001aa`, `SDMMC_ACMD41 OCR=0xc0ff8000`,
  `SDMMC_CMD3 RCA=0xe624`, `SDMMC_DONE`.
- **SD-over-SPI** (suggested cell `esp32sim-sdspi-s31`): board `none`;
  attrs: `esp32sim_bridge_spi_slave_set(emu, host=2, cs_gpio=50, kind=5,
  cfg="")` (`SPI_SLAVE_SD`, 8 MiB zero image; `wasm/src/host_bridge.rs:1341`).
  Expect the browser serials listed in rung 4. Open check for the FE lane:
  confirm the S31 machine's slave-transfer path observes the manual GPIO50
  CS edges (bridge re-arms on CS rising edge keyed `(host, cs)`,
  `host_bridge.rs:685`); the guest toggles GPIO50 around every frame and
  holds it across CMD17+token.
- **LCD** (suggested cell `esp32sim-lcd-s31`): board `none`, no attrs.
  Expect `LCD_DONE` and all `LCD_RB … OK` lines.

## Verification

```sh
TMPDIR=$PWD/.tmp-vitest CARGO_TARGET_DIR=<shared target> CARGO_BUILD_JOBS=2 \
  cargo test -p esp32s31 --lib
# test result: ok. 313 passed; 0 failed; 0 ignored
```

No engine files were modified (`git status` shows only `tools/s31-*`,
`tools/build-s31-fixtures.sh`, firmware bins, and this evidence).
Scratch (`.tmp-vitest/`: IDF clone, project builds, card image, logs) was
removed after capture; rebuild per the commands above.
