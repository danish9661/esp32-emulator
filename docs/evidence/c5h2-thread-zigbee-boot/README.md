# ESP32-C5 / ESP32-H2 Thread + Zigbee: IDF guest firmware in esp32sim

Question: following the C6 lane (`docs/evidence/c6-thread-zigbee-boot/`), can
the same two ESP-IDF v5.5.4 examples (`examples/openthread/ot_cli`,
`examples/zigbee/light_sample/HA_on_off_switch`, both listing ESP32-C5/C6/H2
support in their READMEs) build for esp32c5 and esp32h2 from the local tree
(`~/esp-idf-v5.5.4`) and boot natively in esp32sim, driven over UART0?

## Verdicts

| Item | Verdict |
| --- | --- |
| Thread `ot_cli` build (esp32c5) | PASS |
| Thread boot to ESP console prompt, `ot state` / `ot dataset active` / `ot version` answer (esp32c5) | PASS |
| Thread single-node partition formation (`ot state` -> `leader`) (esp32c5) | PASS |
| Zigbee `HA_on_off_switch` build (esp32c5) | PASS |
| Zigbee boot, ZBOSS init + network formed + steering, no boot loop (esp32c5) | PASS |
| Thread `ot_cli` build (esp32h2) | PASS |
| Thread boot (esp32h2) | BLOCKED-engine: boots ROM+bootloader to the `esp32h2>` prompt, then `ot_main` spins in `pwdet_tone_start` (no MODEM_BB on the H2 model, divergence 3) |
| Zigbee `HA_on_off_switch` build (esp32h2) | PASS |
| Zigbee boot (esp32h2) | BLOCKED-engine: same PHY spin in the `Zigbee_main` task before ZBOSS init (divergence 3) |
| Engine changes | Two one-line C5 fixes in this lane (divergences 1–2); divergence 3 flagged, not fixed |

## Inventory

Same examples and managed components as the C6 lane (its `sdkconfig.defaults`
copies are byte-identical to the stock IDF examples, verified by diff, so the
C5/H2 copies are the stock ones; the C6 `managed_components` +
`dependencies.lock` were copied read-only from `wt-esp32-thrd` and re-resolved
unchanged by `set-target`). Resolved components were the C6 lane's:
`espressif/esp_ot_cli_extension 2.0.3` etc for `ot_cli`;
`espressif/esp-zboss-lib 1.6.9`, `espressif/esp-zigbee-lib 1.6.9` for the
switch. No new downloads were needed beyond what the C6 copies already held.

## Builds

Copies of the two example directories under `<worktree>/.tmp-vitest/src/`
(`c5_ot_cli`, `c5_zb_switch`, `h2_ot_cli`, `h2_zb_switch`).
`TMPDIR=<worktree>/.tmp-vitest/tmp`, `IDF_PATH=~/esp-idf-v5.5.4`,
`. $IDF_PATH/export.sh`, then per example (script
`<worktree>/.tmp-vitest/idf_build2.sh`):

```
idf.py set-target esp32c5   # or esp32h2
ninja -C build -j2
```

Gates recorded at command time (disk ≥8G free, RAM available ≥5120 MiB
before each phase): C5 OT 8501 MiB / 20G free; C5 ZB 8493 MiB / 20G; H2 OT
5755 MiB / 17G; H2 ZB 6248 MiB / 17G (an earlier H2 ZB attempt was held when
available RAM dipped to 1682 MiB under other lanes' builds and re-run after
recovery). Key build lines (all four, from `.tmp-vitest/logs/*.build.log`):
`esp_ot_cli.bin binary size 0x131230 bytes` (C5) / `0x125e80 bytes` (H2),
`light_switch.bin binary size 0xa1270 bytes` (C5) / `0x943e0 bytes` (H2),
`Bootloader binary size 0x5670 bytes` (C5) / `0x56a0 bytes` (H2), all
`ninja exit=0`.

## Images

Offsets are each build's `flasher_args.json`. Unlike the C6 (bootloader
`0x0`), the C5 bootloader sits at `0x2000` (IDF v5.5.4
`components/bootloader/Kconfig.projbuild`: `BOOTLOADER_OFFSET_IN_FLASH`
defaults to `0x2000 if IDF_TARGET_ESP32C5`); the H2 bootloader is at `0x0`.
Partition table `0x8000`, app `0x10000` on both chips. Merged images are the
parts placed at those offsets in an `0xFF` image.

| Part | Offset | Size | sha256 |
| --- | --- | --- | --- |
| C5 OT bootloader | 0x2000 | 22128 | `a81ec8532e6139ebfd4a7e38eba39870bf0d7193563a7813083af7da0fadadcf` |
| C5 OT partition table | 0x8000 | 3072 | `64b0450eb90ab040cf6ba74f734a47dad4a5b792df61eb6633565eaad7480a8c` |
| C5 OT app `esp_ot_cli.bin` | 0x10000 | 1249840 | `41cee7ed4c50c7260c01c509c18637cf41f524088be5f1408715ba8da863bb09` |
| C5 OT merged | — | 1315376 | `e8613a09671c28ffe08b9e38decdfa8a3001903edab1704c0660357075075493` |
| C5 ZB bootloader | 0x2000 | 22128 | `b05827c07ab95ea27e0a314fcc941b90a6b04fcf971731e350a1d74336efb318` |
| C5 ZB partition table | 0x8000 | 3072 | `67a52bddd066e1e5ead947dcce8b53279b0fdd4e2494bc8dedf349674a44c03b` |
| C5 ZB app `light_switch.bin` | 0x10000 | 660080 | `fe619d09295296fe708a45c067ca2441273b6fbb55830f11ff0b2ca32cd3373f` |
| C5 ZB merged | — | 725616 | `350a673b416ace7d42cd0e690c531f850bc6686bccc2fbe2e84161c9c05a681a` |
| H2 OT bootloader | 0x0 | 22176 | `8b0978387a8cdb92236d20de3c20d1b806cad55` |
| H2 OT partition table | 0x8000 | 3072 | `64b0450eb90ab040cf6ba74f734a47dad4a5b792df61eb6633565eaad7480a8c` |
| H2 OT app `esp_ot_cli.bin` | 0x10000 | 1203840 | `635dde31bb7adbdb38138fa6c70e16549af1138d21627a369f0e308c63528773` |
| H2 OT merged | — | 1269376 | `8bf429cc06f75a2ba4974344b95035da2631f5f48a23c45d83b99a1af68f65c6` |
| H2 ZB bootloader | 0x0 | 22176 | `eeb8a99276419d2c1e07cbd36c0824586bd9322ebb10d2d799768fc702ebe87e` |
| H2 ZB partition table | 0x8000 | 3072 | `67a52bddd066e1e5ead947dcce8b53279b0fdd4e2494bc8dedf349674a44c03b` |
| H2 ZB app `light_switch.bin` | 0x10000 | 607200 | `46760146ebedaa738c3bc0f8e3e082deee996458c6916ff8741bf99e8732b091` |
| H2 ZB merged | — | 672736 | `53cd18607998f74531a89950b73cba96b2082b34039e1154ba93c3bcd4938551` |

Neither image is committed to `web/wasm/fw/public/` (the OT apps exceed the
1 MB line there, as on the C6 lane). The merged bins stay in scratch at
`<worktree>/.tmp-vitest/boot/{c5,h2}_{ot_cli,zb_switch}_merged.bin` for FE
sweep lanes to copy in; the full build trees are the sibling
`.tmp-vitest/src/{c5,h2}_{ot_cli,zb_switch}/build/` directories.

OT ELF sha256 (C5) `33c2a1c52ab628457c12521199d4743bab5b3d3ad64e350d1ababf450d73a2b2`;
ZB ELF sha256 (C5) `49d772d4d9589801c3b15f1081b278b753109e761842e4de44d28b577a021cc1`;
OT ELF sha256 (H2) `2c551987ffdf35a6b446929952bfe3fb84264b816e2e40862d741b7d30f31649`;
ZB ELF sha256 (H2) `075deff41c0d64d5870562c26b42f7939392b0dd2233c335326816f83da80530`.

## Boot runs (native CLI)

Binary: shared main-tree `target/release/esp32sim-c5` rebuilt from this
worktree (md `34825441` plus the two one-line fixes below); H2 runs used the
main-tree `target/release/esp32sim --chip h2` (there is no `esp32sim-h2`
binary). ROMs:
`~/.espressif/tools/esp-rom-elfs/20241011/esp32h2_rev0_rom.elf` for the H2;
for the C5, the rev100/eco2 content under the name `esp32c5_rev0_rom.elf`
(sha256 `49693d745eb4b4e6e6c77be4f5213765d545d8c7a1d9742a8a619bf596c4e27a`,
copied to `<worktree>/.tmp-vitest/esp-roms/`) — the genuine rev0 ELF's
veneer gap at `ets_get_bootloader_offset` (0x40001544) makes ROM-to-app
boot fail with `invalid header` spam, as recorded in `esp32c5/C5-DELTA.md`
and `esp32c5/tests/boot_proof.rs`. Every C5 run also passes
`--efuse-regs <worktree>/.tmp-vitest/boot/c5_efuse_regs.txt`
(`600b484c: 04012310`, divergence 4).

Pattern per `hello_world_c6` / the C6 lane, adapted per chip:

```
esp32sim-c5 --boot rom --rom <c5-rom> --flash-mb 4 \
  --bootloader <build>/bootloader/bootloader.bin \
  --ptable <build>/partition_table/partition-table.bin \
  --app <build>/<app>.bin --efuse-regs <efuse> --elf <build>/<app>.elf \
  --max-seconds <n> --console uart0 [drive flags]

esp32sim --chip h2 --boot rom --rom <h2-rom> --flash-mb 4 \
  --bootloader <build>/bootloader/bootloader.bin \
  --ptable <build>/partition_table/partition-table.bin \
  --app <build>/<app>.bin --elf <build>/<app>.elf \
  --max-seconds <n> --console uart0 [drive flags]
```

Thread is driven as on the C6 lane: plain boot to the prompt;
`--inject-on`/`--inject` chain (`ot state`, `ot dataset active`,
`ot version`); and the `--script` timed `uart0` formation sequence
(`.tmp-vitest/boot/ot_form_script.txt`: `dataset init new` at 2s ->
`commit active` 3s -> `ifconfig up` 4s -> `thread start` 5s -> `state` at
15s and 25s). Zigbee needs no input. Full serials are in
`.tmp-vitest/boot/*.stdout.txt`; the load-bearing excerpts follow verbatim.

### C5 Thread plain boot (12 emulated s) — verbatim stdout

```
ESP-ROM:esp32c5-eco2-20250121
Build:Jan 21 2025
rst:0x1 (POWERON),boot:0x3e (SPI_FAST_FLASH_BOOT)
SPI mode:DIO, clock div:1
load:0x408556b0,len:0x16b8
load:0x4084bba0,len:0xde8
load:0x4084e5a0,len:0x3170
entry 0x4084bbaa
I (4) boot: ESP-IDF v5.5.4 2nd stage bootloader
I (4) boot: compile time Dec 14 2026 20:39:04
I (4) boot: chip revision: v1.0
I (4) boot: efuse block revision: v0.3
I (4) boot.esp32c5: SPI Speed      : 80MHz
I (5) boot.esp32c5: SPI Mode       : DIO
I (5) boot.esp32c5: SPI Flash Size : 2MB
I (5) boot: Enabling RNG early entropy source...
I (5) boot: Partition Table:
I (5) boot: ## Label            Usage          Type ST Offset   Length
I (5) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (6) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (6) boot:  2 factory          factory app      00 00 00010000 00140000
I (6) boot: End of partition table
I (6) esp_image: segment 0: paddr=00010020 vaddr=420e0020 size=392b4h (234164) map
I (24) esp_image: segment 1: paddr=000492dc vaddr=40800000 size=06d3ch ( 27964) load
I (28) esp_image: segment 2: paddr=00050020 vaddr=42000020 size=df234h (913972) map
I (95) esp_image: segment 3: paddr=0012f25c vaddr=40806d3c size=0e670h ( 58992) load
I (101) esp_image: segment 4: paddr=0013d8d4 vaddr=40815400 size=03930h ( 14640) load
I (107) boot: Loaded app from partition at offset 0x10000
I (107) boot: Disabling RNG early entropy source...
I (107) MSPI Timing: Enter flash timing tuning
W MSPI Timing: tuning fail, best point is fallen back to index 4
I (108) cpu_start: Unicore app
I (116) cpu_start: GPIO 12 and 11 are used as console UART I/O pins
I (116) cpu_start: Pro cpu start user code
I (116) cpu_start: cpu freq: 240000000 Hz
I (116) app_init: Application information:
I (116) app_init: Project name:     esp_ot_cli
I (116) app_init: App version:      v0.4.0-690-g34825441
I (116) app_init: Compile time:     Dec 14 2026 20:38:54
I (116) app_init: ELF file SHA256:  33c2a1c52...
I (117) app_init: ESP-IDF:          v5.5.4
I (117) efuse_init: Min chip rev:     v1.0
I (117) efuse_init: Max chip rev:     v1.99
I (117) efuse_init: Chip rev:         v1.0
I (117) heap_init: Initializing. RAM available for dynamic allocation:
I (117) heap_init: At 40821AB0 len 0003AAF0 (234 KiB): RAM
I (117) heap_init: At 4085C5A0 len 00002F58 (11 KiB): RAM
I (117) heap_init: At 50000000 len 00003FE8 (15 KiB): RTCRAM
I (117) spi_flash: detected chip: generic
I (117) spi_flash: flash io: dio
W (117) spi_flash: Detected size(4096k) larger than the size in the binary image header(2048k). Using the size in the binary image header.
W (117) spi_flash: CPU frequency is set to 240MHz. esp_flash_write_encrypted() will automatically limit CPU frequency to 80MHz during execution.
I (118) sleep_gpio: Configure to isolate all GPIO pins in sleep state
I (118) sleep_gpio: Enable automatic switching of GPIO sleep configuration
I (118) coexist: coex firmware version: 093e3d2
I (118) coexist: coexist rom version 78e5c6e42
I (118) main_task: Started on CPU0
I (118) main_task: Calling app_main()

Type 'help' to get the list of commands.

Use UP/DOWN arrows to navigate through command history.

Press TAB when typing command name to auto-complete.

Your terminal application does not support escape sequences.

Line editing and history features are disabled.

On Windows, try using Windows Terminal or Putty instead.
esp32c5> I (1118) OPENTHREAD: Host connection mode none
I (1118) phy_init: phy_version 108,cdfe9643,Dec  2 2025,11:38:11
W (1118) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (1238) phy: libbtbb version: 980c3ee, Dec  2 2025, 11:38:24
I(1248) OPENTHREAD:[I] CslTxScheduler: Set frame request ahead: 20000 usec
I(1248) OPENTHREAD:[I] ChildSupervsn-: Timeout: 0 -> 190
I (1248) OPENTHREAD: OpenThread attached to netif
> I (1248) main_task: Returned from app_main()
```

Note the C5 PHY calibration completes cleanly here (no `pll_cal exceeds` /
`chgp_cal no done` lines, unlike the C6 lane) once divergences 1–2 are
fixed. The one benign warning retained is MSPI flash timing tuning falling
back to index 4.

### C5 Thread driven commands — verbatim stdout from the prompt (15 emulated s)

```
esp32c5> I (1118) OPENTHREAD: Host connection mode none
I (1118) phy_init: phy_version 108,cdfe9643,Dec  2 2025,11:38:11
W (1118) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (1238) phy: libbtbb version: 980c3ee, Dec  2 2025, 11:38:24
I(1248) OPENTHREAD:[I] CslTxScheduler: Set frame request ahead: 20000 usec
I(1248) OPENTHREAD:[I] ChildSupervsn-: Timeout: 0 -> 190
I (1248) OPENTHREAD: OpenThread attached to netif
> I (1248) main_task: Returned from app_main()
ot state
disabled

Done

esp32c5> ot dataset active
Error 23: NotFound

esp32c5> ot version
openthread-esp32/73550728-a12ff0d0f; esp32c5;  2026-12-14 15:07:49 UTC

Done

esp32c5>
```

### C5 Thread partition formation — verbatim stdout from `dataset init new` (35 emulated s)

```
ot dataset init new
Done

esp32c5> ot dataset commit active
Done

esp32c5> ot ifconfig up
Done

I (4078) OT_STATE: netif up
esp32c5> ot thread start
I(5078) OPENTHREAD:[N] Mle-----------: Role disabled -> detached
Done

esp32c5> I(5808) OPENTHREAD:[N] Mle-----------: Attach attempt 1, AnyPartition reattaching with Active Dataset
I(12368) OPENTHREAD:[N] RouterTable---: Allocate router id 1
I(12368) OPENTHREAD:[N] Mle-----------: RLOC16 fffe -> 0400
I(12368) OPENTHREAD:[N] Mle-----------: Role detached -> leader
I(12368) OPENTHREAD:[N] Mle-----------: Partition ID 0x571edc81
ot state
leader

Done

esp32c5> ot state
leader

Done

esp32c5>
```

`Role detached -> leader` at 12368 ms guest time; both later `ot state`
answers are `leader`. Unlike the C6 formation run there are no repeated
`ChannelAccessFailure` lines on the C5.

### C5 Zigbee coordinator boot (20 emulated s) — verbatim stdout from `app_main`

```
I (75) main_task: Started on CPU0
I (75) main_task: Calling app_main()
I (75) phy_init: phy_version 108,cdfe9643,Dec  2 2025,11:38:11
W (75) phy_init: failed to load RF calibration data (0x1102), falling back to full calibration
I (195) phy: libbtbb version: 980c3ee, Dec  2 2025, 11:38:24
I (195) ESP_ZB_ON_OFF_SWITCH: ZDO signal: ZDO Config Ready (0x17), status: ESP_FAIL
I (195) ESP_ZB_ON_OFF_SWITCH: Initialize Zigbee stack
I (205) ESP_ZB_ON_OFF_SWITCH: Deferred driver initialization successful
I (205) ESP_ZB_ON_OFF_SWITCH: Device started up in  factory-reset mode
I (205) ESP_ZB_ON_OFF_SWITCH: Start network formation
I (205) main_task: Returned from app_main()
W (345) ESP_ZB_ON_OFF_SWITCH: Network(0x4c17) closed, devices joining not allowed.
I (345) ESP_ZB_ON_OFF_SWITCH: Formed network successfully (Extended PAN ID: dc:1e:d5:fe:ff:6e:8c:dc, PAN ID: 0x4c17, Channel:13, Short Address: 0x0000)
I (945) ESP_ZB_ON_OFF_SWITCH: Network(0x4c17) is open for 180 seconds
I (945) ESP_ZB_ON_OFF_SWITCH: Network steering started
```

One `rst:0x1 (POWERON)`, `Initialize Zigbee stack`, `Formed network
successfully`, steering started, then idle. PAN ID is ZBOSS-chosen per run.

### H2 Thread boot (BLOCKED-engine) — verbatim excerpts (12 emulated s, and 15 s driven)

Bootloader and app load, the console prompt appears, then `ot_main` never
returns from PHY init; the task watchdog fires every 3 s and an injected
`ot version` is echoed but never answered:

```
ESP-ROM:esp32h2-20221101
Build:Nov  1 2022
rst:0x1 (POWERON),boot:0xf (SPI_FAST_FLASH_BOOT)
SPIWP:0xee
mode:DIO, clock div:1
load:0x408460f0,len:0x16b0
load:0x4083c2d0,len:0xfe0
load:0x4083efd0,len:0x2fb4
entry 0x4083c2da
I (6) boot: ESP-IDF v5.5.4 2nd stage bootloader
I (6) boot: compile time Dec 14 2026 20:53:50
I (6) boot: chip revision: v0.1
I (7) boot: efuse block revision: v0.0
I (7) boot.esp32h2: SPI Speed      : 64MHz
I (7) boot.esp32h2: SPI Mode       : DIO
I (7) boot.esp32h2: SPI Flash Size : 2MB
I (7) boot: Enabling RNG early entropy source...
I (8) boot: Partition Table:
I (8) boot: ## Label            Usage          Type ST Offset   Length
I (8) boot:  0 nvs              WiFi data        01 02 00009000 00006000
I (8) boot:  1 phy_init         RF data          01 01 0000f000 00001000
I (9) boot:  2 factory          factory app      00 00 00010000 00140000
```
```
esp32h2> I (1141) OPENTHREAD: Host connection mode none
I (1141) phy: error: pll_cal exceeds 2ms!!!
I (1151) phy: error: pll_cal exceeds 2ms!!!
I (1151) phy: error: pll_cal exceeds 2ms!!!
E (6131) task_wdt: Task watchdog got triggered. The following tasks/users did not reset the watchdog in time:
E (6131) task_wdt:  - IDLE (CPU 0)
E (6131) task_wdt: Tasks currently running:
E (6131) task_wdt: CPU 0: ot_main
E (6131) task_wdt: Print CPU 0 (current core) registers
Core  0 register dump:
MEPC    : 0x420c587c  RA      : 0x420c5872  SP      : 0x40825fb0  GP      : 0x408116a4
TP      : 0x408260d0  T0      : 0x00303737  T1      : 0x00000063  T2      : 0x00000011
S0/FP   : 0x00000000  S1      : 0x00000000  A0      : 0x000000c0  A1      : 0x0001fffc
A2      : 0x600111cf  A3      : 0x600a1000  A4      : 0x00000007  A5      : 0x00003000
A6      : 0x0000001e  A7      : 0x00000000  S2      : 0x00000004  S3      : 0x00000000
S4      : 0x00000000  S5      : 0x00000000  S6      : 0x00000000  S7      : 0x00000000
S8      : 0x00000000  S9      : 0x00000000  S10     : 0x00000000  S11     : 0x00000000
T3      : 0x00fdbdbd  T4      : 0x00fcbcbc  T5      : 0x00000004  T6      : 0x00000001
MSTATUS : 0x00001889  MTVEC   : 0x40800001  MCAUSE  : 0xdeadc0de  MTVAL   : 0xdeadc0de
MHARTID : 0x00000000
Please enable CONFIG_ESP_SYSTEM_USE_FRAME_POINTER option to have a full backtrace.
```

The emulator's own stop line symbolises the spin: `pc=0x420c587e
pwdet_tone_start+0x5e` (`pwdet_tone_start` at 0x420c5820 in
`h2_ot_cli.elf`; the poll at 0x420c5878 loads `0x600a0814` and waits for
bits [16:14] == 7 after the guest sets PWDET_CONF `0x600a0810` bit 0).
The same library code then polls MODEM_BB `+0x4a0` bit 16 in
`iq_est_enable` (0x420c65d0; poll at 0x420c6646 after setting `+0x474`
bit 1) — both are the C6-generation offsets that `esp32c6`'s `ModemBb`
models and the H2 model does not mount at all (divergence 3). The three
`pll_cal exceeds 2ms!!!` lines precede the spin and are the C6 lane's known
benign calibration fallback family (they do not repeat on the C5).

### H2 Zigbee boot (BLOCKED-engine) — verbatim excerpts (15 emulated s)

```
I (87) main_task: Started on CPU0
I (87) main_task: Calling app_main()
I (87) phy: error: pll_cal exceeds 2ms!!!
I (87) phy: error: pll_cal exceeds 2ms!!!
I (97) phy: error: pll_cal exceeds 2ms!!!
E (5087) task_wdt: Task watchdog got triggered. The following tasks/users did not reset the watchdog in time:
E (5087) task_wdt:  - IDLE (CPU 0)
E (5087) task_wdt: Tasks currently running:
E (5087) task_wdt: CPU 0: Zigbee_main
E (5087) task_wdt: Print CPU 0 (current core) registers
Core  0 register dump:
MEPC    : 0x42069064  RA      : 0x4206905e  SP      : 0x4084eeb0  GP      : 0x4080ecb4
TP      : 0x4084f010  T0      : 0x00303737  T1      : 0x00000063  T2      : 0x00000011
S0/FP   : 0x00000000  S1      : 0x00000000  A0      : 0x000000c0  A1      : 0x0001fffc
A2      : 0x600111cf  A3      : 0x600a1000  A4      : 0x00000007  A5      : 0x00000000
A6      : 0x0000001e  A7      : 0x00000000  S2      : 0x00000004  S3      : 0x42079000
S4      : 0x00000000  S5      : 0x00000000  S6      : 0x00000000  S7      : 0x00000000
S8      : 0x00000000  S9      : 0x00000000  S10     : 0x00000000  S11     : 0x00000000
T3      : 0x00fdbdbd  T4      : 0x00fcbcbc  T5      : 0x00000004  T6      : 0x00000001
MSTATUS : 0x00001889  MTVEC   : 0x40800001  MCAUSE  : 0xdeadc0de  MTVAL   : 0xdeadc0de
MHARTID : 0x00000000
Please enable CONFIG_ESP_SYSTEM_USE_FRAME_POINTER option to have a full backtrace.
```

Stop line: `pc=0x42069068 pwdet_tone_start+0x5c` in `light_switch.elf` —
the identical spin, before any `ESP_ZB_ON_OFF_SWITCH` line. ZBOSS init is
never reached, so there is no formation/steering proof for the H2.

## Engine divergences

1. **C5 bootloader offset (fixed, one line).** `esp_soc::Soc::BOOTLOADER_OFFSET`
   defaults to 0 (`esp-soc/src/soc.rs:48`) and the C5 did not override it, so
   `--bootloader` wrote the C5 bootloader at flash 0 instead of its real
   `0x2000` (IDF v5.5.4 `components/bootloader/Kconfig.projbuild`
   `BOOTLOADER_OFFSET_IN_FLASH` default `0x2000 if IDF_TARGET_ESP32C5`; this
   build's `flasher_args.json` bootloader offset). The rev100 ROM then
   streamed `invalid header: 0x100146b7` indefinitely. Fixed at
   `esp32c5/src/soc.rs:19` (`const BOOTLOADER_OFFSET: usize = 0x2000;`, same
   cite form as `esp32p4/src/soc.rs:106-107`). A `--flash-image` merged run
   worked around it before the fix, which is how the offset was confirmed.
2. **C5 modem-BB PHY handshakes at shifted offsets (fixed, one arm pair).**
   The C5 802.15.4 PHY library (phy_version 108) polls different MODEM_BB
   offsets than the WiFi PHY specimen the C5 model was built against
   (`esp32c5/src/wifi.rs` `ModemBb`): `phy_pwdet_tone_start`
   (`c5_ot_cli.elf` 0x420c630e, poll at 0x420c635c) waits for bits [16:14]
   == 7 at `+0x80c`, and `phy_iq_est_enable_new` (poll at 0x420c7eb8) waits
   for bit 16 at `+0x47c` after setting control `+0x450` bit 1. The model
   only answered `+0x814` / `+0x474`→`+0x4a0`, so `ot_main` spun in
   `phy_pwdet_tone_start` (watchdog MEPC 0x420c635c, A3 0x600a1000) and then
   in `phy_iq_est_enable_new`. Fixed by mirroring the existing arms for
   `+0x80c` and `+0x450`/`+0x47c` (`esp32c5/src/wifi.rs:53-64`). No CLI seam
   on the C5 (`--regs-init` is refused in `setup_c5`) could work around this
   from the run side. The C6 model is unaffected (its PHY polls the
   WiFi offsets, per the C6 lane).
3. **H2 MODEM_BB not mounted (flagged, not fixed — BLOCKED-engine).**
   `esp32h2/src/periph.rs:670-671` mounts nothing at block 0xa0
   ("No MODEM_BB/WIFI_MAC blocks exist on the H2 (no SOC_WIFI_SUPPORTED)"),
   and `esp32h2/H2-DELTA.md` row 40 records removing `ModemBb` on that basis
   (H2 `reg_base.h` indeed has no `DR_REG_MODEM0_BASE` macro). But the H2
   silicon's 802.15.4/BLE modem baseband registers at `0x600A0000` are real
   and actively driven by the closed PHY library: H2 `reg_base.h:71-72`
   defines `PWDET_CONF_REG 0x600A0810` and `IEEE802154_REG_BASE 0x600A3000`,
   and both H2 guests set `0x600a0810` bit 0 then spin on `0x600a0814`
   bits [16:14] == 7 in `pwdet_tone_start` (OT elf 0x420c5820, poll
   0x420c5878; ZB elf stop pc `pwdet_tone_start+0x5c`), with
   `iq_est_enable` (OT elf 0x420c65d0) polling `+0x4a0` bit 16 next — the
   exact C6-generation handshake `esp32c6/src/wifi.rs` `ModemBb` models
   (`+0x810`→`+0x814` tone readback, `+0x474`→`+0x4a0` IQ estimate).
   Accesses to the unmounted block fall through to misc RAM, which stores
   the guest's writes but never synthesises the ready bits, hence the
   unconditional spin. Fix sketch for an engine lane: mount a `ModemBb`
   (the C6 model verbatim) at H2 block 0xa0 and revisit the H2-DELTA row-40
   rationale for the modem-BB half (the WiFi-MAC absence stands). That is a
   new device mount plus delta-doc revision, not a one-line fix, so this
   lane flags it: H2 Thread and Zigbee boots are BLOCKED on it, and no H2
   test is added until it lands.
4. **C5 EFUSE wafer word seeded in the C6 layout (flagged, run-side
   workaround).** `esp32c5/src/periph.rs:1284-1288` (`efuse_c5`, whose own
   comment at 1282-1283 already says the layout is cloned from the C6 and
   UNVERIFIED for the C5) writes the version word to offset `0x50` with C6
   shifts (minor<<18, major<<22, blk<<27/30) and flash-cap to `0x54`. The
   real C5 word is RD_MAC_SYS2 at EFUSE+0x4C with
   WAFER_MINOR [3:0], WAFER_MAJOR [5:4], BLK_MINOR [10:8], BLK_MAJOR [11:12],
   FLASH_CAP [13:15], FLASH_VENDOR [16:18], PKG_VERSION [26:28]
   (IDF v5.5.4 `soc/esp32c5/register/soc/efuse_reg.h`, RD_MAC_SYS2 block) —
   so the bootloader reads wafer v0.0/blk v0.0 from the untouched `0x4C`
   word and rejects any stock IDF image whose
   `CONFIG_ESP32C5_REV_MIN_100=y` (the IDF default, and this build's
   `sdkconfig`) requires >= v1.0: `E boot_comm: chip revision check failed.
   Required >= v1.0, found v0.0.` in a reset loop. The call site
   (`periph.rs:1521`, `efuse_c5(mac, 0, 1, 1, 0, 3)`) also seeds major 0, so
   even a correctly-packed word would read v0.1. Not fixed here: changing
   the seeded silicon revision is a modelling decision with golden/serial
   blast radius beyond this lane (the engine's ROM lookup already expects
   rev100 content, per `esp32c5/tests/boot_proof.rs`, so the efuse side
   lagging is the inconsistency to resolve engine-side). Workaround used,
   via the existing `--efuse-regs` seam (`cli/src/lib.rs` `setup_c5`): one
   word `600b484c: 04012310` (wafer v1.0, blk v0.3, flash-cap 1,
   flash-vendor 1, pkg 1) written by the test/manual runs themselves. The
   engine's stray `0x50`/`0x54` writes land in RD_MAC_SYS3/RD_REPEAT_DATA0
   fields (trim biases etc.) and did not block either guest.
5. **H2 PHY `pll_cal` fallback (flagged, likely benign).** Both H2 guests
   print `phy: error: pll_cal exceeds 2ms!!!` x3 before the pwdet spin —
   the same family as the C6 lane's calibration-done poll never completing.
   On the C6 the library times out, falls back, and proceeds; whether the
   H2 would do the same once divergence 3 is fixed is unproven (the spin
   masks any later behaviour). Not pinpointed to one register in this lane.

## Test

`cli/tests/thread_zigbee_boot_c5h2.rs` (in `cli/tests`, not `esp32c5/tests`,
because it needs `CARGO_BIN_EXE_esp32sim-c5`, as in the C6 file): three
`#[ignore]`d `external_*` C5 tests reading `ESP32SIM_C5_OT_CLI_DIR` /
`ESP32SIM_C5_ZB_SWITCH_DIR` (project dirs, `build/` inside) plus the C5
rev100-content ROM (via `ESP32SIM_ROM_DIR`, see above), asserting the
prompt + three command answers, formation to `leader` (x2), and the Zigbee
init/form/steering lines with a single POWERON. The test writes its own
`--efuse-regs` file (divergence 4). No H2 test: both stacks are blocked on
divergence 3 and a test asserting the spin would codify broken behaviour.
Run with:

```
ESP32SIM_C5_OT_CLI_DIR=<wt>/.tmp-vitest/src/c5_ot_cli \
ESP32SIM_C5_ZB_SWITCH_DIR=<wt>/.tmp-vitest/src/c5_zb_switch \
ESP32SIM_ROM_DIR=<wt>/.tmp-vitest/esp-roms \
TMPDIR=<wt>/.tmp-vitest/tmp CARGO_BUILD_JOBS=2 \
cargo test -p esp32sim --test thread_zigbee_boot_c5h2 -- --include-ignored
```

## Regression

All with `TMPDIR=<worktree>/.tmp-vitest/tmp`,
`CARGO_TARGET_DIR=<main tree>/target`, `CARGO_BUILD_JOBS=2`:

- `cargo test -p esp32sim --test thread_zigbee_boot_c5h2 -- --include-ignored
  --test-threads=1` with the three env vars above: **5 passed** (the 3
  `external_*` C5 boots — through the debug-profile `esp32sim-c5` the test
  builds, 498 s wall — plus the 2 `tests/common.rs` known-answer tests).
- `cargo test -p esp32c5 --lib`: **111 passed**, 0 failed.
- `cargo test -p esp32h2 --lib`: **87 passed**, 0 failed (untouched crate).
- `cargo clippy -p esp32sim --test thread_zigbee_boot_c5h2 -- -D warnings`
  and `cargo clippy -p esp32c5 --lib -- -D warnings`: both clean.
